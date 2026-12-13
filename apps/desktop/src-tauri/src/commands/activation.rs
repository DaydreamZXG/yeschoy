//! 接入一个应用：扫描可接的目标、接入、取消接入。

use tauri::{AppHandle, State};

use crate::account_v2::AccountV2State;
use crate::app_installation::AppInstallationState;
use crate::tauri_events::TauriEvents;
use crate::tool_activation::{
    self, ActivationCancelRequest, ActivationCancelResponse, ActivationOperationState,
    ActivationTargetScanRequest, ActivationTargetScanResponse, ToolActivationProjection,
    ToolActivationRequest,
};
use crate::tool_adapters::AdapterRuntimes;

#[tauri::command]
pub(crate) async fn activation_targets_scan(
    request: ActivationTargetScanRequest,
) -> Result<ActivationTargetScanResponse, String> {
    tool_activation::activation_targets_scan(request).await
}

#[tauri::command]
pub(crate) async fn activation_configure(
    app: AppHandle,
    activation_state: State<'_, ActivationOperationState>,
    account_state: State<'_, AccountV2State>,
    installation_state: State<'_, AppInstallationState>,
    runtimes: State<'_, AdapterRuntimes>,
    request: ToolActivationRequest,
) -> Result<ToolActivationProjection, String> {
    tool_activation::activation_configure(
        &TauriEvents::to_main(app),
        &activation_state,
        &account_state,
        &installation_state,
        runtimes.handles(),
        request,
    )
    .await
}

#[tauri::command]
pub(crate) fn activation_cancel(
    state: State<'_, ActivationOperationState>,
    request: ActivationCancelRequest,
) -> Result<ActivationCancelResponse, String> {
    tool_activation::activation_cancel(&state, request)
}
