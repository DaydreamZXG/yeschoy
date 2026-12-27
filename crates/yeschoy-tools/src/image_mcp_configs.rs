//! 五大 AI 工具的内置生图 MCP 配置原子注入、可执行路径跟随与三方合并还原。
//!
//! 只触碰各工具配置中键名为 `yeschoy-image` 的那一条 stdio MCP 服务器声明，
//! 保留用户原有的模型供应商、其他 MCP 服务器、注释与偏好设置；
//! 所有落盘一律走 `common::FileTransaction`（快照校验 + 原子写 + 逐字节读回验证）。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};
use yeschoy_bridges::image_mcp::SUBCOMMAND;

use crate::{
    common::{self, ConfigFailure, FileChange, FileTransaction},
    shell_environment,
    tool_adapters::{codex_desktop, opencode},
    tool_discovery,
};

pub const SERVER_KEY: &str = "yeschoy-image";
pub const CODEX_TOOL_TIMEOUT_SEC: i64 = 180;
pub const OPENCODE_TIMEOUT_MS: u64 = 180_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageMcpClient {
    ClaudeCode,
    Codex,
    Cursor,
    ClaudeDesktop,
    #[serde(rename = "opencode")]
    OpenCode,
}

impl ImageMcpClient {
    pub const ALL: [Self; 5] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Cursor,
        Self::ClaudeDesktop,
        Self::OpenCode,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::ClaudeDesktop => "claude_desktop",
            Self::OpenCode => "opencode",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "claude_code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            "cursor" => Some(Self::Cursor),
            "claude_desktop" => Some(Self::ClaudeDesktop),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    pub const fn is_supported_on_platform(self) -> bool {
        match self {
            Self::ClaudeDesktop => cfg!(any(target_os = "macos", target_os = "windows")),
            Self::ClaudeCode | Self::Codex | Self::Cursor | Self::OpenCode => true,
        }
    }

    /// 注入或更新 MCP 后，是否需要重启目标桌面应用才能加载新工具。
    pub const fn requires_restart(self) -> bool {
        matches!(self, Self::Cursor | Self::ClaudeDesktop | Self::Codex)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageMcpConfigError {
    UnsupportedPlatform,
    InvalidExecutablePath,
    UnsafeTargetPath,
    ReadFailed,
    ParseFailed,
    ExternalChange,
    WriteFailed,
    ReadbackFailed,
    RollbackFailed,
}

impl ImageMcpConfigError {
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::UnsupportedPlatform => "image_mcp_unsupported_platform",
            Self::InvalidExecutablePath => "image_mcp_invalid_executable",
            Self::UnsafeTargetPath => "image_mcp_unsafe_config_path",
            Self::ReadFailed => "image_mcp_config_read_failed",
            Self::ParseFailed => "image_mcp_config_parse_failed",
            Self::ExternalChange => "image_mcp_config_external_change",
            Self::WriteFailed => "image_mcp_config_write_failed",
            Self::ReadbackFailed => "image_mcp_config_readback_failed",
            Self::RollbackFailed => "image_mcp_config_rollback_failed",
        }
    }
}

fn map_config_failure(error: ConfigFailure) -> ImageMcpConfigError {
    match error {
        ConfigFailure::Read => ImageMcpConfigError::ReadFailed,
        ConfigFailure::Parse => ImageMcpConfigError::ParseFailed,
        ConfigFailure::ExternalChange => ImageMcpConfigError::ExternalChange,
        ConfigFailure::Write => ImageMcpConfigError::WriteFailed,
        ConfigFailure::Readback => ImageMcpConfigError::ReadbackFailed,
        ConfigFailure::Rollback => ImageMcpConfigError::RollbackFailed,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EntryState {
    Absent,
    Ours { command: String },
    Foreign,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemovePlan {
    NoOp,
    PreservedForeign,
    DeleteFile,
    Write(Vec<u8>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisconnectOutcome {
    Restored,
    AlreadyClean,
    PreservedUserEdit,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientMcpStatus {
    pub client: ImageMcpClient,
    pub supported: bool,
    pub detected: bool,
    pub connected: bool,
    pub needs_repair: bool,
    pub requires_restart: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectedFileRecord {
    pub path: PathBuf,
    pub existed_before: bool,
}

#[derive(Debug)]
pub struct PreparedClientInjection {
    client: ImageMcpClient,
    transaction: FileTransaction,
    records: Vec<InjectedFileRecord>,
}

impl PreparedClientInjection {
    pub fn client(&self) -> ImageMcpClient {
        self.client
    }

    pub fn records(&self) -> &[InjectedFileRecord] {
        &self.records
    }

    pub fn changes(&self) -> &[FileChange] {
        self.transaction.changes()
    }

    pub fn commit(&mut self) -> Result<(), ImageMcpConfigError> {
        self.transaction.commit().map_err(map_config_failure)
    }

    pub fn rollback(&mut self) -> Result<(), ImageMcpConfigError> {
        self.transaction.rollback().map_err(map_config_failure)
    }
}

/// 解析某个工具对应的配置文件路径列表（纯路径解析，不写入任何文件）。
pub fn config_paths_for(
    client: ImageMcpClient,
    home: &Path,
) -> Result<Vec<PathBuf>, ImageMcpConfigError> {
    if !client.is_supported_on_platform() {
        return Err(ImageMcpConfigError::UnsupportedPlatform);
    }
    match client {
        ImageMcpClient::ClaudeCode => Ok(vec![home.join(".claude.json")]),
        ImageMcpClient::Codex => {
            let dir = codex_desktop::config_dir(home)
                .map_err(|_| ImageMcpConfigError::UnsafeTargetPath)?;
            Ok(vec![dir.join("config.toml")])
        }
        ImageMcpClient::Cursor => Ok(vec![home.join(".cursor").join("mcp.json")]),
        ImageMcpClient::ClaudeDesktop => claude_desktop_config_paths(home),
        ImageMcpClient::OpenCode => Ok(vec![opencode_config_path(home)?]),
    }
}

fn opencode_config_path(home: &Path) -> Result<PathBuf, ImageMcpConfigError> {
    if let Some(raw) = shell_environment::var_os(opencode::CONFIG_VARIABLE) {
        if !raw.is_empty() {
            let path = PathBuf::from(raw);
            if !path.is_absolute()
                || path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
            {
                return Err(ImageMcpConfigError::UnsafeTargetPath);
            }
            return Ok(path);
        }
    }
    Ok(opencode::config_path(home))
}

fn claude_desktop_config_paths(home: &Path) -> Result<Vec<PathBuf>, ImageMcpConfigError> {
    #[cfg(target_os = "macos")]
    {
        let support = home.join("Library").join("Application Support");
        let primary = support.join("Claude").join("claude_desktop_config.json");
        let threep = support.join("Claude-3p").join("claude_desktop_config.json");
        let mut paths = vec![primary];
        if threep.is_file() {
            paths.push(threep);
        }
        Ok(paths)
    }
    #[cfg(target_os = "windows")]
    {
        let roaming = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        let primary = roaming.join("Claude").join("claude_desktop_config.json");
        let mut paths = vec![primary.clone()];
        let local_normal = local.join("Claude").join("claude_desktop_config.json");
        if local_normal != primary && local_normal.is_file() {
            paths.push(local_normal);
        }
        let local_threep = local.join("Claude-3p").join("claude_desktop_config.json");
        if local_threep.is_file() {
            paths.push(local_threep);
        }
        Ok(paths)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = home;
        Err(ImageMcpConfigError::UnsupportedPlatform)
    }
}

/// 轻量只读检测目标客户端是否已安装在本机。
pub fn detect_client(client: ImageMcpClient, home: &Path) -> bool {
    if !client.is_supported_on_platform() {
        return false;
    }
    match client {
        ImageMcpClient::ClaudeCode => {
            home.join(".claude.json").is_file()
                || home.join(".claude").is_dir()
                || !tool_discovery::discover_executable_paths("claude").is_empty()
        }
        ImageMcpClient::Codex => {
            let dir_present = codex_desktop::config_dir(home)
                .map(|dir| dir.is_dir())
                .unwrap_or(false);
            let app_present = {
                #[cfg(target_os = "macos")]
                {
                    Path::new("/Applications/Codex.app").exists()
                        || home.join("Applications/Codex.app").exists()
                }
                #[cfg(not(target_os = "macos"))]
                {
                    false
                }
            };
            dir_present
                || app_present
                || !tool_discovery::discover_executable_paths("codex").is_empty()
        }
        ImageMcpClient::Cursor => {
            if home.join(".cursor").is_dir() {
                return true;
            }
            #[cfg(target_os = "macos")]
            if Path::new("/Applications/Cursor.app").exists()
                || home.join("Applications/Cursor.app").exists()
            {
                return true;
            }
            #[cfg(target_os = "windows")]
            {
                let local = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Local"));
                let roaming = std::env::var_os("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Roaming"));
                if local
                    .join("Programs")
                    .join("cursor")
                    .join("Cursor.exe")
                    .is_file()
                    || roaming.join("Cursor").is_dir()
                {
                    return true;
                }
            }
            #[cfg(target_os = "linux")]
            if home.join(".config").join("Cursor").is_dir() {
                return true;
            }
            !tool_discovery::discover_executable_paths("cursor").is_empty()
        }
        ImageMcpClient::ClaudeDesktop => {
            #[cfg(target_os = "macos")]
            {
                home.join("Library/Application Support/Claude").is_dir()
                    || Path::new("/Applications/Claude.app").exists()
                    || home.join("Applications/Claude.app").exists()
            }
            #[cfg(target_os = "windows")]
            {
                let roaming = std::env::var_os("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Roaming"));
                let local = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Local"));
                roaming.join("Claude").is_dir()
                    || local.join("Claude").is_dir()
                    || local.join("AnthropicClaude").is_dir()
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                false
            }
        }
        ImageMcpClient::OpenCode => {
            opencode::config_dir(home).is_dir()
                || !tool_discovery::discover_executable_paths("opencode").is_empty()
        }
    }
}

/// 扫描 5 大工具的安装与当前 MCP 注入状态（纯只读）。
pub fn scan_all_statuses(home: &Path, current_exe: &Path) -> Vec<ClientMcpStatus> {
    let exe_str = current_exe.to_str();
    ImageMcpClient::ALL
        .iter()
        .map(|&client| {
            let supported = client.is_supported_on_platform();
            let detected = detect_client(client, home);
            let (connected, needs_repair) = if !supported {
                (false, false)
            } else {
                inspect_client_connection(client, home, exe_str)
            };
            ClientMcpStatus {
                client,
                supported,
                detected,
                connected,
                needs_repair,
                requires_restart: client.requires_restart(),
            }
        })
        .collect()
}

fn inspect_client_connection(
    client: ImageMcpClient,
    home: &Path,
    current_exe: Option<&str>,
) -> (bool, bool) {
    let Ok(paths) = config_paths_for(client, home) else {
        return (false, false);
    };
    let mut any_ours = false;
    let mut missing_on_secondary = false;
    let mut stale_exe = false;
    for path in &paths {
        let Ok(Some(bytes)) = common::snapshot(path) else {
            if any_ours {
                missing_on_secondary = true;
            }
            continue;
        };
        match inspect_entry_bytes(client, &bytes) {
            Ok(EntryState::Ours { command }) => {
                any_ours = true;
                if let Some(expected) = current_exe {
                    if !same_executable_str(&command, expected) {
                        stale_exe = true;
                    }
                }
            }
            Ok(EntryState::Absent) => {
                if any_ours {
                    missing_on_secondary = true;
                }
            }
            Ok(EntryState::Foreign) | Err(_) => {}
        }
    }
    (any_ours, any_ours && (stale_exe || missing_on_secondary))
}

fn same_executable_str(a: &str, b: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(target_os = "windows"))]
    {
        a == b
    }
}

fn exe_to_string(exe: &Path) -> Result<String, ImageMcpConfigError> {
    if !exe.is_absolute() {
        return Err(ImageMcpConfigError::InvalidExecutablePath);
    }
    let text = exe
        .to_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(ImageMcpConfigError::InvalidExecutablePath)?;
    Ok(text.to_owned())
}

/// 为指定客户端准备一次原子 MCP 注入事务（不落盘，调用 `.commit()` 后才写入）。
pub fn prepare_injection(
    client: ImageMcpClient,
    home: &Path,
    exe: &Path,
) -> Result<PreparedClientInjection, ImageMcpConfigError> {
    let paths = config_paths_for(client, home)?;
    prepare_injection_at_paths(client, &paths, exe)
}

pub fn prepare_injection_at_paths(
    client: ImageMcpClient,
    paths: &[PathBuf],
    exe: &Path,
) -> Result<PreparedClientInjection, ImageMcpConfigError> {
    let exe_str = exe_to_string(exe)?;
    let mut transaction = FileTransaction::default();
    let mut records = Vec::with_capacity(paths.len());
    for path in paths {
        let before = common::snapshot(path).map_err(|_| ImageMcpConfigError::ReadFailed)?;
        let existed_before = before.is_some();
        let after = inject_bytes(client, before.as_deref(), &exe_str)?;
        transaction
            .push_with_snapshot(path.clone(), before, after)
            .map_err(map_config_failure)?;
        records.push(InjectedFileRecord {
            path: path.clone(),
            existed_before,
        });
    }
    Ok(PreparedClientInjection {
        client,
        transaction,
        records,
    })
}

/// 断开并还原某个客户端里的 `yeschoy-image` 条目（三方合并：只撤我们写的，保留用户的其余设置）。
pub fn disconnect_client(
    client: ImageMcpClient,
    home: &Path,
    known_records: &[InjectedFileRecord],
) -> Result<DisconnectOutcome, ImageMcpConfigError> {
    let mut paths = config_paths_for(client, home).unwrap_or_default();
    for rec in known_records {
        if !paths.contains(&rec.path) {
            paths.push(rec.path.clone());
        }
    }
    disconnect_at_paths(client, &paths, known_records)
}

pub fn disconnect_at_paths(
    client: ImageMcpClient,
    paths: &[PathBuf],
    known_records: &[InjectedFileRecord],
) -> Result<DisconnectOutcome, ImageMcpConfigError> {
    let existed_map: HashMap<&Path, bool> = known_records
        .iter()
        .map(|rec| (rec.path.as_path(), rec.existed_before))
        .collect();

    let mut transaction = FileTransaction::default();
    let mut to_delete: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut any_restored = false;
    let mut preserved_foreign = false;

    for path in paths {
        let before = common::snapshot(path).map_err(|_| ImageMcpConfigError::ReadFailed)?;
        let Some(current_bytes) = before else {
            continue;
        };
        let existed_before = existed_map.get(path.as_path()).copied().unwrap_or(true);
        match remove_ours_bytes(client, &current_bytes, existed_before)? {
            RemovePlan::NoOp => {}
            RemovePlan::PreservedForeign => {
                preserved_foreign = true;
            }
            RemovePlan::DeleteFile => {
                to_delete.push((path.clone(), current_bytes));
            }
            RemovePlan::Write(after) => {
                transaction
                    .push_with_snapshot(path.clone(), Some(current_bytes), after)
                    .map_err(map_config_failure)?;
                any_restored = true;
            }
        }
    }

    if !transaction.changes().is_empty() {
        transaction.commit().map_err(map_config_failure)?;
    }

    for (path, expected_before) in to_delete {
        let live = common::snapshot(&path).map_err(|_| ImageMcpConfigError::ReadFailed)?;
        if live.as_deref() != Some(expected_before.as_slice()) {
            let _ = transaction.rollback();
            return Err(ImageMcpConfigError::ExternalChange);
        }
        if common::restore(&path, None).is_err() {
            let _ = transaction.rollback();
            return Err(ImageMcpConfigError::WriteFailed);
        }
        any_restored = true;
    }

    if any_restored {
        Ok(DisconnectOutcome::Restored)
    } else if preserved_foreign {
        Ok(DisconnectOutcome::PreservedUserEdit)
    } else {
        Ok(DisconnectOutcome::AlreadyClean)
    }
}

/// 启动时跟随当前客户端可执行文件位置：把已连接的 5 大工具里指向旧路径的 `yeschoy-image` 改到当前位置。
/// 仅修改仍属于 YesChoy（`image-mcp`）的条目，返回本次更新的配置文件数。
pub fn follow_executable(home: &Path, exe: &Path) -> usize {
    follow_executable_with_paths(exe, |client| {
        config_paths_for(client, home).unwrap_or_default()
    })
}

fn follow_executable_with_paths<F>(exe: &Path, mut paths_for: F) -> usize
where
    F: FnMut(ImageMcpClient) -> Vec<PathBuf>,
{
    let Ok(exe_str) = exe_to_string(exe) else {
        return 0;
    };
    let mut updated = 0usize;
    for client in ImageMcpClient::ALL {
        for path in paths_for(client) {
            let Ok(Some(live)) = common::snapshot(&path) else {
                continue;
            };
            let Ok(EntryState::Ours { command }) = inspect_entry_bytes(client, &live) else {
                continue;
            };
            if same_executable_str(&command, &exe_str) {
                continue;
            }
            let Ok(after) = inject_bytes(client, Some(&live), &exe_str) else {
                continue;
            };
            let Ok(mut tx) = FileTransaction::stage_with_snapshot(path, Some(live), after) else {
                continue;
            };
            if tx.commit().is_ok() {
                updated += 1;
            }
        }
    }
    updated
}

/// 纯函数：将 `yeschoy-image` 条目注入到给定配置文件字节中。
pub fn inject_bytes(
    client: ImageMcpClient,
    existing: Option<&[u8]>,
    exe: &str,
) -> Result<Vec<u8>, ImageMcpConfigError> {
    if exe.trim().is_empty() {
        return Err(ImageMcpConfigError::InvalidExecutablePath);
    }
    match client {
        ImageMcpClient::ClaudeCode => inject_json_mcp_servers(
            existing,
            json!({
                "type": "stdio",
                "command": exe,
                "args": [SUBCOMMAND],
            }),
        ),
        ImageMcpClient::Cursor | ImageMcpClient::ClaudeDesktop => inject_json_mcp_servers(
            existing,
            json!({
                "command": exe,
                "args": [SUBCOMMAND],
            }),
        ),
        ImageMcpClient::OpenCode => inject_opencode_mcp(existing, exe),
        ImageMcpClient::Codex => inject_codex_toml(existing, exe),
    }
}

/// 纯函数：识别配置文件中 `yeschoy-image` 条目的归属状态。
pub fn inspect_entry_bytes(
    client: ImageMcpClient,
    bytes: &[u8],
) -> Result<EntryState, ImageMcpConfigError> {
    match client {
        ImageMcpClient::ClaudeCode | ImageMcpClient::Cursor | ImageMcpClient::ClaudeDesktop => {
            let root = parse_json_object(Some(bytes))?;
            let Some(servers) = root.get("mcpServers").and_then(Value::as_object) else {
                return Ok(EntryState::Absent);
            };
            let Some(entry) = servers.get(SERVER_KEY) else {
                return Ok(EntryState::Absent);
            };
            Ok(classify_std_json_entry(entry))
        }
        ImageMcpClient::OpenCode => {
            let root = parse_json_object(Some(bytes))?;
            let Some(mcp) = root.get("mcp").and_then(Value::as_object) else {
                return Ok(EntryState::Absent);
            };
            let Some(entry) = mcp.get(SERVER_KEY) else {
                return Ok(EntryState::Absent);
            };
            Ok(classify_opencode_entry(entry))
        }
        ImageMcpClient::Codex => {
            let doc = parse_toml_doc(Some(bytes))?;
            let Some(servers) = doc.get("mcp_servers").and_then(Item::as_table_like) else {
                return Ok(EntryState::Absent);
            };
            let Some(entry) = servers.get(SERVER_KEY) else {
                return Ok(EntryState::Absent);
            };
            Ok(classify_codex_entry(entry))
        }
    }
}

/// 纯函数：生成三方合并还原计划（只移除仍属于我们的 `yeschoy-image`）。
pub fn remove_ours_bytes(
    client: ImageMcpClient,
    current: &[u8],
    existed_before: bool,
) -> Result<RemovePlan, ImageMcpConfigError> {
    match inspect_entry_bytes(client, current)? {
        EntryState::Absent => return Ok(RemovePlan::NoOp),
        EntryState::Foreign => return Ok(RemovePlan::PreservedForeign),
        EntryState::Ours { .. } => {}
    }

    match client {
        ImageMcpClient::ClaudeCode | ImageMcpClient::Cursor | ImageMcpClient::ClaudeDesktop => {
            remove_json_key(current, "mcpServers", existed_before)
        }
        ImageMcpClient::OpenCode => remove_json_key(current, "mcp", existed_before),
        ImageMcpClient::Codex => remove_codex_key(current, existed_before),
    }
}

fn parse_json_object(existing: Option<&[u8]>) -> Result<Map<String, Value>, ImageMcpConfigError> {
    let Some(bytes) = existing else {
        return Ok(Map::new());
    };
    let text = std::str::from_utf8(bytes).map_err(|_| ImageMcpConfigError::ParseFailed)?;
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let value: Value = json5::from_str(text).map_err(|_| ImageMcpConfigError::ParseFailed)?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(ImageMcpConfigError::ParseFailed),
    }
}

fn pretty_json(map: &Map<String, Value>) -> Result<Vec<u8>, ImageMcpConfigError> {
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(map.clone()))
        .map_err(|_| ImageMcpConfigError::WriteFailed)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn inject_json_mcp_servers(
    existing: Option<&[u8]>,
    entry: Value,
) -> Result<Vec<u8>, ImageMcpConfigError> {
    let mut root = parse_json_object(existing)?;
    let servers = match root.get_mut("mcpServers") {
        Some(Value::Object(map)) => map,
        Some(_) => return Err(ImageMcpConfigError::ParseFailed),
        None => {
            root.insert("mcpServers".to_owned(), Value::Object(Map::new()));
            root.get_mut("mcpServers")
                .and_then(Value::as_object_mut)
                .ok_or(ImageMcpConfigError::WriteFailed)?
        }
    };
    servers.insert(SERVER_KEY.to_owned(), entry);
    pretty_json(&root)
}

fn inject_opencode_mcp(existing: Option<&[u8]>, exe: &str) -> Result<Vec<u8>, ImageMcpConfigError> {
    let mut root = parse_json_object(existing)?;
    let mcp = match root.get_mut("mcp") {
        Some(Value::Object(map)) => map,
        Some(_) => return Err(ImageMcpConfigError::ParseFailed),
        None => {
            root.insert("mcp".to_owned(), Value::Object(Map::new()));
            root.get_mut("mcp")
                .and_then(Value::as_object_mut)
                .ok_or(ImageMcpConfigError::WriteFailed)?
        }
    };
    mcp.insert(
        SERVER_KEY.to_owned(),
        json!({
            "type": "local",
            "command": [exe, SUBCOMMAND],
            "enabled": true,
            "timeout": OPENCODE_TIMEOUT_MS,
        }),
    );
    pretty_json(&root)
}

fn remove_json_key(
    current: &[u8],
    container_key: &str,
    existed_before: bool,
) -> Result<RemovePlan, ImageMcpConfigError> {
    let mut root = parse_json_object(Some(current))?;
    let mut empty_container = false;
    if let Some(Value::Object(container)) = root.get_mut(container_key) {
        container.remove(SERVER_KEY);
        empty_container = container.is_empty();
    }
    if empty_container {
        root.remove(container_key);
    }
    if root.is_empty() && !existed_before {
        return Ok(RemovePlan::DeleteFile);
    }
    Ok(RemovePlan::Write(pretty_json(&root)?))
}

fn classify_std_json_entry(entry: &Value) -> EntryState {
    let Some(obj) = entry.as_object() else {
        return EntryState::Foreign;
    };
    let Some(command) = obj
        .get("command")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return EntryState::Foreign;
    };
    let args_match = obj
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.len() == 1 && arr[0].as_str() == Some(SUBCOMMAND));
    if args_match {
        EntryState::Ours {
            command: command.to_owned(),
        }
    } else {
        EntryState::Foreign
    }
}

fn classify_opencode_entry(entry: &Value) -> EntryState {
    let Some(obj) = entry.as_object() else {
        return EntryState::Foreign;
    };
    if obj.get("type").and_then(Value::as_str) != Some("local") {
        return EntryState::Foreign;
    }
    let Some(cmd_arr) = obj.get("command").and_then(Value::as_array) else {
        return EntryState::Foreign;
    };
    if cmd_arr.len() == 2 && cmd_arr[1].as_str() == Some(SUBCOMMAND) {
        if let Some(cmd) = cmd_arr[0].as_str().filter(|s| !s.trim().is_empty()) {
            return EntryState::Ours {
                command: cmd.to_owned(),
            };
        }
    }
    EntryState::Foreign
}

fn parse_toml_doc(existing: Option<&[u8]>) -> Result<DocumentMut, ImageMcpConfigError> {
    let Some(bytes) = existing else {
        return Ok(DocumentMut::new());
    };
    let text = std::str::from_utf8(bytes).map_err(|_| ImageMcpConfigError::ParseFailed)?;
    if text.trim().is_empty() {
        return Ok(DocumentMut::new());
    }
    text.parse::<DocumentMut>()
        .map_err(|_| ImageMcpConfigError::ParseFailed)
}

fn inject_codex_toml(existing: Option<&[u8]>, exe: &str) -> Result<Vec<u8>, ImageMcpConfigError> {
    let mut doc = parse_toml_doc(existing)?;

    if doc.get("mcp_servers").is_none() {
        let mut parent = Table::new();
        parent.set_implicit(true);
        doc.insert("mcp_servers", Item::Table(parent));
    }

    let servers = doc
        .get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
        .ok_or(ImageMcpConfigError::ParseFailed)?;

    let mut args = Array::new();
    args.push(SUBCOMMAND);

    let mut server = Table::new();
    server.insert("command", toml_edit::value(exe));
    server.insert("args", Item::Value(TomlValue::Array(args)));
    server.insert("tool_timeout_sec", toml_edit::value(CODEX_TOOL_TIMEOUT_SEC));
    servers.insert(SERVER_KEY, Item::Table(server));

    let mut out = doc.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out.into_bytes())
}

fn classify_codex_entry(item: &Item) -> EntryState {
    let Some(table) = item.as_table_like() else {
        return EntryState::Foreign;
    };
    let Some(command) = table
        .get("command")
        .and_then(Item::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return EntryState::Foreign;
    };
    let args_match = table
        .get("args")
        .and_then(Item::as_value)
        .and_then(TomlValue::as_array)
        .is_some_and(|arr| {
            arr.len() == 1 && arr.get(0).and_then(TomlValue::as_str) == Some(SUBCOMMAND)
        });
    if args_match {
        EntryState::Ours {
            command: command.to_owned(),
        }
    } else {
        EntryState::Foreign
    }
}

fn remove_codex_key(
    current: &[u8],
    existed_before: bool,
) -> Result<RemovePlan, ImageMcpConfigError> {
    let mut doc = parse_toml_doc(Some(current))?;
    let mut empty_parent = false;
    if let Some(servers) = doc.get_mut("mcp_servers").and_then(Item::as_table_like_mut) {
        servers.remove(SERVER_KEY);
        empty_parent = servers.is_empty();
    }
    if empty_parent {
        doc.remove("mcp_servers");
    }
    let rendered = doc.to_string();
    if rendered.trim().is_empty() && !existed_before {
        return Ok(RemovePlan::DeleteFile);
    }
    let mut bytes = rendered.into_bytes();
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    Ok(RemovePlan::Write(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_exe(name: &str) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(format!(r"C:\Program Files\YesChoy\{name}.exe"))
        }
        #[cfg(not(windows))]
        {
            PathBuf::from(format!("/Applications/{name}.app/Contents/MacOS/yeschoy"))
        }
    }

    #[test]
    fn claude_code_injects_preserves_siblings_and_restores_cleanly() {
        let dir = common::temporary_working_directory("image-mcp-cc").unwrap();
        let path = dir.join(".claude.json");
        let original = br#"{
  "numStartups": 12,
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"]
    }
  }
}
"#;
        common::atomic_write(&path, original).unwrap();

        let exe = fake_exe("YesChoy");
        let mut prepared = prepare_injection_at_paths(
            ImageMcpClient::ClaudeCode,
            std::slice::from_ref(&path),
            &exe,
        )
        .unwrap();
        let records = prepared.records().to_vec();
        assert!(records[0].existed_before);
        prepared.commit().unwrap();

        let after = common::snapshot(&path).unwrap().unwrap();
        let parsed: Value = serde_json::from_slice(&after).unwrap();
        assert_eq!(parsed["numStartups"], 12);
        assert_eq!(parsed["mcpServers"]["github"]["command"], "npx");
        assert_eq!(parsed["mcpServers"][SERVER_KEY]["type"], "stdio");
        assert_eq!(
            parsed["mcpServers"][SERVER_KEY]["command"],
            exe.to_str().unwrap()
        );
        assert_eq!(
            parsed["mcpServers"][SERVER_KEY]["args"],
            json!([SUBCOMMAND])
        );

        // Simulate user adding another MCP server after our injection.
        let mut user_edited = parsed.clone();
        user_edited["mcpServers"]["sqlite"] =
            json!({"command": "uvx", "args": ["mcp-server-sqlite"]});
        common::atomic_write(&path, &serde_json::to_vec_pretty(&user_edited).unwrap()).unwrap();

        // Disconnect removes ONLY yeschoy-image and keeps both github and sqlite.
        let outcome = disconnect_at_paths(
            ImageMcpClient::ClaudeCode,
            std::slice::from_ref(&path),
            &records,
        )
        .unwrap();
        assert_eq!(outcome, DisconnectOutcome::Restored);

        let restored: Value =
            serde_json::from_slice(&common::snapshot(&path).unwrap().unwrap()).unwrap();
        assert!(restored["mcpServers"].get(SERVER_KEY).is_none());
        assert_eq!(restored["mcpServers"]["github"]["command"], "npx");
        assert_eq!(restored["mcpServers"]["sqlite"]["command"], "uvx");
        assert_eq!(restored["numStartups"], 12);
    }

    #[test]
    fn codex_toml_preserves_comments_providers_and_sets_timeout() {
        let dir = common::temporary_working_directory("image-mcp-codex").unwrap();
        let path = dir.join("config.toml");
        let original = b"# user comment\nmodel_provider = \"yeschoy\"\n\n[model_providers.yeschoy]\nbase_url = \"http://127.0.0.1:15731/codex/v1\"\n\n[mcp_servers.docs]\ncommand = \"npx\"\nargs = [\"docs-mcp\"]\n";
        common::atomic_write(&path, original).unwrap();

        let exe = fake_exe("YesChoy");
        let mut prepared =
            prepare_injection_at_paths(ImageMcpClient::Codex, std::slice::from_ref(&path), &exe)
                .unwrap();
        let records = prepared.records().to_vec();
        prepared.commit().unwrap();

        let written = String::from_utf8(common::snapshot(&path).unwrap().unwrap()).unwrap();
        assert!(written.contains("# user comment"));
        assert!(written.contains("[model_providers.yeschoy]"));
        assert!(written.contains("[mcp_servers.docs]"));
        assert!(written.contains("tool_timeout_sec = 180"));
        assert!(written.contains(exe.to_str().unwrap()));

        let state = inspect_entry_bytes(ImageMcpClient::Codex, written.as_bytes()).unwrap();
        assert_eq!(
            state,
            EntryState::Ours {
                command: exe.to_str().unwrap().to_owned()
            }
        );

        let outcome =
            disconnect_at_paths(ImageMcpClient::Codex, std::slice::from_ref(&path), &records)
                .unwrap();
        assert_eq!(outcome, DisconnectOutcome::Restored);

        let restored = String::from_utf8(common::snapshot(&path).unwrap().unwrap()).unwrap();
        assert!(restored.contains("# user comment"));
        assert!(restored.contains("[model_providers.yeschoy]"));
        assert!(restored.contains("[mcp_servers.docs]"));
        assert!(!restored.contains(SERVER_KEY));
    }

    #[test]
    fn opencode_uses_local_mcp_schema_and_supports_jsonc_input() {
        let dir = common::temporary_working_directory("image-mcp-opencode").unwrap();
        let path = dir.join("opencode.jsonc");
        let original = b"{\n  // user theme\n  \"theme\": \"dark\",\n}\n";
        common::atomic_write(&path, original).unwrap();

        let exe = fake_exe("YesChoy");
        let mut prepared =
            prepare_injection_at_paths(ImageMcpClient::OpenCode, std::slice::from_ref(&path), &exe)
                .unwrap();
        let records = prepared.records().to_vec();
        prepared.commit().unwrap();

        let after: Value =
            serde_json::from_slice(&common::snapshot(&path).unwrap().unwrap()).unwrap();
        assert_eq!(after["theme"], "dark");
        assert_eq!(after["mcp"][SERVER_KEY]["type"], "local");
        assert_eq!(
            after["mcp"][SERVER_KEY]["command"],
            json!([exe.to_str().unwrap(), SUBCOMMAND])
        );
        assert_eq!(after["mcp"][SERVER_KEY]["enabled"], true);
        assert_eq!(after["mcp"][SERVER_KEY]["timeout"], OPENCODE_TIMEOUT_MS);

        let outcome = disconnect_at_paths(
            ImageMcpClient::OpenCode,
            std::slice::from_ref(&path),
            &records,
        )
        .unwrap();
        assert_eq!(outcome, DisconnectOutcome::Restored);

        let restored: Value =
            serde_json::from_slice(&common::snapshot(&path).unwrap().unwrap()).unwrap();
        assert_eq!(restored["theme"], "dark");
        assert!(restored.get("mcp").is_none());
    }

    #[test]
    fn cursor_and_claude_desktop_delete_newly_created_files_on_disconnect() {
        let dir = common::temporary_working_directory("image-mcp-newfile").unwrap();
        let cursor_path = dir.join(".cursor").join("mcp.json");
        let exe = fake_exe("YesChoy");

        let mut prepared = prepare_injection_at_paths(
            ImageMcpClient::Cursor,
            std::slice::from_ref(&cursor_path),
            &exe,
        )
        .unwrap();
        let records = prepared.records().to_vec();
        assert!(!records[0].existed_before);
        prepared.commit().unwrap();
        assert!(cursor_path.is_file());

        let outcome = disconnect_at_paths(
            ImageMcpClient::Cursor,
            std::slice::from_ref(&cursor_path),
            &records,
        )
        .unwrap();
        assert_eq!(outcome, DisconnectOutcome::Restored);
        assert!(!cursor_path.exists());
    }

    #[test]
    fn disconnect_preserves_user_customized_yeschoy_image_entry() {
        let dir = common::temporary_working_directory("image-mcp-foreign").unwrap();
        let path = dir.join("mcp.json");
        let custom = br#"{
  "mcpServers": {
    "yeschoy-image": {
      "command": "/usr/local/bin/my-custom-server",
      "args": ["--custom"]
    }
  }
}
"#;
        common::atomic_write(&path, custom).unwrap();

        let outcome = disconnect_at_paths(
            ImageMcpClient::Cursor,
            std::slice::from_ref(&path),
            &[InjectedFileRecord {
                path: path.clone(),
                existed_before: true,
            }],
        )
        .unwrap();
        assert_eq!(outcome, DisconnectOutcome::PreservedUserEdit);
        assert_eq!(common::snapshot(&path).unwrap().unwrap(), custom);
    }

    #[test]
    fn follow_executable_updates_moved_binary_path_only() {
        let home = common::temporary_working_directory("image-mcp-follow").unwrap();
        let old_exe = fake_exe("YesChoyOld");
        let new_exe = fake_exe("YesChoyNew");

        let cc_path = home.join(".claude.json");
        let cursor_path = home.join(".cursor").join("mcp.json");

        let mut p1 = prepare_injection_at_paths(
            ImageMcpClient::ClaudeCode,
            std::slice::from_ref(&cc_path),
            &old_exe,
        )
        .unwrap();
        p1.commit().unwrap();
        let mut p2 = prepare_injection_at_paths(
            ImageMcpClient::Cursor,
            std::slice::from_ref(&cursor_path),
            &old_exe,
        )
        .unwrap();
        p2.commit().unwrap();

        let count = follow_executable_with_paths(&new_exe, |client| match client {
            ImageMcpClient::ClaudeCode => vec![cc_path.clone()],
            ImageMcpClient::Cursor => vec![cursor_path.clone()],
            _ => Vec::new(),
        });
        assert_eq!(count, 2);

        let cc_state = inspect_entry_bytes(
            ImageMcpClient::ClaudeCode,
            &common::snapshot(&cc_path).unwrap().unwrap(),
        )
        .unwrap();
        assert_eq!(
            cc_state,
            EntryState::Ours {
                command: new_exe.to_str().unwrap().to_owned()
            }
        );

        let cursor_state = inspect_entry_bytes(
            ImageMcpClient::Cursor,
            &common::snapshot(&cursor_path).unwrap().unwrap(),
        )
        .unwrap();
        assert_eq!(
            cursor_state,
            EntryState::Ours {
                command: new_exe.to_str().unwrap().to_owned()
            }
        );
    }

    #[test]
    fn image_mcp_client_serde_matches_as_str_for_all_variants() {
        for client in ImageMcpClient::ALL {
            let expected = format!("\"{}\"", client.as_str());
            let encoded = serde_json::to_string(&client).expect("serialize client");
            assert_eq!(encoded, expected, "client={client:?}");
            let decoded: ImageMcpClient =
                serde_json::from_str(&encoded).expect("deserialize client");
            assert_eq!(decoded, client, "client={client:?}");
        }
    }
}
