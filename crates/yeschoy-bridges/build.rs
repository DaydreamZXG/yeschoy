//! 本地转发在发往自己站点的请求上带 `x-yeschoy-bridge`，里面写的是应用的版本，
//! 不是本 crate 的 `0.0.0`。版本只在应用壳的 Cargo.toml 里写一次，这里照着读
//! （和 `yeschoy-station/build.rs` 同一个读法）；应用壳有测试核对两边相等。

use std::path::PathBuf;

fn app_version(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(rest) = line.strip_prefix("version") {
            let value = rest.trim_start().strip_prefix('=')?.trim();
            return Some(value.trim_matches('"').to_owned());
        }
    }
    None
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let app_manifest = manifest_dir.join("../../apps/desktop/src-tauri/Cargo.toml");
    let text = std::fs::read_to_string(&app_manifest)
        .unwrap_or_else(|_| panic!("cannot read {}", app_manifest.display()));
    let version = app_version(&text).expect("apps/desktop/src-tauri/Cargo.toml has no version");
    println!("cargo:rerun-if-changed={}", app_manifest.display());
    println!("cargo:rustc-env=YESCHOY_CLIENT_VERSION={version}");
}
