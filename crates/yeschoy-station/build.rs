//! 站点层编进去的两样东西都要和应用壳一致：
//!
//! - 客户端版本号。发给站点的 `clientVersion` 和 User-Agent 里写的是应用的版本，
//!   不是本 crate 的 `0.0.0`。版本只在应用壳的 Cargo.toml 里写一次（发布门禁核对
//!   那一处），这里照着读；应用壳有测试核对两边相等。
//! - 授权页来源。和应用壳的 build.rs 读同一个环境变量、同一个默认值、同一份白名单。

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

    let authorization_page_origin = std::env::var("YESCHOY_AUTHORIZATION_PAGE_ORIGIN")
        .unwrap_or_else(|_| "https://yeschoy.com".to_owned());
    if !matches!(
        authorization_page_origin.as_str(),
        "https://yeschoy.com" | "https://ai.yeschoy.io"
    ) {
        panic!(
            "YESCHOY_AUTHORIZATION_PAGE_ORIGIN must be exactly https://yeschoy.com or https://ai.yeschoy.io"
        );
    }
    println!("cargo:rerun-if-env-changed=YESCHOY_AUTHORIZATION_PAGE_ORIGIN");
    println!("cargo:rustc-env=YESCHOY_AUTHORIZATION_PAGE_ORIGIN={authorization_page_origin}");

    // 官方发行包可选编入试用奖励挑战签名密钥；社区构建两项均为空串。
    let attest_key_id = std::env::var("YESCHOY_REWARD_ATTESTATION_KEY_ID")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let attest_secret = std::env::var("YESCHOY_REWARD_ATTESTATION_SECRET")
        .unwrap_or_default()
        .trim()
        .to_owned();
    match (attest_key_id.is_empty(), attest_secret.is_empty()) {
        (true, true) => {}
        (false, false) => {
            let parsed = attest_key_id.parse::<u32>().unwrap_or(0);
            assert!(
                parsed > 0,
                "YESCHOY_REWARD_ATTESTATION_KEY_ID must be a positive integer"
            );
            assert!(
                attest_secret.len() >= 32
                    && attest_secret.len() <= 256
                    && attest_secret.len().is_multiple_of(2)
                    && attest_secret.bytes().all(|b| b.is_ascii_hexdigit()),
                "YESCHOY_REWARD_ATTESTATION_SECRET must be 32..=256 hex characters"
            );
        }
        _ => panic!(
            "YESCHOY_REWARD_ATTESTATION_KEY_ID and YESCHOY_REWARD_ATTESTATION_SECRET must be set together"
        ),
    }
    println!("cargo:rerun-if-env-changed=YESCHOY_REWARD_ATTESTATION_KEY_ID");
    println!("cargo:rerun-if-env-changed=YESCHOY_REWARD_ATTESTATION_SECRET");
    println!("cargo:rustc-env=YESCHOY_REWARD_ATTESTATION_KEY_ID={attest_key_id}");
    println!("cargo:rustc-env=YESCHOY_REWARD_ATTESTATION_SECRET={attest_secret}");
}
