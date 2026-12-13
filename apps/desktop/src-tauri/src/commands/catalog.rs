//! 远程型号目录。

use crate::{connection_recovery, model_catalog};

/// 拉远程型号目录。拉到新的一版时，已接好的应用跟着改一次：启动时那一遍用的还是旧目录。
/// 两步在这里接起来，和启动时那一遍同在应用壳里；`model_catalog` 在下层，不认识还原模块。
#[tauri::command]
pub(crate) async fn catalog_refresh(
    request_id: String,
) -> Result<model_catalog::CatalogProjection, String> {
    let projection = model_catalog::refresh(request_id).await?;
    if projection.installed() {
        let _ =
            tauri::async_runtime::spawn_blocking(connection_recovery::refresh_model_profiles).await;
    }
    Ok(projection)
}
