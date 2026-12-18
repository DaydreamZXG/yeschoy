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
    is_context_overflow, upstream_message,
};
use crate::{
    local_bridge::{
        pipeline::{
            add_session_mark, note_upstream_protocol_status, post_upstream, verified, AppHeaders,
            KeyHeader,
        },
        BridgeState,
    },
    proxy::{
        providers::{
            reasoning_bridge::encode_openai_reasoning_item,
            transform::is_openai_o_series,
            transform_responses::{
                anthropic_to_responses, anthropic_web_search_max_uses,
                anthropic_web_search_tool_name, build_anthropic_usage_from_responses,
                derive_stable_responses_prompt_cache_key, map_responses_stop_reason,
                responses_to_anthropic_with_web_search_options,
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

/// 将思考档位规整到目标模型在目录里声明支持的最近档位。
fn clamp_responses_effort(model: &str, asked: &str) -> Option<&'static str> {
    let normalized = match asked {
        "max" => "xhigh",
        other => other,
    };
    let (supported, default_level): (Vec<&str>, Option<&str>) =
        if let Some(profile) = tool_model_profile::capability_profile(model) {
            (
                profile
                    .reasoning_levels
                    .iter()
                    .map(String::as_str)
                    .collect(),
                profile.default_reasoning.as_deref(),
            )
        } else {
            let (levels, default_level) = tool_model_profile::fallback_reasoning_levels(model);
            (levels.to_vec(), default_level)
        };
    if supported.is_empty() {
        return None;
    }
    const ORDER: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];
    if let Some(exact) = ORDER
        .into_iter()
        .find(|level| *level == normalized && supported.contains(level))
    {
        return Some(exact);
    }
    let asked_rank = ORDER.iter().position(|level| *level == normalized)?;
    // 优先向下夹紧到模型支持的最高不越界档位，其次向上取最近档位或默认值。
    ORDER[..=asked_rank]
        .iter()
        .rev()
        .find(|level| supported.contains(*level))
        .copied()
        .or_else(|| {
            ORDER[asked_rank..]
                .iter()
                .find(|level| supported.contains(*level))
                .copied()
        })
        .or_else(|| default_level.and_then(|d| ORDER.into_iter().find(|level| *level == d)))
}

fn model_supports_effort_none(model: &str) -> bool {
    if let Some(profile) = tool_model_profile::capability_profile(model) {
        return profile.reasoning_levels.iter().any(|level| level == "none");
    }
    let (levels, _) = tool_model_profile::fallback_reasoning_levels(model);
    levels.contains(&"none")
}

/// Anthropic Messages 请求 → OpenAI Responses 请求。
fn to_responses(value: Value) -> Option<ConvertedRequest> {
    let model = value.get("model").and_then(Value::as_str)?.to_owned();
    let streaming = value.get("stream").and_then(Value::as_bool) == Some(true);
    let web_search_name = anthropic_web_search_tool_name(&value).map(str::to_owned);
    let max_web_search_uses = anthropic_web_search_max_uses(&value);
    let thinking_disabled =
        value.pointer("/thinking/type").and_then(Value::as_str) == Some("disabled");
    let cache_key = derive_stable_responses_prompt_cache_key(&value);

    let mut body = anthropic_to_responses(value, cache_key.as_deref(), false, false).ok()?;
    let obj = body.as_object_mut()?;

    if thinking_disabled {
        if model_supports_effort_none(&model) {
            obj.insert("reasoning".into(), json!({ "effort": "none" }));
        } else {
            obj.remove("reasoning");
        }
    } else if let Some(effort) = obj
        .get("reasoning")
        .and_then(|r| r.get("effort"))
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        match clamp_responses_effort(&model, &effort) {
            Some(clamped) => {
                if let Some(reasoning) = obj.get_mut("reasoning").and_then(Value::as_object_mut) {
                    reasoning.insert("effort".into(), json!(clamped));
                }
            }
            None => {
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
    value: Value,
) -> Response {
    let Some(converted) = to_responses(value) else {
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
    let wanted_session = crate::provider_presets::session_header(&credential.origin);
    let mut headers: AppHeaders = forwarded
        .iter()
        .filter(|(name, _)| {
            name == header::USER_AGENT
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

    if !upstream.status().is_success() {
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
        if is_context_overflow(&failed.body) {
            return context_too_long_error();
        }
        return anthropic_error(
            failed.status,
            error_type(failed.status),
            upstream_message(&failed.body),
        );
    }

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
                create_anthropic_sse_stream_from_responses(chunks, converted.model),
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
                "usage": {
                    "input_tokens": usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                    "output_tokens": 0
                }
            }
        }),
    ));

    if let Some(content) = message.get("content").and_then(Value::as_array) {
        for (index, block) in content.iter().enumerate() {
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
                }
                Some("tool_use") => {
                    let call_id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let input_str = serde_json::to_string(block.get("input").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".into());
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
                }
                _ => {}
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

struct ResponsesToAnthropicState {
    message_id: String,
    model: String,
    message_started: bool,
    message_stopped: bool,
    next_block_index: usize,
    active_block: Option<ActiveBlock>,
    has_tool_use: bool,
    emitted_delta_items: HashMap<String, bool>,
}

impl ResponsesToAnthropicState {
    fn new(model: String) -> Self {
        Self {
            message_id: "msg_responses".into(),
            model,
            message_started: false,
            message_stopped: false,
            next_block_index: 0,
            active_block: None,
            has_tool_use: false,
            emitted_delta_items: HashMap::new(),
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
                        self.open_tool_use_block(item_key, call_id, name, out);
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
                    self.emitted_delta_items.insert(key.clone(), true);
                }
                let index = if let Some(active) = &self.active_block {
                    if active.kind == ActiveBlockKind::ToolUse {
                        active.index
                    } else {
                        self.open_tool_use_block(item_key, "call_0", "", out)
                    }
                } else {
                    self.open_tool_use_block(item_key, "call_0", "", out)
                };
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
                    return;
                };
                match item.get("type").and_then(Value::as_str) {
                    Some("reasoning") => {
                        let summary_text = item
                            .get("summary")
                            .and_then(Value::as_array)
                            .map(|parts| {
                                parts
                                    .iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join("")
                            })
                            .unwrap_or_default();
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
                    }
                    Some("message") => {
                        if !had_deltas {
                            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                                for part in parts {
                                    let text = match part.get("type").and_then(Value::as_str) {
                                        Some("output_text") => {
                                            part.get("text").and_then(Value::as_str)
                                        }
                                        Some("refusal") => {
                                            part.get("refusal").and_then(Value::as_str)
                                        }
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
                            }
                        }
                        self.close_active_block(out);
                    }
                    Some("function_call") => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_0");
                        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                        let index = self.open_tool_use_block(item_key, call_id, name, out);
                        if !had_deltas {
                            let args = item
                                .get("arguments")
                                .and_then(Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("{}");
                            out.push(format_sse(
                                "content_block_delta",
                                &json!({
                                    "type": "content_block_delta",
                                    "index": index,
                                    "delta": { "type": "input_json_delta", "partial_json": args }
                                }),
                            ));
                        }
                        self.close_active_block(out);
                    }
                    _ => {
                        self.close_active_block(out);
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                self.ensure_message_start(out);
                self.close_active_block(out);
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
                let usage = build_anthropic_usage_from_responses(resp.get("usage"));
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

/// 将 OpenAI Responses API 的 SSE 字节流转换为 Anthropic Messages 的 SSE 字节流。
pub(crate) fn create_anthropic_sse_stream_from_responses<E>(
    upstream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    model: String,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    E: std::error::Error + Send + 'static,
{
    async_stream::stream! {
        futures::pin_mut!(upstream);
        let mut buffer = SseBuffer::new();
        let mut state = ResponsesToAnthropicState::new(model);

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
    }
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
}
