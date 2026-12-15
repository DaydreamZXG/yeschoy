//! 客户端自身：退出与后台、界面语言与外观、彻底卸载。

use std::io::Write;
use std::process::{Command, Stdio};

use serde::Serialize;
use tauri::{AppHandle, Manager};

const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;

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
