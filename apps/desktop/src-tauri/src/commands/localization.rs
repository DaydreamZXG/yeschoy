//! 桌面应用（Claude Desktop / Codex Desktop）按需汉化。

use std::sync::Arc;
use tauri::{AppHandle, State};

use crate::app_localization::{
    self, LocalizationProjection, LocalizationRequest, LocalizationState,
};
use crate::tauri_events::TauriEvents;

#[tauri::command]
pub(crate) async fn localization_manage(
    app: AppHandle,
    state: State<'_, LocalizationState>,
    request: LocalizationRequest,
) -> Result<LocalizationProjection, String> {
    app_localization::localization_manage(
        state.inner().clone(),
        Arc::new(TauriEvents::to_main(app)),
        request,
    )
    .await
}
