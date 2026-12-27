//! 内置生图 MCP：查询状态、一键接入/更新、断开还原。

use tauri::State;

use crate::account_v2::AccountV2State;
use crate::image_mcp_activation::{
    self, ImageMcpConfigureRequest, ImageMcpConfigureResponse, ImageMcpDisconnectRequest,
    ImageMcpDisconnectResponse, ImageMcpStatusRequest, ImageMcpStatusResponse,
};

#[tauri::command]
pub(crate) async fn image_mcp_status_get(
    request: ImageMcpStatusRequest,
) -> Result<ImageMcpStatusResponse, String> {
    image_mcp_activation::image_mcp_status_get(request).await
}

#[tauri::command]
pub(crate) async fn image_mcp_configure(
    account_state: State<'_, AccountV2State>,
    request: ImageMcpConfigureRequest,
) -> Result<ImageMcpConfigureResponse, String> {
    image_mcp_activation::image_mcp_configure(&account_state, request).await
}

#[tauri::command]
pub(crate) async fn image_mcp_disconnect(
    request: ImageMcpDisconnectRequest,
) -> Result<ImageMcpDisconnectResponse, String> {
    image_mcp_activation::image_mcp_disconnect(request).await
}
