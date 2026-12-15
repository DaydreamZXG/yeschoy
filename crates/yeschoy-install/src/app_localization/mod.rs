//! Desktop app localization (`claude_desktop` & `codex_desktop`).
//!
//! Fetches verified Chinese language packs on demand from Gitee (with automatic
//! GitHub fallback and local verified cache reuse) so the YesChoy client stays
//! lightweight without embedding third-party dictionaries.

mod asar;
mod backup;
mod claude;
mod codex;
mod manifest;

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

use crate::{events::EventSink, platform, shutdown_coordinator, storage, tool_adapters};
use backup::{load_state, patch_still_intact};
use manifest::{
    build_client, default_routes, fetch_manifest_from_routes, read_pack_files, resolve_pack,
    supported_tool, valid_locale, PackSource,
};

pub const PROGRESS_EVENT: &str = "yeschoy://l10n-progress";
const TOOLS: [&str; 2] = ["claude_desktop", "codex_desktop"];
const DEFAULT_LOCALE: &str = "zh-CN";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalizationRequest {
    pub request_id: String,
    pub action: String,
    #[serde(default)]
    pub tool_id: String,
    #[serde(default)]
    pub locale: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolLocalizationStatus {
    pub tool_id: &'static str,
    pub installed: bool,
    pub supported: bool,
    pub app_version: String,
    pub state: &'static str,
    pub applied_mode: &'static str,
    pub applied_pack_version: String,
    pub available_pack_version: String,
    pub can_restore: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalizationProjection {
    pub schema_version: u8,
    pub request_id: String,
    pub phase: &'static str,
    pub active_tool_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub can_cancel: bool,
    pub source: &'static str,
    pub reason_code: &'static str,
    pub tools: Vec<ToolLocalizationStatus>,
}

struct ActiveJob {
    tool_id: String,
    phase: &'static str,
    downloaded_bytes: u64,
    total_bytes: u64,
    can_cancel: bool,
    source: &'static str,
    reason_code: &'static str,
    cancel: Option<watch::Sender<bool>>,
}

#[derive(Default)]
struct InnerState {
    active: Option<ActiveJob>,
    available_versions: BTreeMap<String, String>,
    last_source: Option<&'static str>,
}

#[derive(Clone, Default)]
pub struct LocalizationState {
    inner: Arc<Mutex<InnerState>>,
}

struct DetectedDesktopApp {
    path: PathBuf,
    version: String,
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn desktop_supported_on_platform() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

fn detect_desktop_app(tool_id: &str) -> Option<DetectedDesktopApp> {
    if !desktop_supported_on_platform() {
        return None;
    }
    let candidates = tool_adapters::activation_candidates(tool_id);
    if let Some(first) = candidates.into_iter().find(|c| {
        !(tool_id == "codex_desktop" && tool_adapters::codex_desktop::is_cli_installation(&c.path))
    }) {
        let version = if first.version.is_empty() && tool_id == "claude_desktop" {
            claude::detect_app_version_from_plist(&first.path)
        } else {
            first.version
        };
        return Some(DetectedDesktopApp {
            path: first.path,
            version,
        });
    }
    None
}

async fn resolve_desktop_app_for_apply(tool_id: &str) -> Option<DetectedDesktopApp> {
    if let Some(found) = detect_desktop_app(tool_id) {
        return Some(found);
    }
    let resolved = tool_adapters::resolve_preferred_installation(tool_id)
        .await
        .ok()?;
    if tool_id == "codex_desktop"
        && tool_adapters::codex_desktop::is_cli_installation(&resolved.path)
    {
        return None;
    }
    if resolved.path.exists() {
        let version = if tool_id == "claude_desktop" {
            claude::detect_app_version_from_plist(&resolved.path)
        } else {
            String::new()
        };
        return Some(DetectedDesktopApp {
            path: resolved.path,
            version,
        });
    }
    None
}

fn inspect_all_tools(
    state_root: Option<&Path>,
    available_versions: &BTreeMap<String, String>,
) -> Vec<ToolLocalizationStatus> {
    let supported = desktop_supported_on_platform();
    TOOLS
        .iter()
        .map(|&tool_id| {
            let available = available_versions.get(tool_id).cloned().unwrap_or_default();
            if !supported {
                return ToolLocalizationStatus {
                    tool_id,
                    installed: false,
                    supported: false,
                    app_version: String::new(),
                    state: "unsupported",
                    applied_mode: "none",
                    applied_pack_version: String::new(),
                    available_pack_version: available,
                    can_restore: false,
                };
            }
            let Some(detected) = detect_desktop_app(tool_id) else {
                let has_state = state_root.and_then(|r| load_state(r, tool_id)).is_some();
                return ToolLocalizationStatus {
                    tool_id,
                    installed: false,
                    supported: true,
                    app_version: String::new(),
                    state: "not_installed",
                    applied_mode: "none",
                    applied_pack_version: String::new(),
                    available_pack_version: available,
                    can_restore: has_state,
                };
            };
            let applied = state_root.and_then(|root| load_state(root, tool_id));
            match applied {
                Some(record) => {
                    let intact = patch_still_intact(&record, &detected.version);
                    let applied_mode = match record.applied_mode.as_str() {
                        "full" => "full",
                        "locale_only" => "locale_only",
                        _ => "none",
                    };
                    ToolLocalizationStatus {
                        tool_id,
                        installed: true,
                        supported: true,
                        app_version: detected.version,
                        state: if intact { "localized" } else { "needs_reapply" },
                        applied_mode,
                        applied_pack_version: record.pack_version,
                        available_pack_version: available,
                        can_restore: true,
                    }
                }
                None => ToolLocalizationStatus {
                    tool_id,
                    installed: true,
                    supported: true,
                    app_version: detected.version,
                    state: "not_localized",
                    applied_mode: "none",
                    applied_pack_version: String::new(),
                    available_pack_version: available,
                    can_restore: false,
                },
            }
        })
        .collect()
}

fn snapshot_projection(
    state: &LocalizationState,
    request_id: String,
    override_phase: Option<&'static str>,
    override_reason: Option<&'static str>,
) -> LocalizationProjection {
    let state_root = storage::state_dir();
    let (active_tool_id, phase, downloaded, total, can_cancel, source, reason_code, available) = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let available = guard.available_versions.clone();
        if let Some(job) = &guard.active {
            (
                job.tool_id.clone(),
                override_phase.unwrap_or(job.phase),
                job.downloaded_bytes,
                job.total_bytes,
                job.can_cancel,
                job.source,
                override_reason.unwrap_or(job.reason_code),
                available,
            )
        } else {
            (
                String::new(),
                override_phase.unwrap_or("idle"),
                0,
                0,
                false,
                guard.last_source.unwrap_or("none"),
                override_reason.unwrap_or("none"),
                available,
            )
        }
    };
    let tools = inspect_all_tools(state_root.as_deref(), &available);
    LocalizationProjection {
        schema_version: 1,
        request_id,
        phase,
        active_tool_id,
        downloaded_bytes: downloaded,
        total_bytes: total,
        can_cancel,
        source,
        reason_code,
        tools,
    }
}

fn emit_progress(sink: &dyn EventSink, state: &LocalizationState, request_id: &str) {
    let projection = snapshot_projection(state, request_id.to_owned(), None, None);
    let _ = crate::events::emit(sink, PROGRESS_EVENT, &projection);
}

fn is_busy(state: &LocalizationState) -> bool {
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.active.as_ref().is_some_and(|job| {
        matches!(
            job.phase,
            "checking" | "downloading" | "verifying" | "patching" | "restoring"
        )
    })
}

pub async fn localization_manage(
    state: LocalizationState,
    events: Arc<dyn EventSink>,
    request: LocalizationRequest,
) -> Result<LocalizationProjection, String> {
    if !valid_request_id(&request.request_id) {
        return Err("invalid_request".into());
    }
    let locale = if request.locale.is_empty() {
        DEFAULT_LOCALE
    } else if valid_locale(&request.locale) {
        request.locale.as_str()
    } else {
        return Err("invalid_locale".into());
    };

    match request.action.as_str() {
        "inspect" => Ok(snapshot_projection(&state, request.request_id, None, None)),

        "check_updates" => {
            if is_busy(&state) {
                return Ok(snapshot_projection(&state, request.request_id, None, None));
            }
            let client = build_client().map_err(str::to_owned)?;
            let routes = default_routes();
            match fetch_manifest_from_routes(&client, &routes).await {
                Ok((manifest, source, _)) => {
                    {
                        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.last_source = Some(source.as_str());
                        for pack in manifest.packs {
                            if pack.locale == locale {
                                guard.available_versions.insert(pack.tool_id, pack.version);
                            }
                        }
                    }
                    Ok(snapshot_projection(
                        &state,
                        request.request_id,
                        Some("idle"),
                        Some("none"),
                    ))
                }
                Err(reason) => Ok(snapshot_projection(
                    &state,
                    request.request_id,
                    Some("failed"),
                    Some(reason),
                )),
            }
        }

        "cancel" => {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = guard.active.as_mut() {
                if job.can_cancel {
                    if let Some(tx) = &job.cancel {
                        let _ = tx.send(true);
                    }
                    job.can_cancel = false;
                }
            }
            drop(guard);
            Ok(snapshot_projection(&state, request.request_id, None, None))
        }

        "apply" => {
            if !supported_tool(&request.tool_id) {
                return Err("unsupported_tool".into());
            }
            if !desktop_supported_on_platform() {
                return Ok(snapshot_projection(
                    &state,
                    request.request_id,
                    Some("failed"),
                    Some("unsupported_platform"),
                ));
            }
            if is_busy(&state) {
                return Ok(snapshot_projection(&state, request.request_id, None, None));
            }
            let Some(detected) = resolve_desktop_app_for_apply(&request.tool_id).await else {
                return Ok(snapshot_projection(
                    &state,
                    request.request_id,
                    Some("failed"),
                    Some("app_not_installed"),
                ));
            };
            let _permit = shutdown_coordinator::global()
                .admit_operation()
                .map_err(|_| "assistant_shutting_down")?;

            let (cancel_tx, cancel_rx) = watch::channel(false);
            {
                let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.active = Some(ActiveJob {
                    tool_id: request.tool_id.clone(),
                    phase: "checking",
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    can_cancel: true,
                    source: "none",
                    reason_code: "none",
                    cancel: Some(cancel_tx),
                });
            }

            let initial = snapshot_projection(&state, request.request_id.clone(), None, None);
            let bg_state = state.clone();
            let bg_events = events.clone();
            let bg_req_id = request.request_id.clone();
            let bg_tool = request.tool_id.clone();
            let bg_locale = locale.to_owned();

            tokio::spawn(async move {
                let _bg_permit = match shutdown_coordinator::global().admit_operation() {
                    Ok(permit) => permit,
                    Err(_) => {
                        finish_job(
                            &bg_state,
                            &*bg_events,
                            &bg_req_id,
                            "failed",
                            "assistant_shutting_down",
                            "none",
                        );
                        return;
                    }
                };
                run_apply_job(
                    bg_state, bg_events, bg_req_id, bg_tool, bg_locale, detected, cancel_rx,
                )
                .await;
            });

            Ok(initial)
        }

        "restore" => {
            if !supported_tool(&request.tool_id) {
                return Err("unsupported_tool".into());
            }
            if is_busy(&state) {
                return Ok(snapshot_projection(&state, request.request_id, None, None));
            }
            let Some(state_root) = storage::state_dir() else {
                return Ok(snapshot_projection(
                    &state,
                    request.request_id,
                    Some("failed"),
                    Some("storage_unavailable"),
                ));
            };
            let Some(applied) = load_state(&state_root, &request.tool_id) else {
                return Ok(snapshot_projection(
                    &state,
                    request.request_id,
                    Some("failed"),
                    Some("nothing_to_restore"),
                ));
            };
            let _permit = shutdown_coordinator::global()
                .admit_operation()
                .map_err(|_| "assistant_shutting_down")?;

            {
                let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.active = Some(ActiveJob {
                    tool_id: request.tool_id.clone(),
                    phase: "restoring",
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    can_cancel: false,
                    source: "none",
                    reason_code: "none",
                    cancel: None,
                });
            }
            let initial = snapshot_projection(&state, request.request_id.clone(), None, None);
            let bg_state = state.clone();
            let bg_events = events.clone();
            let bg_req_id = request.request_id.clone();
            let bg_tool = request.tool_id.clone();

            tokio::spawn(async move {
                let _bg_permit = match shutdown_coordinator::global().admit_operation() {
                    Ok(permit) => permit,
                    Err(_) => {
                        finish_job(
                            &bg_state,
                            &*bg_events,
                            &bg_req_id,
                            "failed",
                            "assistant_shutting_down",
                            "none",
                        );
                        return;
                    }
                };
                run_restore_job(bg_state, bg_events, bg_req_id, bg_tool, state_root, applied).await;
            });

            Ok(initial)
        }

        _ => Err("invalid_action".into()),
    }
}

async fn run_apply_job(
    state: LocalizationState,
    events: Arc<dyn EventSink>,
    request_id: String,
    tool_id: String,
    locale: String,
    detected: DetectedDesktopApp,
    cancel_rx: watch::Receiver<bool>,
) {
    let Some(cache_root) = storage::cache_dir().map(|r| r.join("l10n")) else {
        finish_job(
            &state,
            &*events,
            &request_id,
            "failed",
            "cache_unavailable",
            "none",
        );
        return;
    };
    let Some(state_root) = storage::state_dir() else {
        finish_job(
            &state,
            &*events,
            &request_id,
            "failed",
            "storage_unavailable",
            "none",
        );
        return;
    };
    let Some(home) = platform::user_home() else {
        finish_job(
            &state,
            &*events,
            &request_id,
            "failed",
            "storage_unavailable",
            "none",
        );
        return;
    };
    let client = match build_client() {
        Ok(c) => c,
        Err(reason) => {
            finish_job(&state, &*events, &request_id, "failed", reason, "none");
            return;
        }
    };
    let routes = default_routes();

    let mut last_emit_bytes: u64 = 0;
    let resolved = match resolve_pack(
        &client,
        &routes,
        &cache_root,
        &tool_id,
        &locale,
        &cancel_rx,
        |source: PackSource, downloaded, total| {
            {
                let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(job) = guard.active.as_mut() {
                    job.phase = if downloaded >= total && total > 0 {
                        "verifying"
                    } else {
                        "downloading"
                    };
                    job.source = source.as_str();
                    job.downloaded_bytes = downloaded;
                    job.total_bytes = total;
                    job.can_cancel = job.phase == "downloading";
                }
            }
            if downloaded == 0
                || downloaded >= total
                || downloaded.saturating_sub(last_emit_bytes) >= 64 * 1024
            {
                last_emit_bytes = downloaded;
                emit_progress(&*events, &state, &request_id);
            }
        },
    )
    .await
    {
        Ok(pack) => pack,
        Err("cancelled") => {
            finish_job(
                &state,
                &*events,
                &request_id,
                "cancelled",
                "cancelled",
                "none",
            );
            return;
        }
        Err(reason) => {
            finish_job(&state, &*events, &request_id, "failed", reason, "none");
            return;
        }
    };

    let source_str = resolved.source.as_str();
    {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_source = Some(source_str);
        guard
            .available_versions
            .insert(tool_id.clone(), resolved.entry.version.clone());
        if let Some(job) = guard.active.as_mut() {
            job.phase = "patching";
            job.source = source_str;
            job.downloaded_bytes = resolved.entry.size;
            job.total_bytes = resolved.entry.size;
            job.can_cancel = false;
        }
    }
    emit_progress(&*events, &state, &request_id);

    // Gracefully quit the desktop app if it is currently running so files aren't locked.
    let was_running =
        tool_adapters::desktop_lifecycle::quit_for_reconfigure(&tool_id, &detected.path)
            .await
            .unwrap_or(false);

    let tool_for_patch = tool_id.clone();
    let app_path_for_patch = detected.path.clone();
    let app_ver = detected.version.clone();
    let entry = resolved.entry.clone();
    let zip_path = resolved.zip_path.clone();

    let patch_result = tokio::task::spawn_blocking(move || {
        let pack_files = read_pack_files(&zip_path)?;
        let previous = load_state(&state_root, &tool_for_patch);
        match tool_for_patch.as_str() {
            "claude_desktop" => {
                let layout = claude::detect_layout(&app_path_for_patch)?;
                let configs = claude::user_config_paths(&home);
                claude::apply_claude_localization(
                    &layout,
                    &configs,
                    &state_root,
                    &app_ver,
                    &entry,
                    &pack_files,
                    previous.as_ref(),
                )
            }
            "codex_desktop" => {
                let layout = codex::detect_layout(&app_path_for_patch);
                let codex_home = tool_adapters::codex_desktop::config_dir(&home)
                    .map_err(|_| "config_write_failed")?;
                codex::apply_codex_localization(
                    &layout,
                    &codex_home,
                    &state_root,
                    &app_ver,
                    &entry,
                    &pack_files,
                    previous.as_ref(),
                )
            }
            _ => Err("unsupported_tool"),
        }
    })
    .await
    .unwrap_or(Err("patch_failed"));

    match patch_result {
        Ok(applied) => {
            log::info!(
                "l10n_apply stage=done tool={} mode={} source={}",
                tool_id,
                applied.applied_mode,
                source_str
            );
            if was_running {
                let _ =
                    tool_adapters::desktop_lifecycle::open_and_wait(&tool_id, &detected.path).await;
            }
            finish_job(&state, &*events, &request_id, "done", "none", source_str);
        }
        Err(reason) => {
            log::warn!("l10n_apply stage=failed tool={} reason={reason}", tool_id);
            finish_job(&state, &*events, &request_id, "failed", reason, source_str);
        }
    }
}

async fn run_restore_job(
    state: LocalizationState,
    events: Arc<dyn EventSink>,
    request_id: String,
    tool_id: String,
    state_root: PathBuf,
    applied: backup::AppliedState,
) {
    emit_progress(&*events, &state, &request_id);
    let detected = detect_desktop_app(&tool_id);
    let was_running = if let Some(app) = &detected {
        tool_adapters::desktop_lifecycle::quit_for_reconfigure(&tool_id, &app.path)
            .await
            .unwrap_or(false)
    } else {
        false
    };

    let tool_for_restore = tool_id.clone();
    let result = tokio::task::spawn_blocking(move || match tool_for_restore.as_str() {
        "claude_desktop" => claude::restore_claude_localization(&state_root, &applied),
        "codex_desktop" => codex::restore_codex_localization(&state_root, &applied),
        _ => Err("unsupported_tool"),
    })
    .await
    .unwrap_or(Err("restore_failed"));

    match result {
        Ok(()) => {
            log::info!("l10n_restore stage=done tool={tool_id}");
            if was_running {
                if let Some(app) = &detected {
                    let _ =
                        tool_adapters::desktop_lifecycle::open_and_wait(&tool_id, &app.path).await;
                }
            }
            finish_job(&state, &*events, &request_id, "done", "none", "none");
        }
        Err(reason) => {
            log::warn!("l10n_restore stage=failed tool={tool_id} reason={reason}");
            finish_job(&state, &*events, &request_id, "failed", reason, "none");
        }
    }
}

fn finish_job(
    state: &LocalizationState,
    events: &dyn EventSink,
    request_id: &str,
    phase: &'static str,
    reason_code: &'static str,
    source: &'static str,
) {
    {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = guard.active.as_mut() {
            job.phase = phase;
            job.reason_code = reason_code;
            job.can_cancel = false;
            job.cancel = None;
            if source != "none" {
                job.source = source;
            }
        }
    }
    emit_progress(events, state, request_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EmitFailed;

    struct NullSink;
    impl EventSink for NullSink {
        fn emit_json(
            &self,
            _event: &'static str,
            _payload: serde_json::Value,
        ) -> Result<(), EmitFailed> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn inspect_is_read_only_and_rejects_invalid_requests() {
        let state = LocalizationState::default();
        let sink: Arc<dyn EventSink> = Arc::new(NullSink);

        let err = localization_manage(
            state.clone(),
            sink.clone(),
            LocalizationRequest {
                request_id: "bad id!".into(),
                action: "inspect".into(),
                tool_id: String::new(),
                locale: String::new(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, "invalid_request");

        let err = localization_manage(
            state.clone(),
            sink.clone(),
            LocalizationRequest {
                request_id: "l10n-1".into(),
                action: "apply".into(),
                tool_id: "cursor".into(),
                locale: "zh-CN".into(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, "unsupported_tool");

        let projection = localization_manage(
            state,
            sink,
            LocalizationRequest {
                request_id: "l10n-2".into(),
                action: "inspect".into(),
                tool_id: String::new(),
                locale: String::new(),
            },
        )
        .await
        .unwrap();
        assert_eq!(projection.schema_version, 1);
        assert_eq!(projection.request_id, "l10n-2");
        assert_eq!(projection.tools.len(), 2);
        assert_eq!(projection.tools[0].tool_id, "claude_desktop");
        assert_eq!(projection.tools[1].tool_id, "codex_desktop");
    }
}
