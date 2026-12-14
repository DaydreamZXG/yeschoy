//! 客户端自身：退出与后台、界面语言与外观、彻底卸载。

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::data_purge::{self, PurgeRequest};
use crate::exit_restore::ExitResponse;
use crate::shutdown_coordinator::global as shutdown;
use crate::ui_language::Language;
use crate::window_appearance::Palette;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExitState {
    close_requested: bool,
    shutdown: Option<ExitResponse>,
}

#[tauri::command]
pub(crate) async fn app_quit(app: AppHandle, restore_settings: Option<bool>) -> ExitResponse {
    crate::begin_user_shutdown(app, restore_settings.unwrap_or(false))
}

#[tauri::command]
pub(crate) fn app_background(app: AppHandle) -> Result<(), String> {
    let webview = app.get_webview_window("main").ok_or("window_unavailable")?;
    crate::background_desktop_window(&webview.as_ref().window())
}

#[tauri::command]
pub(crate) fn app_exit_state_read() -> ExitState {
    ExitState {
        close_requested: shutdown().close_choice_requested(),
        shutdown: shutdown().is_shutting_down().then(crate::exit_response),
    }
}

#[tauri::command]
pub(crate) fn app_exit_prompt_dismiss() {
    shutdown().dismiss_close_choice();
}

#[tauri::command]
pub(crate) fn app_ui_language_set(app: AppHandle, language: Language) -> bool {
    crate::native_shell::app_ui_language_set(&app, language)
}

#[tauri::command]
pub(crate) fn app_ui_theme_set(app: AppHandle, theme: Palette) -> bool {
    crate::window_appearance::app_ui_theme_set(&app, theme)
}

#[tauri::command]
pub(crate) async fn app_data_purge(app: AppHandle, request: PurgeRequest) -> Result<(), String> {
    data_purge::app_data_purge(app, request).await
}
