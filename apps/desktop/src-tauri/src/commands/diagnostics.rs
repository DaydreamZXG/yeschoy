//! 排障：线路连通性诊断、给开发看的诊断数据、记下界面报的错误。

use reqwest::Url;
use serde::Serialize;
use tauri::State;
use yeschoy_platform::log_digest::{self, Digest, Fault, LogLine};

use crate::account_v2::AccountV2State;
use crate::connectivity::{self, ConnectivityRequest, ConnectivityResponse};

#[tauri::command]
pub(crate) async fn diagnostics_connectivity_check(
    state: State<'_, AccountV2State>,
    request: ConnectivityRequest,
) -> Result<ConnectivityResponse, String> {
    connectivity::diagnostics_connectivity_check(&state, request).await
}

/// 客户端自己和它跑在什么环境里。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Client {
    version: &'static str,
    distribution: &'static str,
    /// 更新从哪儿来（community、official、partner），或者为什么没有更新（原因码）。
    update_channel: &'static str,
    os: &'static str,
    os_version: String,
    arch: &'static str,
    /// 系统设了代理：发往站点的请求会跟着它走，国内连不上站点最常见的就是它。
    proxy: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiagnosticsReport {
    schema_version: u8,
    client: Client,
    #[serde(flatten)]
    digest: Digest,
}

/// 读系统版本、系统代理、日志都会碰磁盘或起进程，放到阻塞线程上做，不卡界面。
#[tauri::command]
pub(crate) async fn diagnostics_report_read() -> Result<DiagnosticsReport, String> {
    tokio::task::spawn_blocking(|| {
        let reference = Url::parse("https://yeschoy.com").expect("constant URL parses");
        DiagnosticsReport {
            schema_version: 1,
            client: Client {
                version: env!("CARGO_PKG_VERSION"),
                distribution: crate::update_channel::distribution(),
                update_channel: crate::update_channel::compiled_channel()
                    .map_or_else(|reason| reason, |channel| channel.variant),
                os: std::env::consts::OS,
                os_version: crate::platform::os_version().unwrap_or_default(),
                arch: std::env::consts::ARCH,
                proxy: crate::net_route::routes_for(&reference).len() > 1,
            },
            digest: log_digest::digest(),
        }
    })
    .await
    .map_err(|_| "diagnostics_unavailable".into())
}

/// 界面每报一个错误就记一行日志，回给它出错前同一个应用的几行日志，复制时一起带上。
#[tauri::command]
pub(crate) async fn diagnostics_fault_record(fault: Fault) -> Result<Vec<LogLine>, String> {
    tokio::task::spawn_blocking(move || log_digest::record_fault(fault))
        .await
        .map_err(|_| "diagnostics_unavailable")?
        .map_err(Into::into)
}
