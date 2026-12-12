//! 本地转发给站点的请求，怎么带上站点要的设备凭据。
//!
//! 转发（各座桥）只认识这个口子：设备凭据怎么申领、存在哪、站点叫它哪个头，
//! 全是 `account_v2::app_token` 的事，桥不碰。分层检查（`check_module_boundaries.py`）
//! 只放行 `bridges → upstream_auth` 这一条站点方向的边，桥再去引用
//! `account_v2` 的任何别的东西都会失败。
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

/// 测试里装一份「站点签发过」的设备凭据，不碰系统钥匙串，也不要真的站点。
#[cfg(test)]
pub(crate) fn issue_for_test(origin: &str, header: &str, token: &str) {
    crate::account_v2::app_token::issue_for_test(origin, header, token);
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
    fn the_reserved_names_are_the_stations_not_the_applications() {
        assert!(is_reserved("X-Yeschoy-App-Token"));
        assert!(!is_reserved("authorization"));
    }
}
