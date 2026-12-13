//! 哪些站点地址能连：只认规范写法的 HTTPS 源（不带路径、端口、账号，主机名小写），
//! 不认 IP 字面量，不认拒绝名单上的域名。
//!
//! 连接、信任、探测、授权登录、读已存的凭据都过这一道（AGENTS.md 安全不变量 9），
//! 所以它单独成一个不依赖别的模块的文件：凭据层要用它，不该为此依赖整个连接流程。
//! 网页一侧有一份对应的实现（`connect/stationConnectPage.ts`），改规则两边一起改。
//!
//! 这**不是**授权页的编译期白名单（`account_v2` / `oauth_pkce`）：第三方 HTTPS
//! 站点只要结构合规就能连。

use reqwest::Url;

/// 不给连的站点：名单上的域名和它下面的所有子域。连接、信任、探测、读已存的
/// 接入都从 `connect_origin_is_acceptable` 过，所以拦在这一处就全拦住了。
///
/// OpenDesign 以应用的名义做中转站，客户端不接它。
const REFUSED_STATION_HOSTS: &[&str] = &["open-design.ai"];

pub(crate) fn station_host_is_refused(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    REFUSED_STATION_HOSTS.iter().any(|refused| {
        host == *refused
            || host
                .strip_suffix(refused)
                .is_some_and(|rest| rest.ends_with('.'))
    })
}

/// Returns the canonical HTTPS origin when `raw` is acceptable for connect exchange.
///
/// This is **not** the compile-time authorization-page allowlist; third-party
/// HTTPS origins are allowed when they pass structural checks.
pub(crate) fn connect_origin_is_acceptable(raw: &str) -> Option<String> {
    let Ok(url) = Url::parse(raw) else {
        return None;
    };
    if !origin_url_structure_is_valid(&url) {
        return None;
    }
    let host = url.host_str()?;
    if host_is_literal_ip(host) || station_host_is_refused(host) {
        return None;
    }
    let canonical = canonical_https_origin_from_host(host);
    if raw != canonical && raw != format!("{canonical}/") {
        return None;
    }
    Some(canonical)
}

fn origin_url_structure_is_valid(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "/" | "")
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| !host.is_empty())
}

fn canonical_https_origin_from_host(host: &str) -> String {
    format!("https://{}", host.to_ascii_lowercase())
}

fn host_is_literal_ip(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<std::net::Ipv4Addr>().is_ok() || bare.parse::<std::net::Ipv6Addr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_origin_accepts_third_party_https_canonical() {
        assert_eq!(
            connect_origin_is_acceptable("https://example.com"),
            Some("https://example.com".to_owned())
        );
        assert_eq!(
            connect_origin_is_acceptable("https://ai.yeschoy.io"),
            Some("https://ai.yeschoy.io".to_owned())
        );
    }

    #[test]
    fn connect_origin_refuses_the_listed_station_and_its_subdomains() {
        for refused in [
            "https://open-design.ai",
            "https://open-design.ai/",
            "https://api.open-design.ai",
            "https://amr-api.open-design.ai",
            "https://go.open-design.ai",
            "https://a.b.open-design.ai",
            "https://OPEN-DESIGN.AI",
            "https://open-design.ai.",
        ] {
            assert_eq!(connect_origin_is_acceptable(refused), None, "{refused}");
        }
        assert!(station_host_is_refused("Api.Open-Design.AI."));
        // 只是名字里带着这几个字的别家站点照常能连。
        for other in [
            "https://not-open-design.ai",
            "https://open-design.ai.example.com",
            "https://opendesign.ai",
            "https://open-design.com",
        ] {
            assert_eq!(
                connect_origin_is_acceptable(other).as_deref(),
                Some(other),
                "{other}"
            );
        }
    }

    #[test]
    fn connect_origin_rejects_non_canonical_and_malicious_shapes() {
        for rejected in [
            "http://example.com",
            "https://example.com/path",
            "https://example.com?x=1",
            "https://example.com#frag",
            "https://user:pass@example.com",
            "https://example.com:443",
            "https://127.0.0.1",
            "https://[::1]",
            "https://EXAMPLE.COM",
            "not-a-url",
        ] {
            assert!(
                connect_origin_is_acceptable(rejected).is_none(),
                "expected reject: {rejected}"
            );
        }
    }

    #[test]
    fn connect_origin_is_independent_of_authorization_page_allowlist() {
        assert!(connect_origin_is_acceptable("https://third-party.example").is_some());
        // Lookalike hostnames are structurally valid; device-code allowlist rejects
        // these, but connect exchange binds code to the declared origin instead.
        assert!(connect_origin_is_acceptable("https://yeschoy.com.evil.invalid").is_some());
    }
}
