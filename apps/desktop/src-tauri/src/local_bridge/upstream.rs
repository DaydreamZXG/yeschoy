//! 发往站点的请求怎么贴上站点要的设备凭据。
//!
//! 桥只认识 `UpstreamAuth` 这个口子：设备凭据怎么申领、存在哪、站点叫它哪个头，
//! 全是站点层的事。实现由应用壳在启动时装进来（`install`），桥因此不依赖站点层。
//! 没装的时候（只在测试里会这样）请求原样发出、不保留任何头，等同于「站点没签发过」。

use std::sync::OnceLock;

use reqwest::RequestBuilder;

pub(crate) trait UpstreamAuth: Send + Sync {
    /// 给发往 `url` 的请求贴上签发它的站点给的设备凭据。要在应用自己的头拷完
    /// **之后**调：它会顶掉请求里已有的同名头，站点永远只会看到一个值。
    fn attach(&self, request: RequestBuilder, url: &str) -> RequestBuilder;
    /// 只有本客户端能设的头。应用自己带来的同名头一律丢掉，别过桥。
    fn is_reserved(&self, name: &str) -> bool;
}

static INSTALLED: OnceLock<Box<dyn UpstreamAuth>> = OnceLock::new();

#[derive(Debug)]
pub(crate) struct AlreadyInstalled;

/// 进程里只装一次；第二次装会被拒绝，已经在跑的桥不会中途换实现。
pub(crate) fn install(auth: Box<dyn UpstreamAuth>) -> Result<(), AlreadyInstalled> {
    INSTALLED.set(auth).map_err(|_| AlreadyInstalled)
}

pub(crate) fn attach(request: RequestBuilder, url: &str) -> RequestBuilder {
    match INSTALLED.get() {
        Some(auth) => auth.attach(request, url),
        None => request,
    }
}

pub(crate) fn is_reserved(name: &str) -> bool {
    INSTALLED.get().is_some_and(|auth| auth.is_reserved(name))
}

/// 测试里的「站点」：按来源记下签发过的头和值，不碰钥匙串，也不要真的站点。
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, PoisonError};

    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    use reqwest::RequestBuilder;

    static ISSUED: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());

    struct IssuedForTest;

    fn belongs_to(url: &str, origin: &str) -> bool {
        url.strip_prefix(origin)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    impl super::UpstreamAuth for IssuedForTest {
        fn attach(&self, request: RequestBuilder, url: &str) -> RequestBuilder {
            let issued = ISSUED.lock().unwrap_or_else(PoisonError::into_inner);
            let Some((_, header, token)) =
                issued.iter().find(|(origin, ..)| belongs_to(url, origin))
            else {
                return request;
            };
            let mut headers = HeaderMap::with_capacity(1);
            headers.insert(
                HeaderName::from_bytes(header.as_bytes()).unwrap(),
                HeaderValue::from_str(token).unwrap(),
            );
            request.headers(headers)
        }

        fn is_reserved(&self, name: &str) -> bool {
            ISSUED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|(_, header, _)| header.eq_ignore_ascii_case(name))
        }
    }

    /// 装上测试用的实现（整个测试进程共用一份），再记一条签发记录。
    pub(crate) fn issue(origin: &str, header: &str, token: &str) {
        let _ = super::install(Box::new(IssuedForTest));
        let mut issued = ISSUED.lock().unwrap_or_else(PoisonError::into_inner);
        issued.retain(|(known, ..)| known != origin);
        issued.push((origin.to_owned(), header.to_owned(), token.to_owned()));
    }
}
