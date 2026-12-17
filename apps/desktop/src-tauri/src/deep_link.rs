//! `yeschoy://connect` 深链接的接线：插件收到的网址交给 `station_connect`，
//! 兑换连接码放进后台任务。规则都在 `station_connect` 里，这里只管 Tauri。

use std::sync::Mutex;

use tauri::{AppHandle, Listener, Manager, Runtime};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::account_v2::AccountV2State;
use crate::station_connect::{self, StationConnectRequest};
use crate::tauri_events::TauriEvents;

/// Wire `tauri-plugin-deep-link` and drain any URLs already captured at startup.
pub(crate) fn wire<R: Runtime>(app: &AppHandle<R>) -> Result<(), tauri_plugin_deep_link::Error> {
    // 界面就绪后会发这个事件：把冷启动时暂存、还没问过用户的站点重发一遍。
    let app_for_sync = app.clone();
    app.listen("yeschoy://station-trust-sync", move |_| {
        station_connect::resend_pending_confirmations(&TauriEvents::broadcast(
            app_for_sync.clone(),
        ));
        // 先重发旧的待确认站点，再处理等界面的链接：后者会自己发 confirm_required，不会重复。
        let waiting = std::mem::take(&mut *waiting_for_renderer());
        if !waiting.is_empty() {
            process(&app_for_sync, &waiting);
        }
    });
    let app_for_events = app.clone();
    app.deep_link().on_open_url(move |event| {
        let urls = event
            .urls()
            .into_iter()
            .map(|url| url.to_string())
            .collect::<Vec<_>>();
        deliver(&app_for_events, &urls);
    });

    if let Some(urls) = app.deep_link().get_current()? {
        let urls = urls
            .into_iter()
            .map(|url| url.to_string())
            .collect::<Vec<_>>();
        deliver(app, &urls);
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if let Err(error) = app.deep_link().register_all() {
        log::warn!("station_connect stage=register_all_failed error={error}");
    }
    if cfg!(target_os = "windows") {
        log::info!(
            "station_connect stage=scheme_check registered={}",
            scheme_points_here(app).map_or("unknown", |here| if here { "yes" } else { "no" })
        );
    }

    Ok(())
}

/// 网页授权做完，是浏览器照着 `yeschoy://` 在系统里的登记把人送回客户端的。
/// 配置里只有这一个。
const SCHEME: &str = "yeschoy";

/// 系统里 `yeschoy://` 现在是不是登记给了正在跑的这个程序。读不出来是 `None`。
fn scheme_points_here<R: Runtime>(app: &AppHandle<R>) -> Option<bool> {
    app.deep_link().is_registered(SCHEME).ok()
}

/// 打开授权网页之前调：确认 `yeschoy://` 登记着，不在就当场补登一次。
///
/// Windows 上这份登记在注册表里，没有它浏览器什么都不弹（Chrome、Edge 查不到
/// 处理程序就直接不问），网页等两秒以为没装客户端，跳去下载页 —— 用户看到的是
/// 「点了没反应，然后去了下载页」。登记是启动时写的，之后被别的东西拿掉
/// （安全软件「清理」、另一份安装的卸载程序）我们不会知道，所以用之前再看一眼。
///
/// 补登之后还是不在才回 false：那是系统不让我们写，网页一定送不回来，
/// 不如直接告诉用户走密钥。读不出来的不拦，照常打开网页。
///
/// 只在 Windows 上查：macOS 的登记跟着应用包走，Linux 上查一次要起外部命令。
/// 函数体不按系统分开编译，是为了在 Mac 上开发时也能被编译器检查到。
pub(crate) fn ensure_scheme_registered<R: Runtime>(app: &AppHandle<R>) -> bool {
    if !cfg!(target_os = "windows") || scheme_points_here(app) != Some(false) {
        return true;
    }
    log::warn!("station_connect stage=scheme_missing");
    if let Err(error) = app.deep_link().register_all() {
        log::warn!("station_connect stage=register_all_failed error={error}");
    }
    let restored = scheme_points_here(app) != Some(false);
    log::warn!("station_connect stage=scheme_restored ok={restored}");
    restored
}

/// 窗口刚从轻量后台重建、界面还没挂好监听时收到的链接。这时发出的进度事件没人听，
/// 等界面发来 station-trust-sync 再处理。
fn waiting_for_renderer() -> std::sync::MutexGuard<'static, Vec<String>> {
    static WAITING: Mutex<Vec<String>> = Mutex::new(Vec::new());
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

fn has_connect_scheme(urls: &[String]) -> bool {
    urls.iter().any(|url| url.starts_with("yeschoy://"))
}

fn deliver<R: Runtime>(app: &AppHandle<R>, urls: &[String]) {
    if !has_connect_scheme(urls) {
        return;
    }
    // 收到网页回跳的 yeschoy:// 深链时，把客户端窗口带回前台（若此前收进了轻量后台则重建）；
    // 刚重建的界面还没挂好监听，等 station-trust-sync 再处理。
    if crate::native_shell::focus_or_restore_window(app) {
        waiting_for_renderer().extend_from_slice(urls);
        return;
    }
    process(app, urls);
}

fn process<R: Runtime>(app: &AppHandle<R>, urls: &[String]) {
    let exchange = |request: StationConnectRequest| {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let events = TauriEvents::broadcast(app.clone());
            let state = app.state::<AccountV2State>();
            station_connect::run_station_connect_exchange(&events, &state, request).await;
        });
    };
    station_connect::deliver_connect_urls(&TauriEvents::broadcast(app.clone()), urls, &exchange);
}

#[cfg(test)]
mod tests {
    use super::has_connect_scheme;

    #[test]
    fn only_yeschoy_scheme_urls_trigger_window_focus() {
        assert!(!has_connect_scheme(&[]));
        assert!(!has_connect_scheme(&[
            "https://yeschoy.com".into(),
            "file:///tmp/demo".into(),
        ]));
        assert!(has_connect_scheme(&[
            "yeschoy://connect?origin=https%3A%2F%2Fyeschoy.com&code=abc".into(),
        ]));
    }
}
