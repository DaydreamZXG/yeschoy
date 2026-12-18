use std::io::{self, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tool_registry::ToolId;

const SERVICE: &str = "com.yeschoy.desktop.tool-credential.v2";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolCredential {
    pub api_key: String,
    pub origin: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_gateway_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbuddy_transport: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ToolModelRoute>,
    /// The key is one the user pasted, not one this app minted on the
    /// station. Disconnecting must leave it alone: it is theirs, other things
    /// may be using it, and there is no account session to revoke it with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pasted_key: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolModelRoute {
    pub model_id: String,
    pub billing_group: String,
    pub api_key: String,
    pub origin: String,
    pub claude_transport: Option<String>,
    pub codex_transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbuddy_transport: Option<String>,
}

/// Claude 客户端（Claude Code / Claude Desktop）及 Cursor++ 走哪条上游协议：
/// 原生 Anthropic Messages、OpenAI Chat Completions 桥、还是 OpenAI Responses 桥。
/// 接入、校验与桥接共用同一个枚举，避免字面量拼写漂移。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaudeTransport {
    DirectAnthropic,
    ChatBridge,
    ResponsesBridge,
}

impl ClaudeTransport {
    pub const ALL: [Self; 3] = [
        Self::DirectAnthropic,
        Self::ChatBridge,
        Self::ResponsesBridge,
    ];

    pub fn credential_value(self) -> &'static str {
        match self {
            Self::DirectAnthropic => "direct_anthropic",
            Self::ChatBridge => "chat_bridge",
            Self::ResponsesBridge => "responses_bridge",
        }
    }

    pub fn from_credential_value(value: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|transport| value == Some(transport.credential_value()))
            .unwrap_or(Self::DirectAnthropic)
    }

    pub fn requires_local_bridge(self) -> bool {
        matches!(self, Self::ChatBridge | Self::ResponsesBridge)
    }
}

/// WorkBuddy 每个模型在 `models.json` 中使用的上游线协议：
/// 默认走 OpenAI Chat Completions；Responses 原生/独占渠道（如 Codex、o3-pro）
/// 直接写 WorkBuddy 原生支持的 `"api": "openai-responses"` 与 `/v1/responses`。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkBuddyTransport {
    ChatCompletions,
    Responses,
}

impl WorkBuddyTransport {
    pub const ALL: [Self; 2] = [Self::ChatCompletions, Self::Responses];

    pub fn credential_value(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
        }
    }

    pub fn from_credential_value(value: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|transport| value == Some(transport.credential_value()))
            .unwrap_or(Self::ChatCompletions)
    }
}

/// Codex 这份接入怎么走：直连站点的 Responses 接口，还是过本地桥转成 Chat，
/// 或者转成 Anthropic Messages。
/// 接入流程把它写进凭据的 `codex_transport`，Codex 的桥读它决定转不转。写的、
/// 读的、校验凭据的都用这个枚举，不各写一份字符串：对不上的症状是「探测明明判了
/// 走桥，桥却一直直连」，而且是静默的。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodexTransport {
    DirectResponses,
    ChatBridge,
    /// 站点收 Anthropic 格式的 Claude 系型号：本机把 Responses 转成 Messages 再发，
    /// 不让站点替 Codex 转。
    MessagesBridge,
}

impl CodexTransport {
    const ALL: [Self; 3] = [
        Self::DirectResponses,
        Self::ChatBridge,
        Self::MessagesBridge,
    ];

    pub fn credential_value(self) -> &'static str {
        match self {
            Self::DirectResponses => "direct_responses",
            Self::ChatBridge => "chat_bridge",
            Self::MessagesBridge => "messages_bridge",
        }
    }

    /// 凭据里记的那个值是哪一种。没记的、认不出的都按直连：那是没有这个字段
    /// 之前的行为，也是唯一不会把请求改坏的一种。
    pub fn from_credential_value(value: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|transport| value == Some(transport.credential_value()))
            .unwrap_or(Self::DirectResponses)
    }
}

impl std::fmt::Debug for ToolCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolCredential")
            .field("model_count", &self.model_ids().len())
            .field("credentials", &"[redacted]")
            .finish()
    }
}

impl ToolCredential {
    pub fn has_model_set(&self) -> bool {
        !self.models.is_empty()
    }
    pub fn model_ids(&self) -> Vec<String> {
        if self.models.is_empty() {
            vec![self.model_id.clone()]
        } else {
            self.models.iter().map(|r| r.model_id.clone()).collect()
        }
    }
    pub fn resolve_model(&self, requested: &str) -> Result<Self, CredentialFailure> {
        if self.models.is_empty() {
            return (requested == self.model_id)
                .then(|| self.clone())
                .ok_or(CredentialFailure::Invalid);
        }
        let r = self
            .models
            .iter()
            .find(|r| r.model_id == requested)
            .ok_or(CredentialFailure::Invalid)?;
        Ok(Self {
            api_key: r.api_key.clone(),
            origin: r.origin.clone(),
            model_id: r.model_id.clone(),
            local_gateway_token: self.local_gateway_token.clone(),
            codex_transport: r.codex_transport.clone(),
            claude_transport: r.claude_transport.clone(),
            workbuddy_transport: r.workbuddy_transport.clone(),
            models: Vec::new(),
            pasted_key: self.pasted_key,
        })
    }
    /// The default credential a tool presents to its configured endpoint.
    /// Claude Desktop uses a dedicated local capability token; other tools use
    /// their scoped relay key. Claude Code's new gateway helper is separate so
    /// old direct receipts retain this contract.
    pub fn client_token(&self, tool: &str) -> &str {
        if tool == "claude_desktop" {
            self.local_gateway_token.as_deref().unwrap_or("")
        } else {
            &self.api_key
        }
    }

    /// The scoped per-tool key issued by the relay.
    pub fn upstream_key(&self) -> &str {
        &self.api_key
    }
}

#[derive(Debug)]
pub enum CredentialFailure {
    Unavailable,
    Missing,
    Invalid,
}

fn allowed_tool(tool_id: &str) -> bool {
    ToolId::from_slug(tool_id).is_some()
}

/// 能向 `credential-helper` 要到站点密钥的应用：只有把这条命令写进自己配置的三个
/// （Claude Code 的 `apiKeyHelper`、Pi 的 `!<命令>`、Codex 的 `auth.command`），
/// 在注册表里标了 `helper_served`。其余应用的配置里只有本机令牌、明文密钥或凭据文件，
/// 从来不调这个命令；旧版本写过的 helper 命令也只出现在这三个应用里（见
/// `connection_recovery::legacy_clean`）。多开一个口子，本机任何进程就能多读一把站点密钥。
fn helper_serves(tool_id: &str) -> bool {
    ToolId::from_slug(tool_id).is_some_and(|tool| tool.spec().helper_served)
}

fn record_is_valid(tool_id: &str, record: &ToolCredential) -> bool {
    let key = record.api_key.as_str();
    let model = record.model_id.as_str();
    let local = record.local_gateway_token.as_deref().unwrap_or("");
    (16..=256).contains(&key.len())
        && !key
            .chars()
            .any(|value| value.is_control() || value.is_whitespace())
        // Any station the user connected, not a fixed list: the record only
        // has to name a canonical HTTPS origin (no path, no IP literal).
        && crate::origin_rules::connect_origin_is_acceptable(&record.origin).as_deref()
            == Some(record.origin.as_str())
        && !model.is_empty()
        && model.chars().count() <= 200
        && !model.chars().any(char::is_control)
        && (record.codex_transport.is_none()
            || (tool_id == "codex_desktop"
                && CodexTransport::ALL
                    .iter()
                    .any(|t| record.codex_transport.as_deref() == Some(t.credential_value()))))
        && (record.claude_transport.is_none()
            || (matches!(tool_id, "claude_code" | "claude_desktop")
                && ClaudeTransport::ALL
                    .iter()
                    .any(|t| record.claude_transport.as_deref() == Some(t.credential_value())))
            || (tool_id == "cursorpp"
                && matches!(
                    record.claude_transport.as_deref(),
                    Some("direct_anthropic" | "chat_bridge")
                )))
        && (record.workbuddy_transport.is_none()
            || (tool_id == "workbuddy"
                && WorkBuddyTransport::ALL
                    .iter()
                    .any(|t| record.workbuddy_transport.as_deref() == Some(t.credential_value()))))
        && (local.is_empty()
            || ((32..=256).contains(&local.len())
                && !local
                    .chars()
                    .any(|value| value.is_control() || value.is_whitespace())))
        && (tool_id != "claude_desktop" || !local.is_empty())
        && (tool_id == "cursorpp"
            || !ClaudeTransport::from_credential_value(record.claude_transport.as_deref())
                .requires_local_bridge()
            || !local.is_empty())
        && (record.models.is_empty() || model_set_is_valid(tool_id, record))
}

fn model_set_is_valid(tool: &str, record: &ToolCredential) -> bool {
    if record.models.len() > 200
        || !record
            .local_gateway_token
            .as_deref()
            .is_some_and(|t| t.starts_with("ycg-") && t.len() == 68)
    {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    for route in &record.models {
        if !seen.insert(&route.model_id)
            || route.origin != record.origin
            || route.billing_group.is_empty()
            || route.billing_group == "auto"
            || route.billing_group.chars().count() > 128
            || route.billing_group.chars().any(char::is_control)
        {
            return false;
        }
        let Ok(resolved) = record.resolve_model(&route.model_id) else {
            return false;
        };
        if !record_is_valid(tool, &resolved) {
            return false;
        }
    }
    record
        .models
        .iter()
        .find(|r| r.model_id == record.model_id)
        .is_some_and(|r| {
            r.api_key == record.api_key
                && r.origin == record.origin
                && r.claude_transport == record.claude_transport
                && r.codex_transport == record.codex_transport
                && r.workbuddy_transport == record.workbuddy_transport
        })
}

// Windows limits one credential blob to 2560 bytes. Keep chunks below that
// SDK limit; the root is a small atomic generation pointer, never plaintext on disk.
const CHUNK_BYTES: usize = 2048;
const MAX_PAYLOAD: usize = 200 * 2048;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StorageManifest {
    storage_version: u8,
    generation: String,
    chunks: usize,
    sha256: String,
}
trait SecretStore {
    fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure>;
    fn set(&self, name: &str, value: &str) -> Result<(), CredentialFailure>;
    fn delete(&self, name: &str) -> Result<(), CredentialFailure>;
}
struct OsSecrets;
impl SecretStore for OsSecrets {
    fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure> {
        // 改名前接入的应用：密钥还在旧名字下面，读到哪条搬哪条。
        crate::legacy::read_secret(SERVICE, name).map_err(|_| CredentialFailure::Unavailable)
    }
    fn set(&self, name: &str, value: &str) -> Result<(), CredentialFailure> {
        crate::legacy::write_secret(SERVICE, name, value)
            .map_err(|_| CredentialFailure::Unavailable)
    }
    fn delete(&self, name: &str) -> Result<(), CredentialFailure> {
        crate::legacy::delete_secret(SERVICE, name).map_err(|_| CredentialFailure::Unavailable)
    }
}
fn manifest(value: &str) -> Result<Option<StorageManifest>, CredentialFailure> {
    let doc: serde_json::Value =
        serde_json::from_str(value).map_err(|_| CredentialFailure::Invalid)?;
    if doc.get("storageVersion").is_none() {
        return Ok(None);
    }
    let m: StorageManifest = serde_json::from_value(doc).map_err(|_| CredentialFailure::Invalid)?;
    if m.storage_version != 3
        || m.generation.len() != 32
        || !m.generation.bytes().all(|b| b.is_ascii_hexdigit())
        || m.chunks == 0
        || m.chunks > MAX_PAYLOAD / CHUNK_BYTES + 1
        || m.sha256.len() != 64
    {
        return Err(CredentialFailure::Invalid);
    }
    Ok(Some(m))
}
fn chunk_name(tool: &str, m: &StorageManifest, i: usize) -> String {
    format!("{tool}.{}.{}", m.generation, i)
}
fn logical_payload(
    store: &impl SecretStore,
    tool: &str,
) -> Result<Option<String>, CredentialFailure> {
    if !allowed_tool(tool) {
        return Err(CredentialFailure::Invalid);
    }
    let before = store.get(tool)?;
    let result = payload_from_root(store, tool, before.as_deref());
    // Another process may have published a generation while an OS helper was
    // reading old chunks. Retry the local read only when the root changed.
    if result.is_err() {
        let after = store.get(tool)?;
        if after != before {
            return payload_from_root(store, tool, after.as_deref());
        }
    }
    result
}

fn payload_from_root(
    store: &impl SecretStore,
    tool: &str,
    root: Option<&str>,
) -> Result<Option<String>, CredentialFailure> {
    let Some(root) = root else {
        return Ok(None);
    };
    let Some(m) = manifest(root)? else {
        return Ok(Some(root.to_owned()));
    };
    let mut value = String::new();
    for i in 0..m.chunks {
        let part = store
            .get(&chunk_name(tool, &m, i))?
            .ok_or(CredentialFailure::Invalid)?;
        if part.len() > CHUNK_BYTES || value.len() + part.len() > MAX_PAYLOAD {
            return Err(CredentialFailure::Invalid);
        }
        value.push_str(&part);
    }
    if format!("{:x}", Sha256::digest(value.as_bytes())) != m.sha256 {
        return Err(CredentialFailure::Invalid);
    }
    Ok(Some(value))
}
fn remove_chunks(store: &impl SecretStore, tool: &str, root: Option<&str>) {
    if let Some(m) = root.and_then(|r| manifest(r).ok().flatten()) {
        for i in 0..m.chunks {
            let _ = store.delete(&chunk_name(tool, &m, i));
        }
    }
}
fn publish_payload(
    store: &impl SecretStore,
    tool: &str,
    payload: Option<&str>,
) -> Result<(), CredentialFailure> {
    if !allowed_tool(tool) || payload.is_some_and(|p| p.len() > MAX_PAYLOAD) {
        return Err(CredentialFailure::Invalid);
    }
    let before = store.get(tool)?;
    let mut staged: Vec<String> = Vec::new();
    let next = if let Some(value) = payload {
        if value.len() <= CHUNK_BYTES {
            Some(value.to_owned())
        } else {
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(|_| CredentialFailure::Unavailable)?;
            let generation = nonce.iter().map(|b| format!("{b:02x}")).collect();
            let mut m = StorageManifest {
                storage_version: 3,
                generation,
                chunks: 0,
                sha256: format!("{:x}", Sha256::digest(value.as_bytes())),
            };
            let mut rest = value;
            while !rest.is_empty() {
                let mut end = rest.len().min(CHUNK_BYTES);
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                let name = chunk_name(tool, &m, m.chunks);
                staged.push(name.clone());
                if store.set(&name, &rest[..end]).is_err() {
                    for name in staged {
                        let _ = store.delete(&name);
                    }
                    return Err(CredentialFailure::Unavailable);
                }
                m.chunks += 1;
                rest = &rest[end..];
            }
            Some(serde_json::to_string(&m).map_err(|_| CredentialFailure::Invalid)?)
        }
    } else {
        None
    };
    let published = match &next {
        Some(v) => store.set(tool, v),
        None => store.delete(tool),
    };
    if published.is_err()
        || !matches!(logical_payload(store, tool), Ok(ref value) if value.as_deref() == payload)
    {
        match before.as_deref() {
            Some(v) => store.set(tool, v)?,
            None => store.delete(tool)?,
        };
        for name in staged {
            let _ = store.delete(&name);
        }
        return Err(CredentialFailure::Unavailable);
    }
    remove_chunks(store, tool, before.as_deref());
    Ok(())
}

pub fn load(tool_id: &str) -> Result<ToolCredential, CredentialFailure> {
    let payload = logical_payload(&OsSecrets, tool_id)?.ok_or(CredentialFailure::Missing)?;
    let record: ToolCredential =
        serde_json::from_str(&payload).map_err(|_| CredentialFailure::Invalid)?;
    record_is_valid(tool_id, &record)
        .then_some(record)
        .ok_or(CredentialFailure::Invalid)
}

pub fn snapshot(tool_id: &str) -> Result<Option<String>, CredentialFailure> {
    logical_payload(&OsSecrets, tool_id)
}

pub fn store(tool_id: &str, record: &ToolCredential) -> Result<(), CredentialFailure> {
    if !record_is_valid(tool_id, record) {
        return Err(CredentialFailure::Invalid);
    }
    let payload = serde_json::to_string(record).map_err(|_| CredentialFailure::Invalid)?;
    publish_payload(&OsSecrets, tool_id, Some(&payload))
}

pub fn restore(tool_id: &str, before: Option<&str>) -> Result<(), CredentialFailure> {
    if let Some(value) = before {
        let record: ToolCredential =
            serde_json::from_str(value).map_err(|_| CredentialFailure::Invalid)?;
        if !record_is_valid(tool_id, &record) {
            return Err(CredentialFailure::Invalid);
        }
    }
    publish_payload(&OsSecrets, tool_id, before)
}

pub fn executable_path() -> Result<String, CredentialFailure> {
    let executable = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|_| CredentialFailure::Unavailable)?;
    let rendered = executable
        .to_str()
        .filter(|value| !value.is_empty())
        .ok_or(CredentialFailure::Unavailable)?;
    Ok(crate::platform::without_long_path_prefix(rendered)
        .unwrap_or(rendered)
        .to_owned())
}

#[cfg(not(target_os = "windows"))]
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(target_os = "windows")]
pub fn shell_quote(value: &str) -> String {
    // The helper path is compiled into a command string consumed by cmd.exe in
    // the Windows builds of Claude Code and Pi. Reject shell metacharacters
    // instead of trying to invent another parsing dialect.
    if value.chars().any(|character| {
        matches!(
            character,
            '"' | '&' | '|' | '<' | '>' | '^' | '%' | '!' | '\r' | '\n'
        )
    }) {
        return String::new();
    }
    format!("\"{value}\"")
}

pub fn shell_helper_command(tool_id: &str) -> Result<String, CredentialFailure> {
    if !helper_serves(tool_id) {
        return Err(CredentialFailure::Invalid);
    }
    let executable = shell_quote(&executable_path()?);
    if executable.is_empty() {
        return Err(CredentialFailure::Unavailable);
    }
    Ok(format!("{executable} credential-helper {tool_id}"))
}

pub fn shell_gateway_helper_command(tool_id: &str) -> Result<String, CredentialFailure> {
    if tool_id != "claude_code" {
        return Err(CredentialFailure::Invalid);
    }
    let executable = shell_quote(&executable_path()?);
    if executable.is_empty() {
        return Err(CredentialFailure::Unavailable);
    }
    Ok(format!("{executable} gateway-credential-helper {tool_id}"))
}

fn bare_helper(tool_id: &str) -> i32 {
    match load(tool_id) {
        Ok(record) => {
            // Claude Code and Pi keep the scoped relay key helper contract.
            // This also lets old direct Claude Code receipts keep working until
            // the user re-applies the new compatibility endpoint.
            let secret = record.upstream_key();
            let mut output = io::stdout().lock();
            if output.write_all(secret.as_bytes()).is_ok()
                && output.write_all(b"\n").is_ok()
                && output.flush().is_ok()
            {
                0
            } else {
                71
            }
        }
        Err(CredentialFailure::Missing) => 69,
        Err(CredentialFailure::Unavailable) => 70,
        Err(CredentialFailure::Invalid) => 65,
    }
}

fn gateway_helper(tool_id: &str) -> i32 {
    match load(tool_id) {
        Ok(record) => {
            let Some(secret) = record
                .local_gateway_token
                .as_deref()
                .filter(|value| value.starts_with("ycg-") && value.len() == 68)
            else {
                return 65;
            };
            let mut output = io::stdout().lock();
            if output.write_all(secret.as_bytes()).is_ok()
                && output.write_all(b"\n").is_ok()
                && output.flush().is_ok()
            {
                0
            } else {
                71
            }
        }
        Err(CredentialFailure::Missing) => 69,
        Err(CredentialFailure::Unavailable) => 70,
        Err(CredentialFailure::Invalid) => 65,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum HelperRequest<'a> {
    Bare(&'a str),
    Gateway(&'a str),
    /// 是 helper 子命令，但参数不对或这个应用不归 helper 管：退出码 64。
    Usage,
}

/// `None`：不是 helper 子命令，照常启动应用。
fn helper_request(arguments: &[String]) -> Option<HelperRequest<'_>> {
    let request = match arguments.get(1).map(String::as_str) {
        Some("credential-helper") => match arguments {
            [_, _, tool_id] if helper_serves(tool_id) => HelperRequest::Bare(tool_id),
            _ => HelperRequest::Usage,
        },
        Some("gateway-credential-helper") => match arguments {
            [_, _, tool_id] if tool_id == "claude_code" => HelperRequest::Gateway(tool_id),
            _ => HelperRequest::Usage,
        },
        _ => return None,
    };
    Some(request)
}

/// Intercepts signed helper modes before Tauri is initialized. Bare-token
/// consumers use `credential-helper`.
pub fn credential_helper_exit_code() -> Option<i32> {
    let arguments = std::env::args().collect::<Vec<_>>();
    let code = match helper_request(&arguments)? {
        HelperRequest::Bare(tool_id) => bare_helper(tool_id),
        HelperRequest::Gateway(tool_id) => gateway_helper(tool_id),
        HelperRequest::Usage => 64,
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_registry::SLUGS;

    #[derive(Default)]
    struct FixtureStore {
        values: std::cell::RefCell<std::collections::BTreeMap<String, String>>,
        fail_once: std::cell::RefCell<Option<String>>,
    }
    impl SecretStore for FixtureStore {
        fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure> {
            Ok(self.values.borrow().get(name).cloned())
        }
        fn set(&self, name: &str, value: &str) -> Result<(), CredentialFailure> {
            assert!(value.len() <= 2560, "Windows credential byte limit");
            self.values.borrow_mut().insert(name.into(), value.into());
            if self
                .fail_once
                .borrow()
                .as_deref()
                .is_some_and(|v| name == v || (v == "chunk" && name.contains('.')))
            {
                self.fail_once.replace(None);
                return Err(CredentialFailure::Unavailable);
            }
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), CredentialFailure> {
            self.values.borrow_mut().remove(name);
            Ok(())
        }
    }

    #[test]
    fn ru042_keyring_generations_obey_windows_size_and_restore_logical_snapshot() {
        let store = FixtureStore::default();
        let a = serde_json::json!({"synthetic":"测试".repeat(1500)}).to_string();
        let b = serde_json::json!({"synthetic":"b".repeat(6000)}).to_string();
        publish_payload(&store, "pi", Some(&a)).unwrap();
        let before = logical_payload(&store, "pi").unwrap().unwrap();
        let old_names: Vec<_> = store
            .values
            .borrow()
            .keys()
            .filter(|n| *n != "pi")
            .cloned()
            .collect();
        publish_payload(&store, "pi", Some(&b)).unwrap();
        assert!(old_names
            .iter()
            .all(|n| !store.values.borrow().contains_key(n)));
        publish_payload(&store, "pi", Some(&before)).unwrap();
        assert_eq!(
            logical_payload(&store, "pi").unwrap().as_deref(),
            Some(a.as_str())
        );
        publish_payload(&store, "pi", None).unwrap();
        assert!(store.values.borrow().is_empty());
    }

    #[test]
    fn ru042_keyring_partial_write_never_publishes_incomplete_generation() {
        for fail in ["chunk", "pi"] {
            let store = FixtureStore::default();
            let a = serde_json::json!({"synthetic":"a".repeat(3000)}).to_string();
            let b = serde_json::json!({"synthetic":"b".repeat(5000)}).to_string();
            publish_payload(&store, "pi", Some(&a)).unwrap();
            let exact_before = store.values.borrow().clone();
            store.fail_once.replace(Some(fail.into()));
            assert!(publish_payload(&store, "pi", Some(&b)).is_err());
            assert_eq!(*store.values.borrow(), exact_before);
            assert_eq!(
                logical_payload(&store, "pi").unwrap().as_deref(),
                Some(a.as_str())
            );
        }
    }

    #[test]
    fn ru042_model_credentials_keep_exact_group_keys_and_reject_duplicates() {
        let routes: Vec<_> = ["a", "b"]
            .iter()
            .map(|id| ToolModelRoute {
                model_id: id.to_string(),
                billing_group: format!("group-{id}"),
                api_key: format!("synthetic-key-for-{id}"),
                origin: "https://yeschoy.com".into(),
                codex_transport: None,
                claude_transport: None,
                workbuddy_transport: None,
            })
            .collect();
        let mut c = ToolCredential {
            pasted_key: false,
            model_id: "a".into(),
            api_key: routes[0].api_key.clone(),
            origin: routes[0].origin.clone(),
            local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
            models: routes,
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
        };
        assert!(record_is_valid("pi", &c));
        assert_eq!(c.resolve_model("b").unwrap().api_key, "synthetic-key-for-b");
        assert!(c.resolve_model("not-enrolled").is_err());
        assert_eq!(c.client_token("pi"), c.api_key);
        assert!(!format!("{c:?}").contains("synthetic-key"));
        c.models.push(c.models[0].clone());
        assert!(!record_is_valid("pi", &c));
    }

    #[test]
    fn ru042_helper_read_retries_only_a_changed_keyring_generation() {
        struct Rotating {
            store: FixtureStore,
            next: std::cell::RefCell<Option<std::collections::BTreeMap<String, String>>>,
        }
        impl SecretStore for Rotating {
            fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure> {
                if name.contains('.') {
                    if let Some(next) = self.next.borrow_mut().take() {
                        self.store.values.replace(next);
                    }
                }
                self.store.get(name)
            }
            fn set(&self, n: &str, v: &str) -> Result<(), CredentialFailure> {
                self.store.set(n, v)
            }
            fn delete(&self, n: &str) -> Result<(), CredentialFailure> {
                self.store.delete(n)
            }
        }
        let old = FixtureStore::default();
        let new = FixtureStore::default();
        let a = serde_json::json!({"synthetic":"a".repeat(4000)}).to_string();
        let b = serde_json::json!({"synthetic":"b".repeat(4000)}).to_string();
        publish_payload(&old, "pi", Some(&a)).unwrap();
        publish_payload(&new, "pi", Some(&b)).unwrap();
        let rotating = Rotating {
            store: old,
            next: std::cell::RefCell::new(Some(new.values.into_inner())),
        };
        assert_eq!(
            logical_payload(&rotating, "pi").unwrap().as_deref(),
            Some(b.as_str())
        );
        let name = rotating
            .store
            .values
            .borrow()
            .keys()
            .find(|n| n.contains('.'))
            .unwrap()
            .clone();
        rotating.store.values.borrow_mut().remove(&name);
        assert!(logical_payload(&rotating, "pi").is_err());
    }

    #[tokio::test]
    async fn ru042_cancelled_setup_restores_real_files_and_secret_before_runtime_shutdown() {
        use crate::shutdown_coordinator::{DrainOutcome, ShutdownCoordinator};
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let coordinator = ShutdownCoordinator::default();
        let permit = coordinator.admit_operation().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        coordinator
            .register_stop("fixture", move || async move {
                flag.store(true, Ordering::SeqCst);
            })
            .unwrap();
        // 写配置的事务在适配器层（FileTransaction，有自己的回滚测试）；这里只要一份
        // 「改过、要改回去」的真文件，看关闭协调会不会抢在还原之前停掉转发。
        let home = std::env::temp_dir().join(format!(
            "yeschoy-ru042-safe-cleanup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&home).unwrap();
        let path = home.join("settings.json");
        let original = b"{\"theme\":\"original\"}";
        std::fs::write(&path, original).unwrap();
        let secrets = FixtureStore::default();
        let before = serde_json::json!({"fixture":"old".repeat(2000)}).to_string();
        let after = serde_json::json!({"fixture":"new".repeat(2000)}).to_string();
        publish_payload(&secrets, "pi", Some(&before)).unwrap();
        publish_payload(&secrets, "pi", Some(&after)).unwrap();
        std::fs::write(&path, b"{\"theme\":\"changed\"}").unwrap();
        coordinator.request_shutdown();
        assert!(permit
            .cancel_safe(std::future::pending::<()>())
            .await
            .is_err());
        assert_eq!(
            coordinator
                .wait_quiescent(tokio::time::Instant::now())
                .await,
            DrainOutcome::FinishingOperation
        );
        std::fs::write(&path, original).unwrap();
        publish_payload(&secrets, "pi", Some(&before)).unwrap();
        assert!(!stopped.load(Ordering::SeqCst));
        drop(permit);
        assert_eq!(
            coordinator
                .wait_quiescent(tokio::time::Instant::now())
                .await,
            DrainOutcome::Quiescent
        );
        assert!(
            coordinator
                .stop_registered(tokio::time::Instant::now() + std::time::Duration::from_secs(1))
                .await
                .ready_to_exit
        );
        assert!(stopped.load(Ordering::SeqCst));
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"theme\":\"original\"}");
        assert_eq!(
            logical_payload(&secrets, "pi").unwrap().as_deref(),
            Some(before.as_str())
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn helper_command_contains_no_secret_and_quotes_the_executable() {
        let command = shell_helper_command("pi").expect("helper command");
        assert!(command.contains("credential-helper pi"));
        assert!(!command.contains("sk-"));
        assert!(command.starts_with(['\'', '"']));
        let gateway = shell_gateway_helper_command("claude_code").expect("gateway helper");
        assert!(gateway.contains("gateway-credential-helper claude_code"));
        assert!(!gateway.contains("ycg-"));
    }

    #[test]
    fn rejects_unknown_helper_targets() {
        assert!(matches!(
            shell_helper_command("aider"),
            Err(CredentialFailure::Invalid)
        ));
        assert!(matches!(
            shell_gateway_helper_command("pi"),
            Err(CredentialFailure::Invalid)
        ));
    }

    /// Cline 能存密钥（桥要用），但不能通过 helper 把站点密钥读出来。
    #[test]
    fn cline_stores_a_credential_but_the_helper_does_not_serve_it() {
        for tool in ["cline", "hermes", "openclaw"] {
            assert!(allowed_tool(tool), "{tool}");
            assert!(!helper_serves(tool), "{tool}");
            assert!(matches!(
                shell_helper_command(tool),
                Err(CredentialFailure::Invalid)
            ));
        }
        for tool in ["claude_code", "pi", "codex_desktop"] {
            assert!(helper_serves(tool), "{tool}");
        }
    }

    #[test]
    fn only_apps_that_write_a_helper_command_can_read_the_station_key_through_it() {
        let served: Vec<&str> = SLUGS
            .into_iter()
            .filter(|tool| helper_serves(tool))
            .collect();
        assert_eq!(served, ["claude_code", "codex_desktop", "pi"]);
        for tool in SLUGS.into_iter().filter(|tool| !served.contains(tool)) {
            assert!(matches!(
                shell_helper_command(tool),
                Err(CredentialFailure::Invalid)
            ));
        }
    }

    /// 收窄 helper 名单（03 · D7）的回归。下面是已发布版本真实写过的配置：取出应用
    /// 会执行的那条命令，按应用执行时拿到的参数交给 helper，必须照样受理，而且这些
    /// 应用正好就是注册表里标了 `helper_served` 的那几个。同样的写法换成任何别的应用，
    /// 一律按用法错误拒绝，不去钥匙串里找密钥。
    #[test]
    fn helper_commands_in_released_configs_are_still_served() {
        // `'<路径>' <子命令> <应用>` 按 shell 拆开：路径里可以有空格，后两段没有。
        fn shell_words(command: &str) -> Vec<String> {
            let mut words: Vec<&str> = command.rsplitn(3, ' ').collect();
            words.reverse();
            let path = words[0]
                .strip_prefix(['\'', '"'])
                .and_then(|path| path.strip_suffix(['\'', '"']))
                .expect("quoted executable");
            std::iter::once(path)
                .chain(words[1..].iter().copied())
                .map(str::to_owned)
                .collect()
        }
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let claude_direct = json(
            r#"{"apiKeyHelper":"'/Applications/野菜 API.app/client' credential-helper claude_code","env":{"ANTHROPIC_BASE_URL":"https://yeschoy.com"}}"#,
        );
        let claude_gateway = json(
            r#"{"apiKeyHelper":"'/Applications/YesChoy.app/Contents/MacOS/yeschoy-desktop' gateway-credential-helper claude_code"}"#,
        );
        let pi_models = json(
            r#"{"providers":{"yeschoy":{"apiKey":"!'/Applications/野菜 API.app/client' credential-helper pi"},"mine":{"apiKey":"!op read op://x"}}}"#,
        );
        let pi_windows_kaifan = json(
            r#"{"providers":{"yeschoy":{"apiKey":"!\"C:\\Users\\a\\AppData\\Local\\开饭\\kaifan-desktop.exe\" credential-helper pi"}}}"#,
        );
        let codex: toml_edit::DocumentMut = "model_provider = \"yeschoy\"\n\n\
             [model_providers.yeschoy.auth]\n\
             command = \"/Applications/YesChoy.app/Contents/MacOS/yeschoy-desktop\"\n\
             args = [\"credential-helper\", \"codex_desktop\"]\n\
             timeout_ms = 5000\n"
            .parse()
            .unwrap();
        let pi_key = |models: &serde_json::Value| {
            models["providers"]["yeschoy"]["apiKey"]
                .as_str()
                .and_then(|key| key.strip_prefix('!'))
                .unwrap()
                .to_owned()
        };
        let codex_auth = &codex["model_providers"]["yeschoy"]["auth"];
        let codex_argv: Vec<String> = std::iter::once(codex_auth["command"].as_str().unwrap())
            .chain(
                codex_auth["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap()),
            )
            .map(str::to_owned)
            .collect();
        let released = [
            shell_words(claude_direct["apiKeyHelper"].as_str().unwrap()),
            shell_words(claude_gateway["apiKeyHelper"].as_str().unwrap()),
            shell_words(&pi_key(&pi_models)),
            shell_words(&pi_key(&pi_windows_kaifan)),
            codex_argv,
        ];

        let mut served = std::collections::BTreeSet::new();
        for argv in &released {
            let tool = match helper_request(argv) {
                Some(HelperRequest::Bare(tool) | HelperRequest::Gateway(tool)) => tool,
                other => panic!("{argv:?} -> {other:?}"),
            };
            served.insert(tool.to_owned());
        }
        let registry: std::collections::BTreeSet<String> = crate::tool_registry::TOOLS
            .iter()
            .filter(|spec| spec.helper_served)
            .map(|spec| spec.slug.to_owned())
            .collect();
        assert_eq!(served, registry);

        let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        for tool in SLUGS.into_iter().filter(|tool| !registry.contains(*tool)) {
            for mode in ["credential-helper", "gateway-credential-helper"] {
                assert_eq!(
                    helper_request(&argv(&["/opt/yeschoy", mode, tool])),
                    Some(HelperRequest::Usage),
                    "{mode} {tool}"
                );
            }
        }
        assert_eq!(
            helper_request(&argv(&["/opt/yeschoy", "gateway-credential-helper", "pi"])),
            Some(HelperRequest::Usage)
        );
        for malformed in [
            &["/opt/yeschoy", "credential-helper"][..],
            &["/opt/yeschoy", "credential-helper", "pi", "extra"],
            &["/opt/yeschoy", "credential-helper", "future_tool"],
        ] {
            assert_eq!(helper_request(&argv(malformed)), Some(HelperRequest::Usage));
        }
        // 不是 helper 子命令：照常启动应用。
        assert_eq!(helper_request(&argv(&["/opt/yeschoy"])), None);
        assert_eq!(
            helper_request(&argv(&["/opt/yeschoy", "--minimized"])),
            None
        );
    }

    #[test]
    fn transport_metadata_is_codex_only_and_backward_compatible() {
        let mut record = ToolCredential {
            pasted_key: false,
            api_key: "synthetic-test-key-0001".into(),
            origin: "https://yeschoy.com".into(),
            model_id: "gpt-5.5".into(),
            local_gateway_token: None,
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models: vec![],
        };
        assert!(record_is_valid("codex_desktop", &record));
        record.codex_transport = Some("chat_bridge".into());
        assert!(record_is_valid("codex_desktop", &record));
        assert!(!record_is_valid("pi", &record));
        record.codex_transport = Some("messages_bridge".into());
        assert!(record_is_valid("codex_desktop", &record));
        assert!(!record_is_valid("pi", &record));
        record.codex_transport = Some("caller_route".into());
        assert!(!record_is_valid("codex_desktop", &record));
    }

    /// 一份凭据里每个型号各走各的路，三种都得存得进去。新加的那种漏在校验名单
    /// 外面的话，接入会在最后一步「存凭据」失败，而且只在选了 Claude 型号时才失败。
    #[test]
    fn a_model_set_may_mix_every_codex_transport() {
        let routes: Vec<_> = CodexTransport::ALL
            .iter()
            .map(|transport| ToolModelRoute {
                model_id: transport.credential_value().into(),
                billing_group: "group-a".into(),
                api_key: "synthetic-test-key-0001".into(),
                origin: "https://yeschoy.com".into(),
                codex_transport: Some(transport.credential_value().into()),
                claude_transport: None,
                workbuddy_transport: None,
            })
            .collect();
        let mut record = ToolCredential {
            pasted_key: false,
            model_id: routes[2].model_id.clone(),
            api_key: routes[2].api_key.clone(),
            origin: routes[2].origin.clone(),
            local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
            codex_transport: routes[2].codex_transport.clone(),
            claude_transport: None,
            workbuddy_transport: None,
            models: routes,
        };
        assert!(record_is_valid("codex_desktop", &record));
        assert_eq!(
            record
                .resolve_model("messages_bridge")
                .unwrap()
                .codex_transport
                .as_deref(),
            Some("messages_bridge")
        );
        record.models[1].codex_transport = Some("caller_route".into());
        assert!(!record_is_valid("codex_desktop", &record));
    }

    #[test]
    fn a_stored_transport_reads_back_as_the_one_that_wrote_it() {
        for transport in CodexTransport::ALL {
            assert_eq!(
                CodexTransport::from_credential_value(Some(transport.credential_value())),
                transport
            );
        }
        // 没记过、或者是这一版不认识的值：按直连，不猜。
        for unknown in [None, Some(""), Some("caller_route")] {
            assert_eq!(
                CodexTransport::from_credential_value(unknown),
                CodexTransport::DirectResponses
            );
        }
    }

    #[test]
    fn any_canonical_https_station_is_storable_and_a_pasted_key_is_remembered_as_such() {
        let mut record = ToolCredential {
            pasted_key: true,
            api_key: "synthetic-test-key-0001".into(),
            origin: "https://relay.example.com".into(),
            model_id: "gpt-5.5".into(),
            local_gateway_token: None,
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models: vec![],
        };
        assert!(record_is_valid("pi", &record));
        let stored = serde_json::to_string(&record).unwrap();
        assert!(stored.contains("\"pastedKey\":true"));
        assert!(
            serde_json::from_str::<ToolCredential>(&stored)
                .unwrap()
                .pasted_key
        );
        // Records written before this field existed still load, as not pasted.
        let legacy = stored.replace(",\"pastedKey\":true", "");
        assert!(
            !serde_json::from_str::<ToolCredential>(&legacy)
                .unwrap()
                .pasted_key
        );
        for origin in [
            "http://relay.example.com",
            "https://relay.example.com/v1",
            "https://relay.example.com/",
            "https://10.0.0.1",
        ] {
            record.origin = origin.into();
            assert!(!record_is_valid("pi", &record), "{origin}");
        }
    }

    #[test]
    fn claude_transport_requires_a_local_token_only_for_bridged_code() {
        let mut record = ToolCredential {
            pasted_key: false,
            api_key: "synthetic-test-key-0001".into(),
            origin: "https://yeschoy.com".into(),
            model_id: "claude-opus-5".into(),
            local_gateway_token: None,
            codex_transport: None,
            claude_transport: Some("direct_anthropic".into()),
            workbuddy_transport: None,
            models: vec![],
        };
        assert!(record_is_valid("claude_code", &record));
        assert!(record_is_valid("cursorpp", &record));
        record.claude_transport = Some("chat_bridge".into());
        assert!(!record_is_valid("claude_code", &record));
        assert!(record_is_valid("cursorpp", &record));
        record.claude_transport = Some("responses_bridge".into());
        assert!(!record_is_valid("claude_code", &record));
        assert!(!record_is_valid("cursorpp", &record));
        record.local_gateway_token = Some(format!("ycg-{}", "a".repeat(64)));
        assert!(record_is_valid("claude_code", &record));
        assert!(record_is_valid("claude_desktop", &record));
        assert!(!record_is_valid("cursorpp", &record));
        assert!(!record_is_valid("pi", &record));
        record.claude_transport = Some("chat_bridge".into());
        assert!(record_is_valid("claude_code", &record));
        assert!(record_is_valid("claude_desktop", &record));
        assert!(record_is_valid("cursorpp", &record));
        assert!(!record_is_valid("pi", &record));
    }

    #[test]
    fn workbuddy_transport_is_workbuddy_only_and_backward_compatible() {
        let mut record = ToolCredential {
            pasted_key: false,
            api_key: "synthetic-test-key-0001".into(),
            origin: "https://yeschoy.com".into(),
            model_id: "gpt-5.3-codex".into(),
            local_gateway_token: None,
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: Some("responses".into()),
            models: vec![],
        };
        assert!(record_is_valid("workbuddy", &record));
        assert!(!record_is_valid("pi", &record));
        record.workbuddy_transport = Some("chat_completions".into());
        assert!(record_is_valid("workbuddy", &record));
        record.workbuddy_transport = Some("unknown_wire".into());
        assert!(!record_is_valid("workbuddy", &record));

        for transport in WorkBuddyTransport::ALL {
            assert_eq!(
                WorkBuddyTransport::from_credential_value(Some(transport.credential_value())),
                transport
            );
        }
        assert_eq!(
            WorkBuddyTransport::from_credential_value(None),
            WorkBuddyTransport::ChatCompletions
        );
        for transport in ClaudeTransport::ALL {
            assert_eq!(
                ClaudeTransport::from_credential_value(Some(transport.credential_value())),
                transport
            );
        }
        assert_eq!(
            ClaudeTransport::from_credential_value(None),
            ClaudeTransport::DirectAnthropic
        );
    }
}
