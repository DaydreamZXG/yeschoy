//! 站点：探测、信任、一键连接页、回环 OAuth。

use tauri::{AppHandle, Manager, State};

use crate::account_v2::AccountV2State;
use crate::station_connect;
use crate::station_connect_loopback::{
    self, StationConnectLoopbackBeginResult, StationConnectLoopbackCapabilities,
    StationConnectLoopbackState,
};
use crate::station_probe::{self, StationProbeRequest, StationProbeResult};
use crate::tauri_events::TauriEvents;

#[tauri::command]
pub(crate) async fn station_probe(request: StationProbeRequest) -> StationProbeResult {
    station_probe::station_probe(request).await
}

/// 记住一个用户亲手输入并确认过的站点（首页「输入站点地址」入口）。
#[tauri::command]
pub(crate) fn station_origin_trust(origin: String) -> Result<String, String> {
    station_connect::station_origin_trust(origin)
}

/// 用户在确认框里的选择：`accept=true` 记住该站点并继续兑换连接码。
#[tauri::command]
pub(crate) async fn station_origin_confirm(
    app: AppHandle,
    origin: String,
    accept: bool,
) -> Result<(), String> {
    let state = app.state::<AccountV2State>();
    let events = TauriEvents::broadcast(app.clone());
    station_connect::station_origin_confirm(&events, &state, origin, accept).await
}

#[tauri::command]
pub(crate) fn station_connect_page_open(
    app: AppHandle,
    origin: String,
    manual: Option<bool>,
) -> Result<(), String> {
    // 网页做完授权要靠 `yeschoy://` 把人送回来；登记不在、补也补不上，
    // 就不把人往一条回不来的路上送。
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    if !crate::deep_link::ensure_scheme_registered(&app) {
        return Err("connect_scheme_unregistered".into());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let _ = &app;
    station_connect::station_connect_page_open(origin, manual.unwrap_or(false))
}

#[tauri::command]
pub(crate) async fn station_loopback_capabilities_read(
    line_id: String,
) -> Result<StationConnectLoopbackCapabilities, String> {
    station_connect_loopback::station_loopback_capabilities_read(line_id).await
}

#[tauri::command]
pub(crate) async fn station_loopback_oauth_begin(
    app: AppHandle,
    line_id: String,
) -> Result<StationConnectLoopbackBeginResult, String> {
    let (result, flow) = {
        let loopback = app.state::<StationConnectLoopbackState>();
        station_connect_loopback::station_loopback_oauth_begin(&loopback, line_id).await?
    };
    if let Some(flow) = flow {
        tauri::async_runtime::spawn(async move {
            let events = TauriEvents::broadcast(app.clone());
            flow.run(
                &events,
                &app.state::<StationConnectLoopbackState>(),
                &app.state::<AccountV2State>(),
            )
            .await;
        });
    }
    Ok(result)
}

#[tauri::command]
pub(crate) fn station_loopback_oauth_cancel(
    state: State<'_, StationConnectLoopbackState>,
) -> Result<(), String> {
    station_connect_loopback::station_loopback_oauth_cancel(&state)
}
