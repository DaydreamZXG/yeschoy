//! 线路连通性诊断。

use tauri::State;

use crate::account_v2::AccountV2State;
use crate::connectivity::{self, ConnectivityRequest, ConnectivityResponse};

#[tauri::command]
pub(crate) async fn diagnostics_connectivity_check(
    state: State<'_, AccountV2State>,
    request: ConnectivityRequest,
) -> Result<ConnectivityResponse, String> {
    connectivity::diagnostics_connectivity_check(&state, request).await
}
