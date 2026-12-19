//! Claude 客户端的本地轻量转发器。
//!
//! Claude Desktop 只接受“看起来像 Anthropic 模型”的 route 名，所以客户端在
//! profile 里写的是 `claude-sonnet-5-v<sha>` 这类确定性别名，应用请求时发出的
//! 也是别名。中转站原生支持 Anthropic 协议，因此这里只校验本地令牌、还原真实
//! 模型、转发请求并回传响应。
//!
//! Claude Code 还会把 `[1m]` 作为本地模型选择标记附在模型名后。转发器只对
//! 已下发的模型做精确归一化并补齐对应 Beta 头。若上游提供权威的上下文计数，
//! 转发器可以缩减过大的输出预留，但不会截断或改写用户消息。

use crate::net_route::SendWithFallback;
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Router,
};
use futures::StreamExt;
use serde_json::{json, Value};

use crate::{
    local_bridge::{
        context_overflow::{ensure_one_m_beta, is_context_overflow, parse_context_overflow},
        pipeline::{
            add_session_mark, credential_for, locally_authorized, note_upstream_protocol_status,
            post_upstream, read_body, relay, requested_model, with_model, AppHeaders, BodyFailure,
            KeyHeader,
        },
        BridgeState, LocalBridgeRuntime, SharedState,
    },
    tool_credentials::ToolCredential,
};

/// 桥起来了、并且真的收到过一次成功请求。骨架搬走之后这里保留一个别名，
/// 免得每个调用方都要改 import —— 它们要的就是「Claude 桥的验证事件」。
pub use crate::local_bridge::VerificationEvent;
pub use crate::tool_credentials::ClaudeTransport;

mod chat;
mod responses;

/// Only error responses are buffered so the bridge can recognize an upstream
/// context-limit rejection. Successful streaming responses remain streaming.
const MAX_ERROR_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

/// 转发给中转站时需要原样带上的请求头。其余请求头不越过本地边界。
const FORWARDED_HEADERS: [&str; 4] = [
    "anthropic-version",
    "anthropic-beta",
    "content-type",
    "accept",
];
/// Claude Code 那座桥默认**全部透传**，只拦下面这些头。
///
/// 中转上有「只允许 Claude Code」的渠道（new-api 参数覆盖按
/// `request_headers.user-agent` 之类的条件 `return_error`），上游号池
/// （CLIProxyAPI）也要同时看到 `X-App: cli`、`claude-cli/x.y.z (external, cli)`
/// 形状的 `User-Agent` 和含 `claude-code-20250219` 的 `anthropic-beta` 才认定是
/// Claude Code；`X-Claude-Code-Session-Id` 还决定号池的会话亲和、缓存命不命中。
/// 以前只带上面四个头，真的 Claude Code 经过本机桥也被当成「不是 Claude Code」。
/// 用白名单追不上 Claude Code 每个版本新加的头，所以这里反过来只列不能转的：
///
/// * 本地凭据：`x-api-key` / `authorization` 是本机桥的令牌，上游凭据由
///   [`send_upstream`] 另行设置；
/// * 逐跳头与连接本身的头（`host`、`content-length`、`connection` 等）：
///   请求体在这里被改写过（`model`），长度和连接都是 reqwest 自己的事；
/// * `accept-encoding`：reqwest 没开解压，回程又只带 `content-type`，
///   转过去就会把一段压缩流原样塞给 Claude Code；
/// * `cookie`：Claude Code 不发，发了也不该越过本地边界。
///
/// 这些头本来就是 Claude Code 直连时会发给上游的，带过去不多泄露什么。
/// Claude Desktop 那座桥仍然只带 [`FORWARDED_HEADERS`]：它不是 Claude Code，
/// 不该被认成 Claude Code。
const CLAUDE_CODE_DROPPED_HEADERS: [&str; 14] = [
    "x-api-key",
    "authorization",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "accept-encoding",
    "cookie",
    "forwarded",
];
fn forwarded_header(name: &str, desktop: bool) -> bool {
    if desktop {
        return FORWARDED_HEADERS.contains(&name);
    }
    !CLAUDE_CODE_DROPPED_HEADERS.contains(&name)
        && !crate::local_bridge::upstream::is_reserved(name)
        && !name.starts_with("proxy-")
        && !name.starts_with("x-forwarded-")
}

/// 起一座 Claude 桥。骨架、起停、换凭据都在 `local_bridge`，
/// 这里只把 Claude 自己的路由接上去。
pub fn claude_runtime(address: &'static str, prefix: &'static str) -> LocalBridgeRuntime {
    LocalBridgeRuntime::new(address, prefix, router)
}

pub(crate) fn router(state: SharedState) -> Router {
    Router::new().fallback(any(dispatch)).with_state(state)
}

/// 请求路径写进日志时用的标签。
///
/// 返回 `&'static str` 是这个函数存在的理由：请求路径是外部可控的，绝不能原样
/// 落进日志，而借用不到请求里的字节，类型就替我们保证了这一点 —— 能返回的只有
/// 下面这张表里的常量。
///
/// 需要认得它们，是因为桥只服务 `/v1/models` 和 `/v1/messages`，其余一律 404。
/// 实测 Claude Desktop 会在一秒内打来 9 个我们不认识的 POST；不知道那是什么，
/// 就分不清 404 掉的是无关紧要的东西，还是它用来做决定的东西
/// —— `count_tokens` 就是后者：量不到对话多大，也就无从判断何时该压缩。
fn log_label(method: &str, path: &str) -> &'static str {
    // 顺序有讲究：`find` 取第一个前缀命中，所以 `/v1/messages/count_tokens`
    // 和 `/v1/messages/batches` 必须排在 `/v1/messages` 前面，否则最想认出的
    // 那个会被它自己的前缀吃掉。
    const RECOGNISED: [&str; 9] = [
        "/v1/messages/count_tokens",
        "/v1/messages/batches",
        "/v1/messages",
        "/v1/complete",
        "/v1/files",
        "/v1/models",
        "/v1/organizations",
        "/v1/skills",
        "/v1/agents",
    ];
    match (method, path) {
        ("GET", "/v1/models") => "/v1/models",
        ("POST", "/v1/messages") => "/v1/messages",
        // 要么完全相等，要么后面紧跟 `/`。纯前缀匹配会把
        // `/v1/messages<垃圾>` 标成 `/v1/messages` —— 安全性不受影响（记下的
        // 仍是我们自己的常量），但标签会骗人，而这张日志的全部用处就是看清
        // 对方到底在要什么。
        _ => RECOGNISED
            .iter()
            .find(|candidate| {
                path == **candidate
                    || path
                        .strip_prefix(**candidate)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .copied()
            .unwrap_or("<other>"),
    }
}

async fn dispatch(State(state): State<SharedState>, request: Request<Body>) -> Response {
    let state = state.read().await.clone();
    let Some(path) = request.uri().path().strip_prefix(state.prefix) else {
        return error(StatusCode::NOT_FOUND, "unsupported Claude endpoint");
    };
    // 记一行「谁来过」。
    //
    // 之前只有 `/v1/models` 有日志，于是它零行时分不清两件完全不同的事：
    // Claude Desktop 不做模型发现，还是它压根没走这座桥。前者说明在
    // `/v1/models` 上报上下文窗口这条路走不通，得另想办法；后者是个大得多的
    // 问题。没有这一行，两者都只能猜。
    //
    // 只记方法和**已知**路径。未知路径来自请求 URL，是外部可控的，不能原样
    // 写进日志；请求头和请求体一个字节都不记。
    let surface = if state.prefix.contains("desktop") {
        "desktop"
    } else {
        "code"
    };
    log::info!(
        "claude_bridge request surface={surface} method={} path={}",
        request.method().as_str(),
        log_label(request.method().as_str(), path),
    );
    match (request.method().as_str(), path) {
        ("GET", "/v1/models") => {
            // 模型清单也要出示本地令牌，和 `/v1/messages` 同一道门（OpenCode 桥一直如此）。
            // 以前这里谁都能读，等于把账号里有哪些模型告诉本机任何进程。
            // 单独记一行：万一某个客户端发现模型时不带凭据，它会在这里 401 然后
            // 悄悄退回自己的内置清单，日志里没有这一行就没法知道是怎么回事。
            if !locally_authorized(request.headers(), &state.local_token) {
                log::warn!("claude_bridge stage=model_discovery_unauthorized surface={surface}");
                return error(StatusCode::UNAUTHORIZED, "invalid local gateway token");
            }
            models(&state)
        }
        ("POST", "/v1/messages") => messages(&state, request).await,
        // 查询串不在 `path` 里，所以 SDK 的 beta 变体
        // （`/v1/messages/count_tokens?beta=true`，另带
        // `anthropic-beta: token-counting-2024-11-01`）命中的也是这一条。
        ("POST", "/v1/messages/count_tokens") => count_tokens(&state, request).await,
        _ => error(StatusCode::NOT_FOUND, "unsupported Claude endpoint"),
    }
}

/// Claude Desktop 会用这个端点做模型发现。返回 Anthropic 形状的列表，
/// `id` 是客户端写入 profile 的 route 别名，显示名保留账号里的真实模型。
fn models(state: &BridgeState) -> Response {
    let models = state.credential.model_ids();
    let desktop = state.prefix.contains("desktop");
    // Claude Desktop 的 profile schema 里没有上下文窗口字段，所以窗口只能在这个
    // 端点上说 —— 前提是它真的来做模型发现。它的 schema 写着会
    // （"the first model your endpoint returns under discovery"），但没有人验证过，
    // 而验证不了的话，「桌面版会不会自动压缩」就永远只能是推测。
    //
    // 所以记一行。只记：面向哪个客户端、供了几个模型、其中几个带得出窗口。
    // 不记模型 ID，不记请求里的任何东西 —— 这行日志是用来回答「它来过吗」，
    // 不是用来看内容的。
    log::info!(
        "claude_bridge model_discovery surface={} models={} with_window={}",
        if desktop { "desktop" } else { "code" },
        models.len(),
        models
            .iter()
            .filter(|id| crate::tool_model_profile::capability_profile(id)
                .and_then(|profile| profile.effective_context_window())
                .is_some())
            .count(),
    );
    let ids: Vec<_> = models
        .iter()
        .map(|id| {
            if desktop {
                crate::tool_model_profile::claude_gateway_route_id(id)
            } else {
                id.clone()
            }
        })
        .collect();
    let data: Vec<_> = models
        .iter()
        .zip(ids.iter())
        .map(|(model, route)| {
            let mut entry = json!({
                "id": route,
                "type": "model",
                "display_name": crate::tool_model_profile::display_name(model),
                "supports1m": crate::tool_model_profile::supports_one_m_context(model),
            });
            let object = entry.as_object_mut().expect("json! built an object");
            // 我们就是那个网关，客户端从这里发现模型，所以窗口该在这里说清楚。
            // 不说的话，客户端只能拿它自己那张内置表去查 —— 而我们铸的路由 ID
            // 不在任何人的内置表里，于是它没有可对照的数，也就不知道什么时候
            // 该压缩对话。
            //
            // 三个键的出处，都不是猜的：
            //   max_input_tokens   Models API 表示上下文窗口的标准字段
            //   max_tokens         Models API 表示输出上限的标准字段
            //   max_output_tokens  Claude Desktop 自己的内置目录用的拼法
            //                      （它的 runtime 条目就是
            //                       {max_input_tokens, max_output_tokens}）
            // 输出上限写两种拼法，是因为这两边确实不一样，而多一个键对读不懂
            // 它的客户端没有任何影响。
            if let Some(profile) = crate::tool_model_profile::capability_profile(model) {
                if let Some(context) = profile.effective_context_window() {
                    object.insert("max_input_tokens".into(), json!(context));
                }
                if let Some(output) = profile.max_output_tokens {
                    object.insert("max_tokens".into(), json!(output));
                    object.insert("max_output_tokens".into(), json!(output));
                }
            }
            // 目录里没有的模型什么都不加 —— 报一个错的窗口，比不报更糟。
            entry
        })
        .collect();
    let body = json!({
        "data": data,
        "has_more": false,
        "first_id": ids.first(),
        "last_id": ids.last(),
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(body.to_string()),
    )
        .into_response()
}

async fn messages(state: &BridgeState, request: Request<Body>) -> Response {
    if !locally_authorized(request.headers(), &state.local_token) {
        return error(StatusCode::UNAUTHORIZED, "invalid local gateway token");
    }
    let desktop = state.prefix.contains("desktop");
    let mut forwarded: AppHeaders = request
        .headers()
        .iter()
        .filter(|(name, _)| forwarded_header(name.as_str(), desktop))
        .filter(|(_, value)| value.to_str().is_ok())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let body = match read_body("claude_bridge", request).await {
        Ok(bytes) => bytes,
        Err(BodyFailure::TooLarge) => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large")
        }
        Err(BodyFailure::Unreadable) => {
            return error(StatusCode::BAD_REQUEST, "request body unreadable")
        }
    };
    // 先只读出 model；读不准再整段解析，坏 JSON 还是在本地报 400。
    let mut parsed: Option<Value> = None;
    let requested = match requested_model(&body) {
        Some(model) => model,
        None => {
            let value: Value = match serde_json::from_slice(&body) {
                Ok(value) => value,
                Err(_) => return error(StatusCode::BAD_REQUEST, "invalid request"),
            };
            let model = value
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            parsed = Some(value);
            model
        }
    };
    let (model, one_m_context) = match resolve_model(state, &requested) {
        Ok(model) => model,
        // Claude offers the 1M option from the capability family it was given,
        // which can be 1M-capable while the real model behind it is not.
        Err(ResolveFailure::OneMUnavailable) => return invalid_request_error(
            "1M context is unavailable for this model. Select the model without the [1m] option.",
        ),
        Err(ResolveFailure::StaleRoute) => {
            log::warn!("claude_bridge stage=stale_route_alias");
            return invalid_request_error(
                "This profile points at a model your station account no longer provides. \
                 Open YesChoy and connect this app again to refresh it.",
            );
        }
    };
    // `context-1m-2025-08-07` is an Anthropic beta. Forwarding it on a
    // GPT/DeepSeek/Kimi route is meaningless at best, and strict relays reject
    // an unknown beta outright. The marker still selects the 1M-capable model.
    if one_m_context && crate::tool_model_profile::is_native_claude(&model) {
        ensure_one_m_beta(&mut forwarded);
    }

    // Each catalog member may have a different scoped relay key. Resolve the
    // normalized model before forwarding; unknown unsuffixed IDs retain the
    // historical default-route behavior for user-authored configurations.
    let upstream_credential = match credential_for(state, "claude_bridge", &model) {
        Ok(credential) => credential,
        Err(outside) => return invalid_request_owned(outside.message()),
    };
    // 站点的原生或唯一接口是 Chat / Responses 时，由本地桥完成协议翻译。
    if chat::applies(&upstream_credential) || responses::applies(&upstream_credential) {
        let Some(mut value) = parsed.or_else(|| serde_json::from_slice(&body).ok()) else {
            return error(StatusCode::BAD_REQUEST, "invalid request");
        };
        value["model"] = json!(model);
        let client_model = (!requested.is_empty()).then_some(requested.as_str());
        if responses::applies(&upstream_credential) {
            return responses::forward(
                state,
                &upstream_credential,
                &forwarded,
                client_model,
                value,
            )
            .await;
        }
        return chat::forward(state, &upstream_credential, &forwarded, client_model, value).await;
    }
    // 最常见的一条路：只换掉顶层的 model，其余字节原样发走。长会话的请求体
    // 动辄几 MB，整段建树再序列化是每次请求都要付的钱。会话标记要读整段对话
    // 算指纹，DeepSeek 官方 Anthropic 端点在 thinking.type=disabled 时拒绝同时带
    // effort 字段，这两类站走完整解析。
    let is_deepseek_official = is_deepseek_official_anthropic_origin(&upstream_credential.origin);
    let fast = parsed.is_none()
        && !is_deepseek_official
        && crate::provider_presets::session_header(&upstream_credential.origin).is_none();
    let outgoing = match fast.then(|| with_model(&body, &model)).flatten() {
        Some(bytes) => Outgoing::Raw(Bytes::from(bytes)),
        None => {
            let Some(mut value) = parsed.or_else(|| serde_json::from_slice(&body).ok()) else {
                return error(StatusCode::BAD_REQUEST, "invalid request");
            };
            value["model"] = json!(model);
            if is_deepseek_official {
                strip_deepseek_disabled_thinking_effort(&mut value);
            }
            Outgoing::Json(value)
        }
    };
    let upstream = match send_upstream(state, &upstream_credential, &forwarded, &outgoing).await {
        Ok(response) => response,
        Err(_) => {
            return error(
                StatusCode::BAD_GATEWAY,
                "relay request failed; check the network and line",
            )
        }
    };
    if upstream.status().is_success() {
        return relay(state, upstream);
    }
    note_upstream_protocol_status(
        "claude_bridge",
        state,
        &upstream_credential.origin,
        &model,
        upstream.status().as_u16(),
    );

    let original = match buffer_upstream(upstream).await {
        Ok(response) => response,
        Err(()) => {
            return error(
                StatusCode::BAD_GATEWAY,
                "relay returned an oversized error response",
            )
        }
    };
    let Some(overflow) = parse_context_overflow(&original.body) else {
        // Only the OpenAI-shaped message carries authoritative counts. Every
        // other overflow wording — Anthropic's own, a relay's paraphrase, a
        // localized message — still has to reach Claude as an overflow, or the
        // client reads it as an outage and never compacts the thread.
        return if is_context_overflow(&original.body) {
            log::info!(
                "claude_bridge stage=context_overflow counts=unparsed one_m={one_m_context}"
            );
            context_too_long_error()
        } else {
            original.into_response()
        };
    };
    // The relay, not the vendor spec, decides the real ceiling. A declared-1M
    // model whose relay serves less shows up here, and is the reason a 1M
    // conversation can still hit a wall.
    if one_m_context && overflow.maximum < 1_000_000 {
        log::warn!(
            "claude_bridge stage=one_m_declared_above_relay relay_maximum={}",
            overflow.maximum
        );
    }

    // The relay is the authority on tokenization. If the messages still fit
    // and only the requested completion crosses the boundary, preserve every
    // message and retry once with exactly the reported remaining capacity.
    // 原样发走的那条路这时才解析：只有超限重试要读、要改 max_tokens。
    let mut value = match outgoing {
        Outgoing::Json(value) => value,
        Outgoing::Raw(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => value,
            Err(_) => return original.into_response(),
        },
    };
    let requested_max_tokens = value.get("max_tokens").and_then(Value::as_u64);
    let thinking_budget = value
        .pointer("/thinking/budget_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if overflow.messages < overflow.maximum && requested_max_tokens == Some(overflow.completion) {
        let available = overflow.maximum - overflow.messages;
        // Anthropic 要求开启 thinking 时 max_tokens 必须严格大于 thinking.budget_tokens。
        if available > thinking_budget && available < overflow.completion {
            value["max_tokens"] = json!(available);
            let retry = Outgoing::Json(value);
            let retry = match send_upstream(state, &upstream_credential, &forwarded, &retry).await {
                Ok(response) => response,
                // A transient retry failure must not hide the useful original
                // provider error.
                Err(_) => return original.into_response(),
            };
            if retry.status().is_success() {
                return relay(state, retry);
            }
            let retry = match buffer_upstream(retry).await {
                Ok(response) => response,
                Err(()) => {
                    return error(
                        StatusCode::BAD_GATEWAY,
                        "relay returned an oversized error response",
                    )
                }
            };
            if parse_context_overflow(&retry.body).is_none() {
                return retry.into_response();
            }
        }
    }

    // Do not leak the relay's nested host_call_failed 500 to Claude. A normal
    // Anthropic invalid-request response lets the client compact the thread or
    // ask the user to do so instead of treating this as a transient outage.
    context_too_long_error()
}

/// 量一段对话有多大。
///
/// Claude Desktop 每轮都打这个端点 —— 实测一次对话之后连打二十个，十八毫秒内
/// 打完。之前桥不认它，二十个全 404，于是 Desktop 量不到尺寸，也就无从判断
/// 何时该自动压缩。「Claude 没办法自动压缩」就是这么来的。
///
/// 转发给中转站是死路：不带凭据探过，它对这个路径和对一个随手编的假路径返回
/// 逐字相同的 `404 Invalid URL`。所以数是本地估的，见 [`crate::token_estimate`]。
///
/// **故意不解析模型。** 估算与模型无关，而一次对话要打二十个请求 —— 让它们
/// 因为「档位过期」之类的原因一起报错，风险远大于给个数。模型解析失败该在
/// [`messages`] 里大声说，那里已经说了。
async fn count_tokens(state: &BridgeState, request: Request<Body>) -> Response {
    if !locally_authorized(request.headers(), &state.local_token) {
        return error(StatusCode::UNAUTHORIZED, "invalid local gateway token");
    }
    let body = match read_body("claude_bridge", request).await {
        Ok(bytes) => bytes,
        Err(BodyFailure::TooLarge) => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large")
        }
        Err(BodyFailure::Unreadable) => {
            return error(StatusCode::BAD_REQUEST, "request body unreadable")
        }
    };
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid request"),
    };
    let estimate = crate::token_estimate::estimate_request(&value);
    // 只记数字。`messages` 和 `tools` 是用来回答「这二十个请求到底在数什么」的，
    // `tokens` 是用来跟上游报回的权威计数对照、校准余量系数的。
    // 请求体一个字节都不记。
    log::info!(
        "claude_bridge count_tokens surface={} messages={} tools={} system={} tokens={}",
        if state.prefix.contains("desktop") {
            "desktop"
        } else {
            "code"
        },
        estimate.messages,
        estimate.tools,
        estimate.has_system,
        estimate.tokens,
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(json!({ "input_tokens": estimate.tokens }).to_string()),
    )
        .into_response()
}

fn is_deepseek_official_anthropic_origin(origin: &str) -> bool {
    reqwest::Url::parse(origin.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| host == "api.deepseek.com")
}

/// DeepSeek 官方 Anthropic 兼容端点把 `thinking: { type: "disabled" }` 与
/// `output_config.effort` / `reasoning_effort` 视为互斥，同时发会返回 400
/// （Claude Code 子代理/分类器常带 `thinking.type = "disabled"` 且残留 effort）。
/// 尊重客户端关闭思考的意图，移除冲突的 effort 字段。
fn strip_deepseek_disabled_thinking_effort(body: &mut Value) -> bool {
    if body.pointer("/thinking/type").and_then(Value::as_str) != Some("disabled") {
        return false;
    }
    let mut changed = false;
    if let Some(output_config) = body.get_mut("output_config").and_then(Value::as_object_mut) {
        changed |= output_config.remove("effort").is_some();
        if output_config.is_empty() {
            if let Some(root) = body.as_object_mut() {
                root.remove("output_config");
            }
        }
    }
    if let Some(root) = body.as_object_mut() {
        changed |= root.remove("reasoning_effort").is_some();
    }
    changed
}

/// 上游密钥怎么带：Claude Desktop 一向用 `Authorization: Bearer`，Claude Code
/// 用 `x-api-key`；有的厂商（Ollama Cloud）只认前一种，那就都用前一种。
fn upstream_wants_bearer(prefix: &str, origin: &str) -> bool {
    prefix.contains("desktop") || crate::provider_presets::anthropic_bearer(origin)
}

/// 发给站点的请求体：要么是只换过 model 的原始字节，要么是解析过的整段。
enum Outgoing {
    Raw(Bytes),
    Json(Value),
}

async fn send_upstream(
    state: &BridgeState,
    credential: &ToolCredential,
    forwarded: &AppHeaders,
    outgoing: &Outgoing,
) -> Result<reqwest::Response, reqwest::Error> {
    let url = format!(
        "{}/v1/messages",
        crate::provider_presets::anthropic_base(&credential.origin)
            .unwrap_or_else(|| credential.origin.clone())
    );
    let mut headers = forwarded.clone();
    if let Outgoing::Json(value) = outgoing {
        add_session_mark(&mut headers, &credential.origin, value);
    }
    let key = if upstream_wants_bearer(state.prefix, &credential.origin) {
        KeyHeader::Bearer
    } else {
        KeyHeader::ApiKey
    };
    let typed = headers.iter().any(|(name, _)| name == header::CONTENT_TYPE);
    let request = post_upstream(state, credential, &url, &headers, key);
    match outgoing {
        Outgoing::Json(value) => request.json(value),
        // 和 `.json()` 一样：应用自己带了 content-type 就用它的。
        Outgoing::Raw(bytes) if typed => request.body(bytes.clone()),
        Outgoing::Raw(bytes) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(bytes.clone()),
    }
    .send_with_fallback()
    .await
}
struct BufferedUpstream {
    status: StatusCode,
    content_type: String,
    body: Vec<u8>,
}

impl BufferedUpstream {
    fn into_response(self) -> Response {
        Response::builder()
            .status(self.status)
            .header(header::CONTENT_TYPE, self.content_type)
            .body(Body::from(self.body))
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"))
    }
}

async fn buffer_upstream(upstream: reqwest::Response) -> Result<BufferedUpstream, ()> {
    let status = upstream.status();
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    let mut body = Vec::new();
    let mut stream = upstream.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ())?;
        let next_len = body.len().checked_add(chunk.len()).ok_or(())?;
        if next_len > MAX_ERROR_RESPONSE_BODY_BYTES {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(BufferedUpstream {
        status,
        content_type,
        body,
    })
}

/// Anthropic 的错误类型决定 Claude 是重试、等一等，还是让用户去处理。
pub(super) fn error_type(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        400..=499 => "invalid_request_error",
        529 => "overloaded_error",
        _ => "api_error",
    }
}

/// 站点自己的错误原话。OpenAI 形状是 `{"error":{"message":...}}`，
/// 也有站点直接给 `{"message":...}` 或 `{"error":"..."}`。
pub(super) fn upstream_message(body: &[u8]) -> String {
    let value = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let message = value
        .pointer("/error/message")
        .or_else(|| value.get("message"))
        .or_else(|| value.get("error"))
        .and_then(Value::as_str)
        .unwrap_or("The relay rejected this request.");
    message
        .chars()
        .filter(|c| !c.is_control())
        .take(600)
        .collect()
}

pub(super) fn anthropic_error(status: StatusCode, kind: &'static str, message: String) -> Response {
    (
        status,
        axum::Json(json!({"type": "error", "error": {"type": kind, "message": message}})),
    )
        .into_response()
}

/// Normalize only an exact model enrolled in this tool credential. This keeps
/// arbitrary user spellings pass-through compatible while preventing a raw
/// `[1m]` marker from reaching the relay as if it were part of the model ID.
/// Why a requested model could not be resolved. The two reasons need
/// different words: one is a bad choice the user can change in the picker,
/// the other is a stale profile that only re-applying the connection fixes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResolveFailure {
    OneMUnavailable,
    StaleRoute,
}

fn resolve_model(state: &BridgeState, requested: &str) -> Result<(String, bool), ResolveFailure> {
    let (base, one_m_context) = crate::tool_model_profile::split_one_m_context_marker(requested);
    let model = state.credential.model_ids().into_iter().find(|id| {
        id == base || crate::tool_model_profile::claude_gateway_route_matches(id, requested)
    });
    match model {
        Some(model) => {
            if one_m_context && !crate::tool_model_profile::supports_one_m_context(&model) {
                Err(ResolveFailure::OneMUnavailable)
            } else {
                Ok((model, one_m_context))
            }
        }
        None if one_m_context => Err(ResolveFailure::OneMUnavailable),
        // An unknown plain id is forwarded: the relay adds models faster than
        // this client ships, and refusing one we simply have not heard of
        // would make every new model unusable until the next release.
        //
        // A route alias is the opposite case. We mint it ourselves so Claude
        // Desktop's profile can name a model without carrying the real id, and
        // it means nothing upstream — forwarding one is a guaranteed 400 that
        // reaches the user as "Gateway rejected model anthropic/claude-router-
        // …", naming a string they have never seen and cannot act on. It only
        // gets here when the profile still points at a model the current
        // credential no longer enrolls, which re-applying the connection fixes.
        None if crate::tool_model_profile::is_claude_gateway_route(requested) => {
            Err(ResolveFailure::StaleRoute)
        }
        None => Ok((requested.to_owned(), false)),
    }
}

fn error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        axum::Json(json!({"type": "error", "error": {"type": "api_error", "message": message}})),
    )
        .into_response()
}

/// 同 `invalid_request_error`，但消息里要带模型名，所以收 `String`。
fn invalid_request_owned(message: String) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(
            json!({"type": "error", "error": {"type": "invalid_request_error", "message": message}}),
        ),
    )
        .into_response()
}

/// A rejected request, as opposed to a failing provider. Claude retries and
/// reports an `api_error` as an outage; a bad selection has to arrive as an
/// invalid request so the user is told to change it instead of waiting.
fn invalid_request_error(message: &'static str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(
            json!({"type": "error", "error": {"type": "invalid_request_error", "message": message}}),
        ),
    )
        .into_response()
}

fn context_too_long_error() -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({
            "type": "error",
            "error": {
                "type": "invalid_request_error",
                "message": "Prompt is too long. Compact the conversation and retry."
            }
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use crate::local_bridge::context_overflow::ContextOverflow;
    /// 日志里绝不能出现请求里的字节。返回类型已经保证了这一点，这条测试守的是
    /// 它不被改成 `&str` —— 那样借用请求路径就会编译通过，而路径是外部可控的。
    #[test]
    fn an_unrecognised_path_never_reaches_the_log() {
        for hostile in [
            "/v1/../../etc/passwd",
            "/v1/messages\u{0000}injected",
            "/v1/x?token=sk-secret",
            "/完全不认识的路径",
            "",
        ] {
            assert_eq!(
                super::log_label("POST", hostile),
                "<other>",
                "{hostile:?} 不该被原样记下来"
            );
        }
    }

    /// `/v1/messages/count_tokens` 不能被 `/v1/messages` 的前缀先吃掉 —— 那正是
    /// 我们最想认出来的那一个，混进 messages 里就白记了。
    #[test]
    fn the_longer_path_wins_over_its_own_prefix() {
        assert_eq!(
            super::log_label("POST", "/v1/messages/count_tokens"),
            "/v1/messages/count_tokens"
        );
        assert_eq!(super::log_label("POST", "/v1/messages"), "/v1/messages");
        assert_eq!(super::log_label("GET", "/v1/models"), "/v1/models");
        // 方法不对就不算服务得了的那两个，但仍要认出路径。
        assert_eq!(super::log_label("GET", "/v1/messages"), "/v1/messages");
    }

    use super::*;

    /// Ollama Cloud 的 `/v1/messages` 只认 `Authorization: Bearer`：Claude Code
    /// 这条路平时带 `x-api-key`，接它时要换。别的站点照旧。
    #[test]
    fn the_upstream_key_goes_as_bearer_where_the_vendor_accepts_nothing_else() {
        assert!(upstream_wants_bearer(
            "/claude-desktop",
            "https://example.com"
        ));
        assert!(!upstream_wants_bearer(
            "/claude-code",
            "https://example.com"
        ));
        assert!(!upstream_wants_bearer(
            "/claude-code",
            "https://api.deepseek.com"
        ));
        assert!(upstream_wants_bearer("/claude-code", "https://ollama.com"));
        assert!(upstream_wants_bearer("/claude-code", "https://ollama.com/"));
    }
    use crate::{local_bridge::upstream_client, tool_credentials::ToolModelRoute};
    use axum::body::to_bytes;
    use std::{sync::Arc, time::Duration};
    use tokio::{
        net::TcpListener,
        sync::{broadcast, RwLock},
    };

    fn state() -> BridgeState {
        let routes = vec![
            ToolModelRoute {
                model_id: "claude-sonnet-5".into(),
                billing_group: "group-a".into(),
                api_key: "sk-synthetic-a".into(),
                origin: "https://yeschoy.com".into(),
                claude_transport: None,
                codex_transport: None,
                workbuddy_transport: None,
            },
            ToolModelRoute {
                model_id: "gpt-6-astra".into(),
                billing_group: "group-b".into(),
                api_key: "sk-synthetic-b".into(),
                origin: "https://yeschoy.com".into(),
                claude_transport: None,
                codex_transport: None,
                workbuddy_transport: None,
            },
        ];
        let local_token = format!("ycg-{}", "a".repeat(64));
        BridgeState {
            credential: ToolCredential {
                pasted_key: false,
                api_key: "sk-synthetic-a".into(),
                origin: "https://yeschoy.com".into(),
                model_id: "claude-sonnet-5".into(),
                local_gateway_token: Some(local_token.clone()),
                codex_transport: None,
                claude_transport: None,
                workbuddy_transport: None,
                models: routes,
            },
            local_token,
            prefix: "/claude-desktop",
            client: upstream_client().unwrap(),
            events: broadcast::channel(1).0,
        }
    }

    /// 路由这一层必须**单独**测，而且必须过 `dispatch`。
    ///
    /// 这个仓库刚犯过一次相反的错（`36607b6b`）：处理逻辑写对了，却因为外层分支
    /// 条件互斥而一次都没被调到 —— 当时的测试之所以没挡住，正是因为它绕过路由
    /// 直接调了处理函数。本文件里 `/v1/messages` 的那几条端到端测试同样是直接调
    /// `messages()` 的，所以它们证明不了「这条路由接得上」。这条能。
    #[tokio::test]
    async fn the_count_tokens_route_is_reachable_through_dispatch() {
        let shared = Arc::new(RwLock::new(Arc::new(state())));
        let token = shared.read().await.local_token.clone();
        for uri in [
            "/claude-desktop/v1/messages/count_tokens",
            // SDK 的 beta 变体带查询串。`uri().path()` 不含查询串，所以它命中的
            // 必须是同一条路由 —— 这正是「不必为 beta 单开一条」的那个前提。
            "/claude-desktop/v1/messages/count_tokens?beta=true",
        ] {
            let request = Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-5",
                        "messages": [{"role": "user", "content": "你好，数一下这段有多长"}],
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = dispatch(State(shared.clone()), request).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
            let value: Value = serde_json::from_slice(&body).unwrap();
            // Anthropic 的响应就这一个字段，Desktop 读的也是它。
            assert!(
                value["input_tokens"]
                    .as_u64()
                    .is_some_and(|count| count > 0),
                "{uri}: {value}"
            );
        }
    }

    /// 新端点照样是本地边界的一部分。它收请求体，没有本地令牌就不该收。
    #[tokio::test]
    async fn count_tokens_still_demands_the_local_token() {
        let shared = Arc::new(RwLock::new(Arc::new(state())));
        let request = Request::builder()
            .method("POST")
            .uri("/claude-desktop/v1/messages/count_tokens")
            .body(Body::from(r#"{"messages":[]}"#))
            .unwrap();
        let response = dispatch(State(shared), request).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn route_aliases_resolve_to_the_account_model() {
        let state = state();
        for model in ["claude-sonnet-5", "gpt-6-astra"] {
            let alias = crate::tool_model_profile::claude_gateway_route_id(model);
            assert_eq!(resolve_model(&state, &alias), Ok((model.into(), false)));
        }
    }

    #[test]
    fn parses_authoritative_context_overflow_counts() {
        let body = br#"{"error":{"message":"This model's maximum context length is 1048576 tokens. However, you requested 1048744 tokens (1016744 in the messages, 32000 in the completion). Please reduce the length."}}"#;
        assert_eq!(
            parse_context_overflow(body),
            Some(ContextOverflow {
                maximum: 1_048_576,
                requested: 1_048_744,
                messages: 1_016_744,
                completion: 32_000,
            })
        );
        assert_eq!(
            parse_context_overflow(
                br#"maximum context length is 100 tokens. However, you requested 102 tokens (90 in the messages, 11 in the completion)"#
            ),
            None,
            "inconsistent provider counts must never drive a retry"
        );
        assert_eq!(parse_context_overflow(br#"temporary upstream error"#), None);
    }

    #[test]
    fn context_regression_countless_overflow_wordings_still_reach_claude() {
        for body in [
            br#"{"error":{"message":"prompt is too long: 250000 tokens > 200000 maximum"}}"#
                .as_slice(),
            br#"{"error":{"code":"context_length_exceeded"}}"#.as_slice(),
            "{\"error\":{\"message\":\"上下文过长，请压缩会话后重试\"}}".as_bytes(),
        ] {
            assert_eq!(
                parse_context_overflow(body),
                None,
                "no authoritative counts to retry with"
            );
            assert!(
                is_context_overflow(body),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        // A transient failure must never be rewritten into a prompt-size error:
        // Claude would compact a thread that was never too long.
        for body in [
            br#"{"error":{"message":"host_call_failed"}}"#.as_slice(),
            br#"{"error":{"message":"rate limit exceeded"}}"#.as_slice(),
            br#"{"error":{"message":"upstream temporarily unavailable"}}"#.as_slice(),
        ] {
            assert!(
                !is_context_overflow(body),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn context_regression_one_m_beta_is_reserved_for_anthropic_native_models() {
        for id in ["claude-sonnet-5", "anthropic/claude-opus-5"] {
            assert!(crate::tool_model_profile::is_native_claude(id), "{id}");
        }
        // These are 1M-capable, but the Anthropic beta header means nothing to
        // their upstreams and strict relays reject an unknown beta value.
        for id in ["gpt-6-astra", "gpt-5.6-sol", "deepseek-v4-pro"] {
            assert!(!crate::tool_model_profile::is_native_claude(id), "{id}");
            assert!(
                crate::tool_model_profile::supports_one_m_context(id),
                "{id}"
            );
        }
    }

    #[test]
    fn context_regression_one_m_picker_route_keeps_real_model_identity() {
        let state = state();
        for model in ["claude-sonnet-5", "gpt-6-astra"] {
            for alias in [
                crate::tool_model_profile::claude_gateway_route_id(model),
                crate::tool_model_profile::legacy_claude_gateway_route_id(model),
            ] {
                for suffix in ["[1m]", " [1M] "] {
                    assert_eq!(
                        resolve_model(&state, &format!("{alias}{suffix}")),
                        Ok((model.into(), true))
                    );
                }
            }
        }
    }

    #[test]
    fn real_and_unknown_model_ids_pass_through() {
        let state = state();
        assert_eq!(
            resolve_model(&state, "claude-sonnet-5"),
            Ok(("claude-sonnet-5".into(), false))
        );
        assert_eq!(
            resolve_model(&state, "future-model"),
            Ok(("future-model".into(), false))
        );
        for requested in ["future-model[1m]", "unknown/route [1M] ", "模型[1m]"] {
            assert_eq!(
                resolve_model(&state, requested),
                Err(ResolveFailure::OneMUnavailable)
            );
        }
        // A similar Claude role, or an alias enrolled in another profile,
        // cannot silently select one of this profile's models.
        let unregistered = crate::tool_model_profile::claude_gateway_route_id("claude-fable-5");
        let requested = format!("{unregistered}[1m]");
        assert_eq!(
            resolve_model(&state, &requested),
            Err(ResolveFailure::OneMUnavailable)
        );
    }

    #[test]
    fn a_stale_route_alias_is_refused_here_rather_than_sent_upstream() {
        // Claude Desktop's profile names models by an alias we mint. When it
        // still holds one for a model the current credential no longer
        // enrolls, forwarding it produced a relay 400 that reached the user as
        // `Gateway rejected model anthropic/claude-router-a983fd…` — a string
        // they have never seen, about a model they did not pick, with nothing
        // to do about it.
        let state = state();
        // Both alias shapes have to be caught. `claude-fable-5` maps to a
        // capability family, so it mints `<family>-v<96 digits>`; a model with
        // no family mints the opaque `anthropic/claude-router-<64 hex>`, which
        // is the form that actually reached a user as a relay 400.
        let stale = crate::tool_model_profile::claude_gateway_route_id("claude-fable-5");
        assert!(
            stale.contains("-v"),
            "expected the family alias shape: {stale}"
        );
        assert!(crate::tool_model_profile::is_claude_gateway_route(&stale));
        let opaque = crate::tool_model_profile::legacy_claude_gateway_route_id("claude-fable-5");
        assert!(opaque.starts_with("anthropic/claude-router-"));
        assert!(crate::tool_model_profile::is_claude_gateway_route(&opaque));
        assert_eq!(
            resolve_model(&state, &opaque),
            Err(ResolveFailure::StaleRoute)
        );
        assert_eq!(
            resolve_model(&state, &stale),
            Err(ResolveFailure::StaleRoute)
        );
        // An unknown *plain* id still passes through: the relay adds models
        // faster than this client ships, and refusing those would make every
        // new model unusable until the next release.
        assert_eq!(
            resolve_model(&state, "gemini-3.7-flash-high"),
            Ok(("gemini-3.7-flash-high".into(), false))
        );
        assert!(!crate::tool_model_profile::is_claude_gateway_route(
            "gemini-3.7-flash-high"
        ));
    }

    #[tokio::test]
    async fn models_endpoint_reports_the_context_window_it_knows() {
        // 客户端从这个端点发现模型。不把窗口说出来，它就只能拿自己的内置表去
        // 查我们铸的路由 ID —— 查不到，于是不知道何时该压缩。
        let response = models(&state());
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let entry = &value["data"][0];
        let window = entry["max_input_tokens"].as_u64().unwrap();
        assert!(window > 0);
        // 输出上限两种拼法都给：Models API 用 max_tokens，Claude Desktop 自己
        // 的内置目录用 max_output_tokens。
        assert_eq!(entry["max_tokens"], entry["max_output_tokens"]);
        assert!(entry["max_tokens"].as_u64().unwrap() > 0);
        // 报出去的必须是目录里那个数，不能是别处拍的。
        let model = state().credential.model_ids()[0].clone();
        assert_eq!(
            Some(window),
            crate::tool_model_profile::capability_profile(&model)
                .and_then(|p| p.effective_context_window())
        );
    }

    #[tokio::test]
    async fn models_endpoint_lists_routes_with_real_labels() {
        let response = models(&state());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["data"].as_array().unwrap().len(), 2);
        assert_eq!(
            value["data"][0]["id"].as_str(),
            Some(crate::tool_model_profile::claude_gateway_route_id("claude-sonnet-5").as_str())
        );
        assert_eq!(value["data"][0]["type"].as_str(), Some("model"));
        assert!(value["data"][0]["display_name"].as_str().is_some());

        let mut code = state();
        code.prefix = "/claude-code";
        let response = models(&code);
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["data"][0]["id"], "claude-sonnet-5");
    }

    #[tokio::test]
    async fn context_regression_discovery_uses_each_real_models_capacity() {
        let mut state = state();
        for id in ["deepseek-v4-flash", "claude-haiku-4-5", "future-model"] {
            let mut route = state.credential.models[0].clone();
            route.model_id = id.into();
            state.credential.models.push(route);
        }
        let response = models(&state);
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        for (row, expected) in value["data"]
            .as_array()
            .unwrap()
            .iter()
            .zip([true, true, true, false, false])
        {
            assert_eq!(row["supports1m"], expected, "{}", row["display_name"]);
        }
        assert_eq!(value["data"].as_array().unwrap().len(), 5);
    }

    /// 只有 `/v1/chat/completions` 的站：请求要翻成 Chat 格式发出去，回复要翻回
    /// Anthropic 格式。以前 `chat_bridge` 只是被记下来，请求照旧发 `/v1/messages`。
    #[tokio::test]
    async fn a_chat_only_station_gets_chat_requests_and_claude_gets_anthropic_replies() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let sent = sent.clone();
                    async move {
                        let streaming = body["stream"] == true;
                        let refuse = body["messages"][1]["content"] == "refuse";
                        let fail_midway = body["messages"][1]["content"] == "fail midway";
                        sent.send((headers, body)).unwrap();
                        if refuse {
                            return (
                                StatusCode::UNAUTHORIZED,
                                [(header::CONTENT_TYPE, "application/json")],
                                r#"{"error":{"message":"token expired"}}"#.to_owned(),
                            );
                        }
                        if fail_midway {
                            return (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, "text/event-stream")],
                                "data: {\"error\":{\"message\":\"upstream overloaded\"}}\n\ndata: [DONE]\n\n"
                                    .to_owned(),
                            );
                        }
                        if streaming {
                            return (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, "text/event-stream")],
                                concat!(
                                    "data: {\"id\":\"c1\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
                                    "data: {\"id\":\"c1\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                                    "data: [DONE]\n\n",
                                )
                                .to_owned(),
                            );
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({
                                "id": "c1", "model": "m",
                                "choices": [{"index": 0, "finish_reason": "stop",
                                    "message": {"role": "assistant", "content": "hi"}}],
                                "usage": {"prompt_tokens": 3, "completion_tokens": 1}
                            })
                            .to_string(),
                        )
                    }
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.credential.origin = origin.clone();
        state.credential.claude_transport = Some("chat_bridge".into());
        for route in &mut state.credential.models {
            route.origin = origin.clone();
            route.claude_transport = Some("chat_bridge".into());
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let mut verification = state.events.subscribe();
        let alias = crate::tool_model_profile::claude_gateway_route_id("gpt-6-astra");
        let ask = |content: &str, stream: bool| {
            Request::builder()
                .method("POST")
                .uri("/claude-desktop/v1/messages")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", state.local_token),
                )
                .header("anthropic-version", "2023-06-01")
                .body(Body::from(
                    json!({
                        "model": alias, "stream": stream, "max_tokens": 64,
                        "system": "be brief",
                        "messages": [{"role": "user", "content": content}]
                    })
                    .to_string(),
                ))
                .unwrap()
        };

        // 非流式：一问一答。
        let response = messages(&state, ask("hello", false)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let reply: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(reply["type"], "message");
        assert_eq!(reply["role"], "assistant");
        assert_eq!(reply["content"][0]["text"], "hi");
        assert_eq!(reply["stop_reason"], "end_turn");
        // 翻译这条路也和别的路一样：站点给了成功的回答才算验证过。
        assert!(verification.try_recv().is_ok());
        let (headers, sent_body) = received.recv().await.unwrap();
        assert_eq!(headers[header::AUTHORIZATION], "Bearer sk-synthetic-b");
        assert_eq!(sent_body["model"], "gpt-6-astra");
        assert_eq!(sent_body["messages"][0]["role"], "system");
        assert_eq!(sent_body["messages"][1]["content"], "hello");
        assert!(sent_body.get("stream_options").is_none());

        // 流式：Chat 的 SSE 被翻成 Anthropic 的事件。
        let response = messages(&state, ask("hello", true)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let events = String::from_utf8(
            to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        for expected in [
            "event: message_start",
            "event: content_block_delta",
            "\"text\":\"hi\"",
            "event: message_delta",
            "event: message_stop",
        ] {
            assert!(events.contains(expected), "missing {expected} in {events}");
        }
        let (_, sent_body) = received.recv().await.unwrap();
        assert_eq!(sent_body["stream_options"]["include_usage"], true);

        // 200 的流里夹着错误：Claude 要看到错误，而不是一次空的成功回复。
        let response = messages(&state, ask("fail midway", true)).await;
        let events = String::from_utf8(
            to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(events.contains("event: error"), "{events}");
        assert!(events.contains("upstream overloaded"), "{events}");
        assert!(!events.contains("message_stop"), "{events}");
        received.recv().await.unwrap();

        // 站点拒绝：原话留着，换成 Claude 认识的错误形状。
        let response = messages(&state, ask("refuse", false)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let reply: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(reply["type"], "error");
        assert_eq!(reply["error"]["type"], "authentication_error");
        assert_eq!(reply["error"]["message"], "token expired");
        assert!(
            verification.try_recv().is_err(),
            "a refusal verifies nothing"
        );

        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_responses_bridge_station_gets_responses_requests_and_claude_gets_anthropic_replies()
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/responses",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let sent = sent.clone();
                    async move {
                        sent.send((headers, body.clone())).unwrap();
                        let text = body["input"][0]["content"][0]["text"]
                            .as_str()
                            .or_else(|| body["input"][0]["content"].as_str())
                            .unwrap_or_default();
                        if text == "overflow" {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({
                                    "error": {"message": "This model's maximum context length is 128000 tokens"}
                                })),
                            )
                                .into_response();
                        }
                        if body.get("stream").and_then(Value::as_bool) == Some(true) {
                            return (
                                [(header::CONTENT_TYPE, "text/event-stream")],
                                concat!(
                                    "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_s1\",\"model\":\"gpt-6-astra\"}}\n\n",
                                    "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":0,\"delta\":\"hello responses\"}\n\n",
                                    "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_s1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":4}}}\n\n",
                                ),
                            )
                                .into_response();
                        }
                        axum::Json(json!({
                            "id": "resp_1",
                            "model": "gpt-6-astra",
                            "status": "completed",
                            "output": [{
                                "type": "message",
                                "role": "assistant",
                                "content": [{"type": "output_text", "text": "pong"}]
                            }],
                            "usage": {"input_tokens": 5, "output_tokens": 2}
                        }))
                        .into_response()
                    }
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.prefix = "/claude-code";
        state.credential.origin = origin.clone();
        state.credential.claude_transport = Some("responses_bridge".into());
        for route in &mut state.credential.models {
            route.origin = origin.clone();
            route.claude_transport = Some("responses_bridge".into());
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();

        let ask = |content: &str, stream: bool| {
            Request::builder()
                .method("POST")
                .uri("/claude-code/v1/messages")
                .header("x-api-key", &state.local_token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-6-astra",
                        "max_tokens": 64,
                        "stream": stream,
                        "messages": [{"role": "user", "content": content}]
                    })
                    .to_string(),
                ))
                .unwrap()
        };

        // Non-streaming Responses JSON → Anthropic Message JSON
        let response = messages(&state, ask("ping", false)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let reply: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(reply["content"][0]["text"], "pong");
        let (headers, sent_body) = received.recv().await.unwrap();
        assert_eq!(headers[header::AUTHORIZATION], "Bearer sk-synthetic-b");
        assert_eq!(sent_body["model"], "gpt-6-astra");
        assert_eq!(sent_body["max_output_tokens"], 64);

        // Streaming Responses SSE → Anthropic SSE
        let response = messages(&state, ask("stream", true)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let events = String::from_utf8(
            to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(events.contains("event: message_start"), "{events}");
        assert!(events.contains("hello responses"), "{events}");
        assert!(events.contains("event: message_stop"), "{events}");
        received.recv().await.unwrap();

        // Overflow maps to Anthropic invalid_request_error
        let response = messages(&state, ask("overflow", false)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let reply: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(reply["error"]["type"], "invalid_request_error");
        received.recv().await.unwrap();

        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn context_regression_one_m_requests_preserve_payload_and_streaming() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let sent = sent.clone();
                    async move {
                        sent.send((headers, body)).unwrap();
                        (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            "event: message_stop\ndata: {}\n\n",
                        )
                    }
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.credential.origin = origin.clone();
        for route in &mut state.credential.models {
            route.origin = origin.clone();
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        for model in ["claude-sonnet-5", "gpt-6-astra"] {
            for alias in [
                crate::tool_model_profile::claude_gateway_route_id(model),
                crate::tool_model_profile::legacy_claude_gateway_route_id(model),
            ] {
                let mut expected = json!({
                    "model":format!("{alias}[1m]"), "stream":true, "max_tokens":128,
                    "thinking":{"type":"adaptive"}, "output_config":{"effort":"high"},
                    "messages":[{"role":"user", "content":"synthetic context probe"}]
                });
                let request = Request::builder()
                    .method("POST")
                    .uri("/claude-desktop/v1/messages")
                    .header(
                        header::AUTHORIZATION,
                        format!("Bearer {}", state.local_token),
                    )
                    .header("anthropic-version", "2023-06-01")
                    .header("anthropic-beta", "context-1m-2025-08-07")
                    .body(Body::from(expected.to_string()))
                    .unwrap();
                let response = messages(&state, request).await;
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(
                    response.headers()[header::CONTENT_TYPE],
                    "text/event-stream"
                );
                let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
                assert_eq!(body.as_ref(), b"event: message_stop\ndata: {}\n\n");
                let (headers, forwarded) =
                    tokio::time::timeout(Duration::from_secs(3), received.recv())
                        .await
                        .unwrap()
                        .unwrap();
                expected["model"] = model.into();
                assert_eq!(
                    forwarded, expected,
                    "only the local model alias should change"
                );
                assert_eq!(headers["anthropic-beta"], "context-1m-2025-08-07");
                assert_eq!(headers["anthropic-version"], "2023-06-01");
                let expected_key = if model == "gpt-6-astra" {
                    "Bearer sk-synthetic-b"
                } else {
                    "Bearer sk-synthetic-a"
                };
                assert_eq!(headers[header::AUTHORIZATION], expected_key);
            }
        }
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn claude_code_proxy_strips_one_m_suffix_without_adding_beta_for_non_claude() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let sent = sent.clone();
                    async move {
                        sent.send((headers, body)).unwrap();
                        axum::Json(json!({"content":[{"type":"text","text":"ok"}]}))
                    }
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.prefix = "/claude-code";
        state.credential.origin = origin.clone();
        for route in &mut state.credential.models {
            route.origin = origin.clone();
        }
        state.credential.models.push(ToolModelRoute {
            model_id: "deepseek-v4.1-flash".into(),
            billing_group: "group-c".into(),
            api_key: "sk-synthetic-c".into(),
            origin: origin.clone(),
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
        });
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let request = Request::builder()
            .method("POST")
            .uri("/claude-code/v1/messages")
            .header("x-api-key", &state.local_token)
            .header("anthropic-version", "2023-06-01")
            .body(Body::from(
                json!({
                    "model":"deepseek-v4.1-flash[1m]",
                    "max_tokens":128,
                    "messages":[{"role":"user","content":"test"}]
                })
                .to_string(),
            ))
            .unwrap();
        let response = messages(&state, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let (headers, forwarded) = tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(forwarded["model"], "deepseek-v4.1-flash");
        assert!(headers.get("anthropic-beta").is_none());
        assert_eq!(headers["x-api-key"], "sk-synthetic-c");
        assert!(headers.get(header::AUTHORIZATION).is_none());
        server.abort();
        let _ = server.await;
    }

    /// 只换 model 的快路：换完的结果必须和「整段解析、改 model」一模一样；
    /// 认不准的一律让给完整解析。
    #[test]
    fn swapping_only_the_model_agrees_with_a_full_parse_or_steps_aside() {
        let full = |raw: &str| {
            let mut value: Value = serde_json::from_str(raw).unwrap();
            value["model"] = json!("kimi-k3 \"real\"");
            value
        };
        for raw in [
            r#"{"model":"claude-x","max_tokens":8}"#,
            " {\n \"messages\" : [{\"model\":\"nested\",\"t\":\"a}\\\"]{\"}],\n \"model\" : \"claude-x\" , \"n\":-1.5e3,\"b\":true,\"z\":null}\n",
            r#"{"model":null,"x":{}}"#,
            r#"{"x":[],"model":"a\"b\\"}"#,
        ] {
            assert!(requested_model(raw.as_bytes()).is_some(), "{raw}");
            let swapped = with_model(raw.as_bytes(), "kimi-k3 \"real\"").expect(raw);
            assert_eq!(
                serde_json::from_slice::<Value>(&swapped).unwrap(),
                full(raw),
                "{raw}"
            );
        }
        // 前后的字节一个不动，连空白和键的顺序都在。
        assert_eq!(
            with_model(br#"{ "z":1, "model" : "a" ,"b":2}"#, "m").unwrap(),
            br#"{ "z":1, "model" : "m" ,"b":2}"#
        );
        for raw in [
            r#"{"messages":[]}"#,
            r#"{"mod\u0065l":"claude-x"}"#,
            r#"{"messages":[{"model":"nested-only"}]}"#,
        ] {
            assert_eq!(with_model(raw.as_bytes(), "m"), None, "{raw}");
        }
    }

    #[tokio::test]
    async fn claude_code_passthrough_sends_the_original_bytes_with_only_the_model_swapped() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: Bytes| {
                let sent = sent.clone();
                async move {
                    sent.send((headers, body)).unwrap();
                    axum::Json(json!({"content":[{"type":"text","text":"ok"}]}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.prefix = "/claude-code";
        state.credential.origin = origin.clone();
        for route in &mut state.credential.models {
            route.origin = origin.clone();
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let alias = crate::tool_model_profile::claude_gateway_route_id("claude-sonnet-5");
        let sent_body = format!(
            "{{\"stream\":false,\n  \"model\": \"{alias}\",\"messages\":[{{\"role\":\"user\",\"content\":\"hi\"}}],\"max_tokens\":64}}"
        );
        let request = Request::builder()
            .method("POST")
            .uri("/claude-code/v1/messages")
            .header("x-api-key", &state.local_token)
            .header("anthropic-version", "2023-06-01")
            .body(Body::from(sent_body.clone()))
            .unwrap();
        let response = messages(&state, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let (headers, arrived) = tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&arrived).unwrap(),
            sent_body.replace(&alias, "claude-sonnet-5")
        );
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        server.abort();
        let _ = server.await;
    }

    /// 「只允许 Claude Code」的渠道看的是这些头。Claude Code 桥全部透传，连以后
    /// 新加的头（`x-future-claude-header`）也一样；Claude Desktop 桥一个都不带。
    /// 本地令牌、cookie、压缩协商和转发链头两边都不越界。
    #[tokio::test]
    async fn only_the_claude_code_bridge_passes_claude_code_headers_through() {
        for (prefix, expect_identity) in [("/claude-code", true), ("/claude-desktop", false)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
            let router = Router::new().route(
                "/v1/messages",
                axum::routing::post(move |headers: axum::http::HeaderMap| {
                    let sent = sent.clone();
                    async move {
                        sent.send(headers).unwrap();
                        axum::Json(json!({"content":[{"type":"text","text":"ok"}]}))
                    }
                }),
            );
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let mut state = state();
            state.prefix = prefix;
            state.credential.origin = origin.clone();
            for route in &mut state.credential.models {
                route.origin = origin.clone();
            }
            state.client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();
            let request = Request::builder()
                .method("POST")
                .uri(format!("{prefix}/v1/messages"))
                .header("x-api-key", &state.local_token)
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", state.local_token),
                )
                .header("anthropic-version", "2023-06-01")
                .header(header::USER_AGENT, "claude-cli/2.1.283 (external, cli)")
                .header("x-app", "cli")
                .header("anthropic-dangerous-direct-browser-access", "true")
                .header("x-stainless-lang", "js")
                .header("x-claude-code-session-id", "session-fixture")
                .header("x-client-request-id", "request-fixture")
                .header("x-future-claude-header", "future")
                .header(header::COOKIE, "local=only")
                .header(header::ACCEPT_ENCODING, "gzip")
                .header("x-forwarded-for", "127.0.0.1")
                .body(Body::from(
                    json!({
                        "model":"claude-sonnet-5",
                        "max_tokens":16,
                        "messages":[{"role":"user","content":"test"}]
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = messages(&state, request).await;
            assert_eq!(response.status(), StatusCode::OK, "{prefix}");
            let headers = tokio::time::timeout(Duration::from_secs(3), received.recv())
                .await
                .unwrap()
                .unwrap();
            let identity = [
                ("user-agent", "claude-cli/2.1.283 (external, cli)"),
                ("x-app", "cli"),
                ("anthropic-dangerous-direct-browser-access", "true"),
                ("x-stainless-lang", "js"),
                ("x-claude-code-session-id", "session-fixture"),
                ("x-client-request-id", "request-fixture"),
                ("x-future-claude-header", "future"),
            ];
            for (name, value) in identity {
                if expect_identity {
                    assert_eq!(headers[name], value, "{prefix} {name}");
                } else {
                    assert!(headers.get(name).is_none(), "{prefix} {name}");
                }
            }
            for name in ["cookie", "accept-encoding", "x-forwarded-for"] {
                assert!(headers.get(name).is_none(), "{prefix} {name}");
            }
            assert!(
                !format!("{headers:?}").contains(&state.local_token),
                "{prefix} leaked the local token"
            );
            server.abort();
            let _ = server.await;
        }
    }

    /// 要的模型不在列表里：本地拒绝并说清回哪儿改。
    ///
    /// 以前这里回落到整份凭据 —— 也就是**默认模型的 key**。每把 key 都按
    /// `model_limits` 锁在自己那个计费分组的模型上，所以那一趟的结果是确定的：
    /// 中转回 403 `This token has no access to model …`。那句话技术上没错，
    /// 用户拿它什么也做不了。
    #[tokio::test]
    async fn a_model_outside_the_key_scope_is_refused_before_the_relay_sees_it() {
        let mut state = state();
        state.prefix = "/claude-code";
        let request = Request::builder()
            .method("POST")
            .uri("/claude-code/v1/messages")
            .header("x-api-key", &state.local_token)
            .header("anthropic-version", "2023-06-01")
            .body(Body::from(
                json!({
                    "model":"deepseek-v4.1-flash",
                    "max_tokens":128,
                    "messages":[{"role":"user","content":"test"}]
                })
                .to_string(),
            ))
            .unwrap();

        let response = messages(&state, request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("deepseek-v4.1-flash"), "{text}");
        assert!(text.contains("YesChoy"), "{text}");
        // `api_error` 会被 Claude 当成上游故障去重试；这是选择的问题，
        // 必须以 `invalid_request_error` 到达，用户才会去改而不是干等。
        assert!(text.contains("invalid_request_error"), "{text}");
    }

    #[tokio::test]
    async fn context_overflow_retries_once_with_provider_reported_capacity() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let sent = sent.clone();
                async move {
                    let max_tokens = body["max_tokens"].as_u64().unwrap();
                    sent.send(body).unwrap();
                    if max_tokens == 32_000 {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            axum::Json(json!({
                                "error": {
                                    "message": "This model's maximum context length is 1048576 tokens. However, you requested 1048744 tokens (1016744 in the messages, 32000 in the completion). Please reduce the length."
                                }
                            })),
                        )
                            .into_response()
                    } else {
                        assert_eq!(max_tokens, 31_832);
                        (StatusCode::OK, axum::Json(json!({"content": []}))).into_response()
                    }
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.prefix = "/claude-code";
        state.credential.origin = origin.clone();
        for route in &mut state.credential.models {
            route.origin = origin.clone();
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();

        let request = Request::builder()
            .method("POST")
            .uri("/claude-code/v1/messages")
            .header("x-api-key", &state.local_token)
            .body(Body::from(
                json!({
                    "model": "claude-sonnet-5[1m]",
                    "max_tokens": 32_000,
                    "messages": [{"role": "user", "content": "large context"}]
                })
                .to_string(),
            ))
            .unwrap();
        let response = messages(&state, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(received.recv().await.unwrap()["max_tokens"], 32_000);
        assert_eq!(received.recv().await.unwrap()["max_tokens"], 31_832);
        assert!(
            received.try_recv().is_err(),
            "the bridge must retry only once"
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn input_overflow_becomes_anthropic_invalid_request_without_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let sent = sent.clone();
                async move {
                    sent.send(body).unwrap();
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({
                            "error": {
                                "message": "This model's maximum context length is 1048576 tokens. However, you requested 1080000 tokens (1049000 in the messages, 31000 in the completion)."
                            }
                        })),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.prefix = "/claude-code";
        state.credential.origin = origin.clone();
        for route in &mut state.credential.models {
            route.origin = origin.clone();
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();

        let request = Request::builder()
            .method("POST")
            .uri("/claude-code/v1/messages")
            .header("x-api-key", &state.local_token)
            .body(Body::from(
                json!({
                    "model": "claude-sonnet-5[1m]",
                    "max_tokens": 31_000,
                    "messages": [{"role": "user", "content": "oversized context"}]
                })
                .to_string(),
            ))
            .unwrap();
        let response = messages(&state, request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Compact"));
        assert!(received.recv().await.is_some());
        assert!(
            received.try_recv().is_err(),
            "input overflow must not retry"
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn overflow_retry_does_not_shrink_max_tokens_at_or_below_thinking_budget() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let sent = sent.clone();
                async move {
                    sent.send(body).unwrap();
                    // remaining = 200000 - 195000 = 5000 <= thinking.budget_tokens (8000)
                    (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({
                            "error": {
                                "message": "This model's maximum context length is 200000 tokens. However, you requested 227000 tokens (195000 in the messages, 32000 in the completion)."
                            }
                        })),
                    )
                        .into_response()
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = state();
        state.prefix = "/claude-code";
        state.credential.origin = origin.clone();
        for route in &mut state.credential.models {
            route.origin = origin.clone();
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();

        let request = Request::builder()
            .method("POST")
            .uri("/claude-code/v1/messages")
            .header("x-api-key", &state.local_token)
            .body(Body::from(
                json!({
                    "model": "claude-sonnet-5",
                    "max_tokens": 32_000,
                    "thinking": {"type": "enabled", "budget_tokens": 8_000},
                    "messages": [{"role": "user", "content": "large context"}]
                })
                .to_string(),
            ))
            .unwrap();
        let response = messages(&state, request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(received.recv().await.is_some());
        assert!(
            received.try_recv().is_err(),
            "must not retry when remaining capacity <= thinking.budget_tokens"
        );
        server.abort();
        let _ = server.await;
    }

    #[test]
    fn deepseek_official_anthropic_strips_conflicting_effort_only_when_thinking_disabled() {
        assert!(is_deepseek_official_anthropic_origin(
            "https://api.deepseek.com"
        ));
        assert!(is_deepseek_official_anthropic_origin(
            "https://api.deepseek.com/"
        ));
        assert!(!is_deepseek_official_anthropic_origin(
            "https://yeschoy.com"
        ));

        // thinking.type == "disabled" 且仅有 output_config.effort → 删掉空 output_config 和 reasoning_effort
        let mut body = json!({
            "model": "deepseek-chat",
            "thinking": {"type": "disabled"},
            "output_config": {"effort": "high"},
            "reasoning_effort": "high",
            "messages": [{"role": "user", "content": "hi"}]
        });
        assert!(strip_deepseek_disabled_thinking_effort(&mut body));
        assert!(body.get("output_config").is_none(), "{body}");
        assert!(body.get("reasoning_effort").is_none(), "{body}");
        assert_eq!(body["thinking"]["type"], "disabled");

        // output_config 含其他字段时保留其他字段，只删 effort
        let mut with_other = json!({
            "model": "deepseek-chat",
            "thinking": {"type": "disabled"},
            "output_config": {"effort": "medium", "format": {"type": "json_schema"}},
            "messages": []
        });
        assert!(strip_deepseek_disabled_thinking_effort(&mut with_other));
        assert!(with_other["output_config"].get("effort").is_none());
        assert_eq!(
            with_other["output_config"]["format"],
            json!({"type": "json_schema"})
        );

        // thinking 非 disabled 时不动
        let mut enabled = json!({
            "model": "deepseek-chat",
            "thinking": {"type": "adaptive"},
            "output_config": {"effort": "high"},
            "messages": []
        });
        assert!(!strip_deepseek_disabled_thinking_effort(&mut enabled));
        assert_eq!(enabled["output_config"]["effort"], "high");
    }
}
