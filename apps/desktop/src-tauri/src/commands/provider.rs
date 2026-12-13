//! 直连厂商的预设表。

use crate::provider_presets::{self, Preset};

/// 连接屏「云厂商」那一组要画的全部内容。
#[tauri::command]
pub fn provider_presets_v1() -> &'static [Preset] {
    provider_presets::PRESETS
}

/// 在浏览器里打开这一家拿密钥的网页。界面只能说「哪一家」，网址只从表里取：
/// 界面不能让客户端打开任意网址。
#[tauri::command]
pub fn provider_open_key_page_v1(id: String) -> Result<(), String> {
    let page = provider_presets::key_page(&id).ok_or("unknown_provider")?;
    crate::platform::open_system_browser(page).map_err(|()| "browser_unavailable".into())
}
