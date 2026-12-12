#[cfg(all(not(debug_assertions), not(feature = "custom-protocol")))]
compile_error!("release builds require the embedded frontend");

#[cfg(feature = "custom-protocol")]
const FRONTEND_MODE: &str = "embedded-custom-protocol";
#[cfg(not(feature = "custom-protocol"))]
const FRONTEND_MODE: &str = "dev-server";
#[cfg(feature = "custom-protocol")]
const FRONTEND_MODE_MARKER: &str = "desktop_shell frontend_mode=embedded-custom-protocol";
#[cfg(not(feature = "custom-protocol"))]
const FRONTEND_MODE_MARKER: &str = "desktop_shell frontend_mode=dev-server";

mod account_finance;
mod account_v2;
mod app_installation;
mod app_update;
mod claude_bridge;
mod claude_login_takeover;
mod cline_bridge;
mod codex_bridge;
mod codex_history_takeover;
mod codex_responses_bridge;
mod config_reveal;
mod connection_recovery;
mod connectivity;
mod connectivity_core;
mod data_purge;
mod desktop_app_discovery;
mod desktop_app_discovery_core;
mod feedback;
mod hermes_bridge;
#[cfg(test)]
mod ipc_contract;
mod legacy;
#[cfg(target_os = "linux")]
mod linux_renderer;
mod local_bridge;
mod logging;
mod manual_locations;
mod model_catalog;
mod native_shell;
mod net_route;
mod open_connection;
mod openclaw_bridge;
mod opencode_bridge;
mod platform;
mod probe_marks;
mod provider;
mod provider_presets;
mod proxy;
mod update_channel;
// Client-first OAuth preparation. Deliberately dormant until the server and
// local-bridge bearer/billing contract are deployed and integration-tested.
mod exit_restore;
mod oauth_pkce;
mod request_diagnostics;
mod service_catalog;
mod service_catalog_core;
mod shell_environment;
mod shutdown_coordinator;
mod station_connect;
mod station_connect_exchange;
mod station_connect_loopback;
mod station_origin;
mod station_probe;
mod station_trust;
mod storage;
mod token_estimate;
mod tool_activation;
mod tool_adapters;
mod tool_credentials;
mod tool_discovery;
mod tool_discovery_core;
mod tool_discovery_v2;
mod tool_model_profile;
mod tool_registry;
mod tool_selection_core;
mod ui_language;
mod upstream_auth;
mod window_appearance;
mod windows_cli_locations;

pub use data_purge::purge_helper_exit_code;
pub use tool_credentials::credential_helper_exit_code;

use exit_restore::{ExitResponse, ExitStatus};
use serde::Serialize;
use tauri::{Emitter, Manager};

use shutdown_coordinator::{
    global as shutdown, DrainOutcome, ShutdownProgress, FINISHING_NOTICE_AFTER, RUNTIME_STOP_GRACE,
};

#[cfg(not(target_os = "windows"))]
const CLOSE_CHOICE_EVENT: &str = "yeschoy://close-choice";
const EXIT_PROGRESS_EVENT: &str = "yeschoy://exit-progress";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    linux_renderer::prefer_cpu_painting();
    // 先搬旧数据目录再开日志：日志写在数据目录里，Windows 上开着的日志文件
    // 会让整个目录改不了名。
    legacy::move_in();
    logging::init();
    // 缓存在数据目录里，所以在搬目录之后；在恢复转发、改写已接应用之前，它们都要查型号。
    model_catalog::adopt_cached();
    log::info!("{FRONTEND_MODE_MARKER} selected={FRONTEND_MODE}");
    let claude_code_runtime = tool_adapters::claude_code::ClaudeCodeRuntimeState::default();
    let resume_claude_code_runtime = claude_code_runtime.clone();
    let claude_runtime = tool_adapters::claude_desktop::ClaudeDesktopRuntimeState::default();
    let resume_claude_runtime = claude_runtime.clone();
    let codex_runtime = tool_adapters::codex_desktop::CodexRuntimeState::default();
    let resume_codex_runtime = codex_runtime.clone();
    let mut builder = tauri::Builder::default();
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        // Claude Desktop's alias forwarder owns a fixed loopback port, and a
        // second instance would only duplicate the UI. Register this before
        // every other plugin so the existing process stays the sole runtime
        // owner and a second launch just focuses the existing window.
        // The `deep-link` feature on single-instance forwards argv to
        // `tauri-plugin-deep-link` before this callback; do not ignore `_args`.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main_webview(app);
        }));
    }
    let app = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(account_v2::AccountV2State::default())
        .manage(station_connect_loopback::StationConnectLoopbackState::default())
        .manage(app_installation::AppInstallationState::default())
        .manage(app_update::AppUpdateState::default())
        .manage(tool_activation::ActivationOperationState::default())
        .manage(claude_code_runtime)
        .manage(claude_runtime)
        .manage(codex_runtime)
        .manage(tool_adapters::dsh_web::DshRuntimeState::default())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if shutdown().is_shutting_down()
                    && !matches!(
                        exit_response().status,
                        ExitStatus::RestoreFailed | ExitStatus::RetryableError
                    )
                {
                    return;
                }
                #[cfg(target_os = "windows")]
                handle_windows_close(window);
                #[cfg(not(target_os = "windows"))]
                {
                    // Closing asks; neither X nor dismissing the choice cancels
                    // an operation. Only explicit confirmation starts shutdown.
                    request_close_choice(window.app_handle());
                }
            }
        })
        .setup(move |app| {
            window_appearance::initialize(app)?;
            native_shell::refresh_menu(app.handle());
            #[cfg(target_os = "linux")]
            linux_renderer::reload_when_renderer_dies(app);
            storage::gather_scattered(
                app.path().app_data_dir().ok(),
                app.path().app_cache_dir().ok(),
            );
            station_trust::initialize(storage::state_dir());
            probe_marks::initialize(storage::state_dir());
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            if let Err(error) = station_connect::wire_station_connect_deep_link(app.handle()) {
                log::warn!("station_connect stage=wire_deep_link_failed error={error}");
            }
            register_runtime_stops(app.handle())?;
            #[cfg(target_os = "windows")]
            register_installer_shutdown_listener(app.handle().clone())?;
            tauri::async_runtime::spawn(async move {
                let Ok(permit) = shutdown().admit_operation() else {
                    return;
                };
                let Ok(_guard) = permit
                    .cancel_safe(tool_activation::ACTIVATION_LOCK.lock())
                    .await
                else {
                    return;
                };
                if permit.is_cancelled() {
                    return;
                }
                // 改名或挪位置之后，先把已接入应用里指向旧程序的取密钥命令改过来，
                // 再恢复各个本地转发。
                let _ = tauri::async_runtime::spawn_blocking(
                    connection_recovery::follow_client_location,
                )
                .await;
                // 型号目录更新过的话，已接好应用里的型号能力（能不能看图、思考档位、
                // 上下文长度）跟着改，不用用户重新接。
                let _ = tauri::async_runtime::spawn_blocking(
                    connection_recovery::refresh_model_profiles,
                )
                .await;
                // Resolve the user's login-shell environment (a macOS app
                // launched from the Dock cannot see the exports a Terminal
                // window would; see shell_environment for what that broke).
                //
                // Concurrently with the Claude resumes, not before: sourcing an
                // interactive rc can take seconds, and neither Claude resume
                // reads that environment. Awaiting it first would have delayed
                // the loopback bridges by exactly as long as the user's shell
                // takes to start — so someone who opened the app and went
                // straight to their terminal would find Claude Code pointing at
                // a port nothing was listening on yet.
                //
                // The Codex resume is the exception: it locates `config.toml`
                // through `CODEX_HOME`, which `shell_environment::var_os` only
                // answers correctly once the probe has finished — before that
                // it falls back to this process's (Dock-launched, rc-less)
                // environment and reads `~/.codex` while the user's Codex
                // loads another directory. So that one waits for the probe.
                tokio::join!(
                    async {
                        shell_environment::initialize().await;
                        tool_adapters::codex_desktop::resume_if_configured(resume_codex_runtime)
                            .await;
                        // Hermes 也靠 `HERMES_HOME` 找它的设置，同样要等。
                        tool_adapters::hermes::resume_if_configured().await;
                        // OpenClaw 的四个 `OPENCLAW_*` 变量也一样。
                        tool_adapters::openclaw::resume_if_configured().await;
                    },
                    // Claude clients use small local pass-throughs for native
                    // model-ID compatibility. Resume only when their managed
                    // settings still point to the corresponding loopback
                    // endpoint.
                    tool_adapters::claude_code::resume_if_configured(resume_claude_code_runtime),
                    tool_adapters::claude_desktop::resume_if_configured(resume_claude_runtime),
                    // OpenCode 的配置里只有本地令牌，桥不在它就发不出请求。
                    tool_adapters::opencode::resume_if_configured(),
                    // Cline 也一样。
                    tool_adapters::cline::resume_if_configured(),
                );
            });
            // Launched by the installer or Explorer, the first window can land
            // behind the window that started it; ask for the foreground once.
            #[cfg(target_os = "windows")]
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_update::manage_desktop_update_v1,
            app_installation::manage_app_installation_v2,
            desktop_app_discovery::scan_desktop_apps_read_only,
            account_v2::account_session_snapshot_v2,
            account_v2::account_inspect_v2,
            account_v2::key_session::account_connect_with_key_v1,
            provider_presets::provider_presets_v1,
            provider_presets::provider_open_key_page_v1,
            account_v2::account_begin_authorization_v2,
            account_v2::account_open_authorization_v2,
            account_v2::account_poll_authorization_v2,
            account_v2::account_cancel_authorization_v2,
            account_v2::account_logout_v2,
            account_v2::account_open_wallet_v2,
            account_v2::account_announcements_read_v2,
            account_v2::account_announcement_action_v2,
            tool_activation::scan_activation_targets_v1,
            tool_activation::configure_desktop_tool_v2,
            tool_activation::cancel_tool_activation_v1,
            tool_activation::manage_tool_connections_v1,
            open_connection::open_tool_connection_v1,
            quit_desktop_assistant,
            read_desktop_exit_state,
            dismiss_desktop_exit_prompt,
            background_desktop_assistant,
            tool_discovery::scan_tools_read_only,
            tool_discovery_v2::scan_tools_read_only_v2,
            manual_locations::manual_location_pick,
            manual_locations::manual_location_clear,
            refresh_model_catalog_v1,
            window_appearance::set_window_appearance,
            native_shell::set_ui_language_v1,
            connectivity::check_line_connectivity_read_only,
            service_catalog::read_public_service_catalog,
            config_reveal::open_config_folder,
            station_connect_loopback::station_connect_loopback_capabilities_v1,
            station_connect_loopback::station_connect_begin_loopback_oauth_v1,
            station_connect_loopback::station_connect_cancel_loopback_oauth_v1,
            station_connect::station_connect_open_connect_page_v1,
            station_connect::station_connect_confirm_origin_v1,
            station_connect::station_trust_origin_v1,
            station_connect::station_trust_state_v1,
            station_connect::station_trust_forget_v1,
            station_probe::station_probe_v1,
            feedback::open_feedback_v1,
            data_purge::purge_all_data_v1
        ])
        .build(tauri::generate_context!())
        .expect("failed to run the YesChoy desktop shell");
    app.run(|app, event| {
        if let tauri::RunEvent::Exit = event {
            data_purge::launch_after_exit();
        }
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            if shutdown().progress() != ShutdownProgress::ExitRequested {
                api.prevent_exit();
                #[cfg(target_os = "windows")]
                {
                    // Windows system-level quit must remain usable even when
                    // WebView2 could not render the application UI.
                    if let Some(window) = app.get_webview_window("main") {
                        handle_windows_close(&window.as_ref().window());
                    } else {
                        begin_desktop_shutdown(app.clone());
                    }
                }
                #[cfg(not(target_os = "windows"))]
                {
                    // Native menu Quit uses the same confirmation and cleanup
                    // path. AppHandle::exit below is allowed only after drain.
                    request_close_choice(app);
                }
            }
        }
    });
}

/// 拉远程型号目录。拉到新的一版时，已接好的应用跟着改一次：启动时那一遍用的还是旧目录。
/// 两步在这里接起来，和启动时那一遍同在一处；`model_catalog` 在下层，不认识还原模块。
#[tauri::command]
async fn refresh_model_catalog_v1(
    request_id: String,
) -> Result<model_catalog::CatalogProjection, String> {
    let projection = model_catalog::refresh(request_id).await?;
    if projection.installed() {
        let _ =
            tauri::async_runtime::spawn_blocking(connection_recovery::refresh_model_profiles).await;
    }
    Ok(projection)
}

/// 托盘菜单里的「退出…」：和点窗口关闭按钮问的是同一个问题。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn ask_how_to_close<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    #[cfg(target_os = "windows")]
    if let Some(window) = app.get_webview_window("main") {
        handle_windows_close(&window.as_ref().window());
    }
    #[cfg(not(target_os = "windows"))]
    let _ = app;
}

fn focus_main_webview<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    native_shell::hide_tray(app);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn register_runtime_stops(app: &tauri::AppHandle) -> Result<(), std::io::Error> {
    // Only closures for helper-owned runtimes are registered. There is no
    // process ID/name supplied by the renderer or third-party app termination.
    macro_rules! register {
        ($id:literal, $state:ty) => {{
            let app = app.clone();
            shutdown()
                .register_stop($id, move || async move {
                    app.state::<$state>().stop().await;
                })
                .map_err(|_| std::io::Error::other("shutdown_registration_failed"))?;
        }};
    }
    register!(
        "claude_code",
        tool_adapters::claude_code::ClaudeCodeRuntimeState
    );
    register!(
        "claude_desktop",
        tool_adapters::claude_desktop::ClaudeDesktopRuntimeState
    );
    register!(
        "codex_desktop",
        tool_adapters::codex_desktop::CodexRuntimeState
    );
    register!("dsh_web", tool_adapters::dsh_web::DshRuntimeState);
    shutdown()
        .register_stop("opencode", || async {
            opencode_bridge::global().stop().await;
        })
        .map_err(|_| std::io::Error::other("shutdown_registration_failed"))?;
    shutdown()
        .register_stop("cline", || async {
            cline_bridge::global().stop().await;
        })
        .map_err(|_| std::io::Error::other("shutdown_registration_failed"))?;
    shutdown()
        .register_stop("hermes", || async {
            hermes_bridge::global().stop().await;
        })
        .map_err(|_| std::io::Error::other("shutdown_registration_failed"))?;
    shutdown()
        .register_stop("openclaw", || async {
            openclaw_bridge::global().stop().await;
        })
        .map_err(|_| std::io::Error::other("shutdown_registration_failed"))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn register_installer_shutdown_listener<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<(), std::io::Error> {
    use std::ffi::c_void;
    use windows::core::w;
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, WaitForSingleObject, INFINITE},
    };

    // The installer opens this per-session event instead of sending WM_CLOSE.
    // WM_CLOSE is intentionally interactive in the desktop app and therefore
    // cannot mean "install an update now" without a separate trusted signal.
    let event = unsafe {
        CreateEventW(
            None,
            false,
            false,
            w!("Local\\YesChoyDesktopInstallerShutdown_v1"),
        )
    }
    .map_err(|error| {
        std::io::Error::other(format!(
            "could not create the Windows installer shutdown event: {error}"
        ))
    })?;
    // HANDLE wraps a raw pointer and is not Send. The operating-system handle
    // value itself is process-wide, so move its integer representation into the
    // dedicated waiter and reconstruct it there for the single close.
    let event_value = event.0 as usize;
    std::thread::Builder::new()
        .name("yeschoy-installer-shutdown".into())
        .spawn(move || {
            let event = HANDLE(event_value as *mut c_void);
            let signalled = unsafe { WaitForSingleObject(event, INFINITE) } == WAIT_OBJECT_0;
            let _ = unsafe { CloseHandle(event) };
            if !signalled {
                log::warn!("desktop_shutdown stage=installer_event_wait_failed");
                return;
            }
            log::info!("desktop_shutdown stage=installer_requested");
            let shutdown_app = app.clone();
            if app
                .run_on_main_thread(move || {
                    begin_desktop_shutdown(shutdown_app);
                })
                .is_err()
            {
                log::warn!("desktop_shutdown stage=installer_dispatch_failed");
            }
        })
        .map(|_| ())
}

#[cfg(not(target_os = "windows"))]
fn request_close_choice(app: &tauri::AppHandle) {
    // Persist the intent in memory until acknowledged. A click before the
    // renderer listener is ready is read back when the global host mounts.
    shutdown().request_close_choice();
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        if window.emit(CLOSE_CHOICE_EVENT, ()).is_err() {
            log::warn!("desktop_shutdown stage=close_choice_emit_failed");
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExitState {
    close_requested: bool,
    shutdown: Option<ExitResponse>,
}

fn exit_response() -> ExitResponse {
    if let Some(response) = exit_restore::attempt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .response()
    {
        return response;
    }
    ExitResponse::new(
        if shutdown().progress() == ShutdownProgress::FinishingOperation {
            ExitStatus::FinishingOperation
        } else {
            ExitStatus::Exiting
        },
    )
}

#[tauri::command]
fn read_desktop_exit_state() -> ExitState {
    ExitState {
        close_requested: shutdown().close_choice_requested(),
        shutdown: shutdown().is_shutting_down().then(exit_response),
    }
}

#[tauri::command]
fn dismiss_desktop_exit_prompt() {
    shutdown().dismiss_close_choice();
}

fn background_desktop_window<R: tauri::Runtime>(window: &tauri::Window<R>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    match native_shell::show_tray(window.app_handle()) {
        Ok(()) => window.hide().map_err(|_| "window_hide_failed")?,
        Err(error) => {
            log::warn!("desktop_shutdown stage=tray_failed error={error}");
            window.minimize().map_err(|_| "window_minimize_failed")?;
        }
    }
    #[cfg(not(target_os = "windows"))]
    window.minimize().map_err(|_| "window_minimize_failed")?;
    shutdown().dismiss_close_choice();
    Ok(())
}

#[tauri::command]
fn background_desktop_assistant(app: tauri::AppHandle) -> Result<(), String> {
    let webview = app.get_webview_window("main").ok_or("window_unavailable")?;
    background_desktop_window(&webview.as_ref().window())
}

fn emit_exit_progress<R: tauri::Runtime>(app: &tauri::AppHandle<R>, status: ExitStatus) {
    let response = ExitResponse::new(status);
    exit_restore::attempt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update(response.clone());
    if app.emit_to("main", EXIT_PROGRESS_EVENT, response).is_err() {
        log::warn!("desktop_shutdown stage=progress_emit_failed");
    }
}

#[cfg(target_os = "windows")]
fn begin_desktop_shutdown<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> ExitResponse {
    // Installer/legacy exit callers retain settings. User restore is explicit.
    begin_user_shutdown(app, false)
}

fn begin_user_shutdown<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    restore_settings: bool,
) -> ExitResponse {
    // A concurrent updater owns its existing drain/restart, and an active user
    // attempt owns its writes. Only a settled failure may start another pass.
    let retrying = shutdown().is_shutting_down();
    if retrying
        && !matches!(
            exit_response().status,
            ExitStatus::RestoreFailed | ExitStatus::RetryableError
        )
    {
        return exit_response();
    }
    let started = exit_restore::attempt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .begin();
    if started {
        if !shutdown().request_shutdown() && !retrying {
            // The updater won the admission race. Join its preservation path.
            exit_restore::attempt()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .finish(ExitResponse::new(ExitStatus::Exiting));
            return exit_response();
        }
        tauri::async_runtime::spawn(async move {
            wait_desktop_operations(&app).await;
            if restore_settings {
                emit_exit_progress(&app, ExitStatus::RestoringSettings);
                let failed_tools =
                    exit_restore::restore_all(tool_activation::restore_connection_for_exit).await;
                if !failed_tools.is_empty() {
                    let response = ExitResponse {
                        status: ExitStatus::RestoreFailed,
                        failed_tools,
                    };
                    exit_restore::attempt()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .finish(response.clone());
                    let _ = app.emit_to("main", EXIT_PROGRESS_EVENT, response.clone());
                    // Native Windows close remains available even if WebView
                    // cannot render: close again to retry or preserve-exit.
                    #[cfg(target_os = "windows")]
                    {
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_OK, MB_ICONWARNING};
                            use windows::core::HSTRING;
                            // The renderer told us its language at startup; the
                            // native box follows it (see ui_language).
                            let language = ui_language::current();
                            // 展示名统一从应用注册表取：这里曾经自己写一份
                            // match，漏掉的工具全被叫成「DSH web」。
                            let names = response
                                .failed_tools
                                .iter()
                                .map(|tool| {
                                    tool_registry::display_name(tool)
                                        .unwrap_or(tool.as_str())
                                })
                                .collect::<Vec<_>>()
                                .join(language.pick("、", ", "));
                            let message = HSTRING::from(language.pick(
                                &format!("未完成恢复：{names}。助手尚未退出。\n请保存并关闭相关应用后重试。若界面不可用，再点窗口关闭按钮，可选择重试恢复或保留设置退出。"),
                                &format!("Restore did not finish for: {names}. The assistant has not quit.\nSave and close those apps, then try again. If the window is unusable, click the close button again to retry the restore or quit keeping the settings."),
                            ));
                            let title = HSTRING::from(language.pick("恢复未完成", "Restore incomplete"));
                            unsafe { MessageBoxW(None, &message, &title, MB_OK | MB_ICONWARNING); }
                        }).await;
                    }
                    return;
                }
            }
            if drain_desktop_runtimes(&app).await {
                log::info!("desktop_shutdown stage=exit_requested");
                app.exit(0);
            } else {
                emit_exit_progress(&app, ExitStatus::RetryableError);
                exit_restore::attempt()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .finish(ExitResponse::new(ExitStatus::RetryableError));
            }
        });
    }
    exit_response()
}

/// 「彻底卸载」清完钥匙串之后走的退出：应用已经都改回去了，不再还原一遍。
pub(crate) fn begin_purge_shutdown<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> ExitResponse {
    begin_user_shutdown(app, false)
}

pub(crate) async fn drain_desktop_runtimes<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    // Updater calls this directly: never restore user settings on restart.
    wait_desktop_operations(app).await;
    emit_exit_progress(app, ExitStatus::Exiting);
    let report = shutdown()
        .stop_registered(tokio::time::Instant::now() + RUNTIME_STOP_GRACE)
        .await;
    for stage in &report.cancelled {
        log::warn!("desktop_shutdown stage=runtime_grace_expired runtime={stage}");
    }
    for stage in &report.failed {
        log::warn!("desktop_shutdown stage=runtime_stop_failed runtime={stage}");
    }
    report.ready_to_exit
}

async fn wait_desktop_operations<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let mut finishing_notified = false;
    while shutdown()
        .wait_quiescent(tokio::time::Instant::now() + FINISHING_NOTICE_AFTER)
        .await
        == DrainOutcome::FinishingOperation
    {
        if !finishing_notified {
            emit_exit_progress(app, ExitStatus::FinishingOperation);
            log::info!("desktop_shutdown stage=finishing_operation");
            finishing_notified = true;
        }
    }
}

#[tauri::command]
async fn quit_desktop_assistant(
    app: tauri::AppHandle,
    restore_settings: Option<bool>,
) -> ExitResponse {
    begin_user_shutdown(app, restore_settings.unwrap_or(false))
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NativeCloseChoice {
    RestoreAndExit,
    Exit,
    Background,
    Cancel,
}

#[cfg(target_os = "windows")]
fn windows_close_choice<R: tauri::Runtime>(window: &tauri::Window<R>) -> NativeCloseChoice {
    use native_shell::labeled_message_box::ask;
    use windows::Win32::UI::WindowsAndMessaging::{IDNO, IDYES};

    let owner = window.hwnd().ok();
    // The choice is native by design: it remains usable when WebView2 or the
    // embedded renderer fails before JavaScript can mount an exit dialog. The
    // window's own close button asks in the renderer instead (`askToQuit`);
    // this one is for Alt+F4, the taskbar and the tray menu.
    //
    // The text follows the renderer's language (see ui_language), and so do
    // the button labels, so the body can name them.
    let language = ui_language::current();
    // Keeping connections is offered only after a restore failed: on a normal
    // quit, Codex/Claude Desktop would be left pointing at a bridge nobody runs.
    if exit_response().status == ExitStatus::RestoreFailed {
        let preserve = ask(
            owner,
            language.pick("有应用没能还原", "Some apps were not restored"),
            language.pick(
                "重试：再还原一次，先把那几个应用保存并关掉。\n直接退出：保留剩下的设置并退出。\n取消：回去。",
                "Retry: restore again; save and close those apps first.\nQuit: keep the remaining settings and quit.\nCancel: go back.",
            ),
            [
                language.pick("重试", "Retry"),
                language.pick("直接退出", "Quit"),
                language.pick("取消", "Cancel"),
            ],
        );
        return if preserve == IDYES {
            NativeCloseChoice::RestoreAndExit
        } else if preserve == IDNO {
            NativeCloseChoice::Exit
        } else {
            NativeCloseChoice::Cancel
        };
    }
    let result = ask(
        owner,
        language.pick("关闭 YesChoy？", "Close YesChoy?"),
        language.pick(
            "恢复并退出：把接过的应用改回原来的设置，再退出。先保存手上的活；Codex/Claude 会被正常关掉，之后不会自动打开。别的命令行应用下次启动时生效。\n后台运行：藏到托盘里，连接不断。\n取消：回去。",
            "Restore: put connected apps back to their original settings, then quit. Save your work first; Codex/Claude are closed normally and not reopened. Other command-line apps pick this up on their next start.\nHide: keep running in the tray and stay connected.\nCancel: go back.",
        ),
        [
            language.pick("恢复并退出", "Restore"),
            language.pick("后台运行", "Hide"),
            language.pick("取消", "Cancel"),
        ],
    );
    if result == IDYES {
        NativeCloseChoice::RestoreAndExit
    } else if result == IDNO {
        NativeCloseChoice::Background
    } else {
        NativeCloseChoice::Cancel
    }
}

#[cfg(target_os = "windows")]
fn handle_windows_close<R: tauri::Runtime>(window: &tauri::Window<R>) {
    match windows_close_choice(window) {
        NativeCloseChoice::RestoreAndExit => {
            begin_user_shutdown(window.app_handle().clone(), true);
        }
        NativeCloseChoice::Exit => {
            begin_desktop_shutdown(window.app_handle().clone());
        }
        NativeCloseChoice::Background => {
            if let Err(error) = background_desktop_window(window) {
                log::warn!("desktop_shutdown stage=native_close_failed error={error}");
            }
        }
        NativeCloseChoice::Cancel => {}
    }
}
