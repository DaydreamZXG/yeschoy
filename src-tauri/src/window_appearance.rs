use tauri::{window::Color, Manager};

pub fn initialize(app: &tauri::App) -> tauri::Result<()> {
    if let Some(webview) = app.get_webview_window("main") {
        // The interface is always dark; painting the same near-black behind
        // it keeps resizing and the first frame from flashing another colour.
        let window = webview.as_ref().window();
        window.set_background_color(Some(Color(4, 8, 28, 255)))?;
    }
    Ok(())
}
