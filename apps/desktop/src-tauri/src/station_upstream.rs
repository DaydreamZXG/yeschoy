//! 把站点签发的设备凭据接到本地转发上。
//!
//! 桥只认 `local_bridge::upstream::UpstreamAuth`，不认识站点层；站点层也不认识桥。
//! 两边在应用壳这里接上：`run()` 一开始就 `install()`，早于任何一座桥启动。

use crate::local_bridge::upstream::{self, UpstreamAuth};

struct StationDeviceCredential;

impl UpstreamAuth for StationDeviceCredential {
    fn attach(&self, request: reqwest::RequestBuilder, url: &str) -> reqwest::RequestBuilder {
        crate::upstream_auth::attach(request, url)
    }

    fn is_reserved(&self, name: &str) -> bool {
        crate::upstream_auth::is_reserved(name)
    }
}

pub(crate) fn install() {
    if upstream::install(Box::new(StationDeviceCredential)).is_err() {
        log::warn!("station_upstream stage=already_installed");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_device_credential_is_installed_before_any_bridge_can_start() {
        let lib = include_str!("lib.rs");
        let install = lib
            .find("station_upstream::install();")
            .expect("run() installs the station's device credential");
        let builder = lib
            .find("tauri::Builder::default()")
            .expect("run() builds the app");
        assert!(install < builder);
    }
}
