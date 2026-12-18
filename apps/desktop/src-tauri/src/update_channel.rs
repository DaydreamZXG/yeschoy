//! Compile-time distribution identity. Never inferred from a login/session or IPC input.
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Registry {
    schema_version: u8,
    official: Channel,
    partner: Channel,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Channel {
    authorization_origin: String,
    pub(crate) endpoint: String,
    pub(crate) public_key: String,
    #[serde(skip)]
    pub(crate) fallback_endpoints: Vec<String>,
    #[serde(skip)]
    pub(crate) variant: &'static str,
}

const DISTRIBUTION: &str = env!("YESCHOY_DISTRIBUTION");
const GITHUB_REPO: &str = env!("YESCHOY_GITHUB_REPO");
const COMMUNITY_PUBKEY: &str = env!("YESCHOY_COMMUNITY_UPDATER_PUBKEY");
const CHANNELS_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/update-channels.json"));
const OFFICIAL_COMMUNITY_REPO: &str = "DaydreamZXG/yeschoy";
const COMMUNITY_R2_BASE: &str = "https://dl.yeschoy.app/releases";

/// 编译时定的发行身份：community、official 或 partner。
pub(crate) fn distribution() -> &'static str {
    DISTRIBUTION
}

pub(crate) fn compiled_channel() -> Result<Channel, &'static str> {
    // 只有 AppImage 能就地换新；deb 归 dpkg 管，换不了，让人去官网下新包。
    if cfg!(target_os = "linux") && std::env::var_os("APPIMAGE").is_none() {
        return Err("updater_not_configured");
    }
    match DISTRIBUTION {
        "official" | "partner" => {
            channel_for_origin(CHANNELS_JSON, env!("YESCHOY_AUTHORIZATION_PAGE_ORIGIN"))
        }
        _ => community_channel(GITHUB_REPO, COMMUNITY_PUBKEY),
    }
}

/// 公开构建：官方仓库优先走 Cloudflare R2 镜像，失败时回退 GitHub Releases。
/// 没有在构建时提供更新公钥时，更新功能整体不可用（而不是不验签）。
fn community_channel(repo: &str, public_key: &str) -> Result<Channel, &'static str> {
    let valid_repo = repo.split('/').count() == 2
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'));
    if !valid_repo {
        return Err("channel_invalid");
    }
    if public_key.is_empty() {
        return Err("updater_not_configured");
    }
    let github_endpoint = format!("https://github.com/{repo}/releases/latest/download/latest.json");
    let (endpoint, fallback_endpoints) = if repo == OFFICIAL_COMMUNITY_REPO {
        (
            format!("{COMMUNITY_R2_BASE}/latest/latest.json"),
            vec![github_endpoint],
        )
    } else {
        (github_endpoint, Vec::new())
    };
    Ok(Channel {
        authorization_origin: String::new(),
        endpoint,
        public_key: public_key.to_owned(),
        fallback_endpoints,
        variant: "community",
    })
}

fn channel_for_origin(json: &str, origin: &str) -> Result<Channel, &'static str> {
    let registry: Registry = serde_json::from_str(json).map_err(|_| "channel_invalid")?;
    if registry.schema_version != 1 || registry.official.public_key == registry.partner.public_key {
        return Err("channel_invalid");
    }
    let (mut channel, variant) = match origin {
        "https://yeschoy.com" => (registry.official, "official"),
        "https://ai.yeschoy.io" => (registry.partner, "partner"),
        _ => return Err("channel_invalid"),
    };
    if channel.authorization_origin != origin
        || channel.public_key.is_empty()
        || !channel.endpoint.starts_with("https://")
        || !channel
            .endpoint
            .ends_with(&format!("/updates/{variant}/stable.json"))
    {
        return Err("channel_invalid");
    }
    channel.variant = variant;
    Ok(channel)
}

impl Channel {
    pub(crate) fn endpoints(&self) -> Vec<&str> {
        let mut list = Vec::with_capacity(1 + self.fallback_endpoints.len());
        list.push(self.endpoint.as_str());
        for fallback in &self.fallback_endpoints {
            list.push(fallback.as_str());
        }
        list
    }

    fn expected_url_for(&self, endpoint: &str, version: &str, filename: &str) -> Option<String> {
        if self.variant == "community" {
            if let Some(base) = endpoint.strip_suffix("/latest/download/latest.json") {
                return Some(format!("{base}/download/v{version}/{filename}"));
            }
            if let Some(base) = endpoint.strip_suffix("/latest/latest.json") {
                return Some(format!("{base}/v{version}/{filename}"));
            }
            return None;
        }
        // 官方源：与 endpoint 同主机的 /updates/releases/<variant>/<version>/<file>
        let base = endpoint.strip_suffix(&format!("/updates/{}/stable.json", self.variant))?;
        Some(format!(
            "{base}/updates/releases/{}/{version}/{filename}",
            self.variant
        ))
    }

    pub(crate) fn accepts(&self, manifest: &serde_json::Value, url: &str, version: &str) -> bool {
        let filename = if cfg!(target_os = "windows") {
            format!(
                "yeschoy-{version}-{}-windows-x86_64-installer.exe",
                self.variant
            )
        } else if cfg!(target_os = "linux") {
            format!("yeschoy-{version}-{}-linux-x86_64.AppImage", self.variant)
        } else {
            format!(
                "yeschoy-{version}-{}-macos-universal.app.tar.gz",
                self.variant
            )
        };
        let url_matches = self.endpoints().into_iter().any(|endpoint| {
            self.expected_url_for(endpoint, version, &filename)
                .is_some_and(|expected| url == expected)
        });
        manifest.get("schemaVersion").and_then(|v| v.as_u64()) == Some(2)
            && manifest.get("variant").and_then(|v| v.as_str()) == Some(self.variant)
            && manifest.get("version").and_then(|v| v.as_str()) == Some(version)
            && url_matches
    }
}

/// 严格解析 `x.y.z` 三段版本号。
pub(crate) fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let mut parts = raw.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let parse_part = |part: &str| -> Option<u64> {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse::<u64>().ok()
    };
    Some((parse_part(major)?, parse_part(minor)?, parse_part(patch)?))
}

/// 从 `latest.json` 里提取可选的 `minVersion`；缺失、格式非法或大于目标发行版本时忽略，
/// 避免错误配置导致用户升级到目标版本后仍陷入强制更新死循环。
pub(crate) fn manifest_min_version(
    manifest: &serde_json::Value,
    release_version: &str,
) -> Option<String> {
    let raw = manifest.get("minVersion")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let min_triple = parse_semver_triple(raw)?;
    let release_core = release_version
        .split('+')
        .next()
        .unwrap_or(release_version)
        .split('-')
        .next()
        .unwrap_or(release_version);
    let release_triple = parse_semver_triple(release_core)?;
    (min_triple <= release_triple).then(|| raw.to_string())
}

/// 判断当前运行版本是否低于 `minVersion`（支持当前版本带 `-prerelease` / `+build` 后缀）。
pub(crate) fn is_below_min_version(current_version: &str, min_version: &str) -> bool {
    let Some(min_triple) = parse_semver_triple(min_version) else {
        return false;
    };
    let without_build = current_version.split('+').next().unwrap_or(current_version);
    let (core, has_prerelease) = match without_build.split_once('-') {
        Some((core, _)) => (core, true),
        None => (without_build, false),
    };
    let Some(current_triple) = parse_semver_triple(core) else {
        return false;
    };
    current_triple < min_triple || (current_triple == min_triple && has_prerelease)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FIXTURE: &str = r#"{
      "schemaVersion": 1,
      "official": {"authorizationOrigin": "https://yeschoy.com",
                   "endpoint": "https://updates.example/updates/official/stable.json",
                   "publicKey": "official-key"},
      "partner": {"authorizationOrigin": "https://ai.yeschoy.io",
                  "endpoint": "https://updates.example/updates/partner/stable.json",
                  "publicKey": "partner-key"}
    }"#;

    fn channel_for_origin(origin: &str) -> Result<Channel, &'static str> {
        super::channel_for_origin(FIXTURE, origin)
    }

    #[test]
    fn community_channel_needs_a_key_and_uses_github_release_urls() {
        assert!(community_channel("o/r", "").is_err());
        assert!(community_channel("bad repo", "k").is_err());
        let channel = community_channel("o/r", "k").unwrap();
        assert_eq!(
            channel.endpoint,
            "https://github.com/o/r/releases/latest/download/latest.json"
        );
        let suffix = if cfg!(target_os = "windows") {
            "windows-x86_64-installer.exe"
        } else if cfg!(target_os = "linux") {
            "linux-x86_64.AppImage"
        } else {
            "macos-universal.app.tar.gz"
        };
        let url = format!(
            "https://github.com/o/r/releases/download/v1.2.3/yeschoy-1.2.3-community-{suffix}"
        );
        let manifest = json!({"schemaVersion": 2, "variant": "community", "version": "1.2.3"});
        assert!(channel.accepts(&manifest, &url, "1.2.3"));
        assert!(!channel.accepts(&manifest, &url.replace("o/r", "evil/r"), "1.2.3"));
        assert!(!channel.accepts(
            &manifest,
            &format!("https://dl.yeschoy.app/releases/v1.2.3/yeschoy-1.2.3-community-{suffix}"),
            "1.2.3"
        ));
    }

    #[test]
    fn official_community_repo_prefers_r2_and_falls_back_to_github() {
        let channel = community_channel(OFFICIAL_COMMUNITY_REPO, "k").unwrap();
        assert_eq!(
            channel.endpoints(),
            vec![
                "https://dl.yeschoy.app/releases/latest/latest.json",
                "https://github.com/DaydreamZXG/yeschoy/releases/latest/download/latest.json",
            ]
        );
        let suffix = if cfg!(target_os = "windows") {
            "windows-x86_64-installer.exe"
        } else if cfg!(target_os = "linux") {
            "linux-x86_64.AppImage"
        } else {
            "macos-universal.app.tar.gz"
        };
        let manifest = json!({"schemaVersion": 2, "variant": "community", "version": "0.5.12"});
        let r2_url =
            format!("https://dl.yeschoy.app/releases/v0.5.12/yeschoy-0.5.12-community-{suffix}");
        let gh_url = format!(
            "https://github.com/DaydreamZXG/yeschoy/releases/download/v0.5.12/yeschoy-0.5.12-community-{suffix}"
        );
        assert!(channel.accepts(&manifest, &r2_url, "0.5.12"));
        assert!(channel.accepts(&manifest, &gh_url, "0.5.12"));
        assert!(!channel.accepts(&manifest, &r2_url.replace("https:", "http:"), "0.5.12"));
        assert!(!channel.accepts(&manifest, &format!("{r2_url}?x=1"), "0.5.12"));
        assert!(!channel.accepts(
            &manifest,
            &r2_url.replace("dl.yeschoy.app", "evil.example"),
            "0.5.12"
        ));
    }

    #[test]
    fn variants_use_disjoint_fixed_feeds_and_keys() {
        let official = channel_for_origin("https://yeschoy.com").unwrap();
        let partner = channel_for_origin("https://ai.yeschoy.io").unwrap();
        assert_ne!(official.endpoint, partner.endpoint);
        assert_ne!(official.public_key, partner.public_key);
        assert!(channel_for_origin("https://evil.invalid").is_err());
    }

    #[test]
    fn wrong_variant_old_manifest_and_foreign_urls_are_rejected() {
        let channel = channel_for_origin("https://ai.yeschoy.io").unwrap();
        let version = "0.4.17";
        let suffix = if cfg!(target_os = "windows") {
            "windows-x86_64-installer.exe"
        } else if cfg!(target_os = "linux") {
            "linux-x86_64.AppImage"
        } else {
            "macos-universal.app.tar.gz"
        };
        let url = format!("https://updates.example/updates/releases/partner/{version}/yeschoy-{version}-partner-{suffix}");
        let manifest = json!({"schemaVersion": 2, "variant": "partner", "version": version});
        assert!(channel.accepts(&manifest, &url, version));
        assert!(!channel.accepts(&json!({"version": version}), &url, version));
        assert!(!channel.accepts(
            &json!({"schemaVersion": 2, "variant": "official", "version": version}),
            &url,
            version
        ));
        assert!(!channel.accepts(&manifest, &url.replace("partner", "official"), version));
        assert!(!channel.accepts(&manifest, &format!("{url}?redirect=other"), version));
        assert!(!channel.accepts(&manifest, &url.replace("https:", "http:"), version));
    }

    #[test]
    fn min_version_parsing_and_semver_comparison_reject_loops_and_bad_input() {
        assert_eq!(
            manifest_min_version(&json!({"minVersion": "0.6.0"}), "0.6.1"),
            Some("0.6.0".to_string())
        );
        assert_eq!(
            manifest_min_version(&json!({"minVersion": "0.6.0"}), "0.6.0"),
            Some("0.6.0".to_string())
        );
        // minVersion 高于目标版本时忽略，防止升级后依然死循环。
        assert_eq!(
            manifest_min_version(&json!({"minVersion": "0.6.2"}), "0.6.1"),
            None
        );
        assert_eq!(
            manifest_min_version(&json!({"minVersion": null}), "0.6.1"),
            None
        );
        assert_eq!(
            manifest_min_version(&json!({"minVersion": ""}), "0.6.1"),
            None
        );
        assert_eq!(
            manifest_min_version(&json!({"minVersion": "v0.6.0"}), "0.6.1"),
            None
        );
        assert_eq!(manifest_min_version(&json!({}), "0.6.1"), None);

        assert!(is_below_min_version("0.5.13", "0.6.0"));
        assert!(is_below_min_version("0.6.0-rc.1", "0.6.0"));
        assert!(!is_below_min_version("0.6.0", "0.6.0"));
        assert!(!is_below_min_version("0.6.0+build.1", "0.6.0"));
        assert!(!is_below_min_version("0.10.0", "0.6.0"));
        assert!(!is_below_min_version("0.6.1", "0.6.0"));
        assert!(!is_below_min_version("0.5.13", "not-a-version"));
    }
}
