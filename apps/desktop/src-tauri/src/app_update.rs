use std::{
    fs,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tauri_plugin_updater::{Error as UpdaterError, Update, UpdaterExt};

use crate::{drain_desktop_runtimes, shutdown_coordinator::global as shutdown};

const UPDATE_PROGRESS_EVENT: &str = "yeschoy://update-progress";
const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const RECOVERY_MARKER: &str = "update-install-recovery-v1";
const BACKGROUND_CHECK_INITIAL_DELAY: Duration = Duration::from_secs(45);
const BACKGROUND_CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
const BACKGROUND_CHECK_FRESH_WINDOW: Duration = Duration::from_secs(3 * 60 * 60);

static BACKGROUND_REQUEST_SEQ: AtomicUsize = AtomicUsize::new(0);

/// 查更新、下载更新这次走哪条线路；`None` 是直连。两件事都排在 `gate` 后面，不会同时改它。
static ROUTE: Mutex<Option<reqwest::Url>> = Mutex::new(None);

fn set_route(route: Option<reqwest::Url>) {
    *ROUTE.lock().unwrap_or_else(|e| e.into_inner()) = route;
}

fn current_route() -> Option<reqwest::Url> {
    ROUTE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn routed_client(builder: reqwest_updater::ClientBuilder) -> reqwest_updater::ClientBuilder {
    let builder = builder.connect_timeout(CONNECT_TIMEOUT);
    match current_route().map(|proxy| reqwest_updater::Proxy::all(proxy.as_str())) {
        Some(Ok(proxy)) => builder.proxy(proxy),
        Some(Err(_)) | None => builder.no_proxy(),
    }
}

fn network_error(error: &UpdaterError) -> bool {
    matches!(
        error,
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) | UpdaterError::ReleaseNotFound
    )
}

/// 跟着系统代理查更新；当前线路连不上就换另一条再查一次。
async fn check_on_routes(
    app: &tauri::AppHandle,
    endpoint: &str,
    public_key: &str,
) -> Result<Option<Update>, UpdaterError> {
    let endpoint: reqwest::Url = endpoint.parse()?;
    let routes = crate::net_route::routes_for(&endpoint);
    let last = routes.len() - 1;
    for (index, route) in routes.into_iter().enumerate() {
        let via_proxy = route.is_some();
        set_route(route);
        let checked = app
            .updater_builder()
            .timeout(CHECK_TIMEOUT)
            .pubkey(public_key)
            .configure_client(routed_client)
            .endpoints(vec![endpoint.clone()])?
            .build()?
            .check()
            .await;
        match checked {
            Err(error) if index < last && network_error(&error) => {
                crate::net_route::route_failed(&endpoint, via_proxy);
            }
            other => return other,
        }
    }
    unreachable!("routes_for always returns at least one route")
}

/// 按渠道优先级（例如 R2 镜像优先、GitHub 兜底）检查更新；前一条源站不可达时自动回退下一条。
async fn check_channel(
    app: &tauri::AppHandle,
    channel: &crate::update_channel::Channel,
) -> Result<Option<Update>, UpdaterError> {
    let endpoints = channel.endpoints();
    let last = endpoints.len().saturating_sub(1);
    for (index, endpoint) in endpoints.into_iter().enumerate() {
        match check_on_routes(app, endpoint, &channel.public_key).await {
            Err(error) if index < last && network_error(&error) => {
                log::warn!("desktop_update stage=endpoint_fallback index={index}");
            }
            other => return other,
        }
    }
    Err(UpdaterError::EmptyEndpoints)
}

#[derive(Clone)]
struct AvailableUpdate {
    update: Update,
    mandatory: bool,
    min_version: String,
}

#[derive(Default)]
pub(crate) struct AppUpdateState {
    gate: tokio::sync::Mutex<()>,
    available: Mutex<Option<AvailableUpdate>>,
    last_check_at: Mutex<Option<Instant>>,
}

impl AppUpdateState {
    fn available(&self) -> MutexGuard<'_, Option<AvailableUpdate>> {
        self.available
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn note_checked_now(&self) {
        *self
            .last_check_at
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Instant::now());
    }

    fn checked_within(&self, window: Duration) -> bool {
        self.last_check_at
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some_and(|at| at.elapsed() < window)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum UpdateAction {
    Check,
    Install,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AppUpdateRequest {
    request_id: String,
    action: UpdateAction,
    expected_version: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum UpdatePhase {
    Checking,
    Current,
    Available,
    Downloading,
    Restarting,
    Unavailable,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppUpdateResponse {
    schema_version: u8,
    request_id: String,
    phase: UpdatePhase,
    current_version: String,
    available_version: String,
    notes: String,
    downloaded_bytes: u64,
    total_bytes: u64,
    reason_code: &'static str,
    mandatory: bool,
    min_version: String,
}

impl AppUpdateResponse {
    fn new(
        request_id: &str,
        phase: UpdatePhase,
        current_version: &str,
        reason_code: &'static str,
    ) -> Self {
        Self {
            schema_version: 1,
            request_id: request_id.to_string(),
            phase,
            current_version: current_version.to_string(),
            available_version: String::new(),
            notes: String::new(),
            downloaded_bytes: 0,
            total_bytes: 0,
            reason_code,
            mandatory: false,
            min_version: String::new(),
        }
    }

    fn with_available_version(mut self, available_version: &str) -> Self {
        self.available_version = available_version.to_string();
        self
    }

    fn with_notes(mut self, notes: &str) -> Self {
        self.notes = bounded_notes(notes);
        self
    }

    fn with_progress(mut self, downloaded_bytes: u64, total_bytes: u64) -> Self {
        self.downloaded_bytes = downloaded_bytes;
        self.total_bytes = total_bytes;
        self
    }

    fn with_policy(mut self, mandatory: bool, min_version: &str) -> Self {
        self.mandatory = mandatory;
        self.min_version = min_version.to_string();
        self
    }
}

fn retain_mandatory_policy(
    held: Option<&AvailableUpdate>,
    response: AppUpdateResponse,
) -> AppUpdateResponse {
    let Some(entry) = held.filter(|item| item.mandatory) else {
        return response;
    };
    response
        .with_available_version(&entry.update.version)
        .with_notes(entry.update.body.as_deref().unwrap_or_default())
        .with_policy(true, &entry.min_version)
}

/// 启动后台周期检查：用户关窗进托盘或开机自启无窗口常驻时，仍能静默发现强制更新并在托盘高亮提示，
/// 不主动抢焦点弹出窗口。未配置更新公钥（开发构建、Linux deb）时直接退出不做无用轮询。
pub(crate) fn spawn_background_checker(app: tauri::AppHandle) {
    if crate::update_channel::compiled_channel().is_err() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut delay = BACKGROUND_CHECK_INITIAL_DELAY;
        loop {
            tokio::time::sleep(delay).await;
            delay = BACKGROUND_CHECK_INTERVAL;
            if shutdown().is_shutting_down() {
                break;
            }
            let state = app.state::<AppUpdateState>();
            if state.checked_within(BACKGROUND_CHECK_FRESH_WINDOW) {
                continue;
            }
            let seq = BACKGROUND_REQUEST_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
            let request_id = format!("update-bg-{seq}");
            let _ = check_update(&app, state.inner(), &request_id).await;
        }
    });
}

pub(crate) async fn update_manage(
    app: &tauri::AppHandle,
    state: &AppUpdateState,
    request: AppUpdateRequest,
) -> Result<AppUpdateResponse, String> {
    let current_version = app.package_info().version.to_string();
    if !valid_request_id(&request.request_id)
        || !valid_expected_version(request.action, &request.expected_version)
    {
        return Ok(AppUpdateResponse::new(
            &request.request_id,
            UpdatePhase::Failed,
            &current_version,
            "invalid_request",
        ));
    }

    Ok(match request.action {
        UpdateAction::Check => check_update(app, state, &request.request_id).await,
        UpdateAction::Install => {
            install_update(app, state, &request.request_id, &request.expected_version).await
        }
    })
}

async fn check_update(
    app: &tauri::AppHandle,
    state: &AppUpdateState,
    request_id: &str,
) -> AppUpdateResponse {
    let current_version = app.package_info().version.to_string();
    if take_recovery_marker() {
        let response = AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "install_failed_restarted",
        );
        emit_progress(app, &response);
        return response;
    }

    let Ok(permit) = shutdown().admit_operation() else {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "shutting_down",
        );
    };
    let Ok(gate) = permit.cancel_safe(state.gate.lock()).await else {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "shutting_down",
        );
    };

    let prior_mandatory = state.available().clone().filter(|item| item.mandatory);
    let checking = retain_mandatory_policy(
        prior_mandatory.as_ref(),
        AppUpdateResponse::new(
            request_id,
            UpdatePhase::Checking,
            &current_version,
            "checking",
        ),
    );
    emit_progress(app, &checking);

    let channel = match crate::update_channel::compiled_channel() {
        Ok(channel) => channel,
        Err(reason) => {
            *state.available() = None;
            crate::native_shell::set_mandatory_update(app, None);
            return AppUpdateResponse::new(
                request_id,
                UpdatePhase::Unavailable,
                &current_version,
                if reason == "updater_not_configured" {
                    "updater_not_configured"
                } else {
                    "manifest_invalid"
                },
            );
        }
    };
    state.note_checked_now();
    let checked = permit.cancel_safe(check_channel(app, &channel)).await;
    let response = match checked {
        Err(_) => retain_mandatory_policy(
            prior_mandatory.as_ref(),
            AppUpdateResponse::new(
                request_id,
                UpdatePhase::Failed,
                &current_version,
                "shutting_down",
            ),
        ),
        Ok(Err(error)) => {
            let base = unavailable_response(request_id, &current_version, &error);
            if prior_mandatory.is_some() {
                // 已确认低于最低版本门槛时，临时断网重查不能清掉强制状态。
                retain_mandatory_policy(prior_mandatory.as_ref(), base)
            } else {
                *state.available() = None;
                crate::native_shell::set_mandatory_update(app, None);
                base
            }
        }
        Ok(Ok(None)) => {
            *state.available() = None;
            crate::native_shell::set_mandatory_update(app, None);
            AppUpdateResponse::new(
                request_id,
                UpdatePhase::Current,
                &current_version,
                "no_update",
            )
        }
        Ok(Ok(Some(update))) => {
            if !channel.accepts(
                &update.raw_json,
                update.download_url.as_str(),
                &update.version,
            ) || update.signature.trim().is_empty()
            {
                let base = AppUpdateResponse::new(
                    request_id,
                    UpdatePhase::Unavailable,
                    &current_version,
                    "manifest_invalid",
                );
                if prior_mandatory.is_some() {
                    retain_mandatory_policy(prior_mandatory.as_ref(), base)
                } else {
                    *state.available() = None;
                    crate::native_shell::set_mandatory_update(app, None);
                    base
                }
            } else {
                let min_version =
                    crate::update_channel::manifest_min_version(&update.raw_json, &update.version)
                        .unwrap_or_default();
                let mandatory = !min_version.is_empty()
                    && crate::update_channel::is_below_min_version(&current_version, &min_version);
                let notes = update.body.as_deref().unwrap_or_default();
                let response = AppUpdateResponse::new(
                    request_id,
                    UpdatePhase::Available,
                    &current_version,
                    "update_available",
                )
                .with_available_version(&update.version)
                .with_notes(notes)
                .with_policy(mandatory, &min_version);
                crate::native_shell::set_mandatory_update(
                    app,
                    mandatory.then_some(update.version.as_str()),
                );
                *state.available() = Some(AvailableUpdate {
                    update,
                    mandatory,
                    min_version,
                });
                response
            }
        }
    };
    drop(gate);
    emit_progress(app, &response);
    response
}

async fn install_update(
    app: &tauri::AppHandle,
    state: &AppUpdateState,
    request_id: &str,
    expected_version: &str,
) -> AppUpdateResponse {
    let current_version = app.package_info().version.to_string();
    let Ok(permit) = shutdown().admit_operation() else {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "shutting_down",
        );
    };
    let Ok(gate) = permit.cancel_safe(state.gate.lock()).await else {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "shutting_down",
        );
    };

    let available = state.available().clone();
    let Some(AvailableUpdate {
        mut update,
        mandatory,
        min_version,
    }) = available
    else {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "update_not_checked",
        );
    };
    let notes = update.body.as_deref().unwrap_or_default().to_string();
    if update.version != expected_version {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "stale_version",
        )
        .with_available_version(&update.version)
        .with_notes(&notes)
        .with_policy(mandatory, &min_version);
    }

    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let downloaded = Arc::new(AtomicU64::new(0));
    let total = Arc::new(AtomicU64::new(0));
    let callback_downloaded = downloaded.clone();
    let callback_total = total.clone();
    let callback_app = app.clone();
    let callback_request_id = request_id.to_string();
    let callback_version = update.version.clone();
    let callback_notes = notes.clone();
    let callback_min_version = min_version.clone();
    let callback_current = current_version.clone();
    let mut last_emitted = Instant::now() - PROGRESS_INTERVAL;
    let initial = AppUpdateResponse::new(
        request_id,
        UpdatePhase::Downloading,
        &current_version,
        "downloading",
    )
    .with_available_version(&update.version)
    .with_notes(&notes)
    .with_policy(mandatory, &min_version);
    emit_progress(app, &initial);

    let mut on_chunk = move |chunk: usize, announced_total: Option<u64>| {
        let observed =
            callback_downloaded.fetch_add(chunk as u64, Ordering::Relaxed) + chunk as u64;
        let announced = announced_total.unwrap_or(0);
        callback_total.store(announced, Ordering::Relaxed);
        if last_emitted.elapsed() >= PROGRESS_INTERVAL {
            last_emitted = Instant::now();
            emit_progress(
                &callback_app,
                &AppUpdateResponse::new(
                    &callback_request_id,
                    UpdatePhase::Downloading,
                    &callback_current,
                    "downloading",
                )
                .with_available_version(&callback_version)
                .with_notes(&callback_notes)
                .with_policy(mandatory, &callback_min_version)
                .with_progress(observed, announced),
            );
        }
    };
    let routes = crate::net_route::routes_for(&update.download_url);
    set_route(routes.first().cloned().flatten());
    let mut downloaded_bytes = permit
        .cancel_safe(update.download(&mut on_chunk, || {}))
        .await;
    if let Ok(Err(error)) = &downloaded_bytes {
        let current = current_route();
        if network_error(error) {
            if let Some(other) = routes.into_iter().find(|route| *route != current) {
                crate::net_route::route_failed(&update.download_url, current.is_some());
                set_route(other);
                downloaded.store(0, Ordering::Relaxed);
                downloaded_bytes = permit
                    .cancel_safe(update.download(&mut on_chunk, || {}))
                    .await;
            }
        }
    }
    let bytes = match downloaded_bytes {
        Err(_) => {
            return AppUpdateResponse::new(
                request_id,
                UpdatePhase::Failed,
                &current_version,
                "shutting_down",
            )
            .with_available_version(&update.version)
            .with_notes(&notes)
            .with_policy(mandatory, &min_version)
            .with_progress(
                downloaded.load(Ordering::Relaxed),
                total.load(Ordering::Relaxed),
            );
        }
        Ok(Err(error)) => {
            let response = AppUpdateResponse::new(
                request_id,
                UpdatePhase::Failed,
                &current_version,
                download_reason(&error),
            )
            .with_available_version(&update.version)
            .with_notes(&notes)
            .with_policy(mandatory, &min_version)
            .with_progress(
                downloaded.load(Ordering::Relaxed),
                total.load(Ordering::Relaxed),
            );
            emit_progress(app, &response);
            return response;
        }
        Ok(Ok(bytes)) => bytes,
    };

    let restarting = AppUpdateResponse::new(
        request_id,
        UpdatePhase::Restarting,
        &current_version,
        "preparing_restart",
    )
    .with_available_version(&update.version)
    .with_notes(&notes)
    .with_policy(mandatory, &min_version)
    .with_progress(
        downloaded.load(Ordering::Relaxed),
        total.load(Ordering::Relaxed),
    );
    emit_progress(app, &restarting);

    // Verified bytes are now process-owned. Release both updater admission and
    // its private gate before requesting shared shutdown, otherwise the drain
    // would wait on the updater itself.
    drop(gate);
    drop(permit);
    if !shutdown().request_shutdown() {
        return AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "shutting_down",
        )
        .with_available_version(&update.version)
        .with_notes(&notes)
        .with_policy(mandatory, &min_version)
        .with_progress(
            downloaded.load(Ordering::Relaxed),
            total.load(Ordering::Relaxed),
        );
    }
    if !drain_desktop_runtimes(app).await {
        let response = AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "shutdown_failed",
        )
        .with_available_version(&update.version)
        .with_notes(&notes)
        .with_policy(mandatory, &min_version)
        .with_progress(
            downloaded.load(Ordering::Relaxed),
            total.load(Ordering::Relaxed),
        );
        emit_progress(app, &response);
        write_recovery_marker();
        app.request_restart();
        return response;
    }

    if update.install(&bytes).is_err() {
        log::error!("desktop_update stage=install_failed");
        let response = AppUpdateResponse::new(
            request_id,
            UpdatePhase::Failed,
            &current_version,
            "install_failed",
        )
        .with_available_version(&update.version)
        .with_notes(&notes)
        .with_policy(mandatory, &min_version)
        .with_progress(
            downloaded.load(Ordering::Relaxed),
            total.load(Ordering::Relaxed),
        );
        emit_progress(app, &response);
        write_recovery_marker();
        app.request_restart();
        return response;
    }

    // Windows' updater exits while launching the installer. macOS reaches this
    // line after replacing the signed app bundle and must request a restart.
    app.request_restart();
    restarting
}

fn emit_progress(app: &tauri::AppHandle, response: &AppUpdateResponse) {
    // 轻量后台或开机静默启动时主窗口不存在，跳过事件推送避免刷屏警告。
    if app.get_webview_window("main").is_none() {
        return;
    }
    if app
        .emit_to("main", UPDATE_PROGRESS_EVENT, response)
        .is_err()
    {
        log::warn!("desktop_update stage=progress_emit_failed");
    }
}

fn unavailable_response(
    request_id: &str,
    current_version: &str,
    error: &UpdaterError,
) -> AppUpdateResponse {
    AppUpdateResponse::new(
        request_id,
        UpdatePhase::Unavailable,
        current_version,
        check_reason(error),
    )
}

fn check_reason(error: &UpdaterError) -> &'static str {
    match error {
        UpdaterError::EmptyEndpoints => "updater_not_configured",
        UpdaterError::UnsupportedArch | UpdaterError::UnsupportedOs => "platform_unsupported",
        UpdaterError::InsecureTransportProtocol => "endpoint_invalid",
        UpdaterError::Serialization(_)
        | UpdaterError::TargetNotFound(_)
        | UpdaterError::UrlParse(_) => "manifest_invalid",
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) | UpdaterError::ReleaseNotFound => {
            "channel_unavailable"
        }
        _ => "check_failed",
    }
}

fn download_reason(error: &UpdaterError) -> &'static str {
    match error {
        UpdaterError::Minisign(_) | UpdaterError::Base64(_) | UpdaterError::SignatureUtf8(_) => {
            "signature_invalid"
        }
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) => "download_failed",
        _ => "artifact_invalid",
    }
}

fn valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_expected_version(action: UpdateAction, value: &str) -> bool {
    if action == UpdateAction::Check {
        return value.is_empty();
    }
    !value.is_empty()
        && value.len() <= 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'))
}

fn bounded_notes(value: &str) -> String {
    value.chars().take(600).collect()
}

fn recovery_marker_path() -> Option<std::path::PathBuf> {
    crate::storage::state_dir().map(|directory| directory.join(RECOVERY_MARKER))
}

fn take_recovery_marker() -> bool {
    recovery_marker_path().is_some_and(|path| {
        if path.is_file() {
            let _ = fs::remove_file(path);
            true
        } else {
            false
        }
    })
}

fn write_recovery_marker() {
    let Some(path) = recovery_marker_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err()
        || fs::write(path, b"install_failed_restarted\n").is_err()
    {
        log::warn!("desktop_update stage=recovery_marker_failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_and_expected_versions_are_closed() {
        assert!(valid_request_id("update-123_A"));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id("../update"));
        assert!(valid_expected_version(UpdateAction::Check, ""));
        assert!(!valid_expected_version(UpdateAction::Check, "0.4.14"));
        assert!(valid_expected_version(UpdateAction::Install, "0.4.14"));
        assert!(!valid_expected_version(UpdateAction::Install, ""));
        assert!(!valid_expected_version(
            UpdateAction::Install,
            "https://example.invalid/update"
        ));
    }

    #[test]
    fn notes_are_unicode_safe_and_bounded() {
        let notes = "菜".repeat(700);
        let bounded = bounded_notes(&notes);
        assert_eq!(bounded.chars().count(), 600);
        assert!(bounded.is_char_boundary(bounded.len()));
    }

    #[test]
    fn updater_state_has_an_independent_gate_and_empty_candidate() {
        let state = AppUpdateState::default();
        assert!(state.gate.try_lock().is_ok());
        assert!(state.available().is_none());
        assert!(!state.checked_within(Duration::from_secs(60)));
        state.note_checked_now();
        assert!(state.checked_within(Duration::from_secs(60)));
    }

    #[test]
    fn response_serializes_mandatory_policy_fields() {
        let response = AppUpdateResponse::new(
            "update-1",
            UpdatePhase::Available,
            "0.5.13",
            "update_available",
        )
        .with_available_version("0.6.0")
        .with_policy(true, "0.6.0");
        let encoded = serde_json::to_value(&response).expect("serialize response");
        assert_eq!(encoded["mandatory"], true);
        assert_eq!(encoded["minVersion"], "0.6.0");
    }
}
