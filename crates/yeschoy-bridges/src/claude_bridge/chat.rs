//! Claude 客户端 ↔ 只会说 OpenAI Chat 格式的中转站。
//!
//! [`super::messages`] 平时把 Anthropic 请求原样转给站点的 `/v1/messages`。
//! 有的中转站没有这个端点，只有 `/v1/chat/completions`。接入时探出这种站
//! （`claude_transport = chat_bridge`）之后，请求改从这里走：把 Anthropic 请求
//! 翻成 Chat 请求发出去，再把回复翻回 Anthropic 格式，Claude 客户端感觉不到区别。
//!
//! 翻译本身用的是 `crate::proxy` 里来自 CC Switch 的协议转换（见
//! `src/proxy/VENDOR.md`）；这个文件只负责收发和把错误说成 Claude 听得懂的样子。

use crate::net_route::SendWithFallback;
use axum::{
    body::Body,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use serde_json::{json, Value};

use super::{
    anthropic_error, buffer_upstream, context_too_long_error, error, error_type,
    is_context_overflow, parse_context_overflow, upstream_message,
};
use crate::{
    codex_responses_bridge::normalize_openai_reasoning_params,
    local_bridge::{
        pipeline::{
            add_session_mark, is_native_session_header, note_upstream_protocol_status,
            post_upstream, verified, AppHeaders, KeyHeader,
        },
        BridgeState,
    },
    proxy::providers::{
        streaming::create_anthropic_sse_stream,
        transform::{
            anthropic_to_openai_with_reasoning_content, demote_mid_conversation_system_messages,
            inject_openai_stream_include_usage, make_default_adaptive_thinking_explicit,
            openai_to_anthropic, resolve_reasoning_effort,
        },
        transform_codex_chat_gemini_schema::adapt_chat_tools_for_gemini,
        transform_codex_chat_moonshot_schema::{
            upstream_requires_ref_sibling_all_of, wrap_ref_siblings_in_chat_tools,
        },
    },
    tool_credentials::ToolCredential,
    tool_model_profile::{
        apply_chat_effort, is_deepseek, model_supports_effort, model_supports_effort_none,
        model_supports_reasoning, preserves_chat_reasoning_content,
    },
};

/// 非流式回复整段读进内存再翻译，给个上限。
const MAX_RESPONSE_BODY_BYTES: usize = 32 * 1024 * 1024;

fn requires_moonshot_ref_sibling_all_of(origin: &str) -> bool {
    upstream_requires_ref_sibling_all_of(origin)
        || reqwest::Url::parse(origin.trim())
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| host == "kimi.ai" || host.ends_with(".kimi.ai"))
}

pub(super) fn applies(credential: &ToolCredential) -> bool {
    credential.claude_transport.as_deref()
        == Some(super::ClaudeTransport::ChatBridge.credential_value())
}

#[cfg(test)]
fn to_chat(value: Value) -> Option<Value> {
    to_chat_with_client_model(value, None)
}

/// Anthropic 请求 → 这个模型真正收得下的 Chat 请求。
///
/// 结构转换交给上游；这里补几件它不管、而各家又不一样的事，和 Codex 那座桥
/// 用的是同一套规则：
///
/// * 若客户端用支持默认 adaptive thinking 的 Claude 别名发来未显式写 `thinking`
///   的请求，按客户端原模型名补显式 `thinking: {type: "adaptive"}`；
/// * DeepSeek / Kimi / Moonshot / MiMo 开着思考做工具调用时，续轮必须把上一步的思考
///   原样带回去（`reasoning_content`），丢了整轮工具调用就被拒；
/// * 中途插入的 `system` 消息原地降级为 `user`，避免破坏头部系统消息与 KV Cache 前缀；
/// * 思考开关和档位按模型目录实际支持的档位落（覆盖 OpenAI/DeepSeek/Gemini/Qwen/GLM/Kimi 等）；
/// * gpt-5/6 不收 `max_tokens`，要 `max_completion_tokens`。
fn to_chat_with_client_model(mut value: Value, client_model: Option<&str>) -> Option<Value> {
    make_default_adaptive_thinking_explicit(&mut value, client_model);
    let model = value.get("model").and_then(Value::as_str)?.to_owned();
    let deepseek = is_deepseek(&model);
    let preserve_reasoning = preserves_chat_reasoning_content(&model);
    let supports_reasoning = model_supports_reasoning(&model);
    // 关掉思考是显式状态，优先于界面上残留的档位。
    let asked = value
        .pointer("/output_config/effort")
        .and_then(Value::as_str);
    let thinking_type = value.pointer("/thinking/type").and_then(Value::as_str);
    let effort = match thinking_type {
        Some("disabled") => Some("none"),
        _ => match resolve_reasoning_effort(&value) {
            // 上游把 Claude 的 max 说成 OpenAI 的 xhigh；本身支持 max 的模型（DeepSeek、
            // GPT-6、GLM-5 等）经 xhigh 转一道会被降档，用户选不到最高档。
            // 只在上游确实解析出 xhigh 时改回去：请求里没带 `thinking` 时上游给的是
            // 最低档（Claude Code 关掉思考后仍会发残留的档位），那不是用户要的 max。
            Some("xhigh") if asked == Some("max") && model_supports_effort(&model, "max") => {
                Some("max")
            }
            None if asked == Some("ultra") => {
                if thinking_type.is_none() {
                    Some("low")
                } else {
                    Some("ultra")
                }
            }
            resolved => resolved,
        },
    };
    let mut chat = anthropic_to_openai_with_reasoning_content(value, preserve_reasoning).ok()?;
    demote_mid_conversation_system_messages(&mut chat);
    // Gemini 经 Chat 网关时工具参数落到只认字符串 enum 的旧字段，布尔/数值 enum 会触发 400；
    // 仅对 Gemini 模型改写，其余模型保持逐字节不变。
    adapt_chat_tools_for_gemini(&mut chat);
    if let Some(effort) = effort {
        if effort == "none" {
            // 显式关闭思考：支持 none 档或 DeepSeek 时显式落关；其余模型移除残留 reasoning_effort。
            if deepseek || model_supports_effort_none(&model) {
                apply_chat_effort(&mut chat, &model, "none");
            } else if let Some(object) = chat.as_object_mut() {
                object.remove("reasoning_effort");
            }
        } else if deepseek || supports_reasoning || chat.get("reasoning_effort").is_some() {
            // 只动「确实有思考档位」的模型：目录或家族声明支持推理，或上游已经判定该带档位的。
            // 别的模型多一个 `reasoning_effort` 字段，严格的后端会直接拒。
            apply_chat_effort(&mut chat, &model, effort);
        }
    }
    normalize_openai_reasoning_params(&mut chat, &model);
    inject_openai_stream_include_usage(&mut chat);
    Some(chat)
}

pub(super) async fn forward(
    state: &BridgeState,
    credential: &ToolCredential,
    forwarded: &AppHeaders,
    client_model: Option<&str>,
    value: Value,
) -> Response {
    let streaming = value.get("stream").and_then(Value::as_bool) == Some(true);
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let Some(mut chat) = to_chat_with_client_model(value, client_model) else {
        return anthropic_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "This request could not be converted for a Chat Completions relay.".into(),
        );
    };
    if requires_moonshot_ref_sibling_all_of(&credential.origin) {
        wrap_ref_siblings_in_chat_tools(&mut chat);
    }

    let url = format!(
        "{}/chat/completions",
        crate::provider_presets::openai_base(&credential.origin)
    );
    // 保留客户端 UA、原生会话亲和头（X-Claude-Code-Session-Id 等，决定号池粘性与
    // prompt cache 命中），以及厂商声明的会话标记头；`anthropic-*` 协议头不带过去。
    let wanted_session = crate::provider_presets::session_header(&credential.origin);
    let mut headers: AppHeaders = forwarded
        .iter()
        .filter(|(name, _)| {
            name == header::USER_AGENT
                || is_native_session_header(name.as_str())
                || wanted_session.is_some_and(|wanted| name.as_str().eq_ignore_ascii_case(wanted))
        })
        .cloned()
        .collect();
    add_session_mark(&mut headers, &credential.origin, &chat);
    let upstream = match post_upstream(state, credential, &url, &headers, KeyHeader::Bearer)
        .json(&chat)
        .send_with_fallback()
        .await
    {
        Ok(response) => response,
        Err(_) => {
            return error(
                StatusCode::BAD_GATEWAY,
                "relay request failed; check the network and line",
            )
        }
    };

    let upstream = if upstream.status().is_success() {
        upstream
    } else {
        note_upstream_protocol_status(
            "claude_bridge",
            state,
            &credential.origin,
            &model,
            upstream.status().as_u16(),
        );
        let Ok(failed) = buffer_upstream(upstream).await else {
            return error(
                StatusCode::BAD_GATEWAY,
                "relay returned an oversized error response",
            );
        };
        if let Some(overflow) = parse_context_overflow(&failed.body) {
            let limit_key = if chat.get("max_completion_tokens").is_some() {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            let requested_limit = chat.get(limit_key).and_then(Value::as_u64);
            if overflow.messages < overflow.maximum && requested_limit == Some(overflow.completion)
            {
                let available = overflow.maximum - overflow.messages;
                if available > 0 && available < overflow.completion {
                    chat[limit_key] = json!(available);
                    match post_upstream(state, credential, &url, &headers, KeyHeader::Bearer)
                        .json(&chat)
                        .send_with_fallback()
                        .await
                    {
                        Ok(retry) if retry.status().is_success() => retry,
                        Ok(retry) => {
                            let Ok(retry_failed) = buffer_upstream(retry).await else {
                                return error(
                                    StatusCode::BAD_GATEWAY,
                                    "relay returned an oversized error response",
                                );
                            };
                            if is_context_overflow(&retry_failed.body) {
                                return context_too_long_error();
                            }
                            return anthropic_error(
                                retry_failed.status,
                                error_type(retry_failed.status),
                                upstream_message(&retry_failed.body),
                            );
                        }
                        Err(_) => return context_too_long_error(),
                    }
                } else {
                    return context_too_long_error();
                }
            } else {
                return context_too_long_error();
            }
        } else {
            // 和直连那条路同一个理由：Claude 只有收到「请求太长」才会去压缩对话。
            if is_context_overflow(&failed.body) {
                return context_too_long_error();
            }
            return anthropic_error(
                failed.status,
                error_type(failed.status),
                upstream_message(&failed.body),
            );
        }
    };

    verified(state);
    if streaming {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(create_anthropic_sse_stream(
                surface_stream_errors(upstream.bytes_stream()),
            )))
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"));
    }

    let mut body = Vec::new();
    let mut stream = upstream.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return error(StatusCode::BAD_GATEWAY, "relay response was interrupted");
        };
        if body.len() + chunk.len() > MAX_RESPONSE_BODY_BYTES {
            return error(StatusCode::BAD_GATEWAY, "relay response was too large");
        }
        body.extend_from_slice(&chunk);
    }
    match serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|reply| openai_to_anthropic(reply).ok())
    {
        Some(reply) => (StatusCode::OK, axum::Json(reply)).into_response(),
        None => error(
            StatusCode::BAD_GATEWAY,
            "relay returned a reply that is not a Chat Completions response",
        ),
    }
}

/// 把「200 的流里夹着一个错误对象」变成流错误。
///
/// 有的中转站在已经回了 200 之后才发现上游失败，于是在流里发一条
/// `data: {"error": {...}}` 再收尾。上游的转换器只认 `choices`，这一条会被
/// 当成空块跳过，Claude 收到的是一次「成功但什么也没说」的回复。这里逐行看，
/// 遇到它就以错误结束这条流，转换器会把它说成 Anthropic 的 `error` 事件。
/// 其余字节按原样、按行放行。
fn surface_stream_errors<E: Send + 'static>(
    upstream: impl futures::Stream<Item = Result<bytes::Bytes, E>> + Send + 'static,
) -> impl futures::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send {
    async_stream::stream! {
        futures::pin_mut!(upstream);
        let mut pending: Vec<u8> = Vec::new();
        while let Some(chunk) = upstream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(_) => {
                    yield Err(std::io::Error::other("the relay closed the connection"));
                    return;
                }
            };
            pending.extend_from_slice(&chunk);
            while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                if let Some(message) = stream_error_message(&line) {
                    yield Err(std::io::Error::other(message));
                    return;
                }
                yield Ok(bytes::Bytes::from(line));
            }
        }
        if !pending.is_empty() {
            if let Some(message) = stream_error_message(&pending) {
                yield Err(std::io::Error::other(message));
                return;
            }
            yield Ok(bytes::Bytes::from(pending));
        }
    }
}

/// 一行 SSE 是不是「只有错误、没有内容」的数据行；是的话给出站点的原话。
fn stream_error_message(line: &[u8]) -> Option<String> {
    let data = line.strip_prefix(b"data:")?;
    let value = serde_json::from_slice::<Value>(data).ok()?;
    let failed = value.get("error").is_some_and(|error| !error.is_null())
        && value
            .get("choices")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
    failed.then(|| upstream_message(data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gpt5_and_newer_get_max_completion_tokens() {
        let chat = to_chat(json!({
            "model": "gpt-5.4", "max_tokens": 512, "temperature": 0.3,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(chat["max_completion_tokens"], 512);
        assert!(chat.get("max_tokens").is_none());
        // 别的家族要的就是 max_tokens，不能跟着改。
        let chat = to_chat(json!({
            "model": "deepseek-v4-pro", "max_tokens": 512,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(chat["max_tokens"], 512);
    }

    #[test]
    fn deepseek_keeps_its_reasoning_across_a_tool_call_and_obeys_the_thinking_switch() {
        let request = |extra: Value| {
            let mut body = json!({
                "model": "deepseek-v4-pro", "max_tokens": 64,
                "messages": [
                    {"role": "user", "content": "list files"},
                    {"role": "assistant", "content": [
                        {"type": "thinking", "thinking": "need ls", "signature": ""},
                        {"type": "tool_use", "id": "t1", "name": "ls", "input": {}}
                    ]},
                    {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": "t1", "content": "a.txt"}
                    ]}
                ]
            });
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            to_chat(body).unwrap()
        };

        let thinking = json!({"type": "enabled", "budget_tokens": 8000});
        let chat = request(json!({
            "thinking": thinking, "output_config": {"effort": "medium"}
        }));
        let assistant = chat["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap();
        assert_eq!(assistant["reasoning_content"], "need ls");
        assert_eq!(chat["thinking"]["type"], "enabled");
        // DeepSeek 没有 medium，落到 high。
        assert_eq!(chat["reasoning_effort"], "high");

        // max 是 DeepSeek 自己有的档，不能被降成 high。
        let max = request(json!({
            "thinking": thinking, "output_config": {"effort": "max"}
        }));
        assert_eq!(max["reasoning_effort"], "max");
        assert_eq!(max["thinking"]["type"], "enabled");

        // 带着档位却没带 `thinking`：Claude Code 关掉思考后仍会发残留的档位，
        // 上游按最低档处理，不能照着残留的档位全力思考。
        for leftover in ["medium", "max"] {
            let chat = request(json!({"output_config": {"effort": leftover}}));
            assert_eq!(chat["reasoning_effort"], "low", "{leftover}");
        }

        let off = request(json!({
            "thinking": {"type": "disabled"},
            "output_config": {"effort": "high"}
        }));
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());

        // 没说要不要思考：不替用户加开关。
        let silent = request(json!({}));
        assert!(silent.get("thinking").is_none());
        assert!(silent.get("reasoning_effort").is_none());
    }

    #[test]
    fn models_without_reasoning_levels_never_gain_a_reasoning_field() {
        let chat = to_chat(json!({
            "model": "some-relay-model", "max_tokens": 64,
            "thinking": {"type": "enabled", "budget_tokens": 8000},
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert!(chat.get("reasoning_effort").is_none());
        assert!(chat.get("thinking").is_none());
        assert_eq!(chat["max_tokens"], 64);
    }

    #[tokio::test]
    async fn an_error_object_inside_a_successful_stream_ends_it_as_an_error() {
        let upstream = futures::stream::iter([
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"err",
            )),
            Ok(bytes::Bytes::from_static(
                b"or\":{\"message\":\"upstream overloaded\"}}\n\ndata: [DONE]\n\n",
            )),
        ]);
        let items: Vec<_> = surface_stream_errors(upstream).collect().await;
        let passed: Vec<u8> = items
            .iter()
            .filter_map(|item| item.as_ref().ok())
            .flat_map(|bytes| bytes.to_vec())
            .collect();
        assert_eq!(
            passed,
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n"
        );
        let failure = items.last().unwrap().as_ref().unwrap_err();
        assert_eq!(failure.to_string(), "upstream overloaded");

        // 正常的流逐字节不变，包括跨块切开的行。
        let upstream = futures::stream::iter([
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"data: {\"choices\":[")),
            Ok(bytes::Bytes::from_static(b"]}\n\ndata: [DONE]\n\n")),
        ]);
        let passed: Vec<u8> = surface_stream_errors(upstream)
            .filter_map(|item| async move { item.ok() })
            .flat_map(|bytes| futures::stream::iter(bytes.to_vec()))
            .collect()
            .await;
        assert_eq!(passed, b"data: {\"choices\":[]}\n\ndata: [DONE]\n\n");
    }

    #[test]
    fn upstream_errors_keep_the_stations_words_and_a_claude_error_type() {
        assert_eq!(error_type(StatusCode::UNAUTHORIZED), "authentication_error");
        assert_eq!(
            error_type(StatusCode::TOO_MANY_REQUESTS),
            "rate_limit_error"
        );
        assert_eq!(
            error_type(StatusCode::PAYMENT_REQUIRED),
            "invalid_request_error"
        );
        assert_eq!(error_type(StatusCode::BAD_GATEWAY), "api_error");
        assert_eq!(
            upstream_message(br#"{"error":{"message":"quota exceeded"}}"#),
            "quota exceeded"
        );
        assert_eq!(
            upstream_message(br#"{"message":"no channel"}"#),
            "no channel"
        );
        assert_eq!(upstream_message(br#"{"error":"bad key"}"#), "bad key");
        assert_eq!(
            upstream_message(b"<html>"),
            "The relay rejected this request."
        );
    }

    #[test]
    fn kimi_preserves_reasoning_content_non_openai_gets_effort_and_mid_system_is_demoted() {
        // Kimi 工具循环保留 reasoning_content，且获得夹紧后的 reasoning_effort。
        let kimi = to_chat(json!({
            "model": "kimi-k3",
            "max_tokens": 1024,
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "messages": [
                {"role": "user", "content": "check"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "inspect file", "signature": ""},
                    {"type": "tool_use", "id": "t1", "name": "read", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}
                ]}
            ]
        }))
        .unwrap();
        let assistant = kimi["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        assert_eq!(assistant["reasoning_content"], "inspect file");
        assert_eq!(kimi["reasoning_effort"], "high");

        // Gemini / GLM 等非 OpenAI 推理模型也能收到 reasoning_effort；Gemini 不带 reasoning_content。
        let gemini = to_chat(json!({
            "model": "gemini-3.1-pro",
            "max_tokens": 1024,
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "messages": [
                {"role": "user", "content": "check"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "plan", "signature": ""},
                    {"type": "tool_use", "id": "t1", "name": "read", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}
                ]}
            ]
        }))
        .unwrap();
        let gem_assistant = gemini["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        assert!(gem_assistant.get("reasoning_content").is_none());
        assert_eq!(gemini["reasoning_effort"], "high");

        // 支持 none 的非 DeepSeek 模型在 thinking.disabled 时显式落 reasoning_effort: "none"。
        let gpt_off = to_chat(json!({
            "model": "gpt-5.6-sol",
            "max_tokens": 512,
            "thinking": {"type": "disabled"},
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(gpt_off["reasoning_effort"], "none");

        // 不支持 none 的模型在 thinking.disabled 时不发 reasoning_effort。
        let astra_off = to_chat(json!({
            "model": "gpt-6-astra",
            "max_tokens": 512,
            "thinking": {"type": "disabled"},
            "output_config": {"effort": "high"},
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert!(astra_off.get("reasoning_effort").is_none());

        // 客户端原模型为默认 adaptive thinking 的 Claude 别名（如 claude-sonnet-5）且未显式写 thinking 时，
        // 补出显式 adaptive，避免高思考档位被误降成 low。
        let adaptive = to_chat_with_client_model(
            json!({
                "model": "gpt-6-astra",
                "max_tokens": 1024,
                "output_config": {"effort": "max"},
                "messages": [{"role": "user", "content": "solve"}]
            }),
            Some("claude-sonnet-5"),
        )
        .unwrap();
        assert_eq!(adaptive["reasoning_effort"], "max");

        // 中途 system 消息被原地降级为 user，保持头部系统消息前缀稳定。
        let mid_sys = to_chat(json!({
            "model": "gpt-5.4",
            "max_tokens": 256,
            "system": "base system",
            "messages": [
                {"role": "user", "content": "turn 1"},
                {"role": "system", "content": "mid notice"},
                {"role": "user", "content": "turn 2"}
            ]
        }))
        .unwrap();
        let roles: Vec<&str> = mid_sys["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["role"].as_str())
            .collect();
        assert_eq!(roles[0], "system");
        assert!(roles[1..].iter().all(|role| *role != "system"), "{roles:?}");
    }

    #[tokio::test]
    async fn forward_preserves_session_headers_and_retries_completion_overflow_once() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::sync::{broadcast, Mutex};

        use crate::tool_credentials::ToolModelRoute;

        let seen_headers = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_limits = Arc::new(Mutex::new(Vec::<Option<u64>>::new()));
        let attempts = Arc::new(AtomicUsize::new(0));
        let sh = seen_headers.clone();
        let sl = seen_limits.clone();
        let at = attempts.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let sh = sh.clone();
                    let sl = sl.clone();
                    let at = at.clone();
                    async move {
                        let n = at.fetch_add(1, Ordering::SeqCst);
                        sh.lock().await.push(
                            headers
                                .get("x-claude-code-session-id")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned),
                        );
                        let limit = body.get("max_tokens").and_then(Value::as_u64);
                        sl.lock().await.push(limit);
                        if n == 0 {
                            (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({
                                    "error": {
                                        "message": "This model's maximum context length is 100000 tokens. However, you requested 108000 tokens (96000 in the messages, 12000 in the completion)."
                                    }
                                })),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "id": "chatcmpl_1",
                                    "model": "kimi-k3",
                                    "choices": [{
                                        "index": 0,
                                        "message": {"role": "assistant", "content": "ok"},
                                        "finish_reason": "stop"
                                    }],
                                    "usage": {"prompt_tokens": 10, "completion_tokens": 2}
                                })),
                            )
                                .into_response()
                        }
                    }
                },
            ),
        );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let credential = ToolCredential {
            api_key: "sk-upstream".into(),
            origin: origin.clone(),
            model_id: "kimi-k3".into(),
            local_gateway_token: Some("ycg-local".into()),
            codex_transport: None,
            claude_transport: Some(
                super::super::ClaudeTransport::ChatBridge
                    .credential_value()
                    .into(),
            ),
            workbuddy_transport: None,
            models: vec![ToolModelRoute {
                model_id: "kimi-k3".into(),
                billing_group: "default".into(),
                api_key: "sk-upstream".into(),
                origin: origin.clone(),
                claude_transport: Some(
                    super::super::ClaudeTransport::ChatBridge
                        .credential_value()
                        .into(),
                ),
                codex_transport: None,
                workbuddy_transport: None,
            }],
            pasted_key: false,
        };
        let (tx, _rx) = broadcast::channel(4);
        let state = BridgeState {
            prefix: "/claude-code",
            local_token: "ycg-local".into(),
            credential: credential.clone(),
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            events: tx,
        };

        let forwarded = vec![(
            axum::http::HeaderName::from_static("x-claude-code-session-id"),
            axum::http::HeaderValue::from_static("cc-sess-42"),
        )];
        let response = forward(
            &state,
            &credential,
            &forwarded,
            None,
            json!({
                "model": "kimi-k3",
                "max_tokens": 12000,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            *seen_headers.lock().await,
            vec![Some("cc-sess-42".into()), Some("cc-sess-42".into())]
        );
        assert_eq!(*seen_limits.lock().await, vec![Some(12000), Some(4000)]);
    }

    #[test]
    fn gemini_tools_strip_non_string_enums_and_moonshot_ref_siblings_wrap_in_all_of() {
        let mut request = json!({
            "model": "gemini-3.1-pro",
            "max_tokens": 256,
            "tools": [{
                "name": "create_worktree",
                "description": "Create worktree",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "allowAsync": {"type": "boolean", "enum": [true]},
                        "refProp": {"$ref": "#/$defs/item", "description": "item"}
                    },
                    "$defs": {
                        "item": {"type": "string"}
                    }
                }
            }],
            "messages": [{"role": "user", "content": "hi"}]
        });
        let gemini = to_chat(request.clone()).unwrap();
        let allow_async = &gemini["tools"][0]["function"]["parameters"]["properties"]["allowAsync"];
        assert!(allow_async.get("enum").is_none(), "{allow_async}");
        assert_eq!(allow_async["type"], "boolean");

        request["model"] = json!("kimi-k3");
        let mut kimi = to_chat(request).unwrap();
        assert_eq!(
            kimi["tools"][0]["function"]["parameters"]["properties"]["allowAsync"]["enum"],
            json!([true])
        );
        assert!(requires_moonshot_ref_sibling_all_of(
            "https://api.moonshot.cn"
        ));
        assert!(requires_moonshot_ref_sibling_all_of("https://api.kimi.com"));
        assert!(requires_moonshot_ref_sibling_all_of("https://api.kimi.ai"));
        assert!(!requires_moonshot_ref_sibling_all_of("https://yeschoy.com"));
        wrap_ref_siblings_in_chat_tools(&mut kimi);
        let ref_prop = &kimi["tools"][0]["function"]["parameters"]["properties"]["refProp"];
        assert!(ref_prop.get("$ref").is_none(), "{ref_prop}");
        assert_eq!(ref_prop["allOf"], json!([{"$ref": "#/$defs/item"}]));
        assert_eq!(ref_prop["description"], "item");
    }
}
