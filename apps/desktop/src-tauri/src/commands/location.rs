//! 手动指定应用位置。路径只来自原生文件选择器，界面拿到的只有结果。

use crate::manual_locations::{self, ManualLocationRequest, ManualLocationResult};
use crate::tool_adapters;

#[tauri::command]
pub(crate) async fn location_pick(
    window: tauri::Window,
    request: ManualLocationRequest,
) -> Result<ManualLocationResult, String> {
    tool_adapters::location_pick(owner_window(&window), request).await
}

#[tauri::command]
pub(crate) async fn location_clear(
    request: ManualLocationRequest,
) -> Result<ManualLocationResult, String> {
    manual_locations::location_clear(request).await
}

/// 选择框挂在哪个窗口下面：只有 Windows 的系统对话框要它的 HWND。
#[cfg(target_os = "windows")]
fn owner_window(window: &tauri::Window) -> isize {
    window
        .hwnd()
        .map(|hwnd| hwnd.0 as isize)
        .unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
fn owner_window(_: &tauri::Window) -> isize {
    0
}
