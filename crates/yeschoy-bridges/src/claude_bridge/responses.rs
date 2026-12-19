//! Claude 客户端 ↔ OpenAI Responses API（`/v1/responses`）协议桥。
//!
//! 某些渠道（如 Codex 专用渠道、o3-pro、或以 Responses 为原生协议的 GPT-5/6 线路）
//! 只开放 `/v1/responses` 或在 Responses 协议下才保留完整的推理签名与前缀缓存。
//! 当接入探测判为 `claude_transport = responses_bridge` 时，请求走这里：
//! 把 Anthropic Messages 请求转换为 OpenAI Responses 请求发给站点的 `/v1/responses`，
//! 再把流式 SSE 或非流式 JSON 响应无损转回 Anthropic Messages 格式。
//!
//! 协议结构转换复用 vendored 的 `crate::proxy::providers::transform_responses` 与
//! `reasoning_bridge`；本文件负责请求参数规整、流式 SSE 翻译与 Anthropic 错误适配。

use std::collections::HashMap;

use crate::net_route::SendWithFallback;
use axum::{
    body::Body,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};

use super::{
    anthropic_error, buffer_upstream, context_too_long_error, error, error_type,
    is_context_overflow, parse_context_overflow, upstream_message,
};
use crate::{
    local_bridge::{
        pipeline::{
            add_session_mark, is_native_session_header, note_upstream_protocol_status,
            post_upstream, verified, AppHeaders, KeyHeader,
        },
        BridgeState,
    },
    proxy::{
        providers::{
            reasoning_bridge::{encode_openai_reasoning_item, reasoning_summary_text},
            streaming::hold_block_stops_until_next_event,
            transform::{
                is_openai_o_series, make_default_adaptive_thinking_explicit,
                resolve_reasoning_effort,
            },
            transform_responses::{
                anthropic_to_responses, anthropic_web_search_max_uses,
                anthropic_web_search_tool_name, build_anthropic_usage_from_responses,
                demote_mid_conversation_system_messages, derive_stable_responses_prompt_cache_key,
                map_responses_stop_reason, output_text_with_url_citations,
                responses_to_anthropic_with_web_search_options,
                sanitize_anthropic_tool_use_input_json, text_with_url_citations,
            },
        },
        sse::{strip_sse_field, SseBuffer},
    },
    tool_credentials::ToolCredential,
    tool_model_profile,
};

/// 非流式或 JSON 回退回复读入内存的上限。
const MAX_RESPONSE_BODY_BYTES: usize = 32 * 1024 * 1024;
const REASONING_ENCRYPTED_CONTENT: &str = "reasoning.encrypted_content";

pub(super) fn applies(credential: &ToolCredential) -> bool {
    credential.claude_transport.as_deref()
        == Some(super::ClaudeTransport::ResponsesBridge.credential_value())
}

struct ConvertedRequest {
    body: Value,
    model: String,
    streaming: bool,
    web_search_name: Option<String>,
    max_web_search_uses: Option<u64>,
}

#[cfg(test)]
fn to_responses(value: Value) -> Option<ConvertedRequest> {
    to_responses_with_client_model(value, None)
}

/// Anthropic Messages 请求 → OpenAI Responses 请求。
fn to_responses_with_client_model(
    mut value: Value,
    client_model: Option<&str>,
) -> Option<ConvertedRequest> {
    make_default_adaptive_thinking_explicit(&mut value, client_model);
    let model = value.get("model").and_then(Value::as_str)?.to_owned();
    let streaming = value.get("stream").and_then(Value::as_bool) == Some(true);
    let web_search_name = anthropic_web_search_tool_name(&value).map(str::to_owned);
    let max_web_search_uses = anthropic_web_search_max_uses(&value);
    let thinking_type = value
        .pointer("/thinking/type")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let thinking_disabled = thinking_type.as_deref() == Some("disabled");
    let asked = value
        .pointer("/output_config/effort")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let requested_effort = if thinking_disabled {
        None
    } else {
        match resolve_reasoning_effort(&value) {
            Some("xhigh")
                if asked.as_deref() == Some("max")
                    && tool_model_profile::model_supports_effort(&model, "max") =>
            {
                Some("max".to_owned())
            }
            None if asked.as_deref() == Some("ultra") => Some(if thinking_type.is_none() {
                "low".to_owned()
            } else {
                "ultra".to_owned()
            }),
            resolved => resolved.map(str::to_owned),
        }
    };

    // 必须先完成 Anthropic → Responses 转换，再在转换后的 Responses 体上计算
    // `prompt_cache_key`：上游 `derive_stable_responses_prompt_cache_key` 读取的是
    // Responses 形状的 `input`（含 developer 前缀）与 Responses `tools`，而非 Anthropic 原体。
    let mut body = anthropic_to_responses(value, None, false, false).ok()?;
    demote_mid_conversation_system_messages(&mut body);
    let cache_key = derive_stable_responses_prompt_cache_key(&body);
    let obj = body.as_object_mut()?;
    if let Some(cache_key) = cache_key {
        obj.insert("prompt_cache_key".into(), json!(cache_key));
    }

    if thinking_disabled {
        if tool_model_profile::model_supports_effort_none(&model) {
            obj.insert("reasoning".into(), json!({ "effort": "none" }));
        } else {
            obj.remove("reasoning");
        }
    } else {
        let candidate_effort = if obj.get("reasoning").is_some()
            || tool_model_profile::model_supports_reasoning(&model)
        {
            requested_effort.or_else(|| {
                obj.get("reasoning")
                    .and_then(|r| r.get("effort"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        } else {
            None
        };
        if let Some(effort) = candidate_effort {
            if let Some(clamped) = tool_model_profile::clamp_effort_for_model(&model, &effort) {
                if let Some(reasoning) = obj.get_mut("reasoning").and_then(Value::as_object_mut) {
                    reasoning.insert("effort".into(), json!(clamped));
                } else {
                    obj.insert("reasoning".into(), json!({ "effort": clamped }));
                }
            } else if tool_model_profile::resolve_profile_with_aliases(&model).is_some() {
                // 目录明确声明无推理档位的已知模型不发 reasoning。
                obj.remove("reasoning");
            }
        }
    }

    let lower = model.to_ascii_lowercase();
    let is_openai_reasoning_family =
        is_openai_o_series(&lower) || lower.starts_with("gpt-5") || lower.starts_with("gpt-6");
    let reasoning_active = obj
        .get("reasoning")
        .and_then(|r| r.get("effort"))
        .and_then(Value::as_str)
        .is_some_and(|effort| effort != "none");

    if is_openai_reasoning_family && reasoning_active {
        obj.remove("temperature");
        obj.remove("top_p");
    }

    if reasoning_active {
        // 请求推理密文以便多轮对话通过 signature 无损回放；OpenAI Responses 要求
        // `include: ["reasoning.encrypted_content"]` 搭配 `store: false`。
        obj.entry("store".to_string()).or_insert(json!(false));
        let includes = obj
            .entry("include".to_string())
            .or_insert_with(|| json!([]))
            .as_array_mut();
        if let Some(includes) = includes {
            if !includes
                .iter()
                .any(|item| item.as_str() == Some(REASONING_ENCRYPTED_CONTENT))
            {
                includes.push(json!(REASONING_ENCRYPTED_CONTENT));
            }
        }
    }

    Some(ConvertedRequest {
        body,
        model,
        streaming,
        web_search_name,
        max_web_search_uses,
    })
}

pub(super) async fn forward(
    state: &BridgeState,
    credential: &ToolCredential,
    forwarded: &AppHeaders,
    client_model: Option<&str>,
    value: Value,
) -> Response {
    let Some(mut converted) = to_responses_with_client_model(value, client_model) else {
        return anthropic_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "This request could not be converted for a Responses API relay.".into(),
        );
    };

    let url = format!(
        "{}/responses",
        crate::provider_presets::openai_base(&credential.origin)
    );
    // 保留 UA、原生会话亲和头（X-Claude-Code-Session-Id 等，决定号池粘性与缓存命中）
    // 以及厂商要求的会话标记头。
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
    add_session_mark(&mut headers, &credential.origin, &converted.body);

    let accept = if converted.streaming {
        "text/event-stream"
    } else {
        "application/json"
    };
    let upstream = match post_upstream(state, credential, &url, &headers, KeyHeader::Bearer)
        .header(header::ACCEPT, accept)
        .json(&converted.body)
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
            &converted.model,
            upstream.status().as_u16(),
        );
        let Ok(failed) = buffer_upstream(upstream).await else {
            return error(
                StatusCode::BAD_GATEWAY,
                "relay returned an oversized error response",
            );
        };
        if let Some(overflow) = parse_context_overflow(&failed.body) {
            let requested_limit = converted
                .body
                .get("max_output_tokens")
                .and_then(Value::as_u64);
            if overflow.messages < overflow.maximum && requested_limit == Some(overflow.completion)
            {
                let available = overflow.maximum - overflow.messages;
                // Responses API 要求 max_output_tokens 至少 16。
                if available >= 16 && available < overflow.completion {
                    converted.body["max_output_tokens"] = json!(available);
                    match post_upstream(state, credential, &url, &headers, KeyHeader::Bearer)
                        .header(header::ACCEPT, accept)
                        .json(&converted.body)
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
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if converted.streaming && !content_type.contains("json") {
        let chunks = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(
                create_anthropic_sse_stream_from_responses_with_options(
                    chunks,
                    converted.model,
                    converted.web_search_name,
                    converted.max_web_search_uses,
                ),
            ))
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
    let reply = match serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|reply| {
            responses_to_anthropic_with_web_search_options(
                reply,
                converted.web_search_name.as_deref(),
                converted.max_web_search_uses,
            )
            .ok()
        }) {
        Some(reply) => reply,
        None => {
            return error(
                StatusCode::BAD_GATEWAY,
                "relay returned a reply that is not a Responses API response",
            )
        }
    };

    if converted.streaming {
        let events = anthropic_message_to_sse_events(&reply);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(futures::stream::iter(
                events.into_iter().map(Ok::<Bytes, std::io::Error>),
            )))
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"));
    }
    (StatusCode::OK, axum::Json(reply)).into_response()
}

fn format_sse(event_type: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {event_type}\ndata: {data}\n\n"))
}

/// 当客户端请求流式但中转返回完整 JSON 时，把转换好的 Anthropic Message 拆成标准 SSE 序列。
fn anthropic_message_to_sse_events(message: &Value) -> Vec<Bytes> {
    let mut events = Vec::new();
    let id = message
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("msg_responses");
    let model = message
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let usage = message
        .get("usage")
        .cloned()
        .unwrap_or_else(|| json!({ "input_tokens": 0, "output_tokens": 0 }));
    let stop_reason = message
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn");

    let mut start_usage = json!({
        "input_tokens": usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
        "output_tokens": 0
    });
    if let Some(cache_read) = usage.get("cache_read_input_tokens").and_then(Value::as_u64) {
        start_usage["cache_read_input_tokens"] = json!(cache_read);
    }
    if let Some(cache_creation) = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
    {
        start_usage["cache_creation_input_tokens"] = json!(cache_creation);
    }

    events.push(format_sse(
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": id,
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": start_usage
            }
        }),
    ));

    if let Some(content) = message.get("content").and_then(Value::as_array) {
        let mut block_index = 0usize;
        for block in content {
            let emitted = emit_anthropic_content_block_sse(block, block_index, &mut events);
            if emitted {
                block_index += 1;
            }
        }
    }

    events.push(format_sse(
        "message_delta",
        &json!({
            "type": "message_delta",
            "delta": { "stop_reason": stop_reason, "stop_sequence": null },
            "usage": usage
        }),
    ));
    events.push(format_sse(
        "message_stop",
        &json!({ "type": "message_stop" }),
    ));
    events
}

fn emit_anthropic_content_block_sse(block: &Value, index: usize, events: &mut Vec<Bytes>) -> bool {
    match block.get("type").and_then(Value::as_str) {
        Some("thinking") => {
            let thinking = block
                .get("thinking")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let signature = block.get("signature").and_then(Value::as_str);
            events.push(format_sse(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": { "type": "thinking", "thinking": "" }
                }),
            ));
            if !thinking.is_empty() {
                events.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": { "type": "thinking_delta", "thinking": thinking }
                    }),
                ));
            }
            if let Some(signature) = signature.filter(|s| !s.is_empty()) {
                events.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": { "type": "signature_delta", "signature": signature }
                    }),
                ));
            }
            events.push(format_sse(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
            true
        }
        Some("redacted_thinking") => {
            let data = block
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default();
            events.push(format_sse(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": { "type": "redacted_thinking", "data": data }
                }),
            ));
            events.push(format_sse(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
            true
        }
        Some("text") => {
            let text = block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            events.push(format_sse(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": { "type": "text", "text": "" }
                }),
            ));
            if !text.is_empty() {
                events.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": { "type": "text_delta", "text": text }
                    }),
                ));
            }
            events.push(format_sse(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
            true
        }
        Some("tool_use") => {
            let call_id = block.get("id").and_then(Value::as_str).unwrap_or_default();
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let raw_input = serde_json::to_string(block.get("input").unwrap_or(&json!({})))
                .unwrap_or_else(|_| "{}".into());
            let input_str = sanitize_anthropic_tool_use_input_json(name, &raw_input);
            events.push(format_sse(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": {
                        "type": "tool_use",
                        "id": call_id,
                        "name": name,
                        "input": {}
                    }
                }),
            ));
            events.push(format_sse(
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": index,
                    "delta": { "type": "input_json_delta", "partial_json": input_str }
                }),
            ));
            events.push(format_sse(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
            true
        }
        Some("server_tool_use") => {
            let call_id = block.get("id").and_then(Value::as_str).unwrap_or_default();
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("web_search");
            let caller = block
                .get("caller")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "direct" }));
            let input_str = serde_json::to_string(block.get("input").unwrap_or(&json!({})))
                .unwrap_or_else(|_| "{}".into());
            events.push(format_sse(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": {
                        "type": "server_tool_use",
                        "id": call_id,
                        "name": name,
                        "input": {},
                        "caller": caller
                    }
                }),
            ));
            events.push(format_sse(
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": index,
                    "delta": { "type": "input_json_delta", "partial_json": input_str }
                }),
            ));
            events.push(format_sse(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
            true
        }
        Some("web_search_tool_result") => {
            let tool_use_id = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let content = block.get("content").cloned().unwrap_or_else(|| json!([]));
            let caller = block
                .get("caller")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "direct" }));
            events.push(format_sse(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": {
                        "type": "web_search_tool_result",
                        "tool_use_id": tool_use_id,
                        "content": content,
                        "caller": caller
                    }
                }),
            ));
            events.push(format_sse(
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": index }),
            ));
            true
        }
        _ => false,
    }
}

/// 已流式输出完正文后，对 `output_item.done` 附带的 `url_citation` 注释生成未重复的来源后缀。
fn trailing_url_citations_delta(part: &Value) -> Option<String> {
    let raw_text = part.get("text").and_then(Value::as_str)?;
    let annotations = part.get("annotations").and_then(Value::as_array)?;
    if annotations.is_empty() {
        return None;
    }
    let stripped: Vec<Value> = annotations
        .iter()
        .cloned()
        .map(|mut ann| {
            if let Some(obj) = ann.as_object_mut() {
                obj.remove("start_index");
                obj.remove("end_index");
            }
            ann
        })
        .collect();
    let rendered = text_with_url_citations(raw_text, &stripped);
    rendered
        .strip_prefix(raw_text)
        .filter(|suffix| !suffix.is_empty())
        .map(str::to_owned)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveBlockKind {
    Thinking,
    Text,
    ToolUse,
}

struct ActiveBlock {
    index: usize,
    kind: ActiveBlockKind,
    item_key: Option<String>,
}

struct BufferedToolCall {
    call_id: String,
    name: String,
    args: String,
    completed: bool,
}

struct ResponsesToAnthropicState {
    message_id: String,
    model: String,
    web_search_name: Option<String>,
    max_web_search_uses: Option<u64>,
    web_search_seen: u64,
    web_search_count: u64,
    message_started: bool,
    message_stopped: bool,
    next_block_index: usize,
    active_block: Option<ActiveBlock>,
    has_tool_use: bool,
    emitted_delta_items: HashMap<String, bool>,
    buffered_tool_calls: HashMap<String, BufferedToolCall>,
    buffered_tool_order: Vec<String>,
}

impl ResponsesToAnthropicState {
    fn new(
        model: String,
        web_search_name: Option<String>,
        max_web_search_uses: Option<u64>,
    ) -> Self {
        Self {
            message_id: "msg_responses".into(),
            model,
            web_search_name,
            max_web_search_uses,
            web_search_seen: 0,
            web_search_count: 0,
            message_started: false,
            message_stopped: false,
            next_block_index: 0,
            active_block: None,
            has_tool_use: false,
            emitted_delta_items: HashMap::new(),
            buffered_tool_calls: HashMap::new(),
            buffered_tool_order: Vec::new(),
        }
    }

    fn ensure_message_start(&mut self, out: &mut Vec<Bytes>) {
        if self.message_started {
            return;
        }
        self.message_started = true;
        out.push(format_sse(
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": self.message_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": { "input_tokens": 0, "output_tokens": 0 }
                }
            }),
        ));
    }

    fn close_active_block(&mut self, out: &mut Vec<Bytes>) {
        if let Some(active) = self.active_block.take() {
            out.push(format_sse(
                "content_block_stop",
                &json!({
                    "type": "content_block_stop",
                    "index": active.index
                }),
            ));
        }
    }

    fn emit_complete_tool_use(
        &mut self,
        call_id: &str,
        name: &str,
        raw_args: &str,
        out: &mut Vec<Bytes>,
    ) {
        self.ensure_message_start(out);
        self.close_active_block(out);
        let index = self.next_block_index;
        self.next_block_index += 1;
        self.has_tool_use = true;
        let args = if raw_args.trim().is_empty() {
            "{}".to_owned()
        } else {
            sanitize_anthropic_tool_use_input_json(name, raw_args)
        };
        out.push(format_sse(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {
                    "type": "tool_use",
                    "id": call_id,
                    "name": name,
                    "input": {}
                }
            }),
        ));
        out.push(format_sse(
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": index,
                "delta": { "type": "input_json_delta", "partial_json": args }
            }),
        ));
        out.push(format_sse(
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": index }),
        ));
    }

    fn drain_completed_buffered_tool_calls(&mut self, out: &mut Vec<Bytes>) {
        if self
            .active_block
            .as_ref()
            .is_some_and(|active| active.kind == ActiveBlockKind::ToolUse)
        {
            return;
        }
        let mut remaining = Vec::with_capacity(self.buffered_tool_order.len());
        let order = std::mem::take(&mut self.buffered_tool_order);
        for key in order {
            let ready = self
                .buffered_tool_calls
                .get(&key)
                .is_some_and(|entry| entry.completed);
            if ready {
                if let Some(entry) = self.buffered_tool_calls.remove(&key) {
                    self.emit_complete_tool_use(&entry.call_id, &entry.name, &entry.args, out);
                }
            } else if self.buffered_tool_calls.contains_key(&key) {
                remaining.push(key);
            }
        }
        self.buffered_tool_order = remaining;
    }

    fn flush_all_buffered_tool_calls(&mut self, out: &mut Vec<Bytes>) {
        let order = std::mem::take(&mut self.buffered_tool_order);
        for key in order {
            if let Some(entry) = self.buffered_tool_calls.remove(&key) {
                self.emit_complete_tool_use(&entry.call_id, &entry.name, &entry.args, out);
            }
        }
    }

    fn open_thinking_block(&mut self, item_key: Option<String>, out: &mut Vec<Bytes>) -> usize {
        self.ensure_message_start(out);
        if let Some(active) = &self.active_block {
            if active.kind == ActiveBlockKind::Thinking
                && (item_key.is_none() || active.item_key == item_key || active.item_key.is_none())
            {
                return active.index;
            }
        }
        self.close_active_block(out);
        let index = self.next_block_index;
        self.next_block_index += 1;
        out.push(format_sse(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": index,
                "content_block": { "type": "thinking", "thinking": "" }
            }),
        ));
        self.active_block = Some(ActiveBlock {
            index,
            kind: ActiveBlockKind::Thinking,
            item_key,
        });
        index
    }

    fn open_text_block(&mut self, item_key: Option<String>, out: &mut Vec<Bytes>) -> usize {
        self.ensure_message_start(out);
        if let Some(active) = &self.active_block {
            if active.kind == ActiveBlockKind::Text
                && (item_key.is_none() || active.item_key == item_key || active.item_key.is_none())
            {
                return active.index;
            }
        }
        self.close_active_block(out);
        let index = self.next_block_index;
        self.next_block_index += 1;
        out.push(format_sse(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": index,
                "content_block": { "type": "text", "text": "" }
            }),
        ));
        self.active_block = Some(ActiveBlock {
            index,
            kind: ActiveBlockKind::Text,
            item_key,
        });
        index
    }

    fn open_tool_use_block(
        &mut self,
        item_key: Option<String>,
        call_id: &str,
        name: &str,
        out: &mut Vec<Bytes>,
    ) -> usize {
        self.ensure_message_start(out);
        if let Some(active) = &self.active_block {
            if active.kind == ActiveBlockKind::ToolUse
                && item_key.is_some()
                && active.item_key == item_key
            {
                return active.index;
            }
        }
        self.close_active_block(out);
        let index = self.next_block_index;
        self.next_block_index += 1;
        self.has_tool_use = true;
        out.push(format_sse(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {
                    "type": "tool_use",
                    "id": call_id,
                    "name": name,
                    "input": {}
                }
            }),
        ));
        self.active_block = Some(ActiveBlock {
            index,
            kind: ActiveBlockKind::ToolUse,
            item_key,
        });
        index
    }

    fn item_key_from_event(event: &Value) -> Option<String> {
        event
            .get("item_id")
            .and_then(Value::as_str)
            .or_else(|| event.pointer("/item/id").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                event
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .map(|idx| format!("out:{idx}"))
            })
    }

    fn handle_event(&mut self, event_name: Option<&str>, data: &Value, out: &mut Vec<Bytes>) {
        let kind = data
            .get("type")
            .and_then(Value::as_str)
            .or(event_name)
            .unwrap_or_default();

        match kind {
            "response.created" | "response.in_progress" => {
                if let Some(id) = data.pointer("/response/id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        self.message_id = id.to_owned();
                    }
                }
                if let Some(model) = data.pointer("/response/model").and_then(Value::as_str) {
                    if !model.is_empty() {
                        self.model = model.to_owned();
                    }
                }
                self.ensure_message_start(out);
            }
            "response.output_item.added" => {
                let item_key = Self::item_key_from_event(data);
                let Some(item) = data.get("item") else {
                    return;
                };
                match item.get("type").and_then(Value::as_str) {
                    Some("reasoning") => {
                        self.open_thinking_block(item_key, out);
                    }
                    Some("function_call") => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_0");
                        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                        let other_tool_active = self.active_block.as_ref().is_some_and(|active| {
                            active.kind == ActiveBlockKind::ToolUse && active.item_key != item_key
                        });
                        // 并行工具调用交错到来或 `Read` 需要收尾清洗 `pages: ""` 时，
                        // 先按 `item_key` 独立缓冲，避免把参数碎片错拼到另一个 tool_use 块里。
                        if other_tool_active || name == "Read" {
                            let key = item_key.unwrap_or_else(|| call_id.to_owned());
                            if !self.buffered_tool_calls.contains_key(&key) {
                                self.buffered_tool_order.push(key.clone());
                            }
                            self.buffered_tool_calls.insert(
                                key,
                                BufferedToolCall {
                                    call_id: call_id.to_owned(),
                                    name: name.to_owned(),
                                    args: String::new(),
                                    completed: false,
                                },
                            );
                        } else {
                            self.open_tool_use_block(item_key, call_id, name, out);
                        }
                    }
                    _ => {}
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let delta = data
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if delta.is_empty() {
                    return;
                }
                let item_key = Self::item_key_from_event(data);
                if let Some(ref key) = item_key {
                    self.emitted_delta_items.insert(key.clone(), true);
                }
                let index = self.open_thinking_block(item_key, out);
                out.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": { "type": "thinking_delta", "thinking": delta }
                    }),
                ));
            }
            "response.output_text.delta" | "response.refusal.delta" => {
                let delta = data
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if delta.is_empty() {
                    return;
                }
                let item_key = Self::item_key_from_event(data);
                if let Some(ref key) = item_key {
                    self.emitted_delta_items.insert(key.clone(), true);
                }
                let index = self.open_text_block(item_key, out);
                out.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": { "type": "text_delta", "text": delta }
                    }),
                ));
            }
            "response.function_call_arguments.delta" => {
                let delta = data
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if delta.is_empty() {
                    return;
                }
                let item_key = Self::item_key_from_event(data);
                if let Some(ref key) = item_key {
                    if let Some(buffered) = self.buffered_tool_calls.get_mut(key) {
                        buffered.args.push_str(delta);
                        return;
                    }
                }
                let matches_active_tool = self.active_block.as_ref().is_some_and(|active| {
                    active.kind == ActiveBlockKind::ToolUse
                        && (item_key.is_none()
                            || active.item_key.is_none()
                            || active.item_key == item_key)
                });
                if matches_active_tool {
                    if let Some(ref key) = item_key {
                        self.emitted_delta_items.insert(key.clone(), true);
                    }
                    let index = self.active_block.as_ref().unwrap().index;
                    out.push(format_sse(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": index,
                            "delta": { "type": "input_json_delta", "partial_json": delta }
                        }),
                    ));
                    return;
                }
                if self
                    .active_block
                    .as_ref()
                    .is_some_and(|active| active.kind == ActiveBlockKind::ToolUse)
                {
                    if let Some(key) = item_key {
                        self.buffered_tool_order.push(key.clone());
                        self.buffered_tool_calls.insert(
                            key,
                            BufferedToolCall {
                                call_id: "call_0".into(),
                                name: String::new(),
                                args: delta.to_owned(),
                                completed: false,
                            },
                        );
                        return;
                    }
                }
                if let Some(ref key) = item_key {
                    self.emitted_delta_items.insert(key.clone(), true);
                }
                let index = self.open_tool_use_block(item_key, "call_0", "", out);
                out.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": { "type": "input_json_delta", "partial_json": delta }
                    }),
                ));
            }
            "response.output_item.done" => {
                let item_key = Self::item_key_from_event(data);
                let had_deltas = item_key
                    .as_ref()
                    .and_then(|key| self.emitted_delta_items.get(key))
                    .copied()
                    .unwrap_or(false);
                let Some(item) = data.get("item") else {
                    self.close_active_block(out);
                    self.drain_completed_buffered_tool_calls(out);
                    return;
                };
                match item.get("type").and_then(Value::as_str) {
                    Some("reasoning") => {
                        let summary_text = reasoning_summary_text(item);
                        let signature = encode_openai_reasoning_item(item);
                        if !had_deltas && !summary_text.is_empty() {
                            let index = self.open_thinking_block(item_key.clone(), out);
                            out.push(format_sse(
                                "content_block_delta",
                                &json!({
                                    "type": "content_block_delta",
                                    "index": index,
                                    "delta": { "type": "thinking_delta", "thinking": summary_text }
                                }),
                            ));
                        }
                        if let Some(signature) = signature {
                            let index = self.open_thinking_block(item_key, out);
                            out.push(format_sse(
                                "content_block_delta",
                                &json!({
                                    "type": "content_block_delta",
                                    "index": index,
                                    "delta": { "type": "signature_delta", "signature": signature }
                                }),
                            ));
                        }
                        self.close_active_block(out);
                        self.drain_completed_buffered_tool_calls(out);
                    }
                    Some("message") => {
                        if let Some(parts) = item.get("content").and_then(Value::as_array) {
                            if !had_deltas {
                                for part in parts {
                                    let text = match part.get("type").and_then(Value::as_str) {
                                        Some("output_text") => output_text_with_url_citations(part),
                                        Some("refusal") => part
                                            .get("refusal")
                                            .and_then(Value::as_str)
                                            .filter(|t| !t.is_empty())
                                            .map(str::to_owned),
                                        _ => None,
                                    };
                                    if let Some(text) = text.filter(|t| !t.is_empty()) {
                                        let index = self.open_text_block(item_key.clone(), out);
                                        out.push(format_sse(
                                            "content_block_delta",
                                            &json!({
                                                "type": "content_block_delta",
                                                "index": index,
                                                "delta": { "type": "text_delta", "text": text }
                                            }),
                                        ));
                                    }
                                }
                            } else {
                                for part in parts {
                                    if part.get("type").and_then(Value::as_str)
                                        == Some("output_text")
                                    {
                                        if let Some(suffix) = trailing_url_citations_delta(part) {
                                            let index = self.open_text_block(item_key.clone(), out);
                                            out.push(format_sse(
                                                "content_block_delta",
                                                &json!({
                                                    "type": "content_block_delta",
                                                    "index": index,
                                                    "delta": {
                                                        "type": "text_delta",
                                                        "text": suffix
                                                    }
                                                }),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        self.close_active_block(out);
                        self.drain_completed_buffered_tool_calls(out);
                    }
                    Some("function_call") => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_0");
                        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                        let done_args = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty());

                        let matches_active_tool =
                            self.active_block.as_ref().is_some_and(|active| {
                                active.kind == ActiveBlockKind::ToolUse
                                    && (item_key.is_none()
                                        || active.item_key.is_none()
                                        || active.item_key == item_key)
                            });
                        if matches_active_tool {
                            let index = self.active_block.as_ref().unwrap().index;
                            if !had_deltas {
                                let args = sanitize_anthropic_tool_use_input_json(
                                    name,
                                    done_args.unwrap_or("{}"),
                                );
                                out.push(format_sse(
                                    "content_block_delta",
                                    &json!({
                                        "type": "content_block_delta",
                                        "index": index,
                                        "delta": {
                                            "type": "input_json_delta",
                                            "partial_json": args
                                        }
                                    }),
                                ));
                            }
                            self.close_active_block(out);
                            self.drain_completed_buffered_tool_calls(out);
                            return;
                        }

                        let key = item_key.unwrap_or_else(|| call_id.to_owned());
                        let other_tool_active = self
                            .active_block
                            .as_ref()
                            .is_some_and(|active| active.kind == ActiveBlockKind::ToolUse);
                        if other_tool_active {
                            if !self.buffered_tool_calls.contains_key(&key) {
                                self.buffered_tool_order.push(key.clone());
                            }
                            let entry = self.buffered_tool_calls.entry(key).or_insert_with(|| {
                                BufferedToolCall {
                                    call_id: call_id.to_owned(),
                                    name: name.to_owned(),
                                    args: String::new(),
                                    completed: false,
                                }
                            });
                            entry.call_id = call_id.to_owned();
                            entry.name = name.to_owned();
                            if let Some(args) = done_args {
                                entry.args = args.to_owned();
                            }
                            entry.completed = true;
                            return;
                        }

                        let buffered = self.buffered_tool_calls.remove(&key);
                        self.buffered_tool_order.retain(|existing| existing != &key);
                        let final_args = done_args
                            .map(str::to_owned)
                            .or_else(|| {
                                buffered
                                    .map(|b| b.args)
                                    .filter(|args| !args.trim().is_empty())
                            })
                            .unwrap_or_else(|| "{}".to_owned());
                        self.emit_complete_tool_use(call_id, name, &final_args, out);
                        self.drain_completed_buffered_tool_calls(out);
                    }
                    Some("web_search_call") => {
                        self.ensure_message_start(out);
                        self.close_active_block(out);
                        let ordinal = self.web_search_seen;
                        self.web_search_seen += 1;
                        let limit_exceeded = self
                            .max_web_search_uses
                            .is_some_and(|limit| ordinal >= limit);
                        if let Ok(converted) = responses_to_anthropic_with_web_search_options(
                            json!({
                                "id": self.message_id,
                                "model": self.model,
                                "status": "completed",
                                "output": [item]
                            }),
                            self.web_search_name.as_deref(),
                            if limit_exceeded { Some(0) } else { Some(1) },
                        ) {
                            if !limit_exceeded {
                                self.web_search_count += 1;
                            }
                            if let Some(blocks) = converted.get("content").and_then(Value::as_array)
                            {
                                for block in blocks {
                                    let idx = self.next_block_index;
                                    if emit_anthropic_content_block_sse(block, idx, out) {
                                        self.next_block_index += 1;
                                    }
                                }
                            }
                        }
                        self.drain_completed_buffered_tool_calls(out);
                    }
                    _ => {
                        self.close_active_block(out);
                        self.drain_completed_buffered_tool_calls(out);
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                self.ensure_message_start(out);
                self.close_active_block(out);
                self.flush_all_buffered_tool_calls(out);
                let resp = data.get("response").unwrap_or(data);
                let status = resp.get("status").and_then(Value::as_str).or(Some(
                    if kind == "response.incomplete" {
                        "incomplete"
                    } else {
                        "completed"
                    },
                ));
                let incomplete_reason = resp
                    .pointer("/incomplete_details/reason")
                    .and_then(Value::as_str);
                let stop_reason =
                    map_responses_stop_reason(status, self.has_tool_use, incomplete_reason)
                        .unwrap_or("end_turn");
                let mut usage = build_anthropic_usage_from_responses(resp.get("usage"));
                if self.web_search_count > 0 {
                    usage["server_tool_use"] = json!({
                        "web_search_requests": self.web_search_count
                    });
                }
                out.push(format_sse(
                    "message_delta",
                    &json!({
                        "type": "message_delta",
                        "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                        "usage": usage
                    }),
                ));
                out.push(format_sse(
                    "message_stop",
                    &json!({ "type": "message_stop" }),
                ));
                self.message_stopped = true;
            }
            "response.failed" | "error" => {
                self.close_active_block(out);
                let message = data
                    .pointer("/response/error/message")
                    .or_else(|| data.pointer("/error/message"))
                    .or_else(|| data.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("The upstream Responses stream reported an error.");
                out.push(format_sse(
                    "error",
                    &json!({
                        "type": "error",
                        "error": { "type": "api_error", "message": message }
                    }),
                ));
                self.message_stopped = true;
            }
            _ => {}
        }
    }

    fn finish(&mut self, out: &mut Vec<Bytes>) {
        if self.message_stopped {
            return;
        }
        self.ensure_message_start(out);
        self.close_active_block(out);
        self.flush_all_buffered_tool_calls(out);
        let stop_reason = if self.has_tool_use {
            "tool_use"
        } else {
            "end_turn"
        };
        out.push(format_sse(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                "usage": { "input_tokens": 0, "output_tokens": 0 }
            }),
        ));
        out.push(format_sse(
            "message_stop",
            &json!({ "type": "message_stop" }),
        ));
        self.message_stopped = true;
    }
}

fn parse_sse_frame(frame: &str) -> (Option<&str>, Option<String>) {
    let mut event_name: Option<&str> = None;
    let mut data_lines = Vec::new();
    for line in frame.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(ev) = strip_sse_field(line, "event") {
            event_name = Some(ev);
        } else if let Some(d) = strip_sse_field(line, "data") {
            data_lines.push(d);
        }
    }
    let payload = if data_lines.is_empty() {
        None
    } else {
        Some(data_lines.join("\n"))
    };
    (event_name, payload)
}

/// 将 OpenAI Responses API 的 SSE 字节流转换为 Anthropic Messages 的 SSE 字节流，
/// 并经过 `hold_block_stops_until_next_event` 与原生 Anthropic 时序对齐，
/// 避免 Claude Code 在 `message_delta` 之前把缓存命中记成 0。
#[cfg(test)]
pub(crate) fn create_anthropic_sse_stream_from_responses<E>(
    upstream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    model: String,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    E: std::error::Error + Send + 'static,
{
    create_anthropic_sse_stream_from_responses_with_options(upstream, model, None, None)
}

pub(crate) fn create_anthropic_sse_stream_from_responses_with_options<E>(
    upstream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    model: String,
    web_search_name: Option<String>,
    max_web_search_uses: Option<u64>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    E: std::error::Error + Send + 'static,
{
    let raw = async_stream::stream! {
        futures::pin_mut!(upstream);
        let mut buffer = SseBuffer::new();
        let mut state =
            ResponsesToAnthropicState::new(model, web_search_name, max_web_search_uses);

        while let Some(chunk) = upstream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(_) => {
                    let mut out = Vec::new();
                    state.close_active_block(&mut out);
                    for frame in out {
                        yield Ok(frame);
                    }
                    yield Ok(format_sse(
                        "error",
                        &json!({
                            "type": "error",
                            "error": { "type": "api_error", "message": "the relay closed the connection" }
                        }),
                    ));
                    return;
                }
            };
            if buffer.try_push_bytes(&chunk).is_err() {
                let mut out = Vec::new();
                state.close_active_block(&mut out);
                for frame in out {
                    yield Ok(frame);
                }
                yield Ok(format_sse(
                    "error",
                    &json!({
                        "type": "error",
                        "error": { "type": "api_error", "message": "upstream SSE event exceeded size limit" }
                    }),
                ));
                return;
            }
            while let Some(frame) = buffer.next_block() {
                let (event_name, payload) = parse_sse_frame(frame);
                let Some(payload) = payload else {
                    continue;
                };
                if payload.trim() == "[DONE]" {
                    let mut out = Vec::new();
                    state.finish(&mut out);
                    for bytes in out {
                        yield Ok(bytes);
                    }
                    return;
                }
                let Ok(value) = serde_json::from_str::<Value>(&payload) else {
                    continue;
                };
                let mut out = Vec::new();
                state.handle_event(event_name, &value, &mut out);
                for bytes in out {
                    yield Ok(bytes);
                }
                if state.message_stopped {
                    return;
                }
            }
        }

        let tail = buffer.take_tail();
        if !tail.trim().is_empty() {
            let (event_name, payload) = parse_sse_frame(&tail);
            if let Some(payload) = payload {
                if payload.trim() != "[DONE]" {
                    if let Ok(value) = serde_json::from_str::<Value>(&payload) {
                        let mut out = Vec::new();
                        state.handle_event(event_name, &value, &mut out);
                        for bytes in out {
                            yield Ok(bytes);
                        }
                    }
                }
            }
        }

        let mut out = Vec::new();
        state.finish(&mut out);
        for bytes in out {
            yield Ok(bytes);
        }
    };
    hold_block_stops_until_next_event(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_anthropic_request_with_reasoning_clamp_and_encrypted_content() {
        let converted = to_responses(json!({
            "model": "gpt-5.3-codex",
            "max_tokens": 2048,
            "temperature": 0.7,
            "stream": true,
            "thinking": { "type": "enabled", "budget_tokens": 16000 },
            "output_config": { "effort": "max" },
            "system": "Be concise.",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(converted.body["model"], "gpt-5.3-codex");
        assert_eq!(converted.body["max_output_tokens"], 2048);
        assert!(converted.body.get("temperature").is_none());
        assert_eq!(converted.body["store"], false);
        assert!(converted.body["include"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == REASONING_ENCRYPTED_CONTENT));
    }

    #[test]
    fn disabled_thinking_strips_or_zeroes_reasoning_and_keeps_temperature() {
        let converted = to_responses(json!({
            "model": "gpt-5.4",
            "max_tokens": 1024,
            "temperature": 0.4,
            "thinking": { "type": "disabled" },
            "output_config": { "effort": "high" },
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(converted.body["temperature"], 0.4);
        let effort = converted
            .body
            .pointer("/reasoning/effort")
            .and_then(Value::as_str);
        assert!(matches!(effort, None | Some("none")));
    }

    #[tokio::test]
    async fn streams_reasoning_text_and_tool_use_from_responses_sse_to_anthropic_sse() {
        let raw = concat!(
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-5.3-codex\"}}\n\n",
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"rs_1\",\"type\":\"reasoning\",\"summary\":[]}}\n\n",
            "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs_1\",\"output_index\":0,\"delta\":\"Planning\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"rs_1\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Planning\"}],\"encrypted_content\":\"enc123\"}}\n\n",
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":1,\"delta\":\"Hello\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hello\"}]}}\n\n",
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":2,\"item\":{\"id\":\"fc_1\",\"call_id\":\"call_1\",\"type\":\"function_call\",\"name\":\"read_file\"}}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":2,\"delta\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"id\":\"fc_1\",\"call_id\":\"call_1\",\"type\":\"function_call\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":100,\"output_tokens\":25,\"input_tokens_details\":{\"cached_tokens\":40}}}}\n\n"
        );
        let input = futures::stream::iter(vec![Ok::<Bytes, std::io::Error>(Bytes::from(raw))]);
        let chunks: Vec<Bytes> =
            create_anthropic_sse_stream_from_responses(input, "gpt-5.3-codex".into())
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .map(Result::unwrap)
                .collect();
        let joined = String::from_utf8(chunks.concat()).unwrap();
        assert!(joined.contains("event: message_start"));
        assert!(joined.contains("\"thinking_delta\""));
        assert!(joined.contains("\"signature_delta\""));
        assert!(joined.contains("\"type\":\"text_delta\""));
        assert!(joined.contains("\"text\":\"Hello\""));
        assert!(joined.contains("\"type\":\"tool_use\""));
        assert!(joined.contains("\"input_json_delta\""));
        assert!(joined.contains("\"stop_reason\":\"tool_use\""));
        assert!(joined.contains("\"cache_read_input_tokens\":40"));
        assert!(joined.contains("event: message_stop"));
    }

    #[tokio::test]
    async fn upstream_404_invalidates_protocol_cache_without_retrying() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::sync::broadcast;

        use crate::{
            protocol_cache::{self, CachedVerdict, EndpointKind},
            tool_credentials::ToolModelRoute,
        };

        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new().route(
            "/v1/responses",
            axum::routing::post(move || {
                let c = counter.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({ "error": { "message": "not found" } })),
                    )
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let model = "gpt-5.3-codex";
        protocol_cache::record(
            &origin,
            "default",
            model,
            EndpointKind::OpenAiResponses,
            CachedVerdict::Accepted,
        );
        assert_eq!(
            protocol_cache::lookup(&origin, "default", model).openai_responses,
            Some(CachedVerdict::Accepted)
        );

        let credential = ToolCredential {
            api_key: "sk-upstream".into(),
            origin: origin.clone(),
            model_id: model.into(),
            local_gateway_token: Some("ycg-local".into()),
            codex_transport: None,
            claude_transport: Some(
                super::super::ClaudeTransport::ResponsesBridge
                    .credential_value()
                    .into(),
            ),
            workbuddy_transport: None,
            models: vec![ToolModelRoute {
                model_id: model.into(),
                billing_group: "default".into(),
                api_key: "sk-upstream".into(),
                origin: origin.clone(),
                claude_transport: Some(
                    super::super::ClaudeTransport::ResponsesBridge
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

        let response = forward(
            &state,
            &credential,
            &Vec::new(),
            None,
            json!({
                "model": model,
                "max_tokens": 256,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            protocol_cache::lookup(&origin, "default", model).openai_responses,
            None
        );
    }

    #[test]
    fn prompt_cache_key_is_derived_after_conversion_and_effort_clamping_supports_max_ultra_and_non_openai(
    ) {
        // GPT-6.2/6.3 转换后会把 system 提升为 leading developer，因此 prompt_cache_key
        // 必须在转换后派生：两轮相同系统提示（即使没有 tools）得出相同非空 key，不同系统提示隔离。
        let turn1 = to_responses(json!({
            "model": "gpt-6.2-astra",
            "max_tokens": 1024,
            "system": "You are an engineer.",
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "output_config": {"effort": "max"},
            "messages": [{"role": "user", "content": "step 1"}]
        }))
        .unwrap();
        let turn2 = to_responses(json!({
            "model": "gpt-6.2-astra",
            "max_tokens": 1024,
            "system": "You are an engineer.",
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "output_config": {"effort": "ultra"},
            "messages": [
                {"role": "user", "content": "step 1"},
                {"role": "assistant", "content": "done"},
                {"role": "user", "content": "step 2"}
            ]
        }))
        .unwrap();
        let different_sys = to_responses(json!({
            "model": "gpt-6.2-astra",
            "max_tokens": 1024,
            "system": "Different persona.",
            "messages": [{"role": "user", "content": "step 1"}]
        }))
        .unwrap();

        let k1 = turn1.body["prompt_cache_key"].as_str().expect("cache key");
        let k2 = turn2.body["prompt_cache_key"].as_str().expect("cache key");
        let k3 = different_sys.body["prompt_cache_key"]
            .as_str()
            .expect("cache key");
        assert!(!k1.is_empty());
        assert_eq!(k1, k2, "prompt_cache_key must stay stable across turns");
        assert_ne!(k1, k3, "different system prompt must isolate cache key");

        // gpt-6-astra 支持 max，ultra 向下夹紧到 max（不能删掉 reasoning）。
        let astra_max = to_responses(json!({
            "model": "gpt-6-astra",
            "max_tokens": 1024,
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "output_config": {"effort": "max"},
            "messages": [{"role": "user", "content": "step 1"}]
        }))
        .unwrap();
        let astra_ultra = to_responses(json!({
            "model": "gpt-6-astra",
            "max_tokens": 1024,
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "output_config": {"effort": "ultra"},
            "messages": [{"role": "user", "content": "step 1"}]
        }))
        .unwrap();
        assert_eq!(astra_max.body["reasoning"]["effort"], "max");
        assert_eq!(astra_ultra.body["reasoning"]["effort"], "max");

        // 非 OpenAI 推理模型（如 gemini-3.1-pro）也能拿到夹紧后的 reasoning.effort。
        let gemini = to_responses(json!({
            "model": "gemini-3.1-pro",
            "max_tokens": 1024,
            "thinking": {"type": "enabled", "budget_tokens": 16000},
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(gemini.body["reasoning"]["effort"], "high");

        // 客户端原模型支持默认 adaptive thinking（如 claude-sonnet-5）且省略 thinking 时，不降档。
        let adaptive = to_responses_with_client_model(
            json!({
                "model": "gpt-6-astra",
                "max_tokens": 1024,
                "output_config": {"effort": "max"},
                "messages": [{"role": "user", "content": "hi"}]
            }),
            Some("claude-sonnet-5"),
        )
        .unwrap();
        assert_eq!(adaptive.body["reasoning"]["effort"], "max");
    }

    #[tokio::test]
    async fn streams_parallel_tools_read_sanitization_reasoning_content_web_search_and_citations() {
        let raw = concat!(
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_p\",\"model\":\"gpt-5.4\"}}\n\n",
            // reasoning 只有 plaintext content（没有 summary）
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"rs_p\",\"type\":\"reasoning\",\"content\":[{\"type\":\"reasoning_text\",\"text\":\"deep check\"}]}}\n\n",
            // hosted web_search_call
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"ws_1\",\"type\":\"web_search_call\",\"status\":\"completed\",\"action\":{\"type\":\"search\",\"query\":\"rust lang\",\"sources\":[{\"type\":\"url\",\"url\":\"https://rust-lang.org\",\"title\":\"Rust\"}]}}}\n\n",
            // 带 url_citation 的流式正文
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":2,\"delta\":\"Rust is fast.\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"Rust is fast.\",\"annotations\":[{\"type\":\"url_citation\",\"url\":\"https://rust-lang.org\",\"title\":\"Rust\",\"start_index\":0,\"end_index\":4}]}]}}\n\n",
            // 两个交错的并行工具调用，其中第二个是 Read 带空 pages: ""
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":3,\"item\":{\"id\":\"fc_1\",\"call_id\":\"call_1\",\"type\":\"function_call\",\"name\":\"grep\"}}\n\n",
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":4,\"item\":{\"id\":\"fc_2\",\"call_id\":\"call_2\",\"type\":\"function_call\",\"name\":\"Read\"}}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":3,\"delta\":\"{\\\"q\\\":\"}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_2\",\"output_index\":4,\"delta\":\"{\\\"file_path\\\":\\\"/tmp/a.rs\\\",\\\"pages\\\":\\\"\\\"}\"}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":3,\"delta\":\"\\\"fn\\\"}\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":4,\"item\":{\"id\":\"fc_2\",\"call_id\":\"call_2\",\"type\":\"function_call\",\"name\":\"Read\",\"arguments\":\"{\\\"file_path\\\":\\\"/tmp/a.rs\\\",\\\"pages\\\":\\\"\\\"}\"}}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":3,\"item\":{\"id\":\"fc_1\",\"call_id\":\"call_1\",\"type\":\"function_call\",\"name\":\"grep\",\"arguments\":\"{\\\"q\\\":\\\"fn\\\"}\"}}\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_p\",\"status\":\"completed\",\"usage\":{\"input_tokens\":50,\"output_tokens\":20,\"input_tokens_details\":{\"cached_tokens\":30}}}}\n\n"
        );
        let input = futures::stream::iter(vec![Ok::<Bytes, std::io::Error>(Bytes::from(raw))]);
        let chunks: Vec<Bytes> = create_anthropic_sse_stream_from_responses_with_options(
            input,
            "gpt-5.4".into(),
            Some("web_search".into()),
            Some(3),
        )
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();

        // 解析每一帧，验证顺序、并行工具隔离、Read 清洗、reasoning.content、web_search 与引用。
        let frames: Vec<Value> = chunks
            .iter()
            .filter_map(|b| std::str::from_utf8(b).ok())
            .flat_map(|s| s.split("\n\n"))
            .filter_map(|frame| {
                let (_, payload) = parse_sse_frame(frame);
                payload.and_then(|p| serde_json::from_str::<Value>(&p).ok())
            })
            .collect();

        // 1. reasoning.content 明文被保留
        assert!(frames.iter().any(|f| {
            f["type"] == "content_block_delta"
                && f["delta"]["type"] == "thinking_delta"
                && f["delta"]["thinking"] == "deep check"
        }));
        // 2. hosted web_search_call 产出了 server_tool_use + web_search_tool_result + usage 计数
        assert!(frames.iter().any(|f| {
            f["type"] == "content_block_start" && f["content_block"]["type"] == "server_tool_use"
        }));
        assert!(frames.iter().any(|f| {
            f["type"] == "content_block_start"
                && f["content_block"]["type"] == "web_search_tool_result"
        }));
        let msg_delta = frames
            .iter()
            .find(|f| f["type"] == "message_delta")
            .expect("message_delta");
        assert_eq!(
            msg_delta["usage"]["server_tool_use"]["web_search_requests"],
            1
        );
        assert_eq!(msg_delta["usage"]["cache_read_input_tokens"], 30);

        // 3. url_citation 来源链接追加在文本流末尾
        let all_text: String = frames
            .iter()
            .filter(|f| f["type"] == "content_block_delta" && f["delta"]["type"] == "text_delta")
            .filter_map(|f| f["delta"]["text"].as_str())
            .collect();
        assert!(all_text.contains("Rust is fast."));
        assert!(all_text.contains("https://rust-lang.org"), "{all_text}");

        // 4. 并行工具调用未串台：按 index 汇总每个 tool_use 的 JSON 均可独立解析，且 Read 去掉了空 pages
        let mut tool_names: HashMap<u64, String> = HashMap::new();
        let mut tool_jsons: HashMap<u64, String> = HashMap::new();
        for f in &frames {
            if f["type"] == "content_block_start" && f["content_block"]["type"] == "tool_use" {
                let idx = f["index"].as_u64().unwrap();
                tool_names.insert(idx, f["content_block"]["name"].as_str().unwrap().to_owned());
            } else if f["type"] == "content_block_delta" && f["delta"]["type"] == "input_json_delta"
            {
                let idx = f["index"].as_u64().unwrap();
                if tool_names.contains_key(&idx) {
                    tool_jsons
                        .entry(idx)
                        .or_default()
                        .push_str(f["delta"]["partial_json"].as_str().unwrap());
                }
            }
        }
        assert_eq!(tool_names.len(), 2, "{tool_names:?}");
        for (idx, name) in &tool_names {
            let parsed: Value = serde_json::from_str(&tool_jsons[idx]).expect("valid tool JSON");
            if name == "grep" {
                assert_eq!(parsed, json!({"q": "fn"}));
            } else if name == "Read" {
                assert_eq!(parsed, json!({"file_path": "/tmp/a.rs"}));
                assert!(parsed.get("pages").is_none());
            } else {
                panic!("unexpected tool {name}");
            }
        }
    }

    #[test]
    fn json_fallback_sse_preserves_cache_usage_redacted_thinking_and_web_search_blocks() {
        let events = anthropic_message_to_sse_events(&json!({
            "id": "msg_fb",
            "model": "gpt-5.4",
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 100,
                "output_tokens": 12,
                "cache_read_input_tokens": 80,
                "cache_creation_input_tokens": 20
            },
            "content": [
                {"type": "redacted_thinking", "data": "opaque_blob"},
                {"type": "server_tool_use", "id": "ws_1", "name": "web_search", "input": {"query": "q"}, "caller": {"type": "direct"}},
                {"type": "web_search_tool_result", "tool_use_id": "ws_1", "content": [], "caller": {"type": "direct"}},
                {"type": "text", "text": "done"}
            ]
        }));
        let joined = String::from_utf8(events.concat()).unwrap();
        assert!(joined.contains("\"cache_read_input_tokens\":80"));
        assert!(joined.contains("\"cache_creation_input_tokens\":20"));
        assert!(joined.contains("\"type\":\"redacted_thinking\""));
        assert!(joined.contains("\"type\":\"server_tool_use\""));
        assert!(joined.contains("\"type\":\"web_search_tool_result\""));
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
            "/v1/responses",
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
                        sl.lock()
                            .await
                            .push(body.get("max_output_tokens").and_then(Value::as_u64));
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
                                    "id": "resp_ok",
                                    "model": "gpt-5.4",
                                    "status": "completed",
                                    "output": [{
                                        "type": "message",
                                        "role": "assistant",
                                        "content": [{"type": "output_text", "text": "ok"}]
                                    }],
                                    "usage": {"input_tokens": 10, "output_tokens": 2}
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
            model_id: "gpt-5.4".into(),
            local_gateway_token: Some("ycg-local".into()),
            codex_transport: None,
            claude_transport: Some(
                super::super::ClaudeTransport::ResponsesBridge
                    .credential_value()
                    .into(),
            ),
            workbuddy_transport: None,
            models: vec![ToolModelRoute {
                model_id: "gpt-5.4".into(),
                billing_group: "default".into(),
                api_key: "sk-upstream".into(),
                origin: origin.clone(),
                claude_transport: Some(
                    super::super::ClaudeTransport::ResponsesBridge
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
            axum::http::HeaderValue::from_static("cc-resp-99"),
        )];
        let response = forward(
            &state,
            &credential,
            &forwarded,
            None,
            json!({
                "model": "gpt-5.4",
                "max_tokens": 12000,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            *seen_headers.lock().await,
            vec![Some("cc-resp-99".into()), Some("cc-resp-99".into())]
        );
        assert_eq!(*seen_limits.lock().await, vec![Some(12000), Some(4000)]);
    }
}
