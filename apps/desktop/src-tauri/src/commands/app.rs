//! 客户端自身：退出与后台、界面语言与外观、开机自启、彻底卸载。

use std::io::Write;
use std::process::{Command, Stdio};

use serde::Serialize;
use tauri::{AppHandle, Manager};

const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;

use crate::data_purge::{self, PurgeRequest};
use crate::exit_restore::ExitResponse;
use crate::login_item;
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
pub(crate) async fn app_clipboard_write(text: String) -> Result<(), String> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err("clipboard_too_large".into());
    }
    tokio::task::spawn_blocking(move || write_system_clipboard(&text))
        .await
        .map_err(|_| "clipboard_unavailable".to_string())?
        .map_err(|()| "clipboard_unavailable".into())
}

fn pipe_clipboard(program: &str, args: &[&str], text: &str) -> Result<(), ()> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    {
        command
            .env_remove("LC_ALL")
            .env("LANG", "en_US.UTF-8")
            .env("LC_CTYPE", "UTF-8");
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|_| ())?;
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            let _ = child.wait();
            return Err(());
        }
    }
    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        _ => Err(()),
    }
}

fn write_system_clipboard(text: &str) -> Result<(), ()> {
    #[cfg(target_os = "macos")]
    {
        pipe_clipboard("/usr/bin/pbcopy", &[], text)
    }
    #[cfg(target_os = "windows")]
    {
        pipe_clipboard(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; [Console]::In.ReadToEnd() | Set-Clipboard",
            ],
            text,
        )
    }
    #[cfg(target_os = "linux")]
    {
        pipe_clipboard("wl-copy", &[], text)
            .or_else(|()| pipe_clipboard("xclip", &["-selection", "clipboard"], text))
            .or_else(|()| pipe_clipboard("xsel", &["--clipboard", "--input"], text))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = text;
        Err(())
    }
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

/// 「开机自动启动」在系统里的真实状态。不另存一份：系统里登记着才算开着。
/// 默认是开着的：第一次启动时登记一次（`login_item::enable_by_default`）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoginLaunch {
    enabled: bool,
}

#[tauri::command]
pub(crate) async fn app_login_launch_read() -> LoginLaunch {
    let enabled = tokio::task::spawn_blocking(login_item::is_enabled)
        .await
        .unwrap_or(false);
    LoginLaunch { enabled }
}

/// 拨开关。成了回拨完之后系统里的状态；没成回原因码，系统里什么都没变。
#[tauri::command]
pub(crate) async fn app_login_launch_set(enabled: bool) -> Result<LoginLaunch, String> {
    tokio::task::spawn_blocking(move || {
        let switched = if enabled {
            login_item::enable()
        } else {
            login_item::disable()
        };
        match switched {
            Ok(()) => {
                // 用户亲手拨过了：「默认开着」从此不再插手。
                if let Some(state) = crate::storage::state_dir() {
                    login_item::settle_default(&state);
                }
                Ok(LoginLaunch {
                    enabled: login_item::is_enabled(),
                })
            }
            Err(failure) => {
                log::warn!(
                    "login_item stage=switch_failed reason={}",
                    failure.reason_code()
                );
                Err(failure.reason_code().to_owned())
            }
        }
    })
    .await
    .map_err(|_| {
        login_item::LoginItemFailure::WriteFailed
            .reason_code()
            .to_owned()
    })?
}

#[tauri::command]
pub(crate) async fn app_data_purge(app: AppHandle, request: PurgeRequest) -> Result<(), String> {
    data_purge::app_data_purge(app, request).await
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::pipe_clipboard;
    use std::process::Command;

    #[test]
    fn macos_pbcopy_preserves_utf8_diagnostics_text() {
        let sample = "YesChoy diagnostics · 2026-12-15\n  claude_code 命令行 → ok";
        pipe_clipboard("/usr/bin/pbcopy", &["-pboard", "find"], sample)
            .expect("pbcopy should succeed");
        let output = Command::new("/usr/bin/pbpaste")
            .args(["-pboard", "find"])
            .env_remove("LC_ALL")
            .env("LANG", "en_US.UTF-8")
            .env("LC_CTYPE", "UTF-8")
            .output()
            .expect("pbpaste should succeed");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), sample);
    }
}
