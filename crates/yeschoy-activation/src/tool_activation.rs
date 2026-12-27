use crate::net_route::SendWithFallback;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    account_v2::{
        activation_line_id_is_valid, ensure_session_epoch, line_id_for_station_connect_origin,
        native_account_json, native_session_access, native_session_epoch, AccountV2State,
        ModelBinding, NativeSessionFailure,
    },
    claude_bridge::ClaudeTransport,
    connection_recovery::{self, Receipt, Store},
    connectivity_core::request_id_is_valid,
    events::{self, EventSink},
    shutdown_coordinator,
    tool_adapters::{
        self, codex_desktop, desktop_lifecycle, dsh_web, AdapterFailure, ModelTransport,
        PreparedChange, ResolvedInstallation,
    },
    tool_credentials::{self, CredentialFailure, ToolCredential, ToolModelRoute},
    tool_registry::{ToolId, SLUGS, TOKEN_NAME_PREFIX},
};

/// 中转列表接口一页最多给 100 条（`common.GetPageQuery` 封顶），要多也没用。
const TOKEN_PAGE_SIZE: usize = 100;
/// 最多翻这么多页。中转默认每用户 1000 把密钥，20 页绰绰有余；真有账户超过
/// 这个数，后面的就当没有 —— 宁可多铸一把，也不在接入路径上无限翻页。
const TOKEN_PAGE_LIMIT: usize = 20;
pub use crate::ACTIVATION_LOCK;
const ACTIVATION_PROGRESS_EVENT: &str = "yeschoy://activation-progress";
const ACTIVATION_PROGRESS_TOTAL: u8 = 7;
const CONNECTION_LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
// Match the renderer's existing inspection budget, including lock wait and I/O.
const CONNECTION_INSPECTION_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct ActivationOperationState {
    active: StdMutex<HashMap<String, Arc<ActivationCancellation>>>,
}

#[derive(Default)]
struct ActivationCancellation {
    requested: AtomicBool,
}

impl ActivationCancellation {
    fn request(&self) {
        self.requested.store(true, Ordering::Release);
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }
}

struct ActivationRegistration<'a> {
    request_id: String,
    cancellation: Arc<ActivationCancellation>,
    state: &'a ActivationOperationState,
}

impl Drop for ActivationRegistration<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.state.active.lock() {
            let current = active.get(&self.request_id);
            if current.is_some_and(|value| Arc::ptr_eq(value, &self.cancellation)) {
                active.remove(&self.request_id);
            }
        }
    }
}

impl ActivationOperationState {
    fn begin(&self, request_id: &str) -> Result<ActivationRegistration<'_>, ()> {
        let cancellation = Arc::new(ActivationCancellation::default());
        let mut active = self.active.lock().map_err(|_| ())?;
        // There is one shared activation/configuration transaction. Reject a
        // second click immediately instead of queueing it behind the native
        // lock and making the renderer look frozen.
        if !active.is_empty() {
            return Err(());
        }
        active.insert(request_id.to_owned(), cancellation.clone());
        Ok(ActivationRegistration {
            request_id: request_id.to_owned(),
            cancellation,
            state: self,
        })
    }

    fn cancel(&self, request_id: &str) -> Result<bool, ()> {
        let active = self.active.lock().map_err(|_| ())?;
        Ok(active.get(request_id).is_some_and(|value| {
            value.request();
            true
        }))
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActivationProgress {
    request_id: String,
    tool_id: String,
    stage: &'static str,
    completed_steps: u8,
    total_steps: u8,
}

fn emit_activation_progress(
    events: &dyn EventSink,
    request: &ToolActivationRequest,
    stage: &'static str,
    completed_steps: u8,
) {
    if events::emit(
        events,
        ACTIVATION_PROGRESS_EVENT,
        &ActivationProgress {
            request_id: request.request_id.clone(),
            tool_id: request.tool_id.clone(),
            stage,
            completed_steps,
            total_steps: ACTIVATION_PROGRESS_TOTAL,
        },
    )
    .is_err()
    {
        log::warn!("tool_activation stage=progress_emit_failed");
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivationCancelRequest {
    request_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationCancelResponse {
    request_id: String,
    status: &'static str,
}

pub fn activation_cancel(
    state: &ActivationOperationState,
    request: ActivationCancelRequest,
) -> Result<ActivationCancelResponse, String> {
    if !request_id_is_valid(&request.request_id) {
        return Err("invalid_activation_cancel_request".into());
    }
    let found = state
        .cancel(&request.request_id)
        .map_err(|_| "activation_state_unavailable")?;
    Ok(ActivationCancelResponse {
        request_id: request.request_id,
        status: if found {
            "cancel_requested"
        } else {
            "not_found"
        },
    })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolActivationRequest {
    request_id: String,
    line_id: String,
    tool_id: String,
    model_id: String,
    installation_id: String,
    billing_group: String,
    #[serde(default)]
    models: Option<Vec<ModelBinding>>,
    #[serde(default)]
    installation_job_id: Option<String>,
    #[serde(default)]
    restart_running_app: bool,
    /// 单独一个标志，不复用 `restart_running_app`。
    ///
    /// 同意「重启应用」和同意「挪走我的 claude.ai 登录态」是两件事。合成一个
    /// 的话，用户为了换模型点了重启，就顺带默许了动他的账号凭据 —— 这个仓库
    /// 里有专门的测试防止这种隐式同意（ru056），不能在这里破例。
    #[serde(default)]
    displace_claude_login: bool,
    /// 可选：接入 Codex / Claude Code 时顺带注入生图 MCP 的默认模型与分组列表。
    #[serde(default)]
    image_mcp: Option<crate::image_mcp_activation::AutoImageMcpInput>,
}

impl ToolActivationRequest {
    fn bindings(&self) -> Vec<ModelBinding> {
        self.models.clone().unwrap_or_else(|| {
            vec![ModelBinding {
                model_id: self.model_id.clone(),
                billing_group: self.billing_group.clone(),
            }]
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolActivationProjection {
    request_id: String,
    schema_version: u8,
    status: &'static str,
    tool_id: String,
    model_id: String,
    billing_group: String,
    observed_at_epoch_ms: u64,
    reason_code: &'static str,
    models: Vec<ModelBinding>,
    /// 这次没写进应用的模型，以及每个是因为什么。
    ///
    /// 一个计费分组铸不出密钥时不再拖垮整单（见 `securing_access` 那个循环），
    /// 但界面必须说得出少了谁 —— 否则用户看到「接入完成」，而列表里那个模型
    /// 其实不能用，比直接失败还糟。
    skipped: Vec<SkippedBinding>,
    /// 顺带注入生图 MCP 的结果：`none`（未请求）、`connected`（已注入）、`failed`（注入失败，主接入不受影响）。
    image_mcp: &'static str,
}

/// 被跳过的一个绑定，带上它自己的原因码。
///
/// 原因码是常量，和失败投影里的 `reason_code` 同一套，所以界面能复用既有文案。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedBinding {
    model_id: String,
    billing_group: String,
    reason_code: &'static str,
}

impl ToolActivationProjection {
    fn new(
        request: &ToolActivationRequest,
        status: &'static str,
        reason_code: &'static str,
    ) -> Self {
        Self {
            request_id: request.request_id.clone(),
            // 6：新增 `imageMcp`（生图 MCP 联动结果）。渲染层的 `exactKeys` 要求键集
            // 完全一致，所以加字段必须升版本，不能在旧版本上悄悄多带一个键。
            schema_version: 6,
            status,
            tool_id: request.tool_id.clone(),
            model_id: request.model_id.clone(),
            billing_group: request.billing_group.clone(),
            observed_at_epoch_ms: now_epoch_ms(),
            reason_code,
            models: request.bindings(),
            skipped: Vec::new(),
            image_mcp: "none",
        }
    }

    /// 挡住整单的那个绑定，通过 `skipped` 传出去，**不动 `model_id`**。
    ///
    /// 第一版是把投影的 `model_id`/`billing_group` 改写成出错的那个绑定 ——
    /// 看着直接，但渲染层有一条反伪造检查：`result.modelId !== input.modelId`
    /// 就整个拒收。于是用户拿到的不是「是 glm-5.3-flash 挡住了」，而是更糟的
    /// 「暂时无法确认接入结果」。投影的 `model_id` 是「这次请求的主语」，是契约，
    /// 不能借用来表达别的意思。界面自己从 `skipped` 里找那一个。
    fn with_skipped(mut self, skipped: Vec<SkippedBinding>) -> Self {
        self.skipped = skipped;
        self
    }

    fn with_image_mcp(mut self, image_mcp: &'static str) -> Self {
        self.image_mcp = image_mcp;
        self
    }
}

#[derive(Clone, Copy, Debug)]
enum ActivationFailure {
    SignedOut,
    /// Nothing produces these two any more. Both gates were withdrawn -- the
    /// model one in `1b3fb135`, the billing group one here -- because both
    /// judged a model unusable from an absent or unreliable declaration. The
    /// variants stay only so the renderer keeps its recovery copy for an older
    /// native binary; do not reach for them to add a gate back without a
    /// signal you can trust. See docs/model-gate-withdrawn.md.
    UnsupportedModel,
    ServerUnavailable,
    Adapter(AdapterFailure),
    ConfigurationFailed(&'static str),
}

impl ActivationFailure {
    fn projection(self, request: &ToolActivationRequest) -> ToolActivationProjection {
        match self {
            Self::SignedOut => ToolActivationProjection::new(request, "signed_out", "signed_out"),
            Self::UnsupportedModel => {
                ToolActivationProjection::new(request, "unsupported_model", "model_not_available")
            }
            Self::ServerUnavailable => {
                ToolActivationProjection::new(request, "server_unavailable", "server_unavailable")
            }
            Self::Adapter(error) => match error {
                AdapterFailure::ToolNotFound => {
                    ToolActivationProjection::new(request, "tool_not_found", "tool_not_found")
                }
                AdapterFailure::MultipleInstallations => ToolActivationProjection::new(
                    request,
                    "multiple_installations",
                    "installation_selection_required",
                ),
                AdapterFailure::MissingRuntime => ToolActivationProjection::new(
                    request,
                    "missing_runtime",
                    "required_runtime_not_found",
                ),
                AdapterFailure::UnsupportedProfile => ToolActivationProjection::new(
                    request,
                    "unsupported_profile",
                    "profile_not_supported",
                ),
                AdapterFailure::ExternalOverride => ToolActivationProjection::new(
                    request,
                    "external_override",
                    "higher_precedence_override",
                ),
                AdapterFailure::SecureStorageUnavailable => ToolActivationProjection::new(
                    request,
                    "secure_storage_unavailable",
                    "secure_storage_unavailable",
                ),
                AdapterFailure::ConfigurationFailed(reason) => {
                    ToolActivationProjection::new(request, "configuration_failed", reason)
                }
                AdapterFailure::LaunchFailed => {
                    ToolActivationProjection::new(request, "launch_failed", "tool_launch_failed")
                }
                AdapterFailure::LaunchError(reason) => {
                    ToolActivationProjection::new(request, "launch_failed", reason)
                }
            },
            Self::ConfigurationFailed(reason) => {
                ToolActivationProjection::new(request, "configuration_failed", reason)
            }
        }
    }
}

struct TokenLease {
    id: u64,
    key: String,
    created: bool,
    /// 这次接入原地改过型号列表的密钥：存着改动前的完整内容，收回时 PUT 回去。
    updated: Option<Value>,
    retire_after_commit: Vec<u64>,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn bounded_plain_text(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.chars().count() <= maximum
        && !value.chars().any(|character| {
            character.is_control()
                || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

mod configure;
mod connections;
mod models;
mod pasted_key;
mod protocol;
mod tokens;

pub use connections::restore_connection_for_exit;
use connections::*;
pub(crate) use connections::{inspect_on_worker, needs_background};
use models::*;
use tokens::*;

fn request_is_valid(request: &ToolActivationRequest) -> bool {
    request_id_is_valid(&request.request_id)
        && activation_line_id_is_valid(&request.line_id)
        // 退役的应用（DSH 网页版）只能还原，不接受新接入。
        && ToolId::from_slug(&request.tool_id).is_some_and(|tool| tool.spec().accepts_new)
        && bounded_plain_text(&request.model_id, 200)
        && bounded_plain_text(&request.billing_group, 128)
        && request.billing_group != "auto"
        && valid_model_bindings(
            &request.bindings(),
            &request.model_id,
            &request.billing_group,
        )
        && request.installation_id.len() <= 128
        && request
            .installation_job_id
            .as_ref()
            .is_none_or(|id| request_id_is_valid(id))
        && request
            .installation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        && (!request.restart_running_app || desktop_lifecycle::requires_reload(&request.tool_id))
}

fn valid_model_bindings(models: &[ModelBinding], default: &str, group: &str) -> bool {
    let mut ids = std::collections::HashSet::new();
    !models.is_empty()
        && models.len() <= 200
        && models.iter().all(|m| {
            bounded_plain_text(&m.model_id, 200)
                && !m.model_id.contains(',')
                && bounded_plain_text(&m.billing_group, 128)
                && m.billing_group != "auto"
                && ids.insert(m.model_id.as_str())
        })
        && models
            .iter()
            .any(|m| m.model_id == default && m.billing_group == group)
}

/// 本机转发和桥各自的运行状态。Tauri 分别注入，接入、打开和回滚用的是同一组。
pub(crate) use tool_adapters::RuntimeHandles as Runtimes;

/// 起这个应用要连的本机转发，没有就什么都不做。接入在配置落盘之后调，
/// 「打开使用」在拉起应用之前调：应用发出第一个请求时，监听必须已经在了。
pub(crate) async fn start_runtime(
    tool: ToolId,
    credential: &ToolCredential,
    runtimes: Runtimes<'_>,
) -> Result<(), AdapterFailure> {
    if let Some(runtime) = tool_adapters::adapter(tool).runtime() {
        runtime.start(credential, runtimes).await?;
    }
    Ok(())
}

/// 把接好的应用打开。接入的最后一步和「打开使用」按钮共用这一个入口。
pub(crate) async fn open_configured_adapter(
    tool: ToolId,
    installation: &ResolvedInstallation,
    credential: &ToolCredential,
    dsh_runtime: &dsh_web::DshRuntimeState,
) -> Result<(), AdapterFailure> {
    match tool_adapters::adapter(tool).handoff() {
        tool_adapters::Handoff::Terminal(spec) => {
            let home = crate::platform::user_home()
                .ok_or(AdapterFailure::ConfigurationFailed("home_unavailable"))?;
            tool_adapters::terminal_launch::launch_async(installation, spec, &home).await
        }
        tool_adapters::Handoff::DesktopOrTerminal(spec)
            if codex_desktop::is_cli_installation(&installation.path) =>
        {
            let home = crate::platform::user_home()
                .ok_or(AdapterFailure::ConfigurationFailed("home_unavailable"))?;
            tool_adapters::terminal_launch::launch_async(installation, spec, &home).await
        }
        tool_adapters::Handoff::DesktopApp | tool_adapters::Handoff::DesktopOrTerminal(_) => {
            tool_adapters::launch_desktop(tool.slug(), &installation.path)
        }
        tool_adapters::Handoff::DshWeb => {
            dsh_web::open_existing(dsh_runtime, installation, credential).await
        }
        tool_adapters::Handoff::OpenUnlessRunning => {
            desktop_lifecycle::open_unless_running(tool.slug(), &installation.path).await
        }
        tool_adapters::Handoff::CursorApp => {
            tokio::task::spawn_blocking(tool_adapters::cursorpp::launch_cursor)
                .await
                .map_err(|_| AdapterFailure::LaunchError("desktop_launch_start_failed"))?
        }
        tool_adapters::Handoff::Nothing => Ok(()),
    }
}

async fn stop_helper_runtime(tool: &str, runtimes: Runtimes<'_>) {
    if let Some(runtime) =
        ToolId::from_slug(tool).and_then(|id| tool_adapters::adapter(id).runtime())
    {
        runtime.stop(runtimes).await;
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivationTargetScanRequest {
    request_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationTargetScanResponse {
    request_id: String,
    schema_version: u8,
    platform: &'static str,
    targets: Vec<tool_adapters::TargetProjection>,
}

pub async fn activation_targets_scan(
    request: ActivationTargetScanRequest,
) -> Result<ActivationTargetScanResponse, String> {
    if !request_id_is_valid(&request.request_id) {
        return Err("invalid_activation_target_scan".into());
    }
    Ok(ActivationTargetScanResponse {
        request_id: request.request_id,
        schema_version: 1,
        platform: crate::tool_discovery::platform_name(),
        targets: tool_adapters::scan_targets().await,
    })
}

pub async fn activation_configure(
    events: &dyn EventSink,
    activation_state: &ActivationOperationState,
    account_state: &AccountV2State,
    installation_state: &crate::app_installation::AppInstallationState,
    runtimes: Runtimes<'_>,
    request: ToolActivationRequest,
) -> Result<ToolActivationProjection, String> {
    let tool = match ToolId::from_slug(&request.tool_id) {
        Some(tool) if request_is_valid(&request) => tool,
        _ => return Err("invalid_tool_activation_request".into()),
    };
    let registration = activation_state
        .begin(&request.request_id)
        .map_err(|_| "activation_already_running")?;
    Ok(configure::run(
        events,
        &request,
        tool,
        &registration.cancellation,
        account_state,
        installation_state,
        runtimes,
    )
    .await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionRequest {
    request_id: String,
    operation: String,
    tool_id: String,
    /// PRD 9.1: deleting a tool's local configuration must separately ask
    /// whether its dedicated keys are revoked too. Older frontends omit the
    /// field and keep the historical revoke-by-default behavior.
    revoke_tokens: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProjection {
    tool_id: String,
    state: &'static str,
    model_id: String,
    line_id: String,
    billing_group: String,
    updated_at_epoch_ms: u64,
    restore_mode: &'static str,
    requires_background: bool,
    reason_code: &'static str,
    models: Vec<ModelBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_request: Option<crate::request_diagnostics::RequestObservation>,
}

impl ConnectionProjection {
    fn empty(tool: &str) -> Self {
        Self {
            tool_id: tool.into(),
            state: "not_connected",
            model_id: String::new(),
            line_id: String::new(),
            billing_group: String::new(),
            updated_at_epoch_ms: 0,
            restore_mode: "none",
            requires_background: false,
            reason_code: "not_connected",
            models: vec![],
            last_request: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionResponse {
    request_id: String,
    schema_version: u8,
    status: &'static str,
    connections: Vec<ConnectionProjection>,
    reason_code: &'static str,
}

pub async fn connection_manage(
    account_state: &AccountV2State,
    runtimes: Runtimes<'_>,
    request: ConnectionRequest,
) -> Result<ConnectionResponse, String> {
    if !request_id_is_valid(&request.request_id)
        || !matches!(request.operation.as_str(), "inspect" | "restore")
        || !(ToolId::from_slug(&request.tool_id).is_some()
            || (request.operation == "inspect" && request.tool_id.is_empty()))
    {
        return Err("invalid_connection_request".into());
    }
    let permit = shutdown_coordinator::global()
        .admit_operation()
        .map_err(|_| "assistant_shutting_down")?;
    if request.operation == "inspect" {
        let started = std::time::Instant::now();
        let result = permit
            .cancel_safe(inspect_on_worker(
                &ACTIVATION_LOCK,
                CONNECTION_INSPECTION_TIMEOUT,
                || {
                    let store = Store::open(false);
                    inspect_connections(match &store {
                        Ok(store) => Ok(store.as_ref()),
                        Err(_) => Err(()),
                    })
                },
            ))
            .await
            .unwrap_or(Err("assistant_shutting_down"));
        let connections = result.map_err(|code| {
            // Never log raw storage errors, paths, account data or credentials.
            log::warn!(
                "connection_inspection request_id={} code={} elapsed_ms={}",
                request.request_id,
                code,
                started.elapsed().as_millis()
            );
            code.to_string()
        })?;
        for connection in connections.iter().filter(|c| c.state == "unavailable") {
            log::warn!(
                "connection_inspection request_id={} code=connection_partial_unavailable tool_id={} reason={}",
                request.request_id,
                connection.tool_id,
                connection.reason_code
            );
        }
        return Ok(ConnectionResponse {
            request_id: request.request_id,
            schema_version: 2,
            status: "ok",
            connections,
            reason_code: "local_state",
        });
    }
    let _guard = tokio::time::timeout(
        CONNECTION_LOCK_WAIT_TIMEOUT,
        permit.cancel_safe(ACTIVATION_LOCK.lock()),
    )
    .await
    .map_err(|_| "connection_operation_busy")?
    .map_err(|_| "assistant_shutting_down")?;
    let _process_guard = if request.operation == "restore" {
        Some(connection_recovery::operation_lock().map_err(|_| "connection_operation_busy")?)
    } else {
        None
    };
    let store = Store::open(request.operation == "restore");
    let mut status = "ok";
    let mut reason = "local_state";
    if request.operation == "restore" {
        let credential_for_cleanup = tool_credentials::load(&request.tool_id).ok();
        let session_epoch = native_session_epoch(account_state).ok();
        let result = (|| -> Result<bool, ()> {
            let store = store.as_ref().map_err(|_| ())?.as_ref().ok_or(())?;
            let record = store.load(&request.tool_id).map_err(|_| ())?;
            let mut record = match record {
                Some(record) => Some(record),
                None => legacy_recovery(store, &request.tool_id)?,
            };
            let mut kept = false;
            if let Some(record) = &mut record {
                record.pending = true;
                store.save(record).map_err(|_| ())?;
                kept = connection_recovery::restore_files(record).map_err(|failure| {
                    log::warn!(
                        "restore files failed tool={} failure={failure:?}",
                        request.tool_id
                    );
                })?;
                if request.tool_id == "codex_desktop" {
                    let home = crate::platform::user_home().ok_or(())?;
                    crate::codex_history_takeover::restore(&home).map_err(|_| ())?;
                }
                // 接入时挪走的 claude.ai 登录态搬回来。没接管过就什么都不做。
                if request.tool_id == "claude_code" {
                    crate::claude_login_takeover::restore().map_err(|_| ())?;
                }
                // 接入 Codex / Claude Code 时顺带注入的生图 MCP 一并按三方合并撤回（不动用户自己的其他 MCP）。
                if let Some(tool) = ToolId::from_slug(&request.tool_id) {
                    crate::image_mcp_activation::disconnect_client_for_tool_restore(tool);
                }
            }
            Ok(kept)
        })();
        if let Ok(kept) = result {
            // Stop only this helper-owned runtime, never the third-party app or
            // another provider. A running app may need to reopen its settings.
            let _ = permit
                .cancel_safe(async {
                    stop_helper_runtime(&request.tool_id, runtimes).await;
                })
                .await;
            // Remote key handling comes before the local credential cleanup:
            // when revocation is requested but cannot complete, the credential
            // and the pending receipt (already saved above) stay in place so
            // the restore action remains available as the retry entry.
            let revoke_tokens = request.revoke_tokens.unwrap_or(true);
            let token_cleanup_complete = if !revoke_tokens
                || credential_for_cleanup
                    .as_ref()
                    .is_some_and(|credential| credential.pasted_key)
            {
                // 用户自己粘贴的密钥不归我们吊销：站点上没有我们铸的东西。
                true
            } else {
                match (credential_for_cleanup.as_ref(), session_epoch) {
                    (Some(credential), Some(epoch)) => {
                        match native_session_access(
                            account_state,
                            &line_id_for_station_connect_origin(&credential.origin),
                            epoch,
                        )
                        .await
                        {
                            Ok((origin, access_token)) => {
                                revoke_owned_tool_tokens(
                                    &origin,
                                    &access_token,
                                    &request.tool_id,
                                    credential,
                                )
                                .await
                            }
                            Err(_) => false,
                        }
                    }
                    (None, _) => true,
                    _ => false,
                }
            };
            if revoke_tokens && !token_cleanup_complete {
                status = if kept {
                    "restored_with_changes"
                } else {
                    "restored"
                };
                reason = "local_settings_restored_token_cleanup_pending";
            } else {
                // Complete the local file/key transaction.
                let cleaned = tool_credentials::restore(&request.tool_id, None).is_ok()
                    && store
                        .as_ref()
                        .ok()
                        .and_then(|s| s.as_ref())
                        .is_some_and(|s| s.remove(&request.tool_id).is_ok());
                crate::request_diagnostics::clear(&request.tool_id);
                if cleaned {
                    status = if kept {
                        "restored_with_changes"
                    } else {
                        "restored"
                    };
                    reason = if !revoke_tokens {
                        "local_settings_restored_token_kept"
                    } else if kept {
                        "later_changes_preserved"
                    } else {
                        "local_settings_restored"
                    };
                } else {
                    status = "recovery_failed";
                    reason = "recovery_cleanup_failed";
                }
            }
        } else {
            status = "recovery_failed";
            reason = "recovery_not_completed";
        }
    }
    let connections = inspect_connections(match &store {
        Ok(store) => Ok(store.as_ref()),
        Err(_) => Err(()),
    });
    Ok(ConnectionResponse {
        request_id: request.request_id,
        schema_version: 2,
        status,
        connections,
        reason_code: reason,
    })
}

#[cfg(test)]
mod tests {
    use super::configure::*;
    use super::*;
    use crate::tool_registry::tool_for_token_name;

    #[tokio::test]
    async fn no_key_is_picked_while_the_last_plans_keys_are_still_being_removed() {
        // 换回原方案时，账户里那把旧密钥可能正要被后台删掉；这时去挑密钥会挑中它。
        let cleaning = DROPPED_GROUP_CLEANUP.lock().await;
        let api = NativeTokenApi {
            access_token: "session",
        };
        let picking = acquire_token(&api, "http://127.0.0.1:9", "claude_code", "flash", &[]);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), picking)
                .await
                .is_err(),
            "the account must not be read before the cleanup is done"
        );
        drop(cleaning);
    }

    #[test]
    fn switching_plans_gives_up_the_keys_of_the_groups_left_behind() {
        let route = |model: &str, group: &str| ToolModelRoute {
            model_id: model.into(),
            billing_group: group.into(),
            api_key: "sk-old".into(),
            origin: "https://station.example".into(),
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
        };
        let previous = ToolCredential {
            api_key: "sk-old".into(),
            origin: "https://station.example".into(),
            model_id: "a".into(),
            local_gateway_token: None,
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models: vec![route("a", "flash"), route("b", "default")],
            pasted_key: false,
        };
        let now = [ModelBinding {
            model_id: "a".into(),
            billing_group: "default".into(),
        }];

        let dropped = dropped_groups_credential(&previous, "https://station.example", &now)
            .expect("the flash group is no longer used");
        assert_eq!(
            dropped
                .models
                .iter()
                .map(|model| model.billing_group.as_str())
                .collect::<Vec<_>>(),
            ["flash"]
        );

        // 分组都还在用：没有要退的。
        let both = [
            now[0].clone(),
            ModelBinding {
                model_id: "a".into(),
                billing_group: "flash".into(),
            },
        ];
        assert!(dropped_groups_credential(&previous, "https://station.example", &both).is_none());
        // 换了站点：那些密钥在另一个账户里。
        assert!(dropped_groups_credential(&previous, "https://other.example", &now).is_none());
        // 用户自己粘贴的密钥不归我们退。
        let pasted = ToolCredential {
            pasted_key: true,
            ..previous.clone()
        };
        assert!(dropped_groups_credential(&pasted, "https://station.example", &now).is_none());
    }

    #[test]
    fn no_two_apps_share_a_token_code_or_label() {
        // 密钥归谁，看的就是名字里的这一截；两个应用用了同一个，一个就会把
        // 另一个的密钥当成自己的换掉、删掉。
        for name in [token_code, token_label] {
            let mut seen = std::collections::BTreeSet::new();
            for tool in SLUGS {
                assert!(seen.insert(name(tool)), "{tool} 的密钥名和别的应用撞了");
            }
        }
        assert_ne!(
            legacy_token_prefix("openclaw", "default"),
            legacy_token_prefix("opencode", "default")
        );
    }

    /// 只有 `Inconclusive` 才重问，而且问到有结论就停。
    ///
    /// 这条守的是这次改动的全部意义：探测结果是**落盘、之后不再探**的，
    /// 所以接入那一瞬间的一次网抖会让模型永久停在直连。不重问 = 没有第二次机会。
    ///
    /// 同时守「问到就停」—— 每一次探测都是一个真实请求，成功那次还会产生用量。
    /// 已经有结论还接着问，是白花用户的钱。
    /// 接入没成：桥要换回上一次的；没有上一次就停掉，端口让出来。
    #[tokio::test]
    async fn a_failed_switch_does_not_leave_the_bridge_on_the_new_routes() {
        const ADDRESS: &str = "127.0.0.1:15797";
        let credential = |origin: &str| ToolCredential {
            api_key: "sk-test".into(),
            origin: origin.into(),
            model_id: "glm-5.3".into(),
            local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models: Vec::new(),
            pasted_key: false,
        };
        let bridge = crate::local_bridge::LocalBridgeRuntime::new(
            ADDRESS,
            "/cline",
            crate::opencode_bridge::router,
        );
        bridge
            .start(credential("https://new.example"))
            .await
            .unwrap();

        let previous = credential("https://old.example");
        restore_bridge(&bridge, Some(previous.clone())).await;
        assert_eq!(bridge.serving().await, Some(previous.clone()));

        restore_bridge(&bridge, None).await;
        assert_eq!(bridge.serving().await, None);

        // 端口被别的程序占着：桥起不来，但这不是回滚失败，也不留下任何线路。
        let squatter = tokio::net::TcpListener::bind(ADDRESS).await.unwrap();
        restore_bridge(&bridge, Some(previous)).await;
        assert_eq!(bridge.serving().await, None);
        drop(squatter);
    }

    #[tokio::test]
    async fn an_inconclusive_probe_is_asked_again_but_a_clear_one_is_not() {
        use std::sync::atomic::{AtomicU8, Ordering};

        // `before` 次 503（归入 Inconclusive），之后 200。
        async fn stub(before: u8) -> (String, Arc<AtomicU8>) {
            let seen = Arc::new(AtomicU8::new(0));
            let counter = seen.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let router = axum::Router::new().route(
                "/v1/responses",
                axum::routing::post(move || {
                    let counter = counter.clone();
                    async move {
                        let n = counter.fetch_add(1, Ordering::SeqCst);
                        if n < before {
                            axum::http::StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            axum::http::StatusCode::OK
                        }
                    }
                }),
            );
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            (origin, seen)
        }

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        // 一问就有结论：只发一次，不多花一个请求。
        let (origin, seen) = stub(0).await;
        let (outcome, tries) = probe_until_conclusive(&client, &origin, "sk-x", "m", true).await;
        assert_eq!(outcome, ProbeOutcome::Accepted);
        assert_eq!(tries, 1);
        assert_eq!(seen.load(Ordering::SeqCst), 1, "有结论了还接着问");

        // 前两次抖动，第三次答上来 —— 正是要救的那种情况。
        let (origin, seen) = stub(2).await;
        let (outcome, tries) = probe_until_conclusive(&client, &origin, "sk-x", "m", true).await;
        assert_eq!(outcome, ProbeOutcome::Accepted, "重问之后应当拿到结论");
        assert_eq!(tries, 3);
        assert_eq!(seen.load(Ordering::SeqCst), 3);

        // 一直抖：问满上限就放弃，落回 Inconclusive（而不是当成「被拒绝」）。
        let (origin, seen) = stub(u8::MAX).await;
        let (outcome, tries) = probe_until_conclusive(&client, &origin, "sk-x", "m", true).await;
        assert_eq!(outcome, ProbeOutcome::Inconclusive);
        assert_eq!(tries, PROBE_ATTEMPTS);
        assert_eq!(seen.load(Ordering::SeqCst), PROBE_ATTEMPTS);
    }

    /// 探测结论 → 传输方式，**穷举**。
    ///
    /// 穷举而不是挑几个例子，是因为这张表的重点在于「只有一格会翻转」。
    /// 挑例子写，以后有人放宽某一格（比如让 `Inconclusive` 也走桥），
    /// 测试不会红。穷举会。
    ///
    /// 为什么必须偏向直连：错判成桥，是把一个原生说 Responses 的模型转一圈，
    /// 它真的 `encrypted_content` 被我们伪造的令牌换掉 —— **主动降级**；
    /// 错判成直连，是这个模型维持现状（本来就不能用）—— **不造成回退**。
    /// 两种错不对称。
    #[test]
    fn only_a_refused_responses_with_a_working_chat_moves_a_model_onto_the_bridge() {
        use tool_credentials::CodexTransport::{ChatBridge, DirectResponses};
        use ProbeOutcome::{Accepted, Inconclusive, Rejected};
        for responses in [Accepted, Rejected, Inconclusive] {
            for chat in [None, Some(Accepted), Some(Rejected), Some(Inconclusive)] {
                let expected = if responses == Rejected && chat == Some(Accepted) {
                    ChatBridge
                } else {
                    DirectResponses
                };
                assert_eq!(
                    transport_from_probes(responses, chat),
                    expected,
                    "responses={responses:?} chat={chat:?}"
                );
            }
        }
    }

    /// 网络层的三档归类。5xx 和网络错误必须落到 `Inconclusive` ——
    /// 归成 `Rejected` 的话，中转抖一下就会把模型永久切到桥上。
    ///
    /// 429 和 408 同理：它们是 4xx，却不是「这个协议不行」。十几个模型一起探
    /// 就会撞上中转的用户级限流，回的正是 429；把它读成拒绝，再碰上一次没被
    /// 限的 Chat 探测，模型就被**永久**钉到桥上，而用户什么都没做错。
    #[test]
    fn a_server_side_failure_is_never_read_as_a_protocol_refusal() {
        use ProbeOutcome::{Accepted, Inconclusive, Rejected};
        let outcome =
            |status: u16| probe_outcome_for(reqwest::StatusCode::from_u16(status).unwrap());
        for status in [200u16, 201, 204] {
            assert_eq!(outcome(status), Accepted, "{status}");
        }
        // 真正的拒绝：参数错、没授权、路由不认、渠道没配。
        for status in [400u16, 401, 403, 404, 422] {
            assert_eq!(outcome(status), Rejected, "{status}");
        }
        // 「问得太急」和「这次没等到」不是拒绝，得重问，且绝不能翻转路由。
        for status in [408u16, 429] {
            assert_eq!(outcome(status), Inconclusive, "{status}");
        }
        for status in [500u16, 502, 503, 504] {
            assert_eq!(outcome(status), Inconclusive, "{status}");
        }
    }

    /// Responses 被限流（429），Chat 通过 —— 结论必须是**留在直连**，不上桥。
    ///
    /// 这是 2026-09-21 复查出的那条：以前 429 → `Rejected`，于是发出 Chat 探测，
    /// Chat 恰好没被限、通过，`transport_from_probes(Rejected, Some(Accepted))`
    /// 就把模型钉到了桥上。全程走真实的 `probe_codex_transport`，用本地桩
    /// 回 429，钉住的是端到端的判定，不只是分类函数。
    #[tokio::test]
    async fn a_rate_limited_responses_probe_never_moves_a_model_onto_the_bridge() {
        use std::sync::atomic::{AtomicU8, Ordering};

        let chat_hits = Arc::new(AtomicU8::new(0));
        let chat_counter = chat_hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/responses",
                axum::routing::post(|| async { axum::http::StatusCode::TOO_MANY_REQUESTS }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(move || {
                    chat_counter.fetch_add(1, Ordering::SeqCst);
                    async { axum::http::StatusCode::OK }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let transport = probe_codex_transport(&client, &origin, "sk-x", "m").await;
        assert_eq!(
            transport,
            tool_credentials::CodexTransport::DirectResponses,
            "429 不是拒绝，不能因此上桥"
        );
        // 没有明确拒绝，就不该去问 Chat：那一探只在 Responses 被拒时才发。
        assert_eq!(chat_hits.load(Ordering::SeqCst), 0);
    }

    /// 探测用的站点桩：三个端点各回一个状态码，记下每个端点被问了几次，
    /// 以及 `/v1/messages` 那一探带的请求头。
    struct ProbedStation {
        origin: String,
        hits: Arc<std::sync::Mutex<Vec<&'static str>>>,
        messages_headers: Arc<std::sync::Mutex<Option<axum::http::HeaderMap>>>,
    }

    impl ProbedStation {
        async fn answering(messages: u16, responses: u16, chat: u16) -> Self {
            let hits = Arc::new(std::sync::Mutex::new(Vec::new()));
            let messages_headers = Arc::new(std::sync::Mutex::new(None));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let status = |code: u16| axum::http::StatusCode::from_u16(code).unwrap();
            let counted = |path: &'static str, code: u16| {
                let hits = hits.clone();
                axum::routing::post(move || {
                    hits.lock().unwrap().push(path);
                    async move { status(code) }
                })
            };
            let (seen, headers) = (hits.clone(), messages_headers.clone());
            let router = axum::Router::new()
                .route(
                    "/v1/messages",
                    axum::routing::post(move |sent: axum::http::HeaderMap| {
                        seen.lock().unwrap().push("/v1/messages");
                        *headers.lock().unwrap() = Some(sent);
                        async move { status(messages) }
                    }),
                )
                .route("/v1/responses", counted("/v1/responses", responses))
                .route(
                    "/v1/chat/completions",
                    counted("/v1/chat/completions", chat),
                );
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            Self {
                origin,
                hits,
                messages_headers,
            }
        }

        async fn probe(&self, model: &str) -> tool_credentials::CodexTransport {
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            probe_codex_transport(&client, &self.origin, "sk-x", model).await
        }

        fn asked(&self) -> Vec<&'static str> {
            self.hits.lock().unwrap().clone()
        }
    }

    /// Claude 系型号，站点收 Anthropic 格式：本机转成 Messages，不再问 Responses。
    ///
    /// 这条守的正是那个真实场景：站点的 `/v1/responses` 对 Claude 也回 200
    /// （它替 Codex 转了一道），照老规矩就永远停在直连上。
    #[tokio::test]
    async fn a_claude_model_the_station_takes_in_anthropic_format_is_converted_locally() {
        use tool_credentials::CodexTransport::MessagesBridge;
        let station = ProbedStation::answering(200, 200, 200).await;

        assert_eq!(station.probe("claude-fable-5").await, MessagesBridge);
        // 受理了就够了：一个型号只花一次探测请求。
        assert_eq!(station.asked(), ["/v1/messages"]);

        // 探测和桥发真实请求用的是同一套头，换一套探出来的结论不算数。
        let headers = station.messages_headers.lock().unwrap().clone().unwrap();
        assert_eq!(headers["x-api-key"], "sk-x");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert!(headers.get("authorization").is_none());
    }

    /// 别家的型号不问 `/v1/messages`：站点对它们也可能回 200（它什么都肯转），
    /// 但那不是它们上游说的格式，转过去只是多绕一圈。
    #[tokio::test]
    async fn only_claude_models_are_asked_about_the_anthropic_format() {
        use tool_credentials::CodexTransport::DirectResponses;
        let station = ProbedStation::answering(200, 200, 200).await;

        for model in ["gpt-5.6-sol", "kimi-k3", "deepseek-v4-pro"] {
            assert_eq!(station.probe(model).await, DirectResponses, "{model}");
        }
        assert_eq!(station.asked(), ["/v1/responses"; 3]);
    }

    /// 站点不收 Anthropic 格式的 Claude 型号：和这条规矩出现之前一模一样。
    ///
    /// 被拒就接着问 Responses；Responses 也被拒而 Chat 可用，照旧上 Chat 桥。
    #[tokio::test]
    async fn a_claude_model_refused_in_anthropic_format_is_probed_as_before() {
        use tool_credentials::CodexTransport::{ChatBridge, DirectResponses};

        let responses_only = ProbedStation::answering(404, 200, 200).await;
        assert_eq!(
            responses_only.probe("claude-fable-5").await,
            DirectResponses
        );
        assert_eq!(responses_only.asked(), ["/v1/messages", "/v1/responses"]);

        let chat_only = ProbedStation::answering(404, 404, 200).await;
        assert_eq!(chat_only.probe("claude-fable-5").await, ChatBridge);
        assert_eq!(
            chat_only.asked(),
            ["/v1/messages", "/v1/responses", "/v1/chat/completions"]
        );
    }

    /// `/v1/messages` 被限流不是受理：不能因此改路，照旧去问 Responses。
    #[tokio::test]
    async fn a_rate_limited_messages_probe_never_moves_a_model_onto_the_messages_bridge() {
        let station = ProbedStation::answering(429, 200, 200).await;
        assert_eq!(
            station.probe("claude-fable-5").await,
            tool_credentials::CodexTransport::DirectResponses
        );
        // 问不出结论会重问，但最后一定落到 Responses 那一探上。
        assert_eq!(station.asked().last(), Some(&"/v1/responses"));
    }

    /// 到点还没问出来的不等：先回来的照写，没回来的留着原样。
    #[tokio::test]
    async fn a_batch_of_probes_stops_at_its_budget_and_keeps_what_answered() {
        let started = std::time::Instant::now();
        let probes = (0..6usize)
            .map(|index| async move {
                if index != 0 {
                    std::future::pending::<()>().await;
                }
                (index, "answered")
            })
            .collect::<Vec<_>>();
        let probed = probed_within(probes, Duration::from_millis(80)).await;
        assert_eq!(probed, vec![(0, "answered")]);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    /// 探测有并发上限，且结论仍按下标写回各自的模型。
    ///
    /// 上限本身就是修复的一部分：全部 `join_all` 时十几个请求同时到达，中转
    /// 按用户限流，探测于是自己制造了它要判读的 429。这里用一个会数「同时
    /// 在路上」的桩，断言峰值不超过 `PROBE_CONCURRENCY`。
    #[tokio::test]
    async fn probes_are_bounded_in_flight_and_still_land_on_their_own_model() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (flight, high) = (in_flight.clone(), peak.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/responses",
                axum::routing::post(move |body: String| {
                    let (flight, high) = (flight.clone(), high.clone());
                    async move {
                        let now = flight.fetch_add(1, Ordering::SeqCst) + 1;
                        high.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        flight.fetch_sub(1, Ordering::SeqCst);
                        // 只有 `chat-only` 这个模型被 Responses 拒绝。
                        if body.contains("chat-only") {
                            axum::http::StatusCode::NOT_FOUND
                        } else {
                            axum::http::StatusCode::OK
                        }
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async { axum::http::StatusCode::OK }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let bindings = ["a", "b", "chat-only", "d", "e", "f"]
            .into_iter()
            .map(|model| binding(model, "default"))
            .collect::<Vec<_>>();
        let leases = vec![(
            "default".to_string(),
            TokenLease {
                id: 1,
                key: "sk-x".into(),
                created: true,
                updated: None,
                retire_after_commit: vec![],
            },
        )];
        let mut transports = vec![Some(ModelTransport::Codex(DirectResponses)); bindings.len()];
        apply_codex_probes_with(&client, &origin, &bindings, &leases, &mut transports).await;

        assert!(
            peak.load(Ordering::SeqCst) <= PROBE_CONCURRENCY,
            "同时在路上的探测超过了上限：{}",
            peak.load(Ordering::SeqCst)
        );
        for (index, binding) in bindings.iter().enumerate() {
            let expected = if binding.model_id == "chat-only" {
                ChatBridge
            } else {
                DirectResponses
            };
            assert_eq!(
                transports[index],
                Some(ModelTransport::Codex(expected)),
                "{}",
                binding.model_id
            );
        }
    }

    /// 两个端点的请求体形状不一样，发错一个就等于探了个寂寞：
    /// 拿 Chat 的形状去问 Responses，中转会回参数错误（4xx），
    /// 于是每个模型都会被判成「Responses 不行」。
    #[test]
    fn each_endpoint_gets_the_body_shape_it_expects() {
        let responses = probe_body("kimi-k3", true);
        assert_eq!(responses["model"], "kimi-k3");
        assert!(responses.get("input").is_some());
        assert!(responses.get("messages").is_none());
        assert_eq!(responses["max_output_tokens"], 16);
        assert_eq!(responses["stream"], false);

        let chat = probe_body("kimi-k3", false);
        assert_eq!(chat["model"], "kimi-k3");
        assert!(chat.get("messages").is_some());
        assert!(chat.get("input").is_none());
        assert_eq!(chat["max_tokens"], 16);
        assert_eq!(chat["stream"], false);
    }

    #[tokio::test]
    async fn refused_stop_does_not_restore_files_or_keys_or_delete_live_tokens() {
        assert!(matches!(
            recover_after_stop(
                async { Err(AdapterFailure::LaunchError("graceful_restart_required")) },
                || async { panic!("must not change live files or revoke live keys") }
            )
            .await,
            Some(AdapterFailure::ConfigurationFailed(
                "desktop_recovery_waiting_for_exit"
            ))
        ));
        assert!(matches!(
            recover_after_stop(async { Ok(()) }, || async {
                Some(AdapterFailure::ConfigurationFailed(
                    "credential_restore_failed",
                ))
            })
            .await,
            Some(AdapterFailure::ConfigurationFailed(
                "credential_restore_failed"
            ))
        ));
        assert!(recover_after_stop(async { Ok(()) }, || async { None })
            .await
            .is_none());
    }

    #[tokio::test]
    async fn desktop_receipt_cannot_complete_before_startup_observation() {
        use std::cell::RefCell;
        for startup_ok in [false, true] {
            let events = RefCell::new(Vec::new());
            let result = finalize_after_start(
                Ok(()),
                async {
                    events.borrow_mut().push("history-commit");
                    Ok(())
                },
                async {
                    events.borrow_mut().push("start-observed");
                    if startup_ok {
                        Ok(())
                    } else {
                        Err(AdapterFailure::LaunchError("desktop_start_unconfirmed"))
                    }
                },
                || {
                    events.borrow_mut().push("finish-receipt");
                    Ok(())
                },
            )
            .await;
            assert_eq!(result.is_ok(), startup_ok);
            assert_eq!(
                *events.borrow(),
                if startup_ok {
                    vec!["history-commit", "start-observed", "finish-receipt"]
                } else {
                    vec!["history-commit", "start-observed"]
                }
            );
        }
        assert!(finalize_after_start(
            Err(AdapterFailure::ConfigurationFailed(
                "synthetic-write-failed"
            )),
            async { panic!("must not commit history after a failed configuration") },
            async { panic!("must not launch after a failed configuration") },
            || panic!("must not finish after a failed configuration")
        )
        .await
        .is_err());
        assert!(
            finalize_after_start(Ok(()), async { Ok(()) }, async { Ok(()) }, || Err(
                AdapterFailure::ConfigurationFailed("activation_cancelled")
            ))
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn inspection_regression_one_adapter_panic_keeps_the_other_results() {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let result = inspect_on_worker(&LOCK, Duration::from_secs(2), || {
            inspect_connections_with(|tool| {
                if tool == "codex_desktop" {
                    panic!("synthetic-private-value-must-not-be-in-response");
                }
                let mut projection = ConnectionProjection::empty(tool);
                if tool == "claude_desktop" {
                    projection.state = "connected";
                    projection.reason_code = "connected";
                }
                projection
            })
        })
        .await
        .unwrap();
        assert_eq!(result.len(), SLUGS.len());
        assert_eq!(result[1].state, "connected");
        assert_eq!(result[2].state, "unavailable");
        assert_eq!(result[2].reason_code, "connection_inspection_failed");
        assert_eq!(
            result.iter().filter(|c| c.state == "not_connected").count(),
            SLUGS.len() - 2
        );
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("synthetic-private"));
        assert!(LOCK.try_lock().is_ok());
        let next = inspect_on_worker(&LOCK, Duration::from_secs(2), || {
            inspect_connections_with(ConnectionProjection::empty)
        })
        .await
        .unwrap();
        assert!(next.iter().all(|c| c.state == "not_connected"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ru076_inspection_worker_keeps_runtime_responsive_and_write_lock_until_read_finishes() {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(inspect_on_worker(
            &LOCK,
            Duration::from_secs(2),
            move || {
                started_tx.send(()).unwrap();
                finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                7
            },
        ));
        started_rx.await.unwrap();
        // If the synchronous reader ran on this current-thread executor, we
        // could not reach this assertion or send its completion signal.
        assert!(LOCK.try_lock().is_err());
        tokio::task::yield_now().await;
        finish_tx.send(()).unwrap();
        assert_eq!(task.await.unwrap(), Ok(7));
        assert!(LOCK.try_lock().is_ok());
    }

    #[tokio::test]
    async fn codex_history_worker_does_not_block_async_runtime() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(codex_history_on_worker(move || {
            started_tx.send(()).unwrap();
            finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok::<_, AdapterFailure>(7)
        }));
        started_rx.await.unwrap();
        tokio::time::timeout(Duration::from_millis(100), tokio::task::yield_now())
            .await
            .unwrap();
        finish_tx.send(()).unwrap();
        assert_eq!(task.await.unwrap().unwrap(), 7);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ru076_timed_out_reader_does_not_release_write_lock_or_queue_another_os_read() {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(inspect_on_worker(
            &LOCK,
            Duration::from_millis(80),
            move || {
                started_tx.send(()).unwrap();
                finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            },
        ));
        started_rx.await.unwrap();
        assert_eq!(task.await.unwrap(), Err("connection_inspect_timed_out"));
        assert!(LOCK.try_lock().is_err());
        let invoked = Arc::new(AtomicBool::new(false));
        let worker_invoked = invoked.clone();
        assert_eq!(
            inspect_on_worker(&LOCK, Duration::from_millis(20), move || {
                worker_invoked.store(true, Ordering::SeqCst);
            })
            .await,
            Err("connection_inspect_timed_out")
        );
        assert!(!invoked.load(Ordering::SeqCst));
        finish_tx.send(()).unwrap();
        let _guard = tokio::time::timeout(Duration::from_secs(2), LOCK.lock())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ru076_panicking_reader_has_a_safe_failure_and_releases_the_lock() {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let result = inspect_on_worker(&LOCK, Duration::from_secs(2), || {
            panic!("synthetic private storage detail")
        })
        .await;
        assert_eq!(result, Err("connection_inspection_failed"));
        assert!(LOCK.try_lock().is_ok());
    }

    /// 探测结论要一路走到桥：`transports` → 凭据的逐模型 `codex_transport`
    /// → `transport_for`。
    ///
    /// 这条缝没人钉过。中间任何一环改了字符串或字段，症状都是
    /// **「探测明明判了走桥，桥却一直直连」** —— 没有报错、没有日志异常，
    /// 只是那几个模型继续用不了，和没做探测时一模一样。
    #[test]
    fn a_probe_verdict_reaches_the_bridge() {
        use tool_credentials::CodexTransport::{ChatBridge, DirectResponses, MessagesBridge};
        use yeschoy_bridges::codex_responses_bridge::transport_for;

        let request: ToolActivationRequest = serde_json::from_value(json!({
            "requestId": "fixture",
            "lineId": "mainland_optimized",
            "toolId": "codex_desktop",
            "modelId": "gemini-3.8-flash",
            "billingGroup": "cheap",
            "installationId": "i0123456789abcdef",
            "models": [
                {"modelId": "gemini-3.8-flash", "billingGroup": "cheap"},
                {"modelId": "gpt-5.6-sol", "billingGroup": "cheap"},
                {"modelId": "claude-fable-5", "billingGroup": "cheap"},
            ],
        }))
        .unwrap();
        let leases = vec![(
            "cheap".to_owned(),
            TokenLease {
                id: 1,
                key: "synthetic-key".into(),
                created: false,
                updated: None,
                retire_after_commit: vec![],
            },
        )];
        let credential = credential_for_models(
            &request,
            "https://yeschoy.com",
            &request.bindings(),
            &[
                Some(ModelTransport::Codex(ChatBridge)),
                Some(ModelTransport::Codex(DirectResponses)),
                Some(ModelTransport::Codex(MessagesBridge)),
            ],
            &leases,
            None,
        )
        .unwrap();

        // 被判成桥的那个，桥要认得。
        assert_eq!(transport_for(&credential, "gemini-3.8-flash"), ChatBridge);
        // 原生说 Responses 的那个，必须原样直连 —— 它带的是真的
        // `encrypted_content`，转一圈就是主动降级。
        assert_eq!(transport_for(&credential, "gpt-5.6-sol"), DirectResponses);
        // 判成在本机转 Messages 的那个，桥也要认得，而且不能和 Chat 桥混了。
        assert_eq!(transport_for(&credential, "claude-fable-5"), MessagesBridge);
    }

    use crate::tool_credentials::CodexTransport::{ChatBridge, DirectResponses};

    fn binding(model: &str, group: &str) -> ModelBinding {
        ModelBinding {
            model_id: model.into(),
            billing_group: group.into(),
        }
    }

    fn skip(model: &str, group: &str) -> SkippedBinding {
        SkippedBinding {
            model_id: model.into(),
            billing_group: group.into(),
            reason_code: "server_unavailable",
        }
    }

    #[test]
    fn a_failed_group_is_skipped_without_taking_the_rest_of_the_activation_with_it() {
        // 以前第一个铸不出密钥的分组就让整次接入回滚，用户只看到一句
        // 「暂时无法从野菜API获取接入信息」—— 而那句话背后有十七个原因，
        // 日志里一行都没有。重试多少次都是同一个分组失败。
        let bindings = vec![
            binding("kimi-k3", "default"),
            binding("glm-5.3-flash", "promo"),
            binding("gemini-3.8-flash", "default"),
        ];
        let transports = vec![
            None,
            Some(ModelTransport::Codex(ChatBridge)),
            Some(ModelTransport::Codex(DirectResponses)),
        ];
        let (kept, kept_transports) = surviving_bindings(
            bindings,
            transports,
            &["default".to_owned()],
            &[skip("glm-5.3-flash", "promo")],
            "kimi-k3",
        )
        .expect("默认模型还在，应当继续");

        assert_eq!(
            kept.iter().map(|b| b.model_id.as_str()).collect::<Vec<_>>(),
            ["kimi-k3", "gemini-3.8-flash"],
        );
        // transport 必须跟着各自的绑定走。分开过滤的话这里会拿到 ChatBridge ——
        // 那意味着某个模型带着别人的 transport 被写进应用。
        assert_eq!(kept_transports.len(), kept.len());
        assert!(kept_transports[0].is_none());
        assert!(matches!(
            kept_transports[1],
            Some(ModelTransport::Codex(DirectResponses))
        ));
    }

    /// 会话失效和「助手正在退出」是整单的事，不是某个分组的。
    ///
    /// 分组循环以前把每个 `Err` 都记成「这个分组跳过」：401 之后接着对下一个
    /// 分组发请求（还是 401），最后把「请重新登录」藏进 `skipped`，界面照常
    /// 宣布「接入完成」。这里钉住分类，循环按它决定是停下还是跳过。
    #[tokio::test]
    async fn a_signed_out_session_stops_the_group_loop_instead_of_being_skipped() {
        // 真正从传输层出来的 401，而不是手写的枚举：`list_tokens` 把它译成
        // `SignedOut`，循环必须认出来。
        let api = FakeTokens::default();
        api.signed_out
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let Err(error) = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["kimi-k3".to_string()],
        )
        .await
        else {
            panic!("401 不该铸出密钥");
        };
        assert!(matches!(error, ActivationFailure::SignedOut));
        assert!(token_failure_is_global(&error));

        // 中转不可用是这个分组的事：其余分组照常，这条不变。
        let api = FakeTokens::default();
        api.fail_list
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let Err(error) = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["kimi-k3".to_string()],
        )
        .await
        else {
            panic!("列表挂了不该铸出密钥");
        };
        assert!(matches!(error, ActivationFailure::ServerUnavailable));
        assert!(!token_failure_is_global(&error));

        // 整张表：只有这两个是整单的。
        assert!(token_failure_is_global(
            &ActivationFailure::ConfigurationFailed("assistant_shutting_down")
        ));
        for local in [
            ActivationFailure::ServerUnavailable,
            ActivationFailure::UnsupportedModel,
            ActivationFailure::ConfigurationFailed("invalid_request"),
            ActivationFailure::Adapter(AdapterFailure::SecureStorageUnavailable),
        ] {
            assert!(!token_failure_is_global(&local), "{local:?}");
        }
    }

    #[test]
    fn the_default_models_group_failing_stops_the_activation_and_names_it() {
        // 默认模型是用户不选时应用实际会用的那个，价格也跟着它。悄悄换成另一个
        // 幸存模型，等于替他改了计费对象。所以这里失败，但必须点名是谁 ——
        // 界面据此给出「移除它」的出路，用户一次点击就能继续。
        let blocker = surviving_bindings(
            vec![
                binding("glm-5.3-flash", "promo"),
                binding("kimi-k3", "default"),
            ],
            vec![None::<ModelTransport>, None],
            &["default".to_owned()],
            &[skip("glm-5.3-flash", "promo")],
            "glm-5.3-flash",
        )
        .expect_err("默认模型所在的分组失败了，不该继续");
        assert_eq!(blocker.model_id, "glm-5.3-flash");
        assert_eq!(blocker.billing_group, "promo");
    }

    #[test]
    fn nothing_leased_means_nothing_to_write_so_it_still_fails() {
        let blocker = surviving_bindings(
            vec![binding("glm-5.3-flash", "promo")],
            vec![None::<ModelTransport>],
            &[],
            &[skip("glm-5.3-flash", "promo")],
            // 默认模型不在跳过名单里也一样：一个分组都没成，没有东西可写，
            // 报「接入完成」就是假话。
            "someone-else",
        )
        .expect_err("一个 lease 都没有，不该继续");
        assert_eq!(blocker.model_id, "glm-5.3-flash");
    }

    #[test]
    fn retired_dsh_web_cannot_be_connected_again() {
        let json = json!({"requestId":"fixture", "lineId":"mainland_optimized", "toolId":"dsh_web", "modelId":"a", "billingGroup":"cheap", "installationId":"i0123456789abcdef"});
        let request: ToolActivationRequest = serde_json::from_value(json).unwrap();
        assert!(!request_is_valid(&request));
    }

    #[test]
    fn ru042_activation_models_require_explicit_unique_binding_and_default_member() {
        let json = json!({"requestId":"fixture", "lineId":"mainland_optimized", "toolId":"pi", "modelId":"a", "billingGroup":"cheap", "installationId":"i0123456789abcdef"});
        let legacy: ToolActivationRequest = serde_json::from_value(json.clone()).unwrap();
        assert!(request_is_valid(&legacy));
        let mut modern = json;
        modern["models"] = json!([{"modelId":"a","billingGroup":"cheap"},{"modelId":"b","billingGroup":"standard"}]);
        let r: ToolActivationRequest = serde_json::from_value(modern.clone()).unwrap();
        assert!(request_is_valid(&r));
        let leases = vec![
            (
                "cheap".into(),
                TokenLease {
                    id: 1,
                    key: "synthetic-key-cheap".into(),
                    created: false,
                    updated: None,
                    retire_after_commit: vec![],
                },
            ),
            (
                "standard".into(),
                TokenLease {
                    id: 2,
                    key: "synthetic-key-standard".into(),
                    created: false,
                    updated: None,
                    retire_after_commit: vec![],
                },
            ),
        ];
        let c = credential_for_models(
            &r,
            "https://yeschoy.com",
            &r.bindings(),
            &[None, None],
            &leases,
            None,
        )
        .unwrap();
        assert_eq!(
            c.resolve_model("b").unwrap().api_key,
            "synthetic-key-standard"
        );
        let c2 = credential_for_models(
            &r,
            "https://yeschoy.com",
            &r.bindings(),
            &[None, None],
            &leases,
            Some(&c),
        )
        .unwrap();
        assert_eq!(c.local_gateway_token, c2.local_gateway_token);
        let out = serde_json::to_value(ToolActivationProjection::new(
            &r,
            "ready",
            "tool_request_verified",
        ))
        .unwrap();
        // 6：新增 `imageMcp`（生图 MCP 联动结果）。渲染层按键集精确校验，加字段必须升版本。
        assert_eq!(out["schemaVersion"], 6);
        assert_eq!(out["models"].as_array().unwrap().len(), 2);
        assert!(out["skipped"].as_array().unwrap().is_empty());
        assert_eq!(out["imageMcp"], "none");
        assert!(!out.to_string().contains("synthetic-key"));
        for bad in [
            json!([]),
            json!([{"modelId":"b","billingGroup":"standard"}]),
            json!([{"modelId":"a","billingGroup":"cheap"},{"modelId":"a","billingGroup":"standard"}]),
        ] {
            modern["models"] = bad;
            assert!(!request_is_valid(
                &serde_json::from_value(modern.clone()).unwrap()
            ));
        }
    }

    #[test]
    fn restoration_errors_never_masquerade_as_initial_storage_failure() {
        assert_eq!(restoration_failure(false, false), None);
        assert_eq!(
            restoration_failure(true, false),
            Some(AdapterFailure::ConfigurationFailed(
                "configuration_rollback_failed"
            ))
        );
        assert_eq!(
            restoration_failure(false, true),
            Some(AdapterFailure::ConfigurationFailed(
                "credential_restore_failed"
            ))
        );
        assert_eq!(
            restoration_failure(true, true),
            Some(AdapterFailure::ConfigurationFailed(
                "configuration_rollback_failed"
            ))
        );
    }

    /// 某个分组铸不出密钥时，中转在创建这一步回 success=false，其余请求照常。
    struct GroupFailingTokens {
        inner: FakeTokens,
        blocked_group: String,
    }

    impl TokenApi for GroupFailingTokens {
        async fn request(
            &self,
            method: Method,
            url: &str,
            body: Option<Value>,
        ) -> Result<(u16, Value), ActivationFailure> {
            let blocked_create = method == Method::POST
                && url.ends_with("/api/token/")
                && body
                    .as_ref()
                    .and_then(|body| body.get("group"))
                    .and_then(Value::as_str)
                    == Some(self.blocked_group.as_str());
            if blocked_create {
                return Ok((200, json!({"success":false,"message":"group disabled"})));
            }
            self.inner.request(method, url, body).await
        }
    }

    fn activation_request(
        tool_id: &str,
        model: &str,
        bindings: Vec<ModelBinding>,
    ) -> ToolActivationRequest {
        ToolActivationRequest {
            request_id: "activation-test".into(),
            line_id: "mainland_optimized".into(),
            tool_id: tool_id.into(),
            model_id: model.into(),
            installation_id: "i0123456789abcdef".into(),
            billing_group: bindings
                .first()
                .map(|binding| binding.billing_group.clone())
                .unwrap_or_default(),
            models: Some(bindings),
            installation_job_id: None,
            restart_running_app: false,
            displace_claude_login: false,
            image_mcp: None,
        }
    }

    #[tokio::test]
    async fn mint_tokens_skips_a_group_the_station_refuses_and_mints_the_rest() {
        let api = GroupFailingTokens {
            inner: FakeTokens::default(),
            blocked_group: "promo".into(),
        };
        let bindings = vec![binding("kimi-k3", "default"), binding("glm-5.3", "promo")];
        let request = activation_request("pi", "kimi-k3", bindings.clone());
        let mut leases = Vec::new();
        let skipped = mint_tokens(
            &api,
            "https://mock.invalid",
            &request,
            &bindings,
            &mut leases,
            || Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0].0, "default");
        assert!(leases[0].1.created);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].model_id, "glm-5.3");
        assert_eq!(skipped[0].billing_group, "promo");
    }

    #[tokio::test]
    async fn mint_tokens_stops_the_whole_order_when_the_session_is_gone() {
        // 会话失效（list 直接 401）不是某个分组的事：整单停下，一个跳过也不记。
        let api = FakeTokens::default();
        api.signed_out.store(true, Ordering::Relaxed);
        let bindings = vec![binding("kimi-k3", "default"), binding("glm-5.3", "promo")];
        let request = activation_request("pi", "kimi-k3", bindings.clone());
        let mut leases = Vec::new();
        let refused = mint_tokens(
            &api,
            "https://mock.invalid",
            &request,
            &bindings,
            &mut leases,
            || Ok(()),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            refused,
            Refusal::Failed(ActivationFailure::SignedOut)
        ));
        assert!(leases.is_empty());
    }

    #[tokio::test]
    async fn mint_tokens_keeps_the_leases_it_already_minted_when_cancelled_midway() {
        let api = FakeTokens::default();
        let bindings = vec![binding("kimi-k3", "default"), binding("glm-5.3", "promo")];
        let request = activation_request("pi", "kimi-k3", bindings.clone());
        let mut leases = Vec::new();
        let checks = std::cell::Cell::new(0);
        let refused = mint_tokens(
            &api,
            "https://mock.invalid",
            &request,
            &bindings,
            &mut leases,
            || {
                checks.set(checks.get() + 1);
                if checks.get() > 1 {
                    Err(failed("activation_cancelled"))
                } else {
                    Ok(())
                }
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(
            refused,
            Refusal::Failed(ActivationFailure::ConfigurationFailed(
                "activation_cancelled"
            ))
        ));
        assert_eq!(
            leases.len(),
            2,
            "already minted keys stay in the footprint for the caller to retract"
        );
    }

    fn pending_journal(
        root: &std::path::Path,
        store: &Store,
        tool_id: &str,
    ) -> connection_recovery::Record {
        let change = crate::tool_adapters::common::FileTransaction::stage_with_snapshot(
            root.join("config.json"),
            None,
            br#"{"ours":true}"#.to_vec(),
        )
        .unwrap()
        .changes()[0]
            .clone();
        store
            .begin(
                Receipt {
                    tool_id: tool_id.into(),
                    model_id: "kimi-k3".into(),
                    line_id: "mainland_optimized".into(),
                    billing_group: "default".into(),
                    updated_at_epoch_ms: 0,
                    requires_background: false,
                },
                &[change],
                None,
            )
            .unwrap()
    }

    #[tokio::test]
    async fn discard_deletes_only_the_keys_minted_this_time_and_abandons_the_journal() {
        let root = crate::tool_adapters::common::temporary_working_directory("activation-discard")
            .unwrap();
        let store = Store::at(root.clone());
        let record = pending_journal(&root, &store, "pi");
        assert!(record.pending);
        let api = FakeTokens::default();
        let footprint = Footprint {
            leases: vec![
                (
                    "default".to_owned(),
                    TokenLease {
                        id: 5,
                        key: "sk-minted-now".into(),
                        created: true,
                        updated: None,
                        retire_after_commit: vec![],
                    },
                ),
                (
                    "promo".to_owned(),
                    TokenLease {
                        id: 6,
                        key: "sk-reused".into(),
                        created: false,
                        updated: None,
                        retire_after_commit: vec![],
                    },
                ),
            ],
            journal: Some(Journal { store, record }),
            ..Footprint::default()
        };
        footprint.discard(&api, "https://mock.invalid").await;
        let requests = api.requests.lock().unwrap();
        assert!(requests
            .iter()
            .any(|(method, path)| method == Method::DELETE && path == "/api/token/5"));
        assert!(
            !requests
                .iter()
                .any(|(method, path)| method == Method::DELETE && path == "/api/token/6"),
            "a key that was only reused must survive a rollback"
        );
        drop(requests);
        let verify = Store::at(root);
        assert!(
            verify.load("pi").unwrap().is_none(),
            "the pending journal is abandoned"
        );
    }

    #[tokio::test]
    async fn release_reports_a_journal_it_could_not_abandon_but_still_deletes_the_keys() {
        let root = crate::tool_adapters::common::temporary_working_directory("activation-release")
            .unwrap();
        let store = Store::at(root.clone());
        let record = pending_journal(&root, &store, "pi");
        // 撤日志这一步注定要失败：加密日志的路径变成一个目录，remove_file 必然
        // 报错。令牌删除必须先于这一步发生，失败也要如实上报（日志留到最后撤）。
        let sealed = root.join("pi.sealed");
        std::fs::remove_file(&sealed).unwrap();
        std::fs::create_dir(&sealed).unwrap();
        let api = FakeTokens::default();
        let footprint = Footprint {
            leases: vec![(
                "default".to_owned(),
                TokenLease {
                    id: 7,
                    key: "sk-minted-now".into(),
                    created: true,
                    updated: None,
                    retire_after_commit: vec![],
                },
            )],
            journal: Some(Journal { store, record }),
            ..Footprint::default()
        };
        assert!(footprint
            .release(footprint.journal.as_ref(), &api, "https://mock.invalid")
            .await
            .is_err());
        assert!(api
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(method, path)| method == Method::DELETE && path == "/api/token/7"));
    }
    #[derive(Default)]
    struct FakeTokens {
        tokens: std::sync::Mutex<Vec<Value>>,
        requests: std::sync::Mutex<Vec<(Method, String)>>,
        fail_keys: std::sync::atomic::AtomicBool,
        /// 列表接口挂掉（网络、限流的 429 空响应），传输层直接报错。
        fail_list: std::sync::atomic::AtomicBool,
        /// YesChoy 的中转创建密钥时把新密钥回传在 `data` 里；标准 NewAPI 不回。
        echo_created: std::sync::atomic::AtomicBool,
        /// 会话已失效：中转对每个请求都回 401。
        signed_out: std::sync::atomic::AtomicBool,
    }

    impl FakeTokens {
        fn seed(&self, token: Value) {
            self.tokens.lock().unwrap().push(token);
        }

        fn list_calls(&self) -> usize {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, path)| method == Method::GET && path == "/api/token/")
                .count()
        }
    }

    impl TokenApi for FakeTokens {
        async fn request(
            &self,
            method: Method,
            url: &str,
            body: Option<Value>,
        ) -> Result<(u16, Value), ActivationFailure> {
            let parsed = Url::parse(url).unwrap();
            let path = parsed.path().to_string();
            self.requests
                .lock()
                .unwrap()
                .push((method.clone(), path.clone()));
            if self.signed_out.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok((401, json!({"success":false,"message":"unauthorized"})));
            }
            let mut tokens = self.tokens.lock().unwrap();
            if method == Method::GET && path == "/api/token/" {
                if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(ActivationFailure::ServerUnavailable);
                }
                // Paginated like the relay: newest first, at most 100 per page.
                let query = parsed
                    .query_pairs()
                    .map(|(key, value)| (key.into_owned(), value.into_owned()))
                    .collect::<std::collections::HashMap<_, _>>();
                let page = query
                    .get("p")
                    .and_then(|p| p.parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                let size = query
                    .get("size")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(10)
                    .min(100);
                let mut newest_first = tokens.clone();
                newest_first.sort_by_key(|t| std::cmp::Reverse(t["id"].as_u64().unwrap_or(0)));
                let items = newest_first
                    .into_iter()
                    .skip((page - 1) * size)
                    .take(size)
                    .collect::<Vec<_>>();
                return Ok((
                    200,
                    json!({"success":true,"data":{"items":items,"total":tokens.len(),"page":page,"page_size":size}}),
                ));
            }
            if method == Method::POST && path == "/api/token/" {
                let mut token = body.unwrap();
                assert!(token["name"].as_str().unwrap().len() <= 50);
                assert_ne!(token["group"], "");
                let next_id = tokens
                    .iter()
                    .filter_map(|t| t["id"].as_u64())
                    .max()
                    .unwrap_or(0)
                    + 1;
                token["id"] = json!(next_id);
                token["status"] = json!(1);
                tokens.push(token.clone());
                if self.echo_created.load(std::sync::atomic::Ordering::Relaxed) {
                    token["key"] = json!("sk-****masked");
                    return Ok((200, json!({"success":true,"message":"","data":token})));
                }
                // The standard server does not return a key or data here.
                return Ok((200, json!({"success":true,"message":""})));
            }
            let id: u64 = path.split('/').nth(3).unwrap_or("").parse().unwrap_or(0);
            if method == Method::POST && path.ends_with("/key") {
                if self.fail_keys.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(ActivationFailure::ServerUnavailable);
                }
                assert!(tokens.iter().any(|t| t["id"] == id));
                return Ok((
                    200,
                    json!({"success":true,"data":{"key":format!("synthetic-only-test-token-{id:04}")}}),
                ));
            }
            if method == Method::PUT && path == "/api/token/" {
                let updated = body.unwrap();
                let target_id = updated["id"].as_u64().unwrap_or(0);
                let slot = tokens
                    .iter_mut()
                    .find(|t| t["id"].as_u64() == Some(target_id))
                    .expect("PUT must target an existing token");
                *slot = updated;
                return Ok((200, json!({"success":true,"message":""})));
            }
            if method == Method::DELETE {
                tokens.retain(|t| t["id"] != id);
                return Ok((200, json!({"success":true})));
            }
            // In particular `/api/token/search` lands here: the relay matches a
            // keyword without `%` against the whole name and rate-limits the
            // endpoint to ten calls a minute, so the client must never use it.
            panic!("unexpected token operation: {method} {path}");
        }
    }

    /// 一把本机铸的、范围完全一致的密钥。
    fn our_key(id: u64, prefix: &str, group: &str, models: &str) -> Value {
        json!({
            "id": id,
            "name": format!("{prefix}-{}{:08x}", device_scope(), id as u32),
            "group": group, "status": 1, "expired_time": -1,
            "model_limits_enabled": true, "model_limits": models,
        })
    }

    #[tokio::test]
    async fn an_existing_key_is_found_by_listing_not_by_searching() {
        // 2026-09-20: the relay's search endpoint stopped matching prefixes
        // (exact unless the keyword carries `%`) and gained a ten-per-minute
        // budget. Every activation then minted a fresh key, retired nothing,
        // and the fourth billing group of one activation tripped the budget.
        let api = FakeTokens::default();
        let prefix = token_prefix("codex_desktop", "gpt pool");
        api.seed(our_key(710, &prefix, "gpt pool", "gpt-5.6-sol"));
        let lease = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "gpt pool",
            &["gpt-5.6-sol".to_string()],
        )
        .await
        .unwrap();
        assert!(!lease.created);
        assert_eq!(lease.id, 710);
        assert!(lease.retire_after_commit.is_empty());
        let requests = api.requests.lock().unwrap();
        assert!(!requests.iter().any(|(_, path)| path.contains("search")));
        assert_eq!(
            requests
                .iter()
                .filter(|(method, path)| method == Method::POST && path == "/api/token/")
                .count(),
            0,
            "a key that exists must not be minted again"
        );
    }

    #[tokio::test]
    async fn four_groups_cost_one_list_each_and_no_search_budget() {
        let api = FakeTokens::default();
        for group in [
            "DeepSeek Flash",
            "限时国模特价渠道",
            "【特价】glm5.3 flash",
            "gpt pool",
        ] {
            acquire_token_using(
                &api,
                "https://mock.invalid",
                "codex_desktop",
                group,
                &["model".to_string()],
            )
            .await
            .unwrap_or_else(|_| panic!("group {group} must not be skipped"));
        }
        // One sweep before minting, one read-back after: the standard relay
        // returns nothing on create. Still nowhere near any per-minute budget,
        // and none of it touches the search endpoint (the fake would panic).
        assert_eq!(api.list_calls(), 8);
        assert_eq!(api.tokens.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn a_key_on_the_second_page_is_still_recognised() {
        let api = FakeTokens::default();
        let prefix = token_prefix("claude_code", "default");
        // Oldest key is ours; a hundred newer ones (other groups) push it to
        // page two of a newest-first listing.
        api.seed(our_key(1, &prefix, "default", "model-a"));
        for id in 1000..1100u64 {
            api.seed(our_key(
                id,
                &token_prefix("pi", "other"),
                "other",
                "model-b",
            ));
        }
        let lease = acquire_token_using(
            &api,
            "https://mock.invalid",
            "claude_code",
            "default",
            &["model-a".to_string()],
        )
        .await
        .unwrap();
        assert!(!lease.created);
        assert_eq!(lease.id, 1);
        assert_eq!(
            api.list_calls(),
            2,
            "page one was full, so page two was read"
        );
    }

    #[tokio::test]
    async fn a_relay_that_echoes_the_new_key_saves_the_read_back() {
        let api = FakeTokens::default();
        api.echo_created
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let lease = acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "default",
            &["model-a".to_string()],
        )
        .await
        .unwrap();
        assert!(lease.created);
        assert_eq!(api.list_calls(), 1, "only the sweep before minting");
        assert_eq!(api.tokens.lock().unwrap()[0]["id"], lease.id);
    }

    #[test]
    fn a_created_echo_is_trusted_only_when_the_name_matches() {
        let echo =
            json!({"success":true,"data":{"id":42,"name":"野菜API Pi-00000000-0000000000000000"}});
        assert_eq!(
            created_token_id(&echo, "野菜API Pi-00000000-0000000000000000"),
            Some(42)
        );
        assert_eq!(
            created_token_id(&echo, "野菜API Pi-00000000-ffffffffffffffff"),
            None
        );
        assert_eq!(
            created_token_id(&json!({"success":true,"message":""}), "x"),
            None
        );
        assert_eq!(
            created_token_id(&json!({"success":false,"data":{"id":42,"name":"x"}}), "x"),
            None
        );
    }

    #[tokio::test]
    async fn a_legacy_named_key_is_adopted_and_a_stale_current_one_retired() {
        let api = FakeTokens::default();
        let current = token_prefix("codex_desktop", "default");
        let legacy = legacy_token_prefix("codex_desktop", "default");
        // The current-name key has the wrong model scope; the 0.4.22-era key
        // is exactly right. Adopt the good one, retire the stale one.
        api.seed(our_key(5, &current, "default", "model-old"));
        api.seed(our_key(3, &legacy, "default", "model-a"));
        let lease = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["model-a".to_string()],
        )
        .await
        .unwrap();
        assert!(!lease.created);
        assert_eq!(lease.id, 3);
        assert_eq!(lease.retire_after_commit, vec![5]);

        // When both shapes fit, the current name wins and the legacy one goes.
        let api = FakeTokens::default();
        api.seed(our_key(5, &current, "default", "model-a"));
        api.seed(our_key(3, &legacy, "default", "model-a"));
        let lease = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["model-a".to_string()],
        )
        .await
        .unwrap();
        assert!(!lease.created);
        assert_eq!(lease.id, 5);
        assert_eq!(lease.retire_after_commit, vec![3]);
    }

    #[tokio::test]
    async fn an_unreadable_list_fails_the_group_instead_of_minting_blind() {
        // Minting without looking is exactly how keys piled up. When the list
        // cannot be read the group is skipped (and named in the log), which the
        // user can retry; a blind mint could not be undone.
        let api = FakeTokens::default();
        api.fail_list
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "default",
            &["model-a".to_string()],
        )
        .await
        .is_err());
        assert!(api.tokens.lock().unwrap().is_empty());
    }

    #[test]
    fn token_operations_are_named_without_ids_or_queries() {
        let o = "https://mock.invalid";
        assert_eq!(
            token_operation(&Method::GET, &format!("{o}/api/token/?p=1&size=100")),
            "list"
        );
        assert_eq!(
            token_operation(&Method::POST, &format!("{o}/api/token/")),
            "create"
        );
        assert_eq!(
            token_operation(&Method::POST, &format!("{o}/api/token/764/key")),
            "key"
        );
        assert_eq!(
            token_operation(&Method::DELETE, &format!("{o}/api/token/764")),
            "delete"
        );
        assert_eq!(
            token_operation(&Method::GET, &format!("{o}/api/token/search?keyword=x")),
            "other"
        );
    }

    #[tokio::test]
    async fn token_creation_without_key_reuses_only_the_selected_group_on_replay() {
        let api = FakeTokens::default();
        let default_models = vec!["model-a".to_string()];
        let first = acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "default",
            &default_models,
        )
        .await
        .unwrap();
        assert!(first.created);
        let replay = acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "default",
            &default_models,
        )
        .await
        .unwrap();
        assert!(!replay.created);
        assert_eq!(first.id, replay.id);
        assert_eq!(first.key, replay.key);
        let discounted_models = vec!["deepseek-v4-flash".to_string()];
        let discounted = acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "国模特价分组",
            &discounted_models,
        )
        .await
        .unwrap();
        assert!(discounted.created);
        assert_ne!(first.id, discounted.id);
        let tokens = api.tokens.lock().unwrap();
        assert_eq!(tokens[0]["group"], "default");
        assert_eq!(tokens[1]["group"], "国模特价分组");
        assert_eq!(tokens[0]["model_limits_enabled"], true);
        assert_eq!(tokens[0]["model_limits"], "model-a");
        assert!(!api
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == Method::PUT));
    }

    #[tokio::test]
    async fn failed_key_read_removes_only_the_new_token_and_leaves_original_group_unchanged() {
        let api = FakeTokens::default();
        let default_models = vec!["model-a".to_string()];
        acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "default",
            &default_models,
        )
        .await
        .unwrap();
        let before = api.tokens.lock().unwrap().clone();
        api.fail_keys
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "discount",
            &["model-b".to_string()],
        )
        .await
        .is_err());
        assert_eq!(*api.tokens.lock().unwrap(), before);
        // Failure while reading an existing key must not delete it.
        assert!(acquire_token_using(
            &api,
            "https://mock.invalid",
            "pi",
            "default",
            &default_models,
        )
        .await
        .is_err());
        assert_eq!(*api.tokens.lock().unwrap(), before);
    }

    #[tokio::test]
    async fn changed_model_scope_rotates_without_deleting_the_old_key_before_commit() {
        let api = FakeTokens::default();
        let first = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["model-b".to_string(), "model-a".to_string()],
        )
        .await
        .unwrap();
        assert!(first.created);

        let replay = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["model-a".to_string(), "model-b".to_string()],
        )
        .await
        .unwrap();
        assert!(!replay.created);
        assert_eq!(replay.id, first.id);

        let replacement = acquire_token_using(
            &api,
            "https://mock.invalid",
            "codex_desktop",
            "default",
            &["model-c".to_string()],
        )
        .await
        .unwrap();
        assert!(!replacement.created);
        assert_eq!(replacement.id, first.id);
        assert!(replacement.retire_after_commit.is_empty());
        assert!(replacement.updated.is_some());
        {
            let tokens = api.tokens.lock().unwrap();
            assert_eq!(
                tokens.len(),
                1,
                "active key is updated in place without minting a second one"
            );
            assert_eq!(tokens[0]["model_limits"], "model-c");
        }

        // Rolling back restores the previous model_limits snapshot.
        tokens::restore_updated_tokens(
            &api,
            "https://mock.invalid",
            &[("default".to_string(), replacement)],
        )
        .await;
        let tokens = api.tokens.lock().unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0]["model_limits"], "model-b,model-a");
    }

    #[test]
    fn a_key_the_station_returns_whole_is_written_as_issued() {
        let reply = |data: Value| json!({"success": true, "data": data});
        // The original contract strips the prefix, so it is put back.
        assert_eq!(
            revealed_api_key(&reply(json!({"key": "0123456789abcdef"}))).as_deref(),
            Some("sk-0123456789abcdef")
        );
        // A station that issues its own prefix is authenticated with it.
        assert_eq!(
            revealed_api_key(&reply(
                json!({"key": "relay_0123456789abcdef", "verbatim": true})
            ))
            .as_deref(),
            Some("relay_0123456789abcdef")
        );
        assert_eq!(
            revealed_api_key(&reply(json!({"key": "short", "verbatim": true}))),
            None
        );
        assert_eq!(
            revealed_api_key(&reply(
                json!({"key": "has a space 0123456789", "verbatim": true})
            )),
            None
        );
    }

    #[test]
    fn token_identity_checks_real_group_status_and_expiry_not_just_the_label() {
        let prefix = token_prefix("pi", "special");
        let models = vec!["model-a".to_string()];
        let mut token = json!({"name":format!("{prefix}-0123456789abcdef"),"group":"special","status":1,"expired_time":-1,"model_limits_enabled":true,"model_limits":"model-a"});
        assert!(reusable_token(
            token.as_object().unwrap(),
            &prefix,
            "special",
            &models,
            false
        ));
        token["group"] = json!("default");
        assert!(!reusable_token(
            token.as_object().unwrap(),
            &prefix,
            "special",
            &models,
            false
        ));
        token["group"] = json!("special");
        token["status"] = json!(2);
        assert!(!reusable_token(
            token.as_object().unwrap(),
            &prefix,
            "special",
            &models,
            false
        ));
        token["status"] = json!(1);
        token["expired_time"] = json!(1);
        assert!(!reusable_token(
            token.as_object().unwrap(),
            &prefix,
            "special",
            &models,
            false
        ));
        token["expired_time"] = json!(-1);
        token["model_limits_enabled"] = json!(false);
        assert!(!reusable_token(
            token.as_object().unwrap(),
            &prefix,
            "special",
            &models,
            false
        ));
        assert_ne!(prefix, token_prefix("pi", "default"));
    }

    #[test]
    fn a_second_computer_never_claims_the_first_computers_key() {
        // Signing in on a second machine and choosing any different model set
        // used to delete the first machine's key: the prefix sweep saw every
        // computer's tokens as its own, and everything it did not reuse went
        // into `retire_after_commit` and then into DELETE /api/token/{id}.
        // The first machine then failed on its next request with no message.
        let prefix = token_prefix("claude_code", "default");
        let ours = json!({
            "id": 1,
            "name": format!("{prefix}-{}{:08x}", device_scope(), 0xabcd1234u32),
            "group": "default", "status": 1, "expired_time": -1,
            "model_limits_enabled": true, "model_limits": "model-a",
        });
        // Same shape, different machine. The scope is derived from ours by
        // flipping every digit, so the fixture cannot collide with whatever
        // identity this machine happens to have minted.
        let other_scope = device_scope()
            .chars()
            .map(|digit| char::from_digit(15 - digit.to_digit(16).unwrap_or(0), 16).unwrap_or('f'))
            .collect::<String>();
        assert_ne!(other_scope, device_scope());
        let theirs = json!({
            "id": 2,
            "name": format!("{prefix}-{other_scope}{:08x}", 0x99887766u32),
            "group": "default", "status": 1, "expired_time": -1,
            "model_limits_enabled": true, "model_limits": "model-a",
        });
        assert!(token_is_ours(ours.as_object().unwrap(), &prefix));
        assert!(!token_is_ours(theirs.as_object().unwrap(), &prefix));

        // A key minted before this change has a random sixteen-hex suffix and is
        // therefore indistinguishable from another computer's — deliberately so.
        // Both are left alone, because guessing wrong in the other direction is
        // the failure this is fixing.
        let legacy = json!({
            "id": 3,
            "name": format!("{prefix}-{other_scope}0123abcd"),
            "group": "default", "status": 1, "expired_time": -1,
            "model_limits_enabled": true, "model_limits": "model-a",
        });
        assert!(!token_is_ours(legacy.as_object().unwrap(), &prefix));

        // Both still satisfy the old ownership and reuse predicates, which is
        // what keeps already-installed clients able to read the new names.
        for token in [&ours, &theirs, &legacy] {
            assert!(owned_token(
                token.as_object().unwrap(),
                &prefix,
                "default",
                false
            ));
        }
    }

    #[test]
    fn every_minted_name_fits_the_relay_fifty_byte_limit() {
        // 中转 `controller/token.go` 硬限制 50 字节，超了直接拒绝创建密钥。
        // Go 的 len() 数的是字节，`野菜API` 就占 9 个 —— 这一条是用来在加任何
        // 东西进名字之前先撞墙的，比等中转报错便宜得多。
        for tool in [
            "claude_code",
            "claude_desktop",
            "codex_desktop",
            "pi",
            "dsh_web",
            "workbuddy",
            "unknown-tool",
        ] {
            for group in ["default", "限时国模特价渠道", "DeepSeek / Kimi / MiMo"] {
                let name = format!(
                    "{}-{}{:08x}",
                    token_prefix(tool, group),
                    device_scope(),
                    u32::MAX
                );
                assert!(
                    name.len() <= 50,
                    "{name} is {} bytes, relay rejects over 50",
                    name.len()
                );
            }
        }
    }

    #[test]
    fn a_name_says_which_application_it_belongs_to() {
        let name = token_prefix("codex_desktop", "default");
        // 后台列表里截断后看得见的就是这一截，它得说明白是哪个应用。
        assert!(name.starts_with("野菜API Codex-"), "{name}");
        // 新旧两种形状都要能归因，用量日志里会长期并存。
        let minted = format!("{name}-{}{:08x}", device_scope(), 0u32);
        assert_eq!(tool_for_token_name(&minted), Some("codex_desktop"));
        let legacy = format!(
            "{}-{}{:08x}",
            legacy_token_prefix("codex_desktop", "default"),
            device_scope(),
            0u32
        );
        assert!(legacy.starts_with("野菜API cx-"), "{legacy}");
        assert_eq!(tool_for_token_name(&legacy), Some("codex_desktop"));
        // ClaudeCode 和 ClaudeDesktop 不能互相认错。
        for (tool, label) in [
            ("claude_code", "ClaudeCode"),
            ("claude_desktop", "ClaudeDesktop"),
        ] {
            let n = format!(
                "{}-{}{:08x}",
                token_prefix(tool, "default"),
                device_scope(),
                1u32
            );
            assert!(n.starts_with(&format!("野菜API {label}-")), "{n}");
            assert_eq!(tool_for_token_name(&n), Some(tool));
        }
        // 不同分组仍然是不同的前缀 —— 缩短哈希不能把它们并成一个。
        assert_ne!(
            token_prefix("codex_desktop", "default"),
            token_prefix("codex_desktop", "限时国模特价渠道")
        );
    }

    #[test]
    fn a_device_identifier_is_minted_once_then_read_back_and_reminted_when_damaged() {
        let root =
            crate::tool_adapters::common::temporary_working_directory("device-scope").unwrap();
        let data_root = root.join("nested").join(".yeschoy");
        let first = device_scope_at(&data_root).unwrap();
        assert_eq!(first.len(), DEVICE_SCOPE_LEN);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            std::fs::read_to_string(data_root.join("device-id")).unwrap(),
            first
        );
        assert_eq!(device_scope_at(&data_root).as_deref(), Some(first.as_str()));
        // 外层的空白不影响读回。
        std::fs::write(data_root.join("device-id"), format!("{first}\n")).unwrap();
        assert_eq!(device_scope_at(&data_root).as_deref(), Some(first.as_str()));
        // 内容坏了就重铸，不把坏值当身份用。
        std::fs::write(data_root.join("device-id"), b"not-hex!").unwrap();
        let reminted = device_scope_at(&data_root).unwrap();
        assert_eq!(reminted.len(), DEVICE_SCOPE_LEN);
        assert!(reminted.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // 测试进程里的 device_scope() 是固定值，不碰真实 HOME。
        assert_eq!(device_scope(), "f1e2d3c4");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_minted_name_keeps_the_sixteen_hex_suffix_older_clients_expect() {
        let prefix = token_prefix("codex_desktop", "default");
        let name = format!("{prefix}-{}{:08x}", device_scope(), 0u32);
        let suffix = name.strip_prefix(&format!("{prefix}-")).unwrap();
        assert_eq!(suffix.len(), 16);
        assert!(suffix.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(device_scope().len(), DEVICE_SCOPE_LEN);
        assert!(device_scope().bytes().all(|byte| byte.is_ascii_hexdigit()));
        // Stable within a run, which is what makes the scope usable as identity.
        assert_eq!(device_scope(), device_scope());
        // Usage attribution reads the tool out of the name and must not care.
        assert_eq!(tool_for_token_name(&name), Some("codex_desktop"));
    }

    /// 这条测试的存在本身就是那个 bug 的纪念碑。
    ///
    /// 判定原先写在 `if desktop_lifecycle::requires_reload(..)` 里面，而
    /// `requires_reload` 只对 `claude_desktop` / `codex_desktop` 为真 ——
    /// 里面再判 `claude_code`，两个互斥条件相与，永远为假。那段代码一次都没
    /// 跑过，用户接入 Claude Code 后照旧看到
    /// `Both claude.ai and apiKeyHelper set`，中转从头到尾没被用上。
    ///
    /// 当时的测试直接 mock 了 `activation_configure` 的返回，测的是界面
    /// 契约，完全没经过这里 —— 绿着，而功能是死的。
    #[test]
    fn only_claude_code_without_consent_and_with_a_login_asks() {
        let present = || true;
        let absent = || false;

        assert!(needs_claude_login_consent("claude_code", false, present));

        // 已经同意过就不再问，否则每次接入都弹一次系统授权框。
        assert!(!needs_claude_login_consent("claude_code", true, present));
        // 没有 claude.ai 登录态的人不该平白收到任何东西。
        assert!(!needs_claude_login_consent("claude_code", false, absent));
        // 只有 Claude Code 会读 `~/.claude` 的凭据；别的工具不受影响。
        for tool in [
            "claude_desktop",
            "codex_desktop",
            "pi",
            "dsh_web",
            "workbuddy",
        ] {
            assert!(
                !needs_claude_login_consent(tool, false, present),
                "{tool} 不该被问"
            );
        }
    }

    /// 探测要 shell 出去查钥匙串。除了 claude_code 且尚未同意，谁都不该付这个
    /// 代价 —— 每次接入都多跑一个进程是白花的。
    #[test]
    fn the_keychain_is_not_probed_when_the_answer_is_already_no() {
        let mut probed = false;
        let mut probe = || {
            probed = true;
            true
        };
        assert!(!needs_claude_login_consent("workbuddy", false, &mut probe));
        assert!(!probed, "别的工具不该触发探测");

        let mut probed = false;
        let mut probe = || {
            probed = true;
            true
        };
        assert!(!needs_claude_login_consent("claude_code", true, &mut probe));
        assert!(!probed, "已经同意过就不必再探测");
    }

    #[test]
    fn request_requires_one_of_six_exact_targets_and_selection_shape() {
        let valid = ToolActivationRequest {
            request_id: "activation-1".into(),
            line_id: "mainland_optimized".into(),
            tool_id: "pi".into(),
            model_id: "glm-5.3".into(),
            installation_id: "i0123456789abcdef".into(),
            billing_group: "default".into(),
            models: None,
            installation_job_id: None,
            restart_running_app: false,
            displace_claude_login: false,
            image_mcp: None,
        };
        assert!(request_is_valid(&valid));
        let mut invalid = valid.clone();
        invalid.restart_running_app = true;
        assert!(!request_is_valid(&invalid));
        let mut invalid = valid;
        invalid.tool_id = "aider".into();
        assert!(!request_is_valid(&invalid));

        let comma = json!({"requestId":"fixture", "lineId":"mainland_optimized", "toolId":"pi", "modelId":"model,a", "billingGroup":"default", "installationId":"i0123456789abcdef"});
        let comma: ToolActivationRequest = serde_json::from_value(comma).unwrap();
        assert!(!request_is_valid(&comma));
    }

    #[test]
    fn activation_accepts_station_connect_line_ids() {
        let mut valid = ToolActivationRequest {
            request_id: "activation-1".into(),
            line_id: "station_connect:https://example.com".into(),
            tool_id: "pi".into(),
            model_id: "glm-5.3".into(),
            installation_id: "i0123456789abcdef".into(),
            billing_group: "default".into(),
            models: None,
            installation_job_id: None,
            restart_running_app: false,
            displace_claude_login: false,
            image_mcp: None,
        };
        assert!(request_is_valid(&valid));
        valid.line_id = "station_connect:http://example.com".into();
        assert!(!request_is_valid(&valid));
    }

    /// 接好之后谁在终端里打开、谁自己起来。接入的最后一步和「打开使用」走的是
    /// 同一个 `open_configured_adapter`，这张表就是两边共同的答案。曾经有一版
    /// 接入对 Claude Code 和 Pi 什么都不做，用户点完「接入」看不到任何东西。
    #[test]
    fn command_line_tools_open_in_a_terminal_and_apps_open_themselves() {
        use tool_adapters::{terminal_launch::TerminalHandoff, Handoff::*};
        let openclaw_terminal = TerminalHandoff {
            attempts: &[&["tui", "--local"], &["tui"]],
            loopback_no_proxy: false,
        };
        let codex_terminal = TerminalHandoff {
            attempts: &[&[]],
            loopback_no_proxy: true,
        };
        let expected = [
            (ToolId::ClaudeCode, Terminal(TerminalHandoff::PLAIN)),
            (ToolId::Pi, Terminal(TerminalHandoff::PLAIN)),
            (ToolId::Opencode, Terminal(TerminalHandoff::PLAIN)),
            (ToolId::Cline, Terminal(TerminalHandoff::PLAIN)),
            (ToolId::Hermes, Terminal(TerminalHandoff::PLAIN)),
            (ToolId::Openclaw, Terminal(openclaw_terminal)),
            (ToolId::ClaudeDesktop, DesktopApp),
            (ToolId::CodexDesktop, DesktopOrTerminal(codex_terminal)),
            (ToolId::DshWeb, DshWeb),
            (ToolId::Workbuddy, OpenUnlessRunning),
            (ToolId::DshDesktop, OpenUnlessRunning),
            (ToolId::Zcode, OpenUnlessRunning),
            (ToolId::Cursorpp, CursorApp),
        ];
        assert_eq!(expected.len(), SLUGS.len());
        for (tool, handoff_for_app) in expected {
            assert_eq!(
                tool_adapters::adapter(tool).handoff(),
                handoff_for_app,
                "{tool:?}"
            );
        }
    }

    #[test]
    fn activation_cancellation_allows_only_one_live_transaction() {
        let state = ActivationOperationState::default();
        let registration = state.begin("activation-one").unwrap();
        assert!(state.begin("activation-one").is_err());
        assert!(state.begin("activation-two").is_err());
        assert!(!registration.cancellation.is_requested());
        assert_eq!(state.cancel("activation-one"), Ok(true));
        assert!(registration.cancellation.is_requested());
        drop(registration);
        assert_eq!(state.cancel("activation-one"), Ok(false));
    }

    #[test]
    fn every_listed_model_can_be_activated_for_every_target() {
        // 闸门撤掉了。这里钉住的是「撤掉」这个决定本身：无论模型声明了什么、
        // 声明了空的、还是压根不在价目表里，六个目标都不拒绝。理由和查证过的
        // 中转事实写在 docs/model-gate-withdrawn.md。
        let pricing = json!({
            "success": true,
            "data": [
                {"model_name": "chat", "supported_endpoint_types": ["openai"]},
                {"model_name": "responses", "supported_endpoint_types": ["openai-response"]},
                {"model_name": "messages", "supported_endpoint_types": ["anthropic"]},
                {"model_name": "image", "supported_endpoint_types": ["image-generation"]},
                {"model_name": "silent", "supported_endpoint_types": []}
            ]
        });
        for tool in [
            "claude_code",
            "claude_desktop",
            "codex_desktop",
            "pi",
            "dsh_web",
            "workbuddy",
        ] {
            for model in ["chat", "responses", "messages", "image", "silent", "absent"] {
                assert!(
                    model_supports_tool(&pricing, model, tool),
                    "{tool} refused {model}"
                );
            }
        }
        assert!(!model_supports_tool(&pricing, "chat", "aider"));
        // 传输方式仍然按目标定，因为它决定往应用配置里写什么，不再是否决权。
        assert_eq!(
            protocol::resolve_initial("https://station.example", "claude_code", "image", &[])
                .transport,
            Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic))
        );
        assert_eq!(
            protocol::resolve_initial("https://station.example", "codex_desktop", "messages", &[])
                .transport,
            Some(ModelTransport::Codex(
                tool_credentials::CodexTransport::DirectResponses
            ))
        );
    }

    #[test]
    fn token_names_are_distinct_per_target() {
        let names = [
            token_name("claude_code"),
            token_name("claude_desktop"),
            token_name("codex_desktop"),
            token_name("pi"),
            token_name("dsh_web"),
            token_name("workbuddy"),
        ];
        for (index, left) in names.iter().enumerate() {
            assert!(!names[index + 1..].contains(left));
        }
    }
}
