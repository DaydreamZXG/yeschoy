//! 三座桥（Claude、Codex、OpenCode 一系）对同一类请求的一致性。
//!
//! 协议不一样：请求体、站点上的路径、错误体的形状各是各的，这里不比。只钉它们
//! **必须一样**的那一层：谁能进来、型号越权怎么拒、发给站点的请求带什么、
//! 站点的回答怎么回去、成功时发不发验证事件。每条都是真起一座桥、真发 HTTP 请求、
//! 对着真的桩站点测，三座桥各跑一遍；以后改任何一座桥的这几步，别的桥的行为
//! 不一致会在这里立刻现形。

use super::pipeline::{app_headers, session_mark, with_app_headers};
use super::*;
use crate::{
    claude_bridge, codex_responses_bridge, opencode_bridge, tool_credentials::ToolModelRoute,
};
use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, Request, StatusCode},
    routing::any,
    Router,
};
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::mpsc};

const LOCAL_TOKEN_DIGITS: &str = "a";
const APP_TOKEN_HEADER: &str = "x-desktop-app-token";

/// 一座桥在这份契约里的样子：从哪进、往站点哪条路走、怎么认出它带的 key。
struct Surface {
    name: &'static str,
    prefix: &'static str,
    router: RouterFactory,
    path: &'static str,
    upstream_path: &'static str,
    /// 模型清单的路径；Codex 桥不提供这个端点。
    models_path: Option<&'static str>,
    /// Codex 的门禁比别的桥松一格：也认写进它配置里的那把受限中转 key。
    relay_key_accepted: bool,
    body: fn(&str) -> Value,
    key_of: fn(&HeaderMap) -> Option<String>,
}

fn bearer_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::to_owned)
}

fn surfaces() -> [Surface; 3] {
    [
        Surface {
            name: "claude",
            prefix: "/claude-code",
            router: claude_bridge::router,
            path: "/v1/messages",
            upstream_path: "/v1/messages",
            models_path: Some("/v1/models"),
            relay_key_accepted: false,
            body: |model| {
                json!({"model": model, "max_tokens": 16,
                    "messages": [{"role": "user", "content": "hi"}]})
            },
            key_of: |headers| {
                headers
                    .get("x-api-key")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
            },
        },
        Surface {
            name: "codex",
            prefix: "/codex",
            router: codex_responses_bridge::router,
            path: "/v1/responses",
            upstream_path: "/v1/responses",
            models_path: None,
            relay_key_accepted: true,
            body: |model| json!({"model": model, "input": "hi"}),
            key_of: bearer_of,
        },
        Surface {
            name: "opencode",
            prefix: "/opencode",
            router: opencode_bridge::router,
            path: "/v1/chat/completions",
            upstream_path: "/v1/chat/completions",
            models_path: Some("/v1/models"),
            relay_key_accepted: false,
            body: |model| json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}),
            key_of: bearer_of,
        },
    ]
}

struct Seen {
    path: String,
    headers: HeaderMap,
}

/// 桩站点：什么路径都接，记下收到的路径和请求头，按给定的样子回答。
struct Station {
    origin: String,
    seen: mpsc::UnboundedReceiver<Seen>,
}

async fn station(status: StatusCode, content_type: &'static str, reply: &'static str) -> Station {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (sent, seen) = mpsc::unbounded_channel();
    let router = Router::new().fallback(any(move |request: Request<Body>| {
        let sent = sent.clone();
        async move {
            let (parts, body) = request.into_parts();
            let _: Bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
            sent.send(Seen {
                path: parts.uri.path().to_owned(),
                headers: parts.headers,
            })
            .unwrap();
            (status, [(header::CONTENT_TYPE, content_type)], reply)
        }
    }));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Station { origin, seen }
}

fn ok_station() -> impl std::future::Future<Output = Station> {
    station(StatusCode::OK, "application/json", r#"{"ok":true}"#)
}

/// 起了一座桥：地址、本地令牌、验证事件的接收端。
struct Bridge {
    base: String,
    local_token: String,
    events: broadcast::Receiver<VerificationEvent>,
}

async fn serve(surface: &Surface, origin: &str) -> Bridge {
    let route = |model: &str, key: &str| ToolModelRoute {
        model_id: model.into(),
        billing_group: format!("group-{key}"),
        api_key: format!("sk-synthetic-{key}"),
        origin: origin.into(),
        claude_transport: None,
        codex_transport: None,
        workbuddy_transport: None,
    };
    let local_token = format!("ycg-{}", LOCAL_TOKEN_DIGITS.repeat(64));
    let (events, receiver) = broadcast::channel(8);
    let state = BridgeState {
        credential: ToolCredential {
            pasted_key: false,
            api_key: "sk-synthetic-a".into(),
            origin: origin.into(),
            model_id: "model-a".into(),
            local_gateway_token: Some(local_token.clone()),
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models: vec![route("model-a", "a"), route("model-b", "b")],
        },
        local_token: local_token.clone(),
        prefix: surface.prefix,
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap(),
        events,
    };
    let shared: SharedState = Arc::new(RwLock::new(Arc::new(state)));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = (surface.router)(shared);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Bridge {
        base,
        local_token,
        events: receiver,
    }
}

impl Bridge {
    /// 像应用那样发一个请求。`auth` 是 `Authorization` 头的值，`None` 就是不带。
    async fn ask(
        &self,
        surface: &Surface,
        model: &str,
        auth: Option<&str>,
        extra: &[(&str, &str)],
    ) -> reqwest::Response {
        let mut request = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{}{}{}", self.base, surface.prefix, surface.path))
            .json(&(surface.body)(model));
        if let Some(auth) = auth {
            request = request.header(header::AUTHORIZATION, auth);
        }
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        request.send().await.unwrap()
    }

    fn local_auth(&self) -> String {
        format!("Bearer {}", self.local_token)
    }
}

#[tokio::test]
async fn nobody_without_the_local_token_gets_through_to_the_station() {
    for surface in surfaces() {
        let mut station = ok_station().await;
        let bridge = serve(&surface, &station.origin).await;
        for (who, auth) in [
            ("no credential", None),
            ("a wrong token", Some("Bearer ycg-wrong".to_owned())),
        ] {
            let response = bridge.ask(&surface, "model-a", auth.as_deref(), &[]).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{}: {who}",
                surface.name
            );
        }
        assert!(
            station.seen.try_recv().is_err(),
            "{}: a refused request must never reach the station",
            surface.name
        );

        // 中转站的 key 不是本机桥的钥匙；只有 Codex 因为配置里一直写的就是它，才认。
        let response = bridge
            .ask(&surface, "model-a", Some("Bearer sk-synthetic-a"), &[])
            .await;
        let expected = if surface.relay_key_accepted {
            StatusCode::OK
        } else {
            StatusCode::UNAUTHORIZED
        };
        assert_eq!(response.status(), expected, "{}: relay key", surface.name);
    }
}

#[tokio::test]
async fn the_model_list_is_only_for_whoever_holds_the_local_token() {
    for surface in surfaces() {
        let Some(models_path) = surface.models_path else {
            continue;
        };
        let station = ok_station().await;
        let bridge = serve(&surface, &station.origin).await;
        let url = format!("{}{}{}", bridge.base, surface.prefix, models_path);
        let get = |headers: Vec<(&'static str, String)>| {
            let url = url.clone();
            async move {
                let mut request = reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .get(url);
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                request.send().await.unwrap()
            }
        };
        let name = surface.name;
        for (who, headers) in [
            ("no credential", vec![]),
            (
                "a wrong token",
                vec![("authorization", "Bearer ycg-wrong".to_owned())],
            ),
            (
                "the relay key",
                vec![("authorization", "Bearer sk-synthetic-a".to_owned())],
            ),
            (
                "a wrong x-api-key",
                vec![("x-api-key", "ycg-wrong".to_owned())],
            ),
        ] {
            let response = get(headers).await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{name}: {who}");
            let text = response.text().await.unwrap();
            assert!(
                !text.contains("model-a"),
                "{name}: {who} learned a model: {text}"
            );
        }
        // 两个位置都收：Anthropic SDK 发 x-api-key，OpenAI 系发 Bearer。
        for (how, headers) in [
            ("bearer", vec![("authorization", bridge.local_auth())]),
            ("x-api-key", vec![("x-api-key", bridge.local_token.clone())]),
        ] {
            let response = get(headers).await;
            assert_eq!(response.status(), StatusCode::OK, "{name}: {how}");
            let text = response.text().await.unwrap();
            for model in ["model-a", "model-b"] {
                assert!(text.contains(model), "{name}: {how} lacks {model}: {text}");
            }
            assert!(
                !text.contains("sk-synthetic"),
                "{name}: a key leaked: {text}"
            );
        }
    }
}

#[tokio::test]
async fn a_model_outside_the_key_scope_is_refused_locally_and_names_the_model() {
    for surface in surfaces() {
        let mut station = ok_station().await;
        let bridge = serve(&surface, &station.origin).await;
        let response = bridge
            .ask(
                &surface,
                "model-nobody-enrolled",
                Some(&bridge.local_auth()),
                &[],
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{}",
            surface.name
        );
        let text = response.text().await.unwrap();
        // 三座桥说同一句话（各自套进自己的错误体）：点名型号、说清回哪儿改。
        for expected in ["model-nobody-enrolled", "billing group", "YesChoy"] {
            assert!(text.contains(expected), "{}: {text}", surface.name);
        }
        assert!(
            station.seen.try_recv().is_err(),
            "{}: the outcome is certain, so nothing is sent upstream",
            surface.name
        );
    }
}

#[tokio::test]
async fn an_accepted_request_goes_out_as_the_app_with_the_models_own_key_and_the_stations_credential(
) {
    for surface in surfaces() {
        let mut station = ok_station().await;
        super::upstream::test_support::issue(
            &station.origin,
            APP_TOKEN_HEADER,
            "dat_from_the_station",
        );
        let mut bridge = serve(&surface, &station.origin).await;
        let response = bridge
            .ask(
                &surface,
                "model-b",
                Some(&bridge.local_auth()),
                &[
                    ("user-agent", "the-app/1.2.3"),
                    ("x-app", "cli"),
                    // 应用自己带的站点凭据头：站点只该看到本客户端那一个值。
                    (APP_TOKEN_HEADER, "from-the-application"),
                ],
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{}", surface.name);
        let seen = station.seen.try_recv().expect("the station saw a request");
        let name = surface.name;
        assert_eq!(seen.path, surface.upstream_path, "{name}");
        // 型号 b 在它自己的计费分组里，带的就是它那把 key，不是默认型号的。
        assert_eq!(
            (surface.key_of)(&seen.headers).as_deref(),
            Some("sk-synthetic-b"),
            "{name}"
        );
        // 应用自报的名字原样带过去；本机令牌一个字节都不出本机。
        assert_eq!(seen.headers["user-agent"], "the-app/1.2.3", "{name}");
        assert_eq!(seen.headers["x-app"], "cli", "{name}");
        for (header, value) in &seen.headers {
            assert!(
                !value
                    .to_str()
                    .unwrap_or_default()
                    .contains(&bridge.local_token),
                "{name}: {header} carries the local token"
            );
        }
        let sent: Vec<_> = seen.headers.get_all(APP_TOKEN_HEADER).iter().collect();
        assert_eq!(sent, ["dat_from_the_station"], "{name}");
        // 成功一次，就报一次「首次使用已验证」。
        assert!(bridge.events.try_recv().is_ok(), "{name}: event");
        assert!(bridge.events.try_recv().is_err(), "{name}: only one event");
    }
}

#[tokio::test]
async fn the_stations_answer_reaches_the_app_untouched() {
    for surface in surfaces() {
        for (status, content_type, reply) in [
            (
                StatusCode::OK,
                "text/event-stream",
                "data: {\"n\":1}\n\ndata: [DONE]\n\n",
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                "application/json",
                r#"{"error":{"message":"slow down"}}"#,
            ),
        ] {
            let station = station(status, content_type, reply).await;
            let mut bridge = serve(&surface, &station.origin).await;
            let response = bridge
                .ask(&surface, "model-a", Some(&bridge.local_auth()), &[])
                .await;
            let name = surface.name;
            assert_eq!(response.status(), status, "{name}");
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                content_type,
                "{name}"
            );
            assert_eq!(response.text().await.unwrap(), reply, "{name}");
            // 只有站点真的给了成功的回答才算「首次使用已验证」。
            assert_eq!(
                bridge.events.try_recv().is_ok(),
                status.is_success(),
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn an_unreachable_station_is_a_bad_gateway_not_a_hang() {
    for surface in surfaces() {
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let mut bridge = serve(&surface, &origin).await;
        let response = bridge
            .ask(&surface, "model-a", Some(&bridge.local_auth()), &[])
            .await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_GATEWAY,
            "{}",
            surface.name
        );
        assert!(
            bridge.events.try_recv().is_err(),
            "{}: nothing was verified",
            surface.name
        );
    }
}

// ---- 管线里的单步 ----

fn plain_state(models: Vec<ToolModelRoute>) -> BridgeState {
    let (events, _) = broadcast::channel(1);
    BridgeState {
        credential: ToolCredential {
            pasted_key: false,
            api_key: "sk-default".into(),
            origin: "https://relay.example".into(),
            model_id: "model-a".into(),
            local_gateway_token: None,
            codex_transport: None,
            claude_transport: None,
            workbuddy_transport: None,
            models,
        },
        local_token: format!("ycg-{}", "b".repeat(64)),
        prefix: "/x",
        client: reqwest::Client::new(),
        events,
    }
}

#[test]
fn the_key_follows_the_model_and_only_an_old_credential_may_fall_back() {
    use super::pipeline::credential_for;
    let route = |model: &str, key: &str| ToolModelRoute {
        model_id: model.into(),
        billing_group: format!("group-{key}"),
        api_key: key.into(),
        origin: "https://relay.example".into(),
        claude_transport: None,
        codex_transport: None,
        workbuddy_transport: None,
    };
    let state = plain_state(vec![route("model-a", "sk-a"), route("model-b", "sk-b")]);
    assert_eq!(
        credential_for(&state, "t", "model-b").unwrap().api_key,
        "sk-b"
    );
    let refused = credential_for(&state, "t", "model-z").err().unwrap();
    assert!(refused.message().contains("model-z"));

    // 没有型号列表的旧凭据：默认路由就是历史行为，手改过的配置靠它。
    let old = plain_state(Vec::new());
    assert_eq!(
        credential_for(&old, "t", "anything").unwrap().api_key,
        "sk-default"
    );
}

#[test]
fn a_session_mark_is_added_once_and_never_over_the_apps_own() {
    use super::pipeline::{add_session_mark, AppHeaders};
    let body = json!({"messages": [{"role": "user", "content": "fix the build"}]});
    let mut headers: AppHeaders = Vec::new();
    add_session_mark(&mut headers, "https://opencode.ai", &body);
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].0, "x-opencode-session");

    let mut own: AppHeaders = vec![(
        header::HeaderName::from_static("x-opencode-session"),
        header::HeaderValue::from_static("ses_mine"),
    )];
    add_session_mark(&mut own, "https://opencode.ai", &body);
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].1, "ses_mine");

    // 不要求会话标记的站点：什么都不加。
    let mut none: AppHeaders = Vec::new();
    add_session_mark(&mut none, "https://relay.example", &body);
    assert!(none.is_empty());
}

// ---- 骨架自己：起停、换凭据、应用头、会话标记 ----

fn bridge_credential(api_key: &str) -> ToolCredential {
    ToolCredential {
        pasted_key: false,
        api_key: api_key.into(),
        origin: "https://yeschoy.com".into(),
        model_id: "kimi-k3".into(),
        local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
        claude_transport: None,
        codex_transport: None,
        workbuddy_transport: None,
        models: Vec::new(),
    }
}

/// 旧版开的终端窗口带走了端口：后台重试要能在端口空出来后接上，
/// 但桥已经在跑时（用户刚重新接入）不能拿磁盘上那份旧凭据把它换掉。
#[tokio::test]
async fn starting_only_when_idle_waits_for_the_port_and_never_replaces_a_running_bridge() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address: &'static str = Box::leak(held.local_addr().unwrap().to_string().into_boxed_str());
    let bridge = crate::codex_responses_bridge::codex_runtime(address, "/codex");

    let busy = bridge
        .start_if_idle(bridge_credential("sk-old"))
        .await
        .unwrap_err();
    assert_eq!(busy, BridgeFailure::PortBusy);
    assert!(bridge.serving().await.is_none());

    drop(held);
    bridge.start(bridge_credential("sk-new")).await.unwrap();
    bridge
        .start_if_idle(bridge_credential("sk-old"))
        .await
        .unwrap();
    assert_eq!(bridge.serving().await.unwrap().api_key, "sk-new");
    bridge.stop().await;
}

#[test]
fn a_taken_port_is_reported_on_its_own() {
    use std::io::{Error, ErrorKind};
    assert_eq!(
        bind_failure(Error::from(ErrorKind::AddrInUse)),
        BridgeFailure::PortBusy
    );
    assert_eq!(
        bind_failure(Error::from(ErrorKind::Other)),
        BridgeFailure::Failed
    );
}

#[test]
fn the_app_keeps_its_own_name_and_session_but_not_the_local_token() {
    let mut incoming = axum::http::HeaderMap::new();
    for (name, value) in [
        ("user-agent", "opencode/1.2.3"),
        ("x-opencode-session", "ses_1"),
        ("authorization", "Bearer local-token"),
        ("x-api-key", "local-token"),
        ("content-type", "application/json"),
        ("content-length", "12"),
        ("accept", "text/event-stream"),
        ("accept-encoding", "gzip"),
        ("host", "127.0.0.1:15732"),
        ("cookie", "a=b"),
        ("proxy-authorization", "Basic x"),
        ("x-forwarded-for", "10.0.0.1"),
    ] {
        incoming.insert(name, value.parse().unwrap());
    }
    let kept = app_headers(&incoming);
    let mut names: Vec<&str> = kept.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["user-agent", "x-opencode-session"]);

    let request = with_app_headers(
        reqwest::Client::new().post("https://relay.example.com/v1/chat/completions"),
        &kept,
    )
    .bearer_auth("upstream-key")
    .build()
    .unwrap();
    assert_eq!(request.headers()["user-agent"], "opencode/1.2.3");
    assert_eq!(request.headers()["x-opencode-session"], "ses_1");
    assert_eq!(request.headers().get_all("authorization").iter().count(), 1);
    assert_eq!(request.headers()["authorization"], "Bearer upstream-key");
}

#[test]
fn a_missing_session_mark_is_filled_in_and_stays_the_same_within_a_conversation() {
    let go = "https://opencode.ai";
    let first = json!({"messages": [
        {"role": "system", "content": "be brief"},
        {"role": "user", "content": "fix the build"},
    ]});
    let later = json!({"messages": [
        {"role": "system", "content": "be brief, today is Monday"},
        {"role": "user", "content": "fix the build"},
        {"role": "assistant", "content": "done"},
        {"role": "user", "content": "thanks"},
    ]});
    let other = json!({"input": [{"role": "user", "content": "write a poem"}]});

    let (name, mark) = session_mark(go, [("user-agent", "pi/1.0")], &first).unwrap();
    assert_eq!(name, "x-opencode-session");
    assert!(mark.starts_with("ses_") && mark.len() == 30, "{mark}");
    assert_eq!(session_mark(go, [], &later).unwrap().1, mark);
    assert_ne!(session_mark(go, [], &other).unwrap().1, mark);
    // 缓存标记挪了位置，还是同一段对话。
    let marked = json!({"messages": [{"role": "user", "content": [
        {"type": "text", "text": "fix the build", "cache_control": {"type": "ephemeral"}},
    ]}]});
    let unmarked = json!({"messages": [{"role": "user", "content": [
        {"type": "text", "text": "fix the build"},
    ]}]});
    assert_eq!(
        session_mark(go, [], &marked).unwrap().1,
        session_mark(go, [], &unmarked).unwrap().1
    );
    // 应用带着自己的会话标记：跟着它走，对话内容变了也不变。
    let native = [("x-claude-code-session-id", "abc")];
    assert_eq!(
        session_mark(go, native, &first).unwrap().1,
        session_mark(go, native, &other).unwrap().1
    );
    assert_ne!(session_mark(go, native, &first).unwrap().1, mark);
    // 没有对话内容：这次开机内固定。
    let blank = session_mark(go, [], &json!({})).unwrap().1;
    assert_eq!(session_mark(go, [], &json!({})).unwrap().1, blank);

    // 应用自己带了厂商要的那个：不动它的。
    assert!(session_mark(go, [("X-OpenCode-Session", "ses_1")], &first).is_none());
    // 不要求会话标记的厂商、中转站：什么都不加。
    assert!(session_mark("https://api.deepseek.com", [], &first).is_none());
    assert!(session_mark("https://relay.example.com", [], &first).is_none());
}
