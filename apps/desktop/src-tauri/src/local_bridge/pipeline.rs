//! 本地桥收到一个请求之后、转给站点之前和回给应用之前，三座桥（Claude、Codex、
//! OpenCode 一系）都要走的那几步，只在这里写一份：
//!
//! 1. 门禁：只认本地令牌（[`locally_authorized`]）；
//! 2. 读请求体，超限就拒绝，不截断（[`read_body`]）；
//! 3. 按型号挑这次转发该用的 key，越权就在本地说清楚（[`credential_for`]）；
//! 4. 造出站请求：应用自己的头、站点的设备凭据、站点的 key（[`post_upstream`]）；
//! 5. 把站点的回答流回应用，成功时报一次验证事件（[`relay`]）。
//!
//! 各座桥自己有、这里**不**管的：请求和响应的协议转换（Anthropic ↔ Chat、
//! Responses ↔ Chat）；错误体的形状（Claude 要 Anthropic 的，Codex 和 OpenCode
//! 要 OpenAI 的，所以这里只告诉调用方「出了什么错」，由各桥说成自己的形状）；
//! 门禁松紧（Codex 额外认受限中转 key）；哪些应用头可以过桥（Claude Desktop
//! 只放行白名单，别的反过来只拦黑名单）；Claude 的上下文超限重试。
//! 协议差异是真的，硬塞进一个大函数只会让每个分支都变得难读。

use axum::{
    body::{to_bytes, Body, Bytes},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use serde_json::Value;

use super::{BridgeState, VerificationEvent};
use crate::{codex_bridge::secure_equal, tool_credentials::ToolCredential};

/// 单次请求体的上限。超过就拒绝，而不是截断。
pub(crate) const MAX_REQUEST_BODY_BYTES: usize = 32 * 1024 * 1024;

pub(crate) async fn read_body(body: Body) -> Result<Bytes, ()> {
    to_bytes(body, MAX_REQUEST_BODY_BYTES).await.map_err(|_| ())
}

/// 要的型号不在这把 key 的范围里。
#[derive(Debug)]
pub(crate) struct OutsideKeyScope {
    model: String,
}

impl OutsideKeyScope {
    /// 点名是哪个型号，并说清回哪儿改。三座桥说同一句话，各自套进自己的错误体。
    pub(crate) fn message(&self) -> String {
        let model = &self.model;
        format!(
            "{model} is not in the model list this app was connected with, and \
             each key only covers the models in its own billing group. Open \
             YesChoy, add {model} to the list, and connect this app again."
        )
    }
}

/// 这个型号该用哪份凭据（也就是哪一把 key）。
///
/// * 型号在列表里：用它**自己计费分组**的 key。中转给每把 key 设了
///   `model_limits`，锁死在该分组的型号上，发错一把必然得到 403。
/// * 没有型号列表的旧凭据：默认路由就是历史行为，手改过的配置靠它。
/// * 有列表、但要的型号不在里面：**本地拒绝**。以前这里回落到整份凭据，也就是
///   默认型号的 key，换来的必然是中转的 403「This token has no access to
///   model X」—— 一句技术上正确、用户拿它什么也做不了的话。结果既然是确定的，
///   本地说清楚更有用，也不必白发一趟（站点按次计费）。
pub(crate) fn credential_for(
    state: &BridgeState,
    bridge: &'static str,
    model: &str,
) -> Result<ToolCredential, OutsideKeyScope> {
    match state.credential.resolve_model(model) {
        Ok(credential) => Ok(credential),
        Err(_) if !state.credential.has_model_set() => Ok(state.credential.clone()),
        Err(_) => {
            log::warn!("{bridge} stage=model_outside_key_scope");
            Err(OutsideKeyScope {
                model: model.to_owned(),
            })
        }
    }
}

/// 过桥时不能带给站点的头。其余的原样带过去。
///
/// 应用自己报的名字（`user-agent`）、会话标记这些，站点是当真的：有的厂商
/// 明说不许改客户端标识，有的接口没有应用的会话标记就直接拒绝，中转站上也有
/// 「只允许某个应用」的渠道。桥只是替应用换一把密钥，不该把它说成别人。
/// 用白名单追不上各个应用每个版本新加的头，所以只列不能带的：
///
/// * `authorization` / `x-api-key`：那是本机桥的令牌，站点的密钥由桥另外放；
/// * 逐跳头和 `content-length`：请求体在桥里可能被改写过；
/// * `content-type` / `accept` / `accept-encoding`：桥按自己发出去的内容重新写，
///   重复带一份会变成两个值；
/// * `cookie`、各种 `proxy-`、`x-forwarded-`：不该越过本机。
const DROPPED_APP_HEADERS: [&str; 17] = [
    "authorization",
    "x-api-key",
    "host",
    "content-length",
    "content-type",
    "accept",
    "accept-encoding",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "cookie",
    "forwarded",
    "origin",
];

pub(crate) type AppHeaders = Vec<(header::HeaderName, header::HeaderValue)>;

pub(crate) fn app_headers(headers: &axum::http::HeaderMap) -> AppHeaders {
    headers
        .iter()
        .filter(|(name, _)| {
            let name = name.as_str();
            !DROPPED_APP_HEADERS.contains(&name)
                && !crate::upstream_auth::is_reserved(name)
                && !name.starts_with("proxy-")
                && !name.starts_with("x-forwarded-")
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

pub(crate) fn with_app_headers(
    mut request: reqwest::RequestBuilder,
    headers: &AppHeaders,
) -> reqwest::RequestBuilder {
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request
}

/// 应用自己的会话标记。厂商认得其中几个，但经过翻译的那条路上它们带不过去，
/// 所以拿来当种子：同一段对话里它不变。
const NATIVE_SESSION_HEADERS: [&str; 4] = [
    "x-claude-code-session-id",
    "session_id",
    "conversation_id",
    "x-session-id",
];

/// 有的厂商要求每段对话带一个固定的会话标记，不带就拒绝（OpenCode Go 的
/// `x-opencode-session`）。应用自己带了就用它的；没带的由桥补一个。
///
/// 补的值要「同一段对话每次请求都一样，换一段就变」。应用带着自己的会话标记
/// 就从它算；没有就从这段对话的第一句话算；连第一句话都找不到，退到这次开机
/// 内固定的一个值。
pub(crate) fn session_mark<'a>(
    origin: &str,
    sent: impl IntoIterator<Item = (&'a str, &'a str)>,
    body: &serde_json::Value,
) -> Option<(&'static str, String)> {
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    let name = crate::provider_presets::session_header(origin)?;
    let mut native = None;
    for (sent, value) in sent {
        if sent.eq_ignore_ascii_case(name) {
            return None;
        }
        if native.is_none() && NATIVE_SESSION_HEADERS.contains(&sent) && !value.is_empty() {
            native = Some(value.to_owned());
        }
    }
    // 缓存标记每一轮都在挪位置，不算对话内容。
    fn without_cache_marks(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(key, _)| key.as_str() != "cache_control")
                    .map(|(key, value)| (key.clone(), without_cache_marks(value)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(without_cache_marks).collect()),
            other => other.clone(),
        }
    }
    let is_user = |turn: &&Value| turn.get("role").and_then(Value::as_str) == Some("user");
    // Chat 和 Anthropic 格式的对话在 `messages` 里，Responses 格式的在 `input` 里。
    let opening = || {
        ["messages", "input"]
            .iter()
            .filter_map(|field| body.get(field))
            .find_map(|turns| match turns {
                Value::String(text) => Some(text.clone()),
                Value::Array(turns) => turns
                    .iter()
                    .find(is_user)
                    .or(turns.first())
                    .map(|turn| without_cache_marks(turn).to_string()),
                _ => None,
            })
    };
    let mark = match native.or_else(opening) {
        Some(seed) => Sha256::digest(seed.as_bytes())
            .iter()
            .take(13)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        None => {
            static THIS_RUN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            THIS_RUN
                .get_or_init(|| uuid::Uuid::new_v4().simple().to_string()[..26].to_owned())
                .clone()
        }
    };
    Some((name, format!("ses_{mark}")))
}

/// 只认本地令牌，不认中转站的 key。
///
/// 这道门是这座桥存在的前提：它监听在 `127.0.0.1` 上，本机任何进程都能连。
/// 令牌用常数时间比较（`secure_equal`），两个位置都收 —— Anthropic SDK 发
/// `x-api-key`，OpenAI 系发 `Authorization: Bearer`。
pub(crate) fn locally_authorized(headers: &axum::http::HeaderMap, local_token: &str) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let api_key = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    !local_token.is_empty()
        && [bearer, api_key]
            .into_iter()
            .flatten()
            .any(|value| secure_equal(value, local_token))
}

/// 站点的 key 放在哪个头里。Anthropic 一系默认 `x-api-key`，别处和有的厂商
/// 只认 `Authorization: Bearer`。
#[derive(Clone, Copy)]
pub(crate) enum KeyHeader {
    Bearer,
    ApiKey,
}

/// 厂商要会话标记而应用没带：补一个，同一段对话里不变。
pub(crate) fn add_session_mark(headers: &mut AppHeaders, origin: &str, body: &Value) {
    let mark = session_mark(
        origin,
        headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.to_str().unwrap_or_default())),
        body,
    );
    if let Some((name, mark)) = mark {
        if let (Ok(name), Ok(mark)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            header::HeaderValue::from_str(&mark),
        ) {
            headers.push((name, mark));
        }
    }
}

/// 发往站点的 POST：应用自己的头 → 站点签发的设备凭据 → 这一把 key。
///
/// 设备凭据要在应用的头拷完之后贴（`upstream_auth::attach` 会顶掉同名的头）。
/// 请求体、content-type 由调用方接着设：各座桥发的东西不一样。
pub(crate) fn post_upstream(
    state: &BridgeState,
    credential: &ToolCredential,
    url: &str,
    headers: &AppHeaders,
    key: KeyHeader,
) -> reqwest::RequestBuilder {
    let request =
        crate::upstream_auth::attach(with_app_headers(state.client.post(url), headers), url);
    match key {
        KeyHeader::Bearer => request.bearer_auth(credential.upstream_key()),
        KeyHeader::ApiKey => request.header("x-api-key", credential.upstream_key()),
    }
}

/// 桥起来了、并且站点真的给了一次成功的回答：报「首次使用已验证」。
pub(crate) fn verified(state: &BridgeState) {
    let _ = state.events.send(VerificationEvent);
}

/// 把站点的回答一路流回应用：状态码和 content-type 原样，体不缓冲。
/// 站点回的是成功就报一次验证事件。
pub(crate) fn relay(state: &BridgeState, upstream: reqwest::Response) -> Response {
    let status = upstream.status();
    if status.is_success() {
        verified(state);
    }
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    let stream = upstream
        .bytes_stream()
        .map(|chunk| chunk.map_err(std::io::Error::other));
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from_stream(stream))
        // 状态码和 content-type 都来自一个已经成功解析过的响应，走不到这里；
        // 真走到了，也只是一个空的 500。
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
