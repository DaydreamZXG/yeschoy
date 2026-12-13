//! 接入一个应用：扫描可接的目标、接入、取消接入。

use tauri::{AppHandle, State};

use crate::account_v2::AccountV2State;
use crate::app_installation::AppInstallationState;
use crate::tauri_events::TauriEvents;
use crate::tool_activation::{
    self, ActivationCancelRequest, ActivationCancelResponse, ActivationOperationState,
    ActivationTargetScanRequest, ActivationTargetScanResponse, Runtimes, ToolActivationProjection,
    ToolActivationRequest,
};
use crate::tool_adapters::{claude_code, claude_desktop, codex_desktop, dsh_web};

#[tauri::command]
pub(crate) async fn activation_targets_scan(
    request: ActivationTargetScanRequest,
) -> Result<ActivationTargetScanResponse, String> {
    tool_activation::activation_targets_scan(request).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri 把各自独立管理的运行状态逐个注入。
pub(crate) async fn activation_configure(
    app: AppHandle,
    activation_state: State<'_, ActivationOperationState>,
    account_state: State<'_, AccountV2State>,
    installation_state: State<'_, AppInstallationState>,
    claude_code_runtime: State<'_, claude_code::ClaudeCodeRuntimeState>,
    claude_runtime: State<'_, claude_desktop::ClaudeDesktopRuntimeState>,
    codex_runtime: State<'_, codex_desktop::CodexRuntimeState>,
    dsh_runtime: State<'_, dsh_web::DshRuntimeState>,
    request: ToolActivationRequest,
) -> Result<ToolActivationProjection, String> {
    let runtimes = Runtimes {
        claude_code: claude_code_runtime.inner(),
        claude_desktop: claude_runtime.inner(),
        codex: codex_runtime.inner(),
        dsh: dsh_runtime.inner(),
    };
    tool_activation::activation_configure(
        &TauriEvents::to_main(app),
        &activation_state,
        &account_state,
        &installation_state,
        runtimes,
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
