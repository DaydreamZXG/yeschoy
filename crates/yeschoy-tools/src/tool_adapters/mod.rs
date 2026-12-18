pub mod adapter;
pub(crate) mod catalog_rules;
pub mod claude_code;
pub mod claude_desktop;
pub mod cline;
pub mod codex_desktop;
// 文件事务和进程工具在 crate 根上（发现、手动位置也用），这里保留老路径。
pub use crate::common;
pub mod cursorpp;
pub(crate) mod desktop_launch;
pub mod desktop_lifecycle;
pub mod dsh_web;
pub mod hermes;
pub mod openclaw;
pub mod opencode;
pub(crate) mod pi;
pub mod recovery;
pub mod terminal_launch;
pub(crate) mod workbuddy;
pub(crate) mod zcode;

pub(crate) use adapter::GlobalBridgeRuntime;
pub use adapter::{
    AdapterRuntimes, BoxFuture, Handoff, InstallGuide, LocalRuntime, PlatformPackage, PrepareInput,
    PreparedChange, RuntimeHandles, ToolAdapter,
};

use std::path::{Path, PathBuf};

use futures::{stream, StreamExt};
use serde::Serialize;

use crate::claude_bridge::ClaudeTransport;
use crate::desktop_app_discovery::{
    DesktopActivationCandidate, DesktopAppScanRequest, DesktopAppScanResponse,
};
use crate::desktop_app_discovery_core::{DesktopLaunchTarget, DesktopSpec};
use crate::local_bridge::BridgeFailure;
use crate::manual_locations::{ManualLocationRequest, ManualLocationResult};
use crate::platform::user_home;
use crate::tool_credentials::{self, ToolCredential};
use crate::tool_registry::{Install, ToolId, TOOLS};
use crate::{desktop_app_discovery, manual_locations, shell_environment, tool_discovery};

/// 全仓库唯一的按应用穷尽匹配：新增应用不在这里注册适配器就编译不过。
pub fn adapter(tool: ToolId) -> &'static dyn ToolAdapter {
    match tool {
        ToolId::ClaudeCode => &claude_code::Adapter,
        ToolId::ClaudeDesktop => &claude_desktop::Adapter,
        ToolId::CodexDesktop => &codex_desktop::Adapter,
        ToolId::Pi => &pi::Adapter,
        ToolId::Opencode => &opencode::Adapter,
        ToolId::Cline => &cline::Adapter,
        ToolId::Hermes => &hermes::Adapter,
        ToolId::Openclaw => &openclaw::Adapter,
        ToolId::DshWeb => &dsh_web::WebAdapter,
        ToolId::DshDesktop => &dsh_web::DesktopAdapter,
        ToolId::Workbuddy => &workbuddy::Adapter,
        ToolId::Cursorpp => &cursorpp::Adapter,
        ToolId::Zcode => &zcode::Adapter,
    }
}

pub fn all_adapters() -> impl Iterator<Item = &'static dyn ToolAdapter> {
    TOOLS.iter().map(|spec| adapter(spec.id))
}

pub fn desktop_spec(tool_id: &str) -> Option<&'static DesktopSpec> {
    ToolId::from_slug(tool_id).and_then(|tool| adapter(tool).desktop())
}

pub fn desktop_specs() -> Vec<&'static DesktopSpec> {
    all_adapters().filter_map(ToolAdapter::desktop).collect()
}

pub fn primary_desktop_specs() -> Vec<&'static DesktopSpec> {
    all_adapters()
        .filter_map(ToolAdapter::desktop)
        .filter(|spec| spec.primary_v1)
        .collect()
}

pub fn adapter_env_vars() -> Vec<&'static str> {
    let mut vars = Vec::new();
    for item in all_adapters() {
        for &key in item.env_vars() {
            if !vars.contains(&key) {
                vars.push(key);
            }
        }
    }
    vars
}

/// 用所有适配器声明的环境变量并集初始化登录 shell 探测。
pub async fn initialize_shell_environment() {
    let vars = adapter_env_vars();
    shell_environment::initialize_with(&vars).await;
}

/// 登录 shell 环境变量是否已经成功解析（Windows 上无需探测，恒为 `true`）。
pub fn shell_environment_resolved() -> bool {
    shell_environment::is_resolved()
}

async fn resume_shell_dependent_runtimes(handles: RuntimeHandles<'_>) {
    let resumes: Vec<_> = all_adapters()
        .filter_map(ToolAdapter::runtime)
        .filter(|runtime| runtime.needs_shell_environment())
        .map(|runtime| runtime.resume_if_configured(handles))
        .collect();
    futures::future::join_all(resumes).await;
}

/// 开机首次 shell 探测失败后的单次延迟补探；新解析出登录环境后补起依赖它的转发。
pub async fn resume_shell_dependent_after_retry(runtimes: AdapterRuntimes) {
    let vars = adapter_env_vars();
    if shell_environment::retry_initialize_with(&vars).await {
        resume_shell_dependent_runtimes(runtimes.handles()).await;
    }
}

/// 启动时恢复所有已配置的本地转发。
///
/// 不依赖登录 shell 环境变量的转发和 `initialize_shell_environment()` 并行启动，
/// 避免慢速 `.zshrc` 拖慢 Claude / OpenCode / Cline 监听；依赖环境变量（如
/// `CODEX_HOME`、`HERMES_HOME`、`OPENCLAW_*`）的等探测结束后一并并行恢复。
pub async fn resume_runtimes(runtimes: AdapterRuntimes) {
    let handles = runtimes.handles();
    tokio::join!(
        async {
            initialize_shell_environment().await;
            resume_shell_dependent_runtimes(handles).await;
        },
        async {
            let resumes: Vec<_> = all_adapters()
                .filter_map(ToolAdapter::runtime)
                .filter(|runtime| !runtime.needs_shell_environment())
                .map(|runtime| runtime.resume_if_configured(handles))
                .collect();
            futures::future::join_all(resumes).await;
        },
    );
}

pub fn activation_candidates(tool_id: &str) -> Vec<DesktopActivationCandidate> {
    desktop_spec(tool_id)
        .map(desktop_app_discovery::activation_candidates_for)
        .unwrap_or_default()
}

pub fn resolve_launch_target(tool_id: &str, path: &Path) -> Option<DesktopLaunchTarget> {
    let spec = desktop_spec(tool_id)?;
    desktop_app_discovery::resolve_launch_target_for(spec, path)
}

pub fn discovery_desktop_apps_scan(
    request: DesktopAppScanRequest,
) -> Result<DesktopAppScanResponse, String> {
    let specs = primary_desktop_specs();
    desktop_app_discovery::scan_desktop_apps_for(&specs, request)
}

pub async fn location_pick(
    owner_window: isize,
    request: ManualLocationRequest,
) -> Result<ManualLocationResult, String> {
    manual_locations::location_pick_with(owner_window, request, desktop_spec).await
}

pub fn launch_desktop(tool_id: &str, path: &Path) -> Result<(), AdapterFailure> {
    desktop_launch::launch(tool_id, path)
}

/// 这一家厂商的预设能不能接这个应用：表里没有的站点照常放行；要求固定会话标记的
/// 厂商，只放行声明自己能补上该标记的适配器（过桥的或自己写进配置的）。
pub fn preset_allows_tool(origin: &str, tool_id: &str) -> bool {
    let Some(preset) = crate::provider_presets::for_origin(origin) else {
        return true;
    };
    if !preset.requires_session_header() {
        return true;
    }
    ToolId::from_slug(tool_id).is_some_and(|tool| adapter(tool).supports_session_header())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdapterFailure {
    ToolNotFound,
    MultipleInstallations,
    MissingRuntime,
    UnsupportedProfile,
    ExternalOverride,
    SecureStorageUnavailable,
    ConfigurationFailed(&'static str),
    LaunchFailed,
    LaunchError(&'static str),
}

impl AdapterFailure {
    /// 本地桥的端口被占着（`local_bridge::retry_while_port_busy` 会在后台重试）。
    pub(crate) fn is_port_busy(&self) -> bool {
        matches!(self, Self::LaunchError("local_port_busy"))
    }
}

impl From<BridgeFailure> for AdapterFailure {
    fn from(failure: BridgeFailure) -> Self {
        match failure {
            BridgeFailure::NoLocalToken => Self::SecureStorageUnavailable,
            BridgeFailure::PortBusy => Self::LaunchError("local_port_busy"),
            BridgeFailure::Failed => Self::LaunchFailed,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedInstallation {
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationProjection {
    pub installation_id: String,
    pub(crate) label: String,
    pub(crate) version: String,
    pub supported: bool,
    pub(crate) recommended: bool,
    /// 这一份打开的是终端窗口而不是应用窗口。只有同一个应用两种都有时才用得着
    /// 分（Codex 的桌面版和命令行版共用一条接入），所以只在是的时候带上。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) terminal: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetProjection {
    pub tool_id: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) surface: &'static str,
    pub(crate) status: &'static str,
    pub installations: Vec<InstallationProjection>,
    /// `none`, `in_use`, or `unavailable` when the location the user picked no
    /// longer checks out (uninstalled, moved, a drive that is not plugged in)
    /// and the automatic scan is being used instead.
    pub(crate) manual_location: &'static str,
}

#[derive(Clone, Debug)]
struct ObservedInstallation {
    path: PathBuf,
    version: String,
    location: &'static str,
}

/// Whether picking an installation is a question worth asking the user.
///
/// It never changes what gets configured: every adapter's `prepare_catalog`
/// takes `home`, so the files written are user-level and identical whichever
/// copy is selected. The choice only decides which binary or bundle the
/// assistant launches and lifecycle-checks.
///
/// That makes it the wrong question for a CLI. What `claude` runs in a terminal
/// is decided by the login shell's `PATH`, and `discover_candidates` already
/// orders candidates by that. Asking the user would let them pick a second copy
/// the "打开终端使用" button then launches while their own terminal keeps
/// running the first one — two different binaries, no way to tell from the two
/// identical labels they were offered.
///
/// Desktop bundles have no `PATH` to arbitrate, and discovery reads a real
/// version out of them, so there the question is both necessary and answerable.
fn asks_which_installation(tool_id: &str) -> bool {
    ToolId::from_slug(tool_id).is_some_and(ToolId::is_desktop)
}

/// A path the user can recognise, with the parts they should not have to see
/// stripped out.
///
/// The home prefix collapses to `~`, which removes the account name — the only
/// genuinely sensitive part of a local path — while still telling a person
/// apart `~/Applications/Claude.app` from `/Applications/Claude.app`. A long
/// path keeps its last two components, because the tail is what differs.
/// Control and bidi characters are dropped: the renderer rejects them, and a
/// user with an oddly named folder should not silently lose the entry.
fn display_path(path: &Path, home: Option<&Path>) -> String {
    let shortened = home
        .and_then(|home| path.strip_prefix(home).ok())
        .map(|rest| format!("~/{}", rest.to_string_lossy()))
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let chosen = if shortened.chars().count() <= 64 {
        shortened
    } else {
        let tail = path
            .components()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        format!("…/{tail}")
    };
    // Filtering last, so a hostile name reached through the eliding branch is
    // cleaned too, and truncation cannot leave a half-written escape sequence.
    chosen
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(64)
        .collect()
}

fn opaque_installation_id(path: &Path) -> String {
    // FNV-1a is used only as an opaque, local selection handle.
    //
    // What this protects is the *inbound* direction: the renderer hands back an
    // id, never a path, so it cannot steer the backend at an arbitrary file,
    // and collisions are rejected during resolution. Putting a readable path in
    // the outbound `label` does not weaken that — it is a caption for a choice
    // the user is already making about their own machine.
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("i{hash:016x}")
}

fn can_attempt(tool_id: &str, installation: &ObservedInstallation) -> bool {
    // Discovery already establishes product identity. A version is metadata,
    // not evidence that a configuration contract has changed. The transaction
    // parses/readbacks owned fields and the tool request proves usability.
    match ToolId::from_slug(tool_id).map(|tool| tool.spec().install) {
        Some(Install::Desktop { .. }) => installation.path.exists(),
        // 命令行只认文件。Cline 的编辑器扩展是文件夹（见
        // `cline::extension_directories`），另有一份“当前厂商”，不看我们写的设置。
        Some(Install::Cli { .. }) => installation.path.is_file(),
        // 只接用户自己装好的 Cursor++：它的配置目录在，才算装了。
        Some(Install::ConfigFolder) => installation.path.is_dir(),
        None => false,
    }
}

async fn observe_cli(executable: &str) -> Vec<ObservedInstallation> {
    // Activation eligibility is based on the closed path inventory and atomic
    // configuration readback, never on `--version` output. Starting five
    // third-party CLIs here could add up to minutes of cold-start time before
    // the beginner could even choose an app, so this scan remains read-only
    // and process-free. Exact version diagnostics remain available through the
    // dedicated tool discovery command.
    //
    // A location the user picked by hand wins outright: they chose it because
    // the scan found nothing, or found the wrong copy.
    if let Some(path) = crate::manual_locations::cli_location(executable) {
        return vec![ObservedInstallation {
            path,
            version: String::new(),
            location: "manual",
        }];
    }
    tool_discovery::discover_candidates(executable)
        .into_iter()
        .take(MAX_INSTALLATIONS)
        .map(|candidate| ObservedInstallation {
            path: candidate.path,
            version: String::new(),
            location: candidate.location_hint.as_str(),
        })
        .collect()
}

/// 一个应用最多报这么多份安装。界面那边超过这个数就整份扫描结果都不认，
/// 所有应用都接不了，所以两边必须是同一个数（`activation.ts` 的 `decodeTarget`）。
const MAX_INSTALLATIONS: usize = 8;

/// 把编辑器里的 Cline 扩展接在命令行版后面，合起来不超过上限。命令行版在前：
/// 能一键接入的是它，位置不够时先留它。
fn append_extensions(observed: &mut Vec<ObservedInstallation>, extensions: Vec<PathBuf>) {
    observed.extend(extensions.into_iter().map(|path| ObservedInstallation {
        path,
        version: String::new(),
        location: "extension",
    }));
    observed.truncate(MAX_INSTALLATIONS);
}

async fn observe(tool_id: &str) -> Vec<ObservedInstallation> {
    let Some(tool) = ToolId::from_slug(tool_id) else {
        return Vec::new();
    };
    if tool == ToolId::Cursorpp {
        return user_home()
            .map(|home| cursorpp::config_dir(&home))
            .filter(|dir| dir.is_dir())
            .map(|path| ObservedInstallation {
                path,
                version: String::new(),
                location: "user_config",
            })
            .into_iter()
            .collect();
    }
    if let Some(executable) = tool.executable() {
        let mut observed = observe_cli(executable).await;
        // Cline 多数人装的是编辑器扩展，不是命令行。扩展也报上去，但只为了
        // 照实说“装在编辑器里，要手动填”，不拿它接入（见 `can_attempt`）。
        // 手动指过位置的不再追加：那是用户说了算。
        if tool == ToolId::Cline && !observed.iter().any(|item| item.location == "manual") {
            if let Some(home) = user_home() {
                append_extensions(&mut observed, cline::extension_directories(&home));
            }
        }
        return observed;
    }
    if !tool.is_desktop() {
        return Vec::new();
    }
    let observed: Vec<ObservedInstallation> = activation_candidates(tool.slug())
        .into_iter()
        .map(|candidate| ObservedInstallation {
            path: candidate.path,
            version: candidate.version,
            location: candidate.location_hint,
        })
        .collect();
    if tool == ToolId::CodexDesktop {
        let cli = observe_cli(codex_desktop::CLI_EXECUTABLE).await;
        return with_codex_cli(observed, cli);
    }
    observed
}

/// Codex 命令行版和桌面版读同一份 `~/.codex/config.toml`，所以两者共用
/// `codex_desktop` 这一条接入：只装了 CLI 的人也能一键接入。
///
/// 桌面版能用时就不再把 CLI 列进来。写的是同一份设置，摆成两个选项只会让人
/// 以为是两个不同的应用；而且挑了 CLI 会跳过桌面版的退出重开
/// （`desktop_lifecycle::reloads_installation`），开着的桌面版就一直用旧设置。
/// 两份桌面版仍然照常让人挑：那是两个真的不同的应用。
fn with_codex_cli(
    mut desktop: Vec<ObservedInstallation>,
    cli: Vec<ObservedInstallation>,
) -> Vec<ObservedInstallation> {
    if !desktop
        .iter()
        .any(|item| can_attempt("codex_desktop", item))
    {
        desktop.extend(cli);
        desktop.truncate(MAX_INSTALLATIONS);
    }
    desktop
}

fn projections(tool_id: &str, observed: &[ObservedInstallation]) -> Vec<InstallationProjection> {
    let preferred = observed
        .iter()
        .position(|installation| can_attempt(tool_id, installation));
    let home = user_home();
    observed
        .iter()
        .enumerate()
        .map(|(index, installation)| InstallationProjection {
            installation_id: opaque_installation_id(&installation.path),
            // "安装 1 · 系统 PATH" told the user nothing: CLI discovery leaves
            // `version` empty on purpose, so two entries could be completely
            // indistinguishable. The location stays as context; the path is
            // what actually answers the question.
            label: format!(
                "{} · {}",
                location_label(installation.location),
                display_path(&installation.path, home.as_deref())
            ),
            version: installation.version.clone(),
            supported: can_attempt(tool_id, installation),
            recommended: preferred == Some(index),
            terminal: tool_id == "codex_desktop"
                && codex_desktop::is_cli_installation(&installation.path),
        })
        .collect()
}

fn location_label(value: &str) -> &'static str {
    location_label_in(crate::ui_language::current(), value)
}

// The renderer shows this label verbatim in the install picker, so it has to
// speak the interface language: an English user was reading "系统应用 ·
// /Applications/Claude.app". Kept separate from `location_label` so tests can
// pin a language instead of racing on the process-wide setting.
fn location_label_in(language: crate::ui_language::Language, value: &str) -> &'static str {
    match value {
        "path" => language.pick("系统 PATH", "System PATH"),
        "common_location" => language.pick("常用目录", "Common directory"),
        "applications" => language.pick("系统应用", "System app"),
        "user_applications" => language.pick("用户应用", "User app"),
        "local_app_data" => language.pick("用户应用目录", "User app data"),
        "program_files" => language.pick("程序目录", "Program Files"),
        "manual" => language.pick("手动指定", "Chosen by you"),
        "extension" => language.pick("编辑器扩展", "Editor extension"),
        _ => language.pick("本机", "This computer"),
    }
}

pub async fn scan_targets() -> Vec<TargetProjection> {
    stream::iter(0..TOOLS.len())
        .map(scan_target)
        .buffered(3)
        .collect()
        .await
}

/// Cline 只装在编辑器里：没有能一键接的命令行，界面改成给出要手填的地址。
fn only_in_editor(tool_id: &str, observed: &[ObservedInstallation]) -> bool {
    tool_id == "cline"
        && !observed.is_empty()
        && observed.iter().all(|item| item.location == "extension")
}

// 按下标而不是按 `&ToolSpec` 传：把引用放进 `buffered` 的 future 会让 rustc
// 在 `tokio::spawn` 的 Send 检查里报「FnOnce is not general enough」。
async fn scan_target(index: usize) -> TargetProjection {
    let spec = &TOOLS[index];
    let tool_id = spec.slug;
    let observed = observe(tool_id).await;
    let supported_count = observed
        .iter()
        .filter(|item| can_attempt(tool_id, item))
        .count();
    // Only ask when there is a real choice, and only for the tools where the
    // choice is real at all (see `asks_which_installation`). `observed` also
    // carries entries that cannot be activated, so a single usable copy beside
    // a stale one is an answer, not a question.
    let status = if observed.is_empty() {
        "not_found"
    } else if only_in_editor(tool_id, &observed) {
        "manual_only"
    } else if supported_count == 0 {
        "missing_runtime"
    } else if supported_count > 1 && asks_which_installation(tool_id) {
        "selection_required"
    } else {
        "available"
    };
    TargetProjection {
        tool_id,
        display_name: spec.display_name,
        surface: spec.surface,
        status,
        installations: projections(tool_id, &observed),
        manual_location: if observed.iter().any(|item| item.location == "manual") {
            "in_use"
        } else if crate::manual_store::is_stored(tool_id) {
            "unavailable"
        } else {
            "none"
        },
    }
}

pub async fn resolve_installation(
    tool_id: &str,
    installation_id: &str,
) -> Result<ResolvedInstallation, AdapterFailure> {
    let observed = observe(tool_id).await;
    if observed.is_empty() {
        return Err(AdapterFailure::ToolNotFound);
    }
    let selected = if installation_id.is_empty() {
        // Mirrors the `available` rule in `scan_target`, so the two can never
        // disagree: whenever the scan did not ask, resolution must not refuse.
        // `observed` is already ordered by login-shell PATH position, so the
        // first usable candidate is the one the user's own terminal resolves.
        let mut usable = observed
            .iter()
            .filter(|candidate| can_attempt(tool_id, candidate));
        match (usable.next(), usable.next()) {
            (Some(only), None) => only,
            (None, _) => return Err(AdapterFailure::MissingRuntime),
            (Some(first), Some(_)) if !asks_which_installation(tool_id) => first,
            _ => return Err(AdapterFailure::MultipleInstallations),
        }
    } else {
        let matches = observed
            .iter()
            .filter(|candidate| opaque_installation_id(&candidate.path) == installation_id)
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [only] => *only,
            [] => return Err(AdapterFailure::ToolNotFound),
            _ => return Err(AdapterFailure::MultipleInstallations),
        }
    };
    if !can_attempt(tool_id, selected) {
        return Err(AdapterFailure::MissingRuntime);
    }
    Ok(ResolvedInstallation {
        path: selected.path.clone(),
    })
}

/// User-level settings are shared by installations of the same product.
/// Daily Open uses the same native preference order as discovery, never a
/// renderer supplied path and never a version-number compatibility gate.
pub async fn resolve_preferred_installation(
    tool_id: &str,
) -> Result<ResolvedInstallation, AdapterFailure> {
    observe(tool_id)
        .await
        .into_iter()
        .find(|candidate| can_attempt(tool_id, candidate))
        .map(|candidate| ResolvedInstallation {
            path: candidate.path,
        })
        .ok_or(AdapterFailure::ToolNotFound)
}

/// 默认型号走哪种格式。只有 Claude Code 和 Codex 的配置要按它写。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelTransport {
    Claude(ClaudeTransport),
    Codex(tool_credentials::CodexTransport),
    WorkBuddy(tool_credentials::WorkBuddyTransport),
}

/// 按凭据里的型号名单拼出应用该有的配置，只在内存里，不碰盘。接入写盘前、
/// 「打开使用」和连接列表检查设置有没有被改过，都走这一处分派。
///
/// `transport` 是默认型号的格式，Claude Code 和 Codex 缺了它就拒绝；
/// `codex_provider_hint` 只有接入时才有（旧版回执里记的供应商名）。
pub fn prepare_catalog(
    home: &Path,
    tool: ToolId,
    credential: &ToolCredential,
    transport: Option<ModelTransport>,
    codex_provider_hint: Option<&str>,
) -> Result<Box<dyn PreparedChange>, AdapterFailure> {
    adapter(tool).prepare(&PrepareInput {
        home,
        credential,
        transport,
        codex_provider_hint,
    })
}

/// 已接好的应用，配置还是不是这份凭据该有的样子。只读：`prepare` 只在内存里拼出该写的
/// 内容，`validate_existing` 拿它和盘上的比，容得下用户自己加的无关设置。
/// 「打开使用」之前和连接列表判断「设置被改过」都用它。
pub fn validate_settings(
    home: &std::path::Path,
    tool: &str,
    credential: &ToolCredential,
) -> Result<(), AdapterFailure> {
    let tool = ToolId::from_slug(tool).ok_or(AdapterFailure::UnsupportedProfile)?;
    if credential.has_model_set() {
        let transport = match tool {
            ToolId::ClaudeCode => Some(ModelTransport::Claude(
                ClaudeTransport::from_credential_value(credential.claude_transport.as_deref()),
            )),
            ToolId::CodexDesktop => Some(ModelTransport::Codex(
                tool_credentials::CodexTransport::from_credential_value(
                    credential.codex_transport.as_deref(),
                ),
            )),
            ToolId::Workbuddy => Some(ModelTransport::WorkBuddy(
                tool_credentials::WorkBuddyTransport::from_credential_value(
                    credential.workbuddy_transport.as_deref(),
                ),
            )),
            _ => None,
        };
        return prepare_catalog(home, tool, credential, transport, None)?.validate_existing();
    }
    // Preparation stages bytes in memory only. Validation is read-only and
    // shared with post-write readback, so it tolerates unrelated user settings.
    adapter(tool)
        .prepare_legacy(home, credential)?
        .validate_existing()
}

// 假 CLI 在 crate 根的 common 里；它装成哪个安装位置是适配器层的类型，所以方法挂在这边。
#[cfg(all(any(test, feature = "test-support"), unix))]
impl crate::common::test_support::Script {
    pub fn installation(&self) -> ResolvedInstallation {
        ResolvedInstallation {
            path: self.path.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 命令行版加上七个编辑器里的扩展能超过界面认的上限；超了整份扫描都作废。
    #[test]
    fn cline_extensions_never_push_a_target_past_the_installation_limit() {
        let cli = |index: usize| ObservedInstallation {
            path: PathBuf::from(format!("/bin/cline-{index}")),
            version: String::new(),
            location: "path",
        };
        let extensions = |count: usize| {
            (0..count)
                .map(|index| PathBuf::from(format!("/ext/{index}")))
                .collect::<Vec<_>>()
        };

        let mut observed: Vec<_> = (0..2).map(cli).collect();
        append_extensions(&mut observed, extensions(7));
        assert_eq!(observed.len(), MAX_INSTALLATIONS);
        assert_eq!(observed[0].location, "path");
        assert_eq!(observed[1].location, "path");
        assert!(observed[2..]
            .iter()
            .all(|item| item.location == "extension"));

        let mut observed: Vec<_> = (0..MAX_INSTALLATIONS).map(cli).collect();
        append_extensions(&mut observed, extensions(1));
        assert_eq!(observed.len(), MAX_INSTALLATIONS);
        assert!(observed.iter().all(|item| item.location == "path"));

        let mut observed = vec![cli(0)];
        append_extensions(&mut observed, extensions(2));
        assert_eq!(observed.len(), 3);
    }

    #[test]
    fn opaque_ids_are_stable_and_do_not_contain_paths() {
        let path = Path::new("/Users/example/My Tools/claude");
        let first = opaque_installation_id(path);
        assert_eq!(first, opaque_installation_id(path));
        assert!(!first.contains("Users"));
        assert_eq!(first.len(), 17);
    }

    #[test]
    fn ordinary_future_and_unread_versions_do_not_gate_eligibility() {
        let directory = common::temporary_working_directory("version-metadata").unwrap();
        let path = directory.join("tool");
        std::fs::write(&path, b"fixture").unwrap();
        for tool_id in ["claude_code", "pi", "dsh_web"] {
            for version in ["0.84.4", "0.84.5", "2027.999.123.0", "", "future-beta"] {
                let observed = ObservedInstallation {
                    path: path.clone(),
                    version: version.into(),
                    location: "path",
                };
                assert!(can_attempt(tool_id, &observed));
                assert!(projections(tool_id, &[observed])[0].supported);
            }
        }
        std::fs::remove_file(&path).unwrap();
        let disappeared = ObservedInstallation {
            path,
            version: "0.84.4".into(),
            location: "path",
        };
        assert!(!can_attempt("pi", &disappeared));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn one_usable_copy_is_an_answer_even_when_discovery_found_others() {
        // Discovery keeps unusable entries (a stale directory where the binary
        // used to be, a bundle that no longer exists). With CLI versions left
        // empty on purpose, offering those alongside the real installation gave
        // the user two indistinguishable labels to choose between.
        let directory = common::temporary_working_directory("single-usable").unwrap();
        let real = directory.join("claude");
        std::fs::write(&real, b"fixture").unwrap();
        let observed = vec![
            ObservedInstallation {
                path: directory.join("gone"),
                version: String::new(),
                location: "common_location",
            },
            ObservedInstallation {
                path: real.clone(),
                version: String::new(),
                location: "path",
            },
        ];
        let supported = observed
            .iter()
            .filter(|item| can_attempt("claude_code", item))
            .count();
        assert_eq!(supported, 1);
        let projected = projections("claude_code", &observed);
        assert!(!projected[0].supported);
        assert!(projected[1].supported);
        assert!(projected[1].recommended);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn only_desktop_bundles_ask_which_installation() {
        // The choice never changes what gets written — every adapter's
        // prepare_catalog takes `home`. For a CLI it would only decide which
        // binary the assistant launches, and the login shell already decides
        // that; offering a second one invites the "打开使用" button to run a
        // different copy than the user's own terminal does.
        for cli in ["claude_code", "pi", "dsh_web"] {
            assert!(!asks_which_installation(cli), "{cli}");
        }
        for desktop in [
            "claude_desktop",
            "codex_desktop",
            "workbuddy",
            "dsh_desktop",
        ] {
            assert!(asks_which_installation(desktop), "{desktop}");
        }
    }

    #[test]
    fn codex_cli_is_only_offered_when_no_desktop_app_can_be_used() {
        let directory = common::temporary_working_directory("codex-cli-beside-app").unwrap();
        let bundle = |name: &str, location: &'static str| {
            let path = directory.join(name);
            std::fs::create_dir_all(&path).unwrap();
            ObservedInstallation {
                path,
                version: "26.1".into(),
                location,
            }
        };
        let app = bundle("ChatGPT.app", "applications");
        let user_app = bundle("Codex.app", "user_applications");
        let cli_path = directory.join("codex");
        std::fs::write(&cli_path, b"#!/bin/sh\n").unwrap();
        let cli = ObservedInstallation {
            path: cli_path.clone(),
            version: String::new(),
            location: "common_location",
        };
        let paths = |observed: &[ObservedInstallation]| {
            observed
                .iter()
                .map(|item| item.path.clone())
                .collect::<Vec<_>>()
        };

        // 桌面版和 CLI 都在：只剩桌面版，没有可挑的。
        let both = with_codex_cli(vec![app.clone()], vec![cli.clone()]);
        assert_eq!(paths(&both), std::slice::from_ref(&app.path));
        let projected = projections("codex_desktop", &both);
        assert_eq!(projected.len(), 1);
        assert!(projected[0].recommended);
        assert!(!projected[0].terminal);

        // 只装了 CLI：照样能一键接。
        let only_cli = with_codex_cli(Vec::new(), vec![cli.clone()]);
        assert_eq!(paths(&only_cli), std::slice::from_ref(&cli_path));

        // 两份桌面版是两个真的不同的应用，还是要挑；CLI 不掺进来。
        let two_apps = with_codex_cli(vec![app.clone(), user_app.clone()], vec![cli.clone()]);
        assert_eq!(paths(&two_apps), [app.path.clone(), user_app.path.clone()]);

        // 桌面版那份已经不在了（卸载、挪走）：不算能用，CLI 补上，总数不超上限。
        let gone = ObservedInstallation {
            path: directory.join("Removed.app"),
            version: "1".into(),
            location: "applications",
        };
        let many_cli: Vec<_> = (0..MAX_INSTALLATIONS).map(|_| cli.clone()).collect();
        let fallback = with_codex_cli(vec![gone], many_cli);
        assert_eq!(fallback.len(), MAX_INSTALLATIONS);
        assert!(fallback.iter().any(|item| item.path == cli_path));

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn two_usable_bundles_still_require_a_choice() {
        let directory = common::temporary_working_directory("two-usable").unwrap();
        let first = directory.join("Claude.app");
        let second = directory.join("Claude-2.app");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let observed = vec![
            ObservedInstallation {
                path: first,
                version: "1.0".into(),
                location: "applications",
            },
            ObservedInstallation {
                path: second,
                version: "0.9".into(),
                location: "user_applications",
            },
        ];
        assert_eq!(
            observed
                .iter()
                .filter(|item| can_attempt("claude_desktop", item))
                .count(),
            2
        );
        // Exactly one is recommended, so the picker has a default to land on.
        let projected = projections("claude_desktop", &observed);
        assert_eq!(
            projected
                .iter()
                .filter(|installation| installation.recommended)
                .count(),
            1
        );
        // And the two options are now told apart by something real.
        assert_ne!(projected[0].label, projected[1].label);
        assert!(projected[0].label.contains("Claude.app"));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cline_in_an_editor_is_reported_but_only_the_command_line_can_be_connected() {
        let directory = common::temporary_working_directory("cline-by-hand").unwrap();
        let cli = directory.join("cline");
        std::fs::write(&cli, b"#!/bin/sh\n").unwrap();
        let extension = directory.join("saoudrizwan.claude-dev-4.1.27");
        std::fs::create_dir(&extension).unwrap();
        let in_editor = ObservedInstallation {
            path: extension,
            version: String::new(),
            location: "extension",
        };
        let command_line = ObservedInstallation {
            path: cli,
            version: String::new(),
            location: "path",
        };
        assert!(!can_attempt("cline", &in_editor));
        assert!(can_attempt("cline", &command_line));

        assert!(only_in_editor("cline", std::slice::from_ref(&in_editor)));
        assert!(!only_in_editor("cline", &[]));
        // 命令行也在：照常一键接，扩展不拿来接入。
        let both = [command_line, in_editor];
        assert!(!only_in_editor("cline", &both));
        let projected = projections("cline", &both);
        assert_eq!(
            projected
                .iter()
                .map(|item| (item.supported, item.recommended))
                .collect::<Vec<_>>(),
            [(true, true), (false, false)]
        );
        // 别的应用没有这种状态。
        assert!(!only_in_editor("opencode", &both[1..]));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn labels_show_a_path_without_the_account_name() {
        let home = Path::new("/Users/zxg");
        assert_eq!(
            display_path(Path::new("/Users/zxg/Applications/Claude.app"), Some(home)),
            "~/Applications/Claude.app"
        );
        // Outside the home directory there is no account name to hide.
        assert_eq!(
            display_path(Path::new("/Applications/Claude.app"), Some(home)),
            "/Applications/Claude.app"
        );
        // A long path keeps the tail, which is the part that differs.
        let deep = Path::new(
            "/Users/zxg/Library/Application Support/some/very/deeply/nested/vendor/tree/claude",
        );
        let shown = display_path(deep, Some(home));
        assert!(shown.chars().count() <= 64, "{shown}");
        assert!(shown.ends_with("tree/claude"), "{shown}");
        // The renderer rejects control and bidi characters; dropping them here
        // keeps one oddly named folder from discarding the whole entry.
        let hostile = Path::new("/Applications/Cl\u{202e}aude.app");
        assert_eq!(
            display_path(hostile, Some(home)),
            "/Applications/Claude.app"
        );
        // The frontend bounds `label` at 100 code points; the location prefix
        // plus a 64-character path has to stay under that — in every language.
        for language in [
            crate::ui_language::Language::Zh,
            crate::ui_language::Language::En,
        ] {
            for location in [
                "path",
                "common_location",
                "applications",
                "user_applications",
                "local_app_data",
                "program_files",
                "unknown",
            ] {
                assert!(
                    location_label_in(language, location).chars().count() + 3 + 64 <= 100,
                    "label must fit the IPC contract: {language:?} {location}"
                );
            }
        }
    }

    #[test]
    fn location_labels_follow_the_interface_language() {
        // The picker shows this text verbatim, so it is the one place the
        // native side must not answer in Chinese to an English interface.
        use crate::ui_language::Language;
        assert_eq!(location_label_in(Language::Zh, "applications"), "系统应用");
        assert_eq!(
            location_label_in(Language::En, "applications"),
            "System app"
        );
        assert_eq!(location_label_in(Language::En, "path"), "System PATH");
        assert_eq!(
            location_label_in(Language::En, "user_applications"),
            "User app"
        );
        assert_eq!(location_label_in(Language::En, "nonsense"), "This computer");
        for location in [
            "path",
            "common_location",
            "local_app_data",
            "program_files",
            "x",
        ] {
            assert!(
                location_label_in(Language::En, location).is_ascii(),
                "{location}"
            );
        }
    }

    #[test]
    fn discovered_codex_desktop_does_not_require_an_unused_bundled_cli() {
        let directory = common::temporary_working_directory("codex-without-cli").unwrap();
        let app = directory.join("Codex.app");
        std::fs::create_dir(&app).unwrap();
        let installation = ObservedInstallation {
            path: app,
            version: String::new(),
            location: "applications",
        };
        assert!(can_attempt("codex_desktop", &installation));
        assert!(projections("codex_desktop", &[installation])[0].supported);
        assert!(!directory
            .join("Codex.app/Contents/Resources/codex")
            .exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn catalog_credential() -> ToolCredential {
        let route = |model: &str| tool_credentials::ToolModelRoute {
            model_id: model.into(),
            billing_group: "default".into(),
            origin: "https://yeschoy.com".into(),
            api_key: "synthetic-test-key-only".into(),
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
        };
        ToolCredential {
            pasted_key: false,
            api_key: "synthetic-test-key-only".into(),
            origin: "https://yeschoy.com".into(),
            model_id: "test-model".into(),
            local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models: vec![route("test-model"), route("other-model")],
        }
    }

    /// 接入时缺了默认型号的格式，Claude Code 和 Codex 不能猜一个写进去。
    /// 检查在碰任何文件之前，所以这里给一个不存在的家目录也安全。
    #[test]
    fn claude_code_and_codex_refuse_a_missing_or_foreign_transport() {
        let home = Path::new("/nonexistent-yeschoy-home");
        let credential = catalog_credential();
        let codex = Some(ModelTransport::Codex(
            tool_credentials::CodexTransport::DirectResponses,
        ));
        let claude = Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic));
        for (tool, transport) in [
            (ToolId::ClaudeCode, None),
            (ToolId::ClaudeCode, codex),
            (ToolId::CodexDesktop, None),
            (ToolId::CodexDesktop, claude),
        ] {
            assert_eq!(
                prepare_catalog(home, tool, &credential, transport, None).err(),
                Some(AdapterFailure::ConfigurationFailed("invalid_request")),
                "{tool:?}"
            );
        }
    }

    /// 接入写下的配置，「打开使用」前的检查必须认：两边走的是同一处分派。
    #[cfg(target_os = "macos")]
    #[test]
    fn what_activation_writes_is_what_the_open_check_accepts() {
        let home = common::temporary_working_directory("prepare-catalog-roundtrip").unwrap();
        let credential = catalog_credential();
        assert!(validate_settings(&home, "claude_desktop", &credential).is_err());
        let mut prepared =
            prepare_catalog(&home, ToolId::ClaudeDesktop, &credential, None, None).unwrap();
        assert!(!prepared.changes().is_empty());
        prepared.commit().unwrap();
        assert!(validate_settings(&home, "claude_desktop", &credential).is_ok());
        let mut other = catalog_credential();
        other.local_gateway_token = Some(format!("ycg-{}", "b".repeat(64)));
        assert!(validate_settings(&home, "claude_desktop", &other).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }

    /// 守卫：每个适配器的声明与 `tool_registry` 互相一致。
    /// - 转发桥端口落在 15728..=15739、互不重复、不是退役端口 15722 / 15730
    /// - `desktop()` 与注册表的桌面属性、macOS bundle id 双向一致
    /// - `helper_served` 与 `recovery().follower()` 双向一致
    /// - 环境变量都是合法的大写 ASCII 键且不包含 `PATH`
    /// - 交付方式、安装引导链接均合法
    #[test]
    fn adapter_declarations_are_consistent() {
        let mut used_ports = std::collections::BTreeMap::<u16, ToolId>::new();
        for spec in TOOLS {
            let item = adapter(spec.id);
            assert_eq!(item.id(), spec.id, "adapter id mismatch for {}", spec.slug);

            if let Some(runtime) = item.runtime() {
                if let Some(port) = runtime.port() {
                    assert!(
                        (15728..=15739).contains(&port),
                        "{}: port {port} outside 15728..=15739",
                        spec.slug
                    );
                    assert!(
                        !matches!(port, 15722 | 15730),
                        "{}: port {port} is a retired gateway port",
                        spec.slug
                    );
                    assert!(
                        used_ports.insert(port, spec.id).is_none(),
                        "{}: duplicate port {port}",
                        spec.slug
                    );
                }
            }

            assert_eq!(
                item.desktop().is_some(),
                spec.id.is_desktop(),
                "{}: desktop() must match Install::Desktop",
                spec.slug
            );
            if let Some(desktop) = item.desktop() {
                assert_eq!(desktop.tool, spec.id, "{}", spec.slug);
                assert_eq!(
                    desktop.macos_bundle_id(),
                    match spec.install {
                        Install::Desktop { macos_bundle_id } => macos_bundle_id,
                        _ => unreachable!(),
                    },
                    "{}: macOS bundle id mismatch",
                    spec.slug
                );
                assert!(!desktop.macos_app_names.is_empty(), "{}", spec.slug);
                let mut seen_bundles =
                    std::collections::BTreeSet::from([desktop.macos_bundle_id()]);
                for &extra in desktop.macos_extra_bundle_ids {
                    assert!(!extra.is_empty(), "{}: empty extra bundle id", spec.slug);
                    assert!(
                        seen_bundles.insert(extra),
                        "{}: duplicate macOS bundle id {extra}",
                        spec.slug
                    );
                }
                assert!(!desktop.windows.executables.is_empty(), "{}", spec.slug);
                assert!(!desktop.windows.picker_filter.is_empty(), "{}", spec.slug);
            }

            assert_eq!(
                spec.direct,
                item.runtime().and_then(|r| r.port()).is_none(),
                "{}: ToolSpec.direct must match absence of a local HTTP bridge port",
                spec.slug
            );
            assert_eq!(
                spec.terminal,
                matches!(item.handoff(), Handoff::Terminal(_)),
                "{}: ToolSpec.terminal must match Handoff::Terminal",
                spec.slug
            );

            assert_eq!(
                item.recovery().follower().is_some(),
                spec.helper_served,
                "{}: recovery().follower() must match ToolSpec.helper_served",
                spec.slug
            );

            for &var in item.env_vars() {
                assert_ne!(var, "PATH", "{}: PATH is always probed by base", spec.slug);
                assert!(
                    !var.is_empty()
                        && var
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                    "{}: invalid env var {var:?}",
                    spec.slug
                );
            }

            match item.handoff() {
                Handoff::Terminal(terminal) => {
                    assert!(
                        matches!(spec.install, Install::Cli { .. }),
                        "{}: Terminal handoff requires Install::Cli",
                        spec.slug
                    );
                    assert!(!terminal.attempts.is_empty(), "{}", spec.slug);
                }
                Handoff::DesktopApp | Handoff::OpenUnlessRunning => {
                    assert!(item.desktop().is_some(), "{}", spec.slug);
                }
                Handoff::DesktopOrTerminal(terminal) => {
                    assert!(item.desktop().is_some(), "{}", spec.slug);
                    assert!(!terminal.attempts.is_empty(), "{}", spec.slug);
                }
                Handoff::DshWeb => {
                    assert_eq!(spec.id, ToolId::DshWeb);
                }
                Handoff::CursorApp => {
                    assert_eq!(spec.id, ToolId::Cursorpp);
                    assert!(
                        matches!(spec.install, Install::ConfigFolder),
                        "{}",
                        spec.slug
                    );
                }
                Handoff::Nothing => {
                    assert!(
                        matches!(spec.install, Install::ConfigFolder),
                        "{}",
                        spec.slug
                    );
                }
            }

            if let Some(guide) = item.install_guide() {
                assert!(guide.hub.starts_with("https://"), "{}", spec.slug);
                for pkg in guide.packages {
                    assert!(
                        matches!(pkg.os, "macos" | "windows" | "linux"),
                        "{}: invalid package os {}",
                        spec.slug,
                        pkg.os
                    );
                    assert!(pkg.url.starts_with("https://"), "{}", spec.slug);
                }
            }
        }
    }

    #[test]
    fn opencode_go_is_offered_where_the_session_mark_can_be_sent() {
        for tool in [
            "opencode",
            "codex_desktop",
            "claude_desktop",
            "claude_code",
            "pi",
            "cline",
            "hermes",
            "openclaw",
        ] {
            assert!(preset_allows_tool("https://opencode.ai", tool), "{tool}");
        }
        // 直连厂商且没有自定义请求头的应用，桥补不上会话标记。
        for tool in ["workbuddy", "dsh_desktop", "dsh_web", "cursorpp", "zcode"] {
            assert!(!preset_allows_tool("https://opencode.ai", tool), "{tool}");
        }
        assert!(preset_allows_tool(
            "https://api.deepseek.com",
            "claude_code"
        ));
        assert!(preset_allows_tool(
            "https://relay.example.com",
            "codex_desktop"
        ));
    }
}
