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

// 领域层全部在 crates/* 的独立 crate 里，这里取同名别名给应用壳用。
use yeschoy_activation::{claude_login_takeover, exit_restore, open_connection, tool_activation};
use yeschoy_bridges::local_bridge;
use yeschoy_catalog::{model_catalog, provider_presets};
use yeschoy_credentials::tool_credentials;
use yeschoy_install::app_installation;
use yeschoy_net as net_route;
use yeschoy_platform::{
    events, legacy, logging, platform, shutdown_coordinator, storage, ui_language,
};
use yeschoy_recovery::connection_recovery;
#[cfg(target_os = "windows")]
use yeschoy_registry as tool_registry;
use yeschoy_station::{
    account_v2, connectivity, probe_marks, station_connect, station_connect_loopback,
    station_probe, station_trust, upstream_auth,
};
use yeschoy_tools::{desktop_app_discovery, manual_locations, tool_adapters, tool_discovery};

mod app_update;
#[cfg(test)]
mod codex_e2e;
mod commands;
mod data_purge;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod deep_link;
#[cfg(test)]
mod exit_restore_guards;
mod feedback;
#[cfg(test)]
mod ipc_contract;
#[cfg(target_os = "linux")]
mod linux_renderer;
mod native_shell;
mod station_upstream;
mod tauri_events;
mod update_channel;
mod window_appearance;

pub use data_purge::purge_helper_exit_code;
pub use tool_credentials::credential_helper_exit_code;

use exit_restore::{ExitResponse, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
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
    logging::init(env!("CARGO_PKG_VERSION"));
    station_upstream::install();
    // 缓存在数据目录里，所以在搬目录之后；在恢复转发、改写已接应用之前，它们都要查型号。
    model_catalog::adopt_cached();
    log::info!("{FRONTEND_MODE_MARKER} selected={FRONTEND_MODE}");
    let adapter_runtimes = tool_adapters::AdapterRuntimes::default();
    let resume_runtimes = adapter_runtimes.clone();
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
        .manage(adapter_runtimes)
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if shutdown().is_shutting_down() {
                    if !matches!(
                        exit_response().status,
                        ExitStatus::RestoreFailed | ExitStatus::RetryableError
                    ) {
                        return;
                    }
                    // 还原失败时用户要能重试或保留设置退出，所以这时仍然问一次，
                    // 不能直接把界面释放掉。
                    #[cfg(target_os = "windows")]
                    handle_windows_close(window);
                    #[cfg(not(target_os = "windows"))]
                    request_close_choice(window.app_handle());
                    return;
                }
                // 关窗口默认进轻量后台：界面释放，本地转发照常在线。
                // 要退出走托盘菜单、系统退出或设置里的「退出」，那几处仍然会问。
                if let Err(error) = background_desktop_window(window) {
                    log::warn!("desktop_shell stage=lightweight_failed error={error}");
                }
            }
        })
        .setup(move |app| {
            if let Some(webview) = app.get_webview_window("main") {
                prepare_main_window(&webview)?;
            }
            native_shell::refresh_menu(app.handle());
            storage::gather_scattered(
                app.path().app_data_dir().ok(),
                app.path().app_cache_dir().ok(),
            );
            station_trust::initialize(storage::state_dir());
            probe_marks::initialize(storage::state_dir());
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            if let Err(error) = deep_link::wire(app.handle()) {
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
                // Resolve the user's login-shell environment and resume all
                // adapters whose managed settings still point to our loopback
                // endpoints; adapters that declare `needs_shell_environment()`
                // wait for the probe while the rest resume concurrently.
                tool_adapters::resume_runtimes(resume_runtimes).await;
            });
            // Launched by the installer or Explorer, the first window can land
            // behind the window that started it; ask for the foreground once.
            #[cfg(target_os = "windows")]
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
            }
            Ok(())
        })
        .invoke_handler(commands::handler())
        .build(tauri::generate_context!())
        .expect("failed to run the YesChoy desktop shell");
    app.run(|app, event| {
        if let tauri::RunEvent::Exit = event {
            data_purge::launch_after_exit();
        }
        // 程序坞图标被点、而窗口已经在轻量后台释放掉了：把界面重新建出来。
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } = event
        {
            focus_main_webview(app);
            return;
        }
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            // 轻量后台销毁了最后一个窗口，Tauri 会当成「窗口都关了」来请求退出。
            // 那不是用户要退出，进程留着，托盘和本地转发都还在。
            if code.is_none() && RELEASING_WINDOW.swap(false, Ordering::SeqCst) {
                api.prevent_exit();
                return;
            }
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

/// 托盘菜单里的「退出…」：问的是退出时应用的设置怎么办。
fn ask_how_to_close<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    #[cfg(target_os = "windows")]
    if let Some(window) = main_window(app) {
        handle_windows_close(&window.as_ref().window());
    }
    #[cfg(not(target_os = "windows"))]
    request_close_choice(app);
}

/// 轻量后台里把窗口销毁时置位，由紧接着的那次 `ExitRequested` 消费掉。
static RELEASING_WINDOW: AtomicBool = AtomicBool::new(false);

/// 主窗口每次建出来都要做的设置：启动时一次，从轻量后台回来时再一次。
fn prepare_main_window<R: tauri::Runtime>(webview: &tauri::WebviewWindow<R>) -> tauri::Result<()> {
    window_appearance::paint(webview)?;
    #[cfg(target_os = "linux")]
    linux_renderer::reload_when_renderer_dies(webview);
    Ok(())
}

/// 取主窗口；在轻量后台里被释放了，就按 tauri.conf.json 里的那份配置重新建一个。
fn main_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<tauri::WebviewWindow<R>> {
    if let Some(window) = app.get_webview_window("main") {
        return Some(window);
    }
    RELEASING_WINDOW.store(false, Ordering::SeqCst);
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")?
        .clone();
    let built =
        tauri::WebviewWindowBuilder::from_config(app, &config).and_then(|builder| builder.build());
    match built {
        Ok(window) => {
            if let Err(error) = prepare_main_window(&window) {
                log::warn!("desktop_shell stage=prepare_window_failed error={error}");
            }
            log::info!("desktop_shell stage=window_rebuilt");
            Some(window)
        }
        Err(error) => {
            log::warn!("desktop_shell stage=window_rebuild_failed error={error}");
            None
        }
    }
}

/// 窗口在轻量后台里被释放了才重建，不抢焦点。给不该把窗口拉到前面、
/// 但又需要界面在场的事件用（比如网页发来的连接请求）。
pub(crate) fn restore_released_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if app.get_webview_window("main").is_none() {
        native_shell::hide_tray(app);
        let _ = main_window(app);
    }
}

fn focus_main_webview<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    native_shell::hide_tray(app);
    if let Some(window) = main_window(app) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn register_runtime_stops(app: &tauri::AppHandle) -> Result<(), std::io::Error> {
    // Only closures for helper-owned runtimes are registered. There is no
    // process ID/name supplied by the renderer or third-party app termination.
    for item in tool_adapters::all_adapters() {
        let Some(runtime) = item.runtime() else {
            continue;
        };
        let app = app.clone();
        shutdown()
            .register_stop(item.id().slug(), move || async move {
                let runtimes = app.state::<tool_adapters::AdapterRuntimes>();
                runtime.stop(runtimes.handles()).await;
            })
            .map_err(|_| std::io::Error::other("shutdown_registration_failed"))?;
    }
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
fn request_close_choice<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    // Persist the intent in memory until acknowledged. A click before the
    // renderer listener is ready is read back when the global host mounts.
    shutdown().request_close_choice();
    native_shell::hide_tray(app);
    if let Some(window) = main_window(app) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        if window.emit(CLOSE_CHOICE_EVENT, ()).is_err() {
            log::warn!("desktop_shutdown stage=close_choice_emit_failed");
        }
    }
}

pub(crate) fn exit_response() -> ExitResponse {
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

/// 轻量后台：窗口收进托盘（macOS 是菜单栏），界面整个释放，只留进程里的本地转发。
/// 托盘建不出来时退回最小化：没有托盘就没有回来的入口，不能把界面销毁。
pub(crate) fn background_desktop_window<R: tauri::Runtime>(
    window: &tauri::Window<R>,
) -> Result<(), String> {
    shutdown().dismiss_close_choice();
    if let Err(error) = native_shell::show_tray(window.app_handle()) {
        log::warn!("desktop_shutdown stage=tray_failed error={error}");
        window.minimize().map_err(|_| "window_minimize_failed")?;
        return Ok(());
    }
    // 放到主线程队列里再销毁：这里可能正处在这个窗口自己的事件或 IPC 回调里。
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            RELEASING_WINDOW.store(true, Ordering::SeqCst);
            if target.destroy().is_err() {
                RELEASING_WINDOW.store(false, Ordering::SeqCst);
                log::warn!("desktop_shell stage=window_destroy_failed");
                let _ = target.hide();
            } else {
                log::info!("desktop_shell stage=lightweight_background");
            }
        })
        .map_err(|_| "window_release_failed".to_string())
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

pub(crate) fn begin_user_shutdown<R: tauri::Runtime>(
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
