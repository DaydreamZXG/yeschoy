//! 已接好的连接：列出、还原、打开。

use tauri::State;

use crate::account_v2::AccountV2State;
use crate::open_connection::{self, OpenRequest, OpenResponse};
use crate::tool_activation::{self, ConnectionRequest, ConnectionResponse};
use crate::tool_adapters::AdapterRuntimes;

#[tauri::command]
pub(crate) async fn connection_manage(
    account_state: State<'_, AccountV2State>,
    runtimes: State<'_, AdapterRuntimes>,
    request: ConnectionRequest,
) -> Result<ConnectionResponse, String> {
    tool_activation::connection_manage(&account_state, runtimes.handles(), request).await
}

#[tauri::command]
pub(crate) async fn connection_open(
    runtimes: State<'_, AdapterRuntimes>,
    request: OpenRequest,
) -> Result<OpenResponse, String> {
    open_connection::connection_open(runtimes.handles(), request).await
}
