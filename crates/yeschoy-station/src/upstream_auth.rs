//! 站点签发给本设备的凭据，对外只露这几个函数。
//!
//! 本地转发不认识站点层：它们只认 `local_bridge::upstream::UpstreamAuth`，应用壳
//! 用这里的 `attach`、`is_reserved` 实现它（`station_upstream.rs`）。设备凭据怎么
//! 申领、存在哪、站点叫它哪个头，全是 `account_v2::app_token` 的事。
//!
//! 以后要接第二类站点（见 `docs/architecture/10-open-questions.md` 的 Q2），
//! 换的是这里背后的实现，桥一行不用改。

use reqwest::RequestBuilder;

/// 给发往 `url` 的请求贴上站点签发的设备凭据（`url` 在签发它的站点上才贴）。
///
/// 要在应用自己的头拷完**之后**调：它会顶掉请求里已有的同名头，站点永远只会看到一个值。
pub(crate) fn attach(request: RequestBuilder, url: &str) -> RequestBuilder {
    crate::account_v2::app_token::attach(request, url)
}

/// 只有本客户端能设的头。应用自己带来的同名头一律丢掉，别过桥。
pub(crate) fn is_reserved(name: &str) -> bool {
    crate::account_v2::app_token::is_reserved(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_that_issued_nothing_gets_the_request_untouched() {
        let url = "https://never-issued.example/v1/messages";
        let request = attach(
            reqwest::Client::new().post(url).header("x-app", "kept"),
            url,
        )
        .build()
        .unwrap();
        assert_eq!(request.headers().len(), 1);
        assert_eq!(request.headers()["x-app"], "kept");
    }

    #[test]
    fn an_issued_credential_goes_only_to_its_station_and_reserves_its_header() {
        let origin = "https://issued-upstream-auth.example";
        crate::account_v2::app_token::issue_for_test(origin, "X-Issued-Device", "dat_issued");
        let url = format!("{origin}/v1/messages");
        let request = attach(
            reqwest::Client::new()
                .post(&url)
                .header("x-issued-device", "from-the-application"),
            &url,
        )
        .build()
        .unwrap();
        let sent: Vec<_> = request
            .headers()
            .get_all("x-issued-device")
            .iter()
            .collect();
        assert_eq!(sent, ["dat_issued"]);
        assert!(is_reserved("x-issued-device"));
        let elsewhere = "https://issued-upstream-auth.example.other/v1/messages";
        let request = attach(reqwest::Client::new().post(elsewhere), elsewhere)
            .build()
            .unwrap();
        assert!(request.headers().get("x-issued-device").is_none());
    }

    #[test]
    fn the_reserved_names_are_the_stations_not_the_applications() {
        assert!(is_reserved("X-Yeschoy-App-Token"));
        assert!(!is_reserved("authorization"));
    }
}
