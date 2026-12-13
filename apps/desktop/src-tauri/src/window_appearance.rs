use tauri::{window::Color, Runtime, WebviewWindow};

/// 每次建出主窗口都要调一次：启动时一次，从轻量后台重建时再一次。
pub fn paint<R: Runtime>(webview: &WebviewWindow<R>) -> tauri::Result<()> {
    // The interface is always dark; painting the same near-black behind
    // it keeps resizing and the first frame from flashing another colour.
    let window = webview.as_ref().window();
    window.set_background_color(Some(Color(4, 8, 28, 255)))
}
