//! 应用自更新。

use tauri::{AppHandle, State};

use crate::app_update::{self, AppUpdateRequest, AppUpdateResponse, AppUpdateState};

#[tauri::command]
pub(crate) async fn update_manage(
    app: AppHandle,
    state: State<'_, AppUpdateState>,
    request: AppUpdateRequest,
) -> Result<AppUpdateResponse, String> {
    app_update::update_manage(&app, &state, request).await
}
