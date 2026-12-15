//! 只读的本机应用检测。

use crate::desktop_app_discovery::{DesktopAppScanRequest, DesktopAppScanResponse};
use crate::tool_adapters;
use crate::tool_discovery::{self, ScanRequest, ScanResponse};

#[tauri::command]
pub(crate) fn discovery_desktop_apps_scan(
    request: DesktopAppScanRequest,
) -> Result<DesktopAppScanResponse, String> {
    tool_adapters::discovery_desktop_apps_scan(request)
}

#[tauri::command]
pub(crate) async fn discovery_tools_scan(request: ScanRequest) -> Result<ScanResponse, String> {
    tool_discovery::discovery_tools_scan(request).await
}
