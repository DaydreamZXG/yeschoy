//! Codex 的 Responses ↔ Chat 转换：**YesChoy 的那一层**。
//!
//! Codex 只发 `/v1/responses`（CLI 0.155.1 起 `wire_api = "chat"` 已被移除），
//! 而有些渠道的上游只有 `/v1/chat/completions`。转换本身用 vendored 的
//! 上游 proxy（`crate::proxy`），**这里只放 YesChoy 特有的东西**。
//!
//! # 为什么是「包着调用」而不是改那些文件
//!
//! 上一次 vendoring 把这些逻辑打进了 `transform_codex_chat.rs`，于是每次同步
//! 上游都要重打一遍补丁。现在改成：上游文件逐字节原样，YesChoy 的行为写在这里，
//! 调用它公开的入口。再同步就是 `cp`，见 `proxy/VENDOR.md`。

use crate::net_route::SendWithFallback;
use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Router,
};
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use crate::{
    local_bridge::{
        pipeline::{
            add_session_mark, app_headers, credential_for, locally_authorized, post_upstream,
            read_body, relay, requested_model, verified, AppHeaders, KeyHeader,
        },
        BridgeState, LocalBridgeRuntime, SharedState,
    },
    tool_credentials::ToolCredential,
};

use crate::proxy::{
    error::ProxyError,
    providers::{
        streaming_codex_chat::create_responses_sse_stream_from_chat_with_context,
        transform_codex_chat::{
            build_codex_tool_context_from_request, chat_completion_to_response_with_context,
            responses_to_chat_completions_with_reasoning, CodexToolContext,
        },
    },
};

/// 一次 Responses 请求转换的结果：发给中转的 Chat 请求体 + 回程要用的工具上下文。
///
/// 两者绑在一个值里是**有意的**。Codex 的工具名带命名空间，转成 Chat 时被拍平，
/// 回程必须按同一份对照还原成 Codex 认得的形状。上下文只能来自**这一次**的原始
/// 请求体 —— 拆成两个参数各传各的，迟早会有人漏传，或者把上一轮的传进来，
/// 而那种错误的症状是「工具偶尔调不动」，最难查的一类。
pub(crate) struct Converted {
    /// 发给中转的 Chat Completions 请求体。
    pub(crate) chat: Value,
    /// 客户端要的是不是流式 —— 决定回程走下面哪个方法。
    pub(crate) stream: bool,
    tool_context: CodexToolContext,
}

impl Converted {
    /// 非流式回程：Chat 响应 → Responses 响应。
    pub(crate) fn response_from_chat(&self, chat: Value) -> Result<Value, ProxyError> {
        chat_completion_to_response_with_context(chat, &self.tool_context)
    }

    /// 流式回程：Chat 的 SSE → Responses 的 SSE。
    ///
    /// 消费 `self`：上下文要交给流一直用到结束，借不出去。
    pub(crate) fn response_stream_from_chat<E>(
        self,
        stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
    where
        E: std::error::Error + Send + 'static,
    {
        create_responses_sse_stream_from_chat_with_context(stream, self.tool_context)
    }
}

/// 把 Codex 的 Responses 请求转成中转能吃的 Chat 请求。
///
/// `model` 是**还原后的真实模型 id**，不是写进 Codex 配置里的那个名字：
/// 档位映射要按真实模型查目录，拿别名查不到。
///
/// 转换交给上游；YesChoy 只加一件事 —— 把 `reasoning.effort` 按**这个模型实际
/// 支持的档位**映射过去（`apply_chat_effort`）。各家的「思考」参数并不统一：
/// DeepSeek 要 `thinking: {type}`，OpenAI 系要 `reasoning_effort`，
/// 而且支持的档位各不相同。原样透传等于把不支持的档位发给上游。
pub(crate) fn responses_to_chat(mut body: Value, model: &str) -> Result<Converted, ProxyError> {
    // 必须在转换**之前**从原始 Responses 体里抽，转换会把工具名拍平。
    let tool_context = build_codex_tool_context_from_request(&body);
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let effort = body
        .pointer("/reasoning/effort")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // 别名不能发给中转：中转不认识我们铸的名字。
    body["model"] = Value::String(model.to_owned());
    // 第三个参数是上游后来加的：`false` 只给对未知字段报 422 的端点（Mistral 官方）用。
    // 我们后面是中转，照旧把 `reasoning_content` 带在历史里。
    let mut chat = responses_to_chat_completions_with_reasoning(body, None, true)?;
    if let Some(effort) = effort {
        crate::tool_model_profile::apply_chat_effort(&mut chat, model, &effort);
    }
    normalize_openai_reasoning_params(&mut chat, model);
    Ok(Converted {
        chat,
        stream,
        tool_context,
    })
}

/// OpenAI 推理模型在 Chat Completions 上的三条硬性差异。
///
/// 这段是从 `23c12bd3` 删掉的 `normalize_chat_parameters` 里搬回来的，
/// **但只搬了上游不管、且 `apply_chat_effort` 也管不到的那部分**：
///
/// | 旧函数做的 | 现在谁做 |
/// | --- | --- |
/// | `xhigh` → `high`（gpt-5 / 5.1）、gpt-5-pro 锁 `high` | `apply_chat_effort`，按目录里各模型实际声明的档位，比手抄家族名单准 |
/// | 下面这三条 | 这里 |
///
/// 上游只对 `o` 系做 `max_completion_tokens` 改名（`is_openai_o_series` 要求
/// `o` + 数字），gpt-5/6 系拿到的是 `max_tokens` —— OpenAI 会回
/// `Unsupported parameter`。上游碰不到这个是因为它那条路直连 OpenAI 官方、
/// Codex 本来就不发这些字段；我们这条路后面是中转，什么都可能发过来。
///
/// **这是防御性的**：按设计，原生说 Responses 的模型直连、不进桥
/// （真 `encrypted_content` 转一圈是降级）。但「哪些模型走桥」由中转的上游
/// 决定，不由模型名决定 —— 万一某个渠道拿 Chat-only 的上游供 gpt-5，
/// 桥就得把它发对。漏了这段，症状是一个很难查的 400。
pub(crate) fn normalize_openai_reasoning_params(body: &mut Value, model: &str) {
    let model = model.to_ascii_lowercase();
    let o_series = crate::proxy::providers::transform::is_openai_o_series(&model);
    let gpt5_plus = model.starts_with("gpt-5") || model.starts_with("gpt-6");
    if !o_series && !gpt5_plus {
        return;
    }
    let Some(object) = body.as_object_mut() else {
        return;
    };

    // 上游已经对 `o` 系改过名了；这里补 gpt-5/6 系。
    // `or_insert`：显式写了 max_completion_tokens 就以它为准。
    if let Some(limit) = object.remove("max_tokens") {
        object.entry("max_completion_tokens").or_insert(limit);
    }

    // 采样参数与推理模型互斥。`none` 是「关掉思考」，那时它们仍然合法。
    let reasoning_active = object
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .is_some_and(|value| value != "none");
    if reasoning_active {
        for key in ["temperature", "top_p", "logprobs", "top_logprobs"] {
            object.remove(key);
        }
    }

    // `stop` 在 o 系上不被接受；上游把它放在 passthrough 列表里原样带过来。
    if o_series {
        object.remove("stop");
    }
}

/// 非流式响应要整体读进来才能转换。流式的不经过这里。
const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024 * 1024;

/// 起一座 Codex 桥。骨架、起停、换凭据都在 `local_bridge`。
pub fn codex_runtime(address: &'static str, prefix: &'static str) -> LocalBridgeRuntime {
    LocalBridgeRuntime::new(address, prefix, router)
}

pub(crate) fn router(state: SharedState) -> Router {
    Router::new().fallback(any(dispatch)).with_state(state)
}

/// 请求路径写进日志时用的标签。
///
/// 返回 `&'static str` 是这个函数存在的理由，和 Claude 桥那边同一个道理：
/// 请求路径是外部可控的，绝不能原样落进日志，而借用不到请求里的字节，
/// 类型就替我们保证了这一点 —— 能返回的只有下面这张表里的常量。
fn log_label(method: &str, path: &str) -> &'static str {
    match (method, path) {
        ("POST", "/v1/responses") => "/v1/responses",
        ("GET", "/v1/models") => "/v1/models",
        _ => "<other>",
    }
}

async fn dispatch(State(state): State<SharedState>, request: Request<Body>) -> Response {
    let state = state.read().await.clone();
    let Some(path) = request.uri().path().strip_prefix(state.prefix) else {
        return error(StatusCode::NOT_FOUND, "unsupported Codex endpoint");
    };
    // 只记方法和**已知**路径；请求头和请求体一个字节都不记。
    // Claude 桥那边这行日志的价值已经验证过一次：`count_tokens` 被 404 掉
    // 这件事，除了它没有别的办法发现。
    log::info!(
        "codex_bridge request method={} path={}",
        request.method().as_str(),
        log_label(request.method().as_str(), path),
    );
    match (request.method().as_str(), path) {
        ("POST", "/v1/responses") => responses(&state, request).await,
        _ => error(StatusCode::NOT_FOUND, "unsupported Codex endpoint"),
    }
}

/// 这个模型要不要在本地转协议。
///
/// 信号来自凭据里**逐模型**的 `codex_transport`，接入时探测的结果落在那儿。
/// **默认是「不转」** —— 桥先表现得和今天的直连一模一样，转换按模型逐个打开。
/// 反过来（默认转、按模型关）会让接进桥这一步本身就可能弄坏现在能用的模型。
///
/// 原生说 Responses 的模型走这条分支原样透传，**一个字节都不碰**：它们带的是
/// 真的 `encrypted_content`，转成 Chat 再转回来等于拿我们伪造的令牌换掉真货。
pub fn needs_chat_conversion(credential: &ToolCredential, model: &str) -> bool {
    let transport = credential
        .models
        .iter()
        .find(|route| route.model_id == model)
        .and_then(|route| route.codex_transport.as_deref())
        .or(credential.codex_transport.as_deref());
    // 拿枚举问，不写字面量：这个字符串是接入流程写进凭据的
    // （`CodexTransport::credential_value`），两边各写一份迟早对不上，
    // 而对不上的症状是「探测明明判了走桥，桥却一直直连」—— 静默的。
    transport == Some(crate::tool_credentials::CodexTransport::ChatBridge.credential_value())
}

/// 这座桥的门禁：本地令牌，**或**我们写进 Codex 配置的那把受限中转 key。
///
/// 为什么比 Claude 桥松一格：Claude Desktop 的 profile 里我们写的是本地令牌，
/// 中转 key 从不离开应用；而 Codex 的 `config.toml` 里写的一直是
/// `experimental_bearer_token = <受限中转 key>`。让桥认这把 key，现有用户的
/// 配置就不用动 —— 变的只有 `base_url`，不用换令牌、不用改凭据助手的契约、
/// 不用为已接入的用户写迁移。
///
/// 安全上不是让步：本机进程要是已经拿到了这把 key，它本来就能直接打中转，
/// 在环回口上认它并不多给任何权限。真正的门禁是**这把 key 本身是受限的**
/// —— 每个工具一把、可单独吊销。
fn codex_authorized(headers: &axum::http::HeaderMap, state: &BridgeState) -> bool {
    if locally_authorized(headers, &state.local_token) {
        return true;
    }
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let key = state.credential.upstream_key();
    presented.is_some_and(|value| !key.is_empty() && crate::local_bridge::secure_equal(value, key))
}

async fn responses(state: &BridgeState, request: Request<Body>) -> Response {
    if !codex_authorized(request.headers(), state) {
        return error(StatusCode::UNAUTHORIZED, "local token required");
    }
    let mut app_headers = app_headers(request.headers());
    let accept_sse = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));
    let Ok(bytes) = read_body(request.into_body()).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request too large");
    };
    let mut parsed = None;
    let model = match requested_model(&bytes) {
        Some(model) => model,
        None => {
            let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
                return error(StatusCode::BAD_REQUEST, "request body must be JSON");
            };
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            parsed = Some(body);
            model
        }
    };
    let credential = match credential_for(state, "codex_bridge", &model) {
        Ok(credential) => credential,
        Err(outside) => return error_owned(StatusCode::BAD_REQUEST, outside.message()),
    };

    let conversion = needs_chat_conversion(&credential, &model);
    // 最常见的一条路：原样透传、站点也不要会话标记。整段请求体用不着建树，
    // 长会话动辄几 MB，省下的是每次请求都要付的那次完整解析。
    if !conversion && crate::provider_presets::session_header(&credential.origin).is_none() {
        return forward_verbatim(state, &credential, &app_headers, bytes, accept_sse).await;
    }
    let body = match parsed {
        Some(body) => body,
        None => match serde_json::from_slice::<Value>(&bytes) {
            Ok(body) => body,
            Err(_) => return error(StatusCode::BAD_REQUEST, "request body must be JSON"),
        },
    };

    // 厂商要会话标记而 Codex 这次没带：补上，后面两条路都用得着。
    add_session_mark(&mut app_headers, &credential.origin, &body);

    if !conversion {
        return forward_verbatim(state, &credential, &app_headers, bytes, accept_sse).await;
    }

    let converted = match responses_to_chat(body, &model) {
        Ok(converted) => converted,
        Err(failure) => return failure.into_response(),
    };
    let stream = converted.stream;
    let url = format!(
        "{}/chat/completions",
        crate::provider_presets::openai_base(&credential.origin)
    );
    let upstream = post_upstream(state, &credential, &url, &app_headers, KeyHeader::Bearer)
        .json(&converted.chat)
        .send_with_fallback()
        .await;
    let Ok(upstream) = upstream else {
        return error(StatusCode::BAD_GATEWAY, "upstream request failed");
    };
    let status = upstream.status();
    if !status.is_success() {
        // 中转的原话原样转达。它比我们更清楚为什么拒绝，替它改写只会让
        // 用户拿到一句更模糊的话。
        return passthrough_error(upstream).await;
    }
    verified(state);
    if stream {
        let chunks = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        let events = converted.response_stream_from_chat(chunks);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(events))
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"));
    }
    let Ok(bytes) = to_bytes_from(upstream).await else {
        return error(StatusCode::BAD_GATEWAY, "upstream response too large");
    };
    let Ok(chat) = serde_json::from_slice::<Value>(&bytes) else {
        return error(StatusCode::BAD_GATEWAY, "upstream response was not JSON");
    };
    match converted.response_from_chat(chat) {
        Ok(value) => (StatusCode::OK, axum::Json(value)).into_response(),
        Err(failure) => failure.into_response(),
    }
}

/// 不需要转换的模型：请求体原样发给中转的 `/v1/responses`，响应原样回来。
///
/// 原样是重点 —— 反序列化再序列化一遍会重排字段、丢掉未知字段，而
/// `encrypted_content` 这类东西正是我们不认识也不该动的。
async fn forward_verbatim(
    state: &BridgeState,
    credential: &ToolCredential,
    app_headers: &AppHeaders,
    body: Bytes,
    accept_sse: bool,
) -> Response {
    let url = format!(
        "{}/responses",
        crate::provider_presets::openai_base(&credential.origin)
    );
    let upstream = post_upstream(state, credential, &url, app_headers, KeyHeader::Bearer)
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::ACCEPT,
            if accept_sse {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .body(body)
        .send_with_fallback()
        .await;
    match upstream {
        Ok(upstream) => relay(state, upstream),
        Err(_) => error(StatusCode::BAD_GATEWAY, "upstream request failed"),
    }
}

async fn to_bytes_from(upstream: reqwest::Response) -> Result<Bytes, ()> {
    let mut chunks = upstream.bytes_stream();
    let mut collected = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| ())?;
        if collected.len() + chunk.len() > MAX_RESPONSE_BODY_BYTES {
            return Err(());
        }
        collected.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(collected))
}

async fn passthrough_error(upstream: reqwest::Response) -> Response {
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    match to_bytes_from(upstream).await {
        Ok(bytes) => Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed")),
        Err(()) => error(status, "upstream error"),
    }
}

/// OpenAI 形状的错误体 —— Codex 认的是这个，不是 Anthropic 那个形状。
///
/// `message` 是 `&'static str`：这条路上的错误文案只能来自代码里的常量，
/// 借不到请求里的字节。
/// 同 `error`，但消息里要带模型名，所以收 `String`。
fn error_owned(status: StatusCode, message: String) -> Response {
    (
        status,
        axum::Json(json!({"error": {"message": message, "type": "yeschoy_bridge_error"}})),
    )
        .into_response()
}

fn error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        axum::Json(json!({"error": {"message": message, "type": "yeschoy_bridge_error"}})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        local_bridge::{upstream_client, VerificationEvent},
        tool_credentials::ToolModelRoute,
    };
    use axum::{body::to_bytes, http::HeaderMap};
    use serde_json::json;
    use std::{sync::Arc, time::Duration};
    use tokio::{
        net::TcpListener,
        sync::{broadcast, RwLock},
    };

    /// `chat` 那个模型走桥转换，`direct` 那个原样透传 —— 两条分支各有一个夹具。
    fn state() -> BridgeState {
        let route = |model: &str, transport: Option<&str>| ToolModelRoute {
            model_id: model.into(),
            billing_group: "group-a".into(),
            api_key: "sk-synthetic-a".into(),
            origin: "https://yeschoy.com".into(),
            claude_transport: None,
            codex_transport: transport.map(str::to_owned),
        };
        let local_token = format!("ycg-{}", "a".repeat(64));
        BridgeState {
            credential: ToolCredential {
                pasted_key: false,
                api_key: "sk-synthetic-a".into(),
                origin: "https://yeschoy.com".into(),
                model_id: "kimi-k3".into(),
                local_gateway_token: Some(local_token.clone()),
                codex_transport: None,
                claude_transport: None,
                models: vec![
                    route("kimi-k3", Some("chat_bridge")),
                    route("gpt-5.6-sol", Some("direct_responses")),
                    route("glm-5.3", None),
                ],
            },
            local_token,
            prefix: "/codex",
            client: upstream_client().unwrap(),
            events: broadcast::channel(4).0,
        }
    }

    fn convert(model: &str, effort: &str, extra: Value) -> Value {
        let mut body = json!({
            "model": "irrelevant-alias",
            "input": "fixture",
            "reasoning": {"effort": effort},
        });
        if let (Some(target), Some(source)) = (body.as_object_mut(), extra.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        responses_to_chat(body, model).expect("转换应当成功").chat
    }

    /// 从被删掉的本地补丁里搬回来的回归测试
    /// （原 `ru043_responses_reasoning_reaches_chat_without_silent_downgrade`）。
    ///
    /// 它守的是：Responses 的 `reasoning.effort` 到了 Chat 这边不能被静默降级
    /// 或丢掉。以前这条测试住在上游文件里，所以每次同步都要重打补丁；
    /// 现在住在 YesChoy 自己的文件里 —— **行为一样，维护成本没了**。
    #[test]
    fn responses_reasoning_reaches_chat_without_silent_downgrade() {
        // 五档全支持的模型：原样透传，并且 max_output_tokens 换成 Chat 的拼法。
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            let converted = convert(
                "gpt-6-astra",
                effort,
                json!({"max_output_tokens": 300, "temperature": 0.7}),
            );
            assert_eq!(converted["reasoning_effort"], effort, "effort={effort}");
            assert_eq!(converted["model"], "gpt-6-astra");
            // 上游只给 `o` 系改名，gpt-6 要靠我们补这一手。
            assert_eq!(converted["max_completion_tokens"], 300, "effort={effort}");
            assert!(converted.get("max_tokens").is_none(), "effort={effort}");
            // 采样参数与推理模型互斥，发过去就是 400。
            assert!(converted.get("temperature").is_none(), "effort={effort}");
        }

        // DeepSeek 只有 off/low/high/max，且要额外的 `thinking` 开关。
        // medium 与 xhigh 都得落到 high —— 发原值上游不认。
        for (effort, expected) in [
            ("low", "low"),
            ("medium", "high"),
            ("high", "high"),
            ("xhigh", "high"),
            ("max", "max"),
        ] {
            let converted = convert(
                "deepseek-v4-pro",
                effort,
                json!({"max_output_tokens": 300, "temperature": 0.7}),
            );
            assert_eq!(converted["reasoning_effort"], expected, "effort={effort}");
            assert_eq!(converted["thinking"]["type"], "enabled");
            // 非 OpenAI 家族不碰：DeepSeek 要的就是 max_tokens，
            // 改成 max_completion_tokens 反而会把本来能用的模型发坏。
            assert_eq!(converted["max_tokens"], 300, "effort={effort}");
            assert_eq!(converted["temperature"], 0.7, "effort={effort}");
        }

        // 关掉思考是显式状态，不是「选最弱的档」。
        let off = convert("deepseek-v4-flash", "none", json!({}));
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());
    }

    /// 发给中转的必须是真实模型 id，不是我们铸给 Codex 的名字。
    ///
    /// 拿别名去发，中转会回 `model_not_found`；拿别名去查档位，
    /// 目录里也查不到，于是档位映射会静默失效。
    #[test]
    fn the_alias_never_reaches_the_relay() {
        let converted = convert("deepseek-v4-pro", "high", json!({}));
        assert_eq!(converted["model"], "deepseek-v4-pro");
        assert!(!converted.to_string().contains("irrelevant-alias"));
    }

    /// 没带 `reasoning` 的请求不该被我们凭空加上档位。
    #[test]
    fn a_request_without_reasoning_gains_no_effort() {
        let converted = responses_to_chat(
            json!({"model": "alias", "input": "fixture"}),
            "deepseek-v4-pro",
        )
        .expect("转换应当成功")
        .chat;
        assert!(converted.get("reasoning_effort").is_none());
        assert!(converted.get("thinking").is_none());
    }

    /// 这个文件里最值钱的一条：**工具名往返**。
    ///
    /// Codex 的命名空间工具在转 Chat 时被拍成一个扁平名
    /// （`mcp__codex_apps__gmail___search_emails`），回程必须拆回
    /// `namespace` + `name`。拆得对不对，取决于回程用的是不是**这一次**请求
    /// 抽出来的上下文 —— `Converted` 把两者绑在一起就是为了这个。
    ///
    /// 上游自己也测这条转换；我们这条测的是**我们的接线**：
    /// `responses_to_chat` 有没有在拍平之前把上下文抽出来并带到回程。
    /// 接线断了的症状是「工具偶尔调不动」，日志里什么都看不出来。
    #[test]
    fn a_namespaced_codex_tool_survives_the_round_trip() {
        let converted = responses_to_chat(
            json!({
                "model": "irrelevant-alias",
                "tools": [{"type": "tool_search"}],
                "input": [{
                    "type": "tool_search_output",
                    "call_id": "call_tool_search_1",
                    "status": "completed",
                    "execution": "client",
                    "tools": [{
                        "type": "namespace",
                        "name": "mcp__codex_apps__gmail",
                        "description": "Find and reference emails from your inbox.",
                        "tools": [{
                            "type": "function",
                            "name": "_search_emails",
                            "description": "Search Gmail for emails matching a query.",
                            "parameters": {"type": "object", "properties": {}}
                        }]
                    }]
                }]
            }),
            "kimi-k3",
        )
        .expect("转换应当成功");

        let restored = converted
            .response_from_chat(json!({
                "id": "chatcmpl_gmail",
                "object": "chat.completion",
                "created": 123,
                "model": "kimi-k3",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "tool_calls": [{
                            "id": "call_gmail",
                            "type": "function",
                            "function": {
                                "name": "mcp__codex_apps__gmail___search_emails",
                                "arguments": "{}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }))
            .expect("回程应当成功");

        assert_eq!(restored["output"][0]["type"], "function_call");
        assert_eq!(restored["output"][0]["call_id"], "call_gmail");
        assert_eq!(restored["output"][0]["namespace"], "mcp__codex_apps__gmail");
        assert_eq!(restored["output"][0]["name"], "_search_emails");
    }

    /// `stream` 要如实带过去 —— 回程走非流式还是流式由它决定。
    /// 判错的后果是整条响应形状不对，而不是少个字段。
    #[test]
    fn the_stream_flag_is_carried_from_the_request() {
        let ask = |body: Value| {
            responses_to_chat(body, "kimi-k3")
                .expect("转换应当成功")
                .stream
        };
        assert!(ask(json!({"model": "a", "input": "x", "stream": true})));
        assert!(!ask(json!({"model": "a", "input": "x", "stream": false})));
        // Codex 总是显式写 stream，但没写时按非流式处理才是安全的默认：
        // 把非流式响应当 SSE 发，客户端会一直等到超时。
        assert!(!ask(json!({"model": "a", "input": "x"})));
    }

    /// 转不转由**逐模型**的 `codex_transport` 决定，而且**默认不转**。
    ///
    /// 默认这个方向是有意选的：桥接进来的第一天要和今天的直连一模一样，
    /// 转换按模型逐个打开。反过来（默认转、按模型关）会让「接进桥」这一步
    /// 本身就可能弄坏现在能用的模型。
    #[test]
    fn conversion_is_opt_in_per_model() {
        let state = state();
        assert!(needs_chat_conversion(&state.credential, "kimi-k3"));
        assert!(!needs_chat_conversion(&state.credential, "gpt-5.6-sol"));
        // 没标过的模型：不转。
        assert!(!needs_chat_conversion(&state.credential, "glm-5.3"));
        // 账号里有、目录和路由表里都还没有的模型：也不转。
        assert!(!needs_chat_conversion(&state.credential, "brand-new-model"));
    }

    /// 日志里绝不能出现请求里的字节。返回类型已经保证了这一点，这条测试守的是
    /// 它不被改成 `&str` —— 那样借用请求路径就会编译通过，而路径是外部可控的。
    #[test]
    fn an_unrecognised_path_never_reaches_the_log() {
        for hostile in [
            "/v1/../../etc/passwd",
            "/v1/responses\u{0000}injected",
            "/v1/x?token=sk-secret",
            "/v1/responses/extra",
        ] {
            assert_eq!(log_label("POST", hostile), "<other>", "{hostile}");
        }
        assert_eq!(log_label("POST", "/v1/responses"), "/v1/responses");
    }

    fn signed(uri: &str, token: &str, body: Value) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    /// 桥监听在 `127.0.0.1` 上，本机任何进程都能连 —— 门禁必须长在**路由上**，
    /// 不是长在某个处理函数里。所以这条走 `dispatch`。
    #[tokio::test]
    async fn the_route_refuses_anything_without_a_known_token() {
        let shared = Arc::new(RwLock::new(Arc::new(state())));
        let body = json!({"model": "kimi-k3", "input": "probe"});
        for token in ["", "sk-wrong", "ycg-not-the-one"] {
            let request = signed("/codex/v1/responses", token, body.clone());
            let response = dispatch(State(shared.clone()), request).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "token={token:?}"
            );
        }
        // 前缀不对的一律 404，不能泄漏「这个路径存在」。
        for uri in ["/v1/responses", "/codexx/v1/responses", "/codex/v1/chat"] {
            let token = shared.read().await.local_token.clone();
            let response = dispatch(State(shared.clone()), signed(uri, &token, body.clone())).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        }
    }

    /// 两把令牌都收：本地令牌，以及我们写进 Codex 配置的那把受限中转 key。
    /// 后者是「现有用户零迁移」的全部依据 —— 它要是不收，所有已接入的 Codex
    /// 在升级后会一起 401。
    #[test]
    fn both_the_local_token_and_the_scoped_relay_key_open_the_door() {
        let state = state();
        let bearer = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {value}").parse().unwrap(),
            );
            headers
        };
        assert!(codex_authorized(&bearer(&state.local_token), &state));
        assert!(codex_authorized(&bearer("sk-synthetic-a"), &state));
        assert!(!codex_authorized(&bearer("sk-synthetic-b"), &state));
        assert!(!codex_authorized(&HeaderMap::new(), &state));
    }

    /// 起一个桩上游，记下它收到的路径与**原始请求字节**。
    ///
    /// 收 `Bytes` 而不是 `Json<Value>` 是有意的：透传那条路要守的是
    /// 「一个字节都没动」，而桩要是自己先解析一遍，把原样转发换成
    /// 「解析再序列化」这种改动它就看不出来了。
    async fn stub_upstream(
        content_type: &'static str,
        reply: &'static str,
    ) -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<(String, Bytes)>,
    ) {
        stub_upstream_with_status(StatusCode::OK, content_type, reply).await
    }

    async fn stub_upstream_with_status(
        status: StatusCode,
        content_type: &'static str,
        reply: &'static str,
    ) -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<(String, Bytes)>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, received) = tokio::sync::mpsc::unbounded_channel();
        let record = move |path: &'static str| {
            let sent = sent.clone();
            move |body: Bytes| {
                let sent = sent.clone();
                async move {
                    sent.send((path.to_owned(), body)).unwrap();
                    (status, [(header::CONTENT_TYPE, content_type)], reply)
                }
            }
        };
        let router = Router::new()
            .route(
                "/v1/chat/completions",
                axum::routing::post(record("/v1/chat/completions")),
            )
            .route(
                "/v1/responses",
                axum::routing::post(record("/v1/responses")),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (origin, received)
    }

    fn pointed_at(origin: &str) -> BridgeState {
        let mut state = state();
        state.credential.origin = origin.to_owned();
        for route in &mut state.credential.models {
            route.origin = origin.to_owned();
        }
        state.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        state
    }

    /// 只记 Authorization 的桩 —— 这两条测的是「发出去的是谁的 key」。
    async fn stub_recording_authorization() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>)
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, received) = tokio::sync::mpsc::unbounded_channel();
        // 两条路各回各自形状的响应，好让转换分支和透传分支都能走到底 ——
        // 只回一种的话，走桥那个模型会在转换时 422，测不到它的 key。
        let reply = move |body: &'static str| {
            let sent = sent.clone();
            move |headers: HeaderMap| {
                let sent = sent.clone();
                async move {
                    sent.send(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                    )
                    .unwrap();
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }
        };
        let router = Router::new()
            .route(
                "/v1/responses",
                axum::routing::post(reply(
                    r#"{"id":"resp_1","object":"response","status":"completed","output":[]}"#,
                )),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(reply(
                    r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"kimi-k3","choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#,
                )),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (origin, received)
    }

    /// 每个模型必须带**它自己计费分组**的 key 出去。
    ///
    /// 中转给每把 key 设了 `model_limits`，锁死在该分组的模型上。用户在应用里
    /// 换到别的分组的模型时若还发默认那把，中转必然回
    /// 403 `This token has no access to model …` —— 线上就是这么炸的
    /// （0.4.23 的 Codex 直连中转，配置里只放得下一个 bearer token，
    /// 没有这座桥来按模型换 key）。
    #[tokio::test]
    async fn each_model_goes_upstream_with_its_own_billing_groups_key() {
        let (origin, mut seen) = stub_recording_authorization().await;
        let mut state = pointed_at(&origin);
        // 第二个模型换到另一个分组、另一把 key —— 线上的常用模型列表就是这样。
        state.credential.models[1].billing_group = "group-b".into();
        state.credential.models[1].api_key = "sk-synthetic-b".into();
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        for (model, expected) in [
            ("kimi-k3", "Bearer sk-synthetic-a"),
            ("gpt-5.6-sol", "Bearer sk-synthetic-b"),
        ] {
            let response = dispatch(
                State(shared.clone()),
                signed(
                    "/codex/v1/responses",
                    &token,
                    json!({"model": model, "input": "fixture"}),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(seen.recv().await.unwrap(), expected, "model {model}");
        }
    }

    /// 要的模型不在列表里：本地说清楚，而不是拿默认那把 key 去换一个
    /// 一定会失败、且用户看不懂的 403。
    #[tokio::test]
    async fn a_model_outside_the_key_scope_is_refused_here_with_something_to_act_on() {
        let (origin, mut seen) = stub_recording_authorization().await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "deepseek-v4.1-flash", "input": "fixture"}),
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        // 点名是哪个模型，并说清回哪儿改 —— 中转那句「This token has no access」
        // 技术上正确，但用户拿它什么也做不了。
        assert!(text.contains("deepseek-v4.1-flash"), "{text}");
        assert!(text.contains("YesChoy"), "{text}");
        // 而且根本没往上游发 —— 那一趟的结果是确定的。
        assert!(seen.try_recv().is_err());
    }

    /// 标了 `chat_bridge` 的模型：请求去 `/v1/chat/completions`，
    /// 回来的 Chat 响应被转回 Responses 形状。整条路过 `dispatch`。
    #[tokio::test]
    async fn a_chat_bridge_model_is_converted_in_both_directions() {
        let (origin, mut received) = stub_upstream(
            "application/json",
            r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"kimi-k3","choices":[{"message":{"role":"assistant","content":"你好"},"finish_reason":"stop"}]}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let mut events = state.events.subscribe();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared.clone()),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "kimi-k3", "input": "你好", "reasoning": {"effort": "high"}}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let (path, sent) = received.recv().await.unwrap();
        let sent: Value = serde_json::from_slice(&sent).unwrap();
        assert_eq!(path, "/v1/chat/completions");
        // 发出去的是 Chat 形状，模型是真实 id。
        assert_eq!(sent["model"], "kimi-k3");
        assert!(sent.get("messages").is_some(), "{sent}");
        assert!(sent.get("input").is_none(), "{sent}");

        // 回来的是 Responses 形状 —— Codex 只认这个。
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["object"], "response");
        assert_eq!(value["output"][0]["type"], "message");

        // 成功一次就该报「首次使用已验证」。
        assert!(matches!(events.try_recv(), Ok(VerificationEvent)));
    }

    /// 没标的模型：原样发到 `/v1/responses`，请求体**逐字节**不变。
    ///
    /// 「逐字节」是重点，不是修辞。原生说 Responses 的模型带的是**真的**
    /// `encrypted_content`，转成 Chat 再转回来等于拿我们伪造的令牌换掉真货；
    /// 连反序列化再序列化一遍都不行 —— 那会重排字段、丢掉我们不认识的字段，
    /// 而「我们不认识」正是这条路上最该保留的东西。所以这里比的是字节。
    #[tokio::test]
    async fn a_direct_model_is_forwarded_byte_for_byte() {
        let (origin, mut received) = stub_upstream(
            "application/json",
            r#"{"object":"response","output":[],"status":"completed"}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        // 手写的原始文本，**故意不规范**：键序不是字典序、缩进不统一。
        // 用 `json!` 造就验不出问题了 —— serde 的 Map 默认按键排序，
        // 「解析再序列化」的结果会和 `json!` 的输出一模一样，测试照样绿。
        // 我第一版就是这么写的，变异测试当场证明它什么都没守住。
        let sent_body = concat!(
            "{\"model\":\"gpt-5.6-sol\",  \"an_unknown_field_we_must_not_drop\":{\"nested\":[1,2,3]},",
            "\"input\":[{\"type\":\"reasoning\",\"encrypted_content\":\"gAAAAAB-opaque-do-not-touch\",",
            "\"summary\":[]}],\"reasoning\":{\"effort\":\"xhigh\"}}"
        );
        let response = dispatch(
            State(shared.clone()),
            Request::builder()
                .method("POST")
                .uri("/codex/v1/responses")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(sent_body))
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let (path, arrived) = received.recv().await.unwrap();
        assert_eq!(path, "/v1/responses");
        assert_eq!(std::str::from_utf8(&arrived).unwrap(), sent_body);
    }

    /// 只读 `model` 的那条快路，认出的模型必须和完整解析一模一样；
    /// 认不准的情况一律交回完整解析，而不是自己猜。
    #[test]
    fn peeking_the_model_agrees_with_a_full_parse_or_steps_aside() {
        let full = |raw: &str| {
            serde_json::from_slice::<Value>(raw.as_bytes())
                .ok()
                .map(|body| {
                    body.get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                })
        };
        for raw in [
            r#"{"model":"gpt-5.6-sol","input":"x"}"#,
            r#"  {"input":[{"model":"nested-is-not-it"}],"model":"kimi-k3"}"#,
            r#"{"model":"gpt-5.6\u002dsol"}"#,
            r#"{"model":null}"#,
            r#"{"input":"no model at all"}"#,
        ] {
            assert_eq!(requested_model(raw.as_bytes()), full(raw), "{raw}");
        }
        assert_eq!(
            requested_model(br#"{"model":"gpt-5.6\u002dsol"}"#).as_deref(),
            Some("gpt-5.6-sol")
        );
        for raw in [
            r#"["kimi-k3"]"#,
            r#""kimi-k3""#,
            r#"{"model":42}"#,
            r#"{"model":"a","model":"b"}"#,
            r#"{"model":"kimi-k3""#,
            "",
        ] {
            assert_eq!(requested_model(raw.as_bytes()), None, "{raw}");
        }
        // 坏的 UTF-8 藏在没读的字段里，也要交回完整解析去报错。
        assert_eq!(
            requested_model(b"{\"model\":\"kimi-k3\",\"input\":\"\xff\"}"),
            None
        );
    }

    /// 转义写法的模型名照样认得出来：选对那个模型自己分组的 key，
    /// 请求体仍然逐字节原样到达上游。
    #[tokio::test]
    async fn an_escaped_model_name_still_picks_its_key_and_is_forwarded_untouched() {
        let (origin, mut received) = stub_upstream(
            "application/json",
            r#"{"object":"response","output":[],"status":"completed"}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let sent_body = r#"{"model":"gpt-5.6\u002dsol",   "input":"fixture"}"#;
        let response = dispatch(
            State(shared),
            Request::builder()
                .method("POST")
                .uri("/codex/v1/responses")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(sent_body))
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let (path, arrived) = received.recv().await.unwrap();
        assert_eq!(path, "/v1/responses");
        assert_eq!(std::str::from_utf8(&arrived).unwrap(), sent_body);
    }

    #[tokio::test]
    async fn unknown_gpt_effort_reaches_both_upstream_transports() {
        let (origin, mut received) = stub_upstream(
            "application/json",
            r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"gpt-99-future","choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#,
        )
        .await;
        let model = "gpt-99-future";
        for transport in ["direct_responses", "chat_bridge"] {
            let mut state = pointed_at(&origin);
            state.credential.models[0].model_id = model.into();
            state.credential.models[0].codex_transport = Some(transport.into());
            let token = state.local_token.clone();
            let shared = Arc::new(RwLock::new(Arc::new(state)));
            for effort in ["low", "medium", "high", "xhigh", "max"] {
                let response = dispatch(
                    State(shared.clone()),
                    signed(
                        "/codex/v1/responses",
                        &token,
                        json!({"model": model, "input": "fixture", "reasoning": {"effort": effort}}),
                    ),
                )
                .await;
                assert_eq!(response.status(), StatusCode::OK, "{transport}: {effort}");
                let (path, sent) = received.try_recv().unwrap();
                let sent: Value = serde_json::from_slice(&sent).unwrap();
                assert_eq!(sent["model"], model);
                if transport == "chat_bridge" {
                    assert_eq!(path, "/v1/chat/completions");
                    assert_eq!(sent["reasoning_effort"], effort);
                } else {
                    assert_eq!(path, "/v1/responses");
                    assert_eq!(sent["reasoning"]["effort"], effort);
                }
            }
        }
    }

    /// 顶层不是对象的请求体走完整解析那条老路：读不出模型，按「不在列表里」
    /// 在本地拒绝，和改动之前一样，也不往上游发。
    #[tokio::test]
    async fn a_non_object_body_keeps_its_old_answer() {
        let (origin, mut seen) = stub_recording_authorization().await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared),
            signed("/codex/v1/responses", &token, json!(["kimi-k3"])),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("is not in the model list"));
        assert!(seen.try_recv().is_err());
    }

    /// Codex 真实会话里的 Chat SSE：先吐正文，再吐一个带命名空间的工具调用。
    ///
    /// 用真形状而不是最小形状，是因为增量拼接（工具名在一个 chunk、参数在
    /// 下一个）正是这类转换器最容易出错的地方。
    const CHAT_SSE: &str = concat!(
        r#"data: {"id":"chatcmpl_gmail","model":"kimi-k3","choices":[{"delta":{"content":"查一下"}}]}"#,
        "\n\n",
        r#"data: {"id":"chatcmpl_gmail","model":"kimi-k3","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_gmail","type":"function","function":{"name":"mcp__codex_apps__gmail___search_emails"}}]}}]}"#,
        "\n\n",
        r#"data: {"id":"chatcmpl_gmail","model":"kimi-k3","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"query\":\"in:inbox\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    /// 流式整条路过 `dispatch`。
    ///
    /// 上游自己测过 SSE 转换本身；这条测的是**我们的接线**，四件非流式那条
    /// 测不到的事：
    ///
    /// 1. 路由真的选了流式分支（依据是请求里的 `stream`，判错整条响应形状就错）；
    /// 2. `stream: true` 有转发给中转 —— 不转发的话中转回的是一个 JSON，
    ///    而我们在等 SSE，客户端就一直挂到超时；
    /// 3. 回给 Codex 的 `Content-Type` 是 `text/event-stream`；
    /// 4. 工具上下文到达了**流式**那条消费路径 —— 它和非流式那条是两个入口，
    ///    断一个另一个照样绿。
    #[tokio::test]
    async fn a_streamed_chat_response_becomes_responses_events_through_dispatch() {
        let (origin, mut received) = stub_upstream("text/event-stream", CHAT_SSE).await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared.clone()),
            signed(
                "/codex/v1/responses",
                &token,
                json!({
                    "model": "kimi-k3",
                    "stream": true,
                    "tools": [{"type": "tool_search"}],
                    "input": [{
                        "type": "tool_search_output",
                        "call_id": "call_tool_search_1",
                        "tools": [{
                            "type": "namespace",
                            "name": "mcp__codex_apps__gmail",
                            "tools": [{
                                "type": "function",
                                "name": "_search_emails",
                                "description": "Search Gmail.",
                                "parameters": {"type": "object"}
                            }]
                        }]
                    }]
                }),
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/event-stream"),
        );

        let (path, sent) = received.recv().await.unwrap();
        assert_eq!(path, "/v1/chat/completions");
        let sent: Value = serde_json::from_slice(&sent).unwrap();
        // 不转发 stream，中转回的就是一个 JSON，而我们在等 SSE —— 客户端挂死。
        assert_eq!(sent["stream"], true, "{sent}");

        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        let events: Vec<Value> = text
            .split("\n\n")
            .filter_map(|block| block.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str(data).ok())
            .collect();
        let kinds: Vec<&str> = events
            .iter()
            .filter_map(|event| event["type"].as_str())
            .collect();

        // Codex 靠这条链拿到工具调用；缺一环它就不会执行工具。
        for expected in [
            "response.created",
            "response.output_text.delta",
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
            "response.output_item.done",
            "response.completed",
        ] {
            assert!(kinds.contains(&expected), "缺 {expected}：{kinds:?}");
        }

        // 工具名在流里也要拆回 namespace + name。拍平的名字发回去 Codex 不认。
        let call = events
            .iter()
            .filter_map(|event| event.get("item"))
            .find(|item| item["type"] == "function_call")
            .unwrap_or_else(|| panic!("流里没有 function_call：{text}"));
        assert_eq!(call["call_id"], "call_gmail");
        assert_eq!(call["namespace"], "mcp__codex_apps__gmail");
        assert_eq!(call["name"], "_search_emails");
    }

    /// 中转拒绝时，把它的原话原样交给 Codex —— 状态码和响应体都不改写。
    ///
    /// 中转比我们清楚它为什么拒绝（`分组 default 下无可用渠道`、
    /// `unknown provider for model gi/…` 这类）。替它换成一句我们自己的话，
    /// 用户和排查的人就都少了唯一那条线索。
    #[tokio::test]
    async fn the_relays_own_refusal_reaches_codex_unchanged() {
        const REFUSAL: &str =
            r#"{"error":{"message":"分组 default 下无可用渠道","type":"new_api_error"}}"#;
        let (origin, _received) =
            stub_upstream_with_status(StatusCode::BAD_REQUEST, "application/json", REFUSAL).await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared.clone()),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "kimi-k3", "input": "probe"}),
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(std::str::from_utf8(&body).unwrap(), REFUSAL);
    }
}
