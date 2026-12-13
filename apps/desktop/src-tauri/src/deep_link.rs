//! `yeschoy://connect` 深链接的接线：插件收到的网址交给 `station_connect`，
//! 兑换连接码放进后台任务。规则都在 `station_connect` 里，这里只管 Tauri。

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

    Ok(())
}

fn deliver<R: Runtime>(app: &AppHandle<R>, urls: &[String]) {
    // 窗口在轻量后台里被释放了的话先建回来：要用户在界面里点「信任并继续」。
    // 新界面挂载后会发 station-trust-sync，把这里暂存的站点再要一遍。
    if !urls.is_empty() {
        crate::native_shell::restore_released_window(app);
    }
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
