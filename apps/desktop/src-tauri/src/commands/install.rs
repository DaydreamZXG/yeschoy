//! 下载安装 AI 应用。

use tauri::State;

use crate::account_v2::AccountV2State;
use crate::app_installation::{self, AppInstallationState, InstallProjection, InstallRequest};

#[tauri::command]
pub(crate) async fn install_manage(
    state: State<'_, AppInstallationState>,
    account: State<'_, AccountV2State>,
    request: InstallRequest,
) -> Result<InstallProjection, String> {
    app_installation::install_manage(&state, &account, request).await
}
