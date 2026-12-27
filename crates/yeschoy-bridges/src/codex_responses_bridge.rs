//! Codex 的 Responses ↔ Chat、Responses ↔ Anthropic Messages 转换：**YesChoy 的那一层**。
//!
//! Codex 只发 `/v1/responses`（CLI 0.155.1 起 `wire_api = "chat"` 已被移除），
//! 而有些渠道的上游只有 `/v1/chat/completions`，Claude 系型号的上游说的是
//! `/v1/messages`。转换本身用 vendored 的上游 proxy（`crate::proxy`），
//! **这里只放 YesChoy 特有的东西**。
//!
//! 一个型号走哪条路是接入时探出来、记在凭据里的（`CodexTransport`）：
//!
//! | 记的是 | 桥做什么 |
//! | --- | --- |
//! | `direct_responses`（默认） | 原样透传到站点的 `/v1/responses`，一个字节不碰 |
//! | `chat_bridge` | 转成 Chat 发到 `/v1/chat/completions` |
//! | `messages_bridge` | 转成 Anthropic Messages 发到 `/v1/messages` |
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
use std::sync::Arc;

use crate::{
    local_bridge::{
        pipeline::{
            add_session_mark, app_headers, credential_for, locally_authorized, native_session_id,
            note_upstream_protocol_status, post_upstream, read_body, relay, requested_model,
            verified, AppHeaders, BodyFailure, KeyHeader,
        },
        BridgeState, LocalBridgeRuntime, SharedState,
    },
    tool_credentials::{CodexTransport, ToolCredential},
};

use crate::proxy::{
    cache_injector,
    error::ProxyError,
    providers::{
        codex_chat_common::fill_gemini_thought_signature_fallback,
        codex_chat_history::{record_responses_sse_stream, CodexChatHistoryStore},
        codex_responses_arguments::dedupe_duplicate_argument_keys,
        codex_responses_sse::stamp_sequence_numbers,
        responses_late_arguments::create_late_arguments_repair_stream,
        streaming_codex_anthropic::{
            create_responses_sse_stream_from_anthropic_with_context,
            responses_sse_events_from_anthropic_message,
        },
        streaming_codex_chat::create_responses_sse_stream_from_chat_with_context,
        transform_codex_anthropic::{
            anthropic_response_to_responses_with_context, anthropic_sse_to_message_value,
            responses_request_to_anthropic, DEFAULT_CODEX_ANTHROPIC_MAX_TOKENS,
        },
        transform_codex_chat::{
            build_codex_tool_context_from_request, chat_completion_to_response_with_context,
            chat_error_to_response_error, responses_to_chat_completions_with_reasoning,
            CodexToolContext,
        },
        transform_codex_chat_gemini_schema::adapt_chat_tools_for_gemini,
        transform_codex_chat_moonshot_schema::{
            upstream_requires_ref_sibling_all_of, wrap_ref_siblings_in_chat_tools,
        },
    },
    types::OptimizerConfig,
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

    /// 流式回程：Chat 的 SSE → Responses 的 SSE（统一盖上单调递增 `sequence_number`）。
    ///
    /// 消费 `self`：上下文要交给流一直用到结束，借不出去。
    pub(crate) fn response_stream_from_chat<E>(
        self,
        stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
    where
        E: std::error::Error + Send + 'static,
    {
        stamp_sequence_numbers(create_responses_sse_stream_from_chat_with_context(
            stream,
            self.tool_context,
        ))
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
    dedupe_duplicate_argument_keys(&mut body);
    // 别名不能发给中转：中转不认识我们铸的名字。
    body["model"] = Value::String(model.to_owned());
    // 仅对需要 `reasoning_content` 的家族（DeepSeek / Kimi / Moonshot / MiMo）保留该字段，
    // 避免向严格上游（如 Mistral）发送未知字段触发 422 `extra_forbidden`。
    let preserve_reasoning = crate::tool_model_profile::preserves_chat_reasoning_content(model);
    let mut chat = responses_to_chat_completions_with_reasoning(body, None, preserve_reasoning)?;
    // Gemini 经 Chat 网关时工具参数落到只认字符串 enum 的旧字段，布尔/数值 enum 会触发 400；
    // 仅对 Gemini 模型改写，其余模型的工具定义保持逐字节不变。
    adapt_chat_tools_for_gemini(&mut chat);
    // Gemini 3+ 在 Chat 工具循环中要求当前轮第一个工具调用带 thought_signature；
    // 代理重启丢失内存缓存时补合规占位，避免 400。
    fill_gemini_thought_signature_fallback(&mut chat);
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

/// 一次 Responses 请求转成 Anthropic Messages 的结果。
///
/// 请求体和工具上下文绑在一个值里，理由和 [`Converted`] 一样：回程要按**这一次**
/// 请求里的工具对照把名字还原成 Codex 认得的形状。
pub(crate) struct ConvertedMessages {
    /// 发给站点 `/v1/messages` 的请求体。
    pub(crate) messages: Value,
    /// 客户端要的是不是流式。
    pub(crate) stream: bool,
    tool_context: CodexToolContext,
    /// 转换前的 Responses 历史长什么样：站点拒了时记进日志。
    shape: InputShape,
}

impl ConvertedMessages {
    /// 非流式回程：Anthropic 的一条 message → Responses 响应。
    pub(crate) fn response_from_message(&self, message: Value) -> Result<Value, ProxyError> {
        anthropic_response_to_responses_with_context(message, &self.tool_context)
    }

    /// 流式回程：Anthropic 的 SSE → Responses 的 SSE（统一盖上单调递增 `sequence_number`）。
    pub(crate) fn response_stream_from_messages<E>(
        self,
        stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
    where
        E: std::error::Error + Send + 'static,
    {
        stamp_sequence_numbers(create_responses_sse_stream_from_anthropic_with_context(
            stream,
            self.tool_context,
        ))
    }

    /// 客户端要的是流、站点却回了整条 message（有的网关不理会 `stream: true`）：
    /// 照样拆成 Codex 等着的那串事件，不然它会一直等到超时。
    pub(crate) fn response_events_from_message(self, message: &Value) -> Vec<Bytes> {
        responses_sse_events_from_anthropic_message(message, self.tool_context)
    }
}

/// 转出去的 Messages 请求要带缓存断点。
///
/// Anthropic 的 prompt 缓存要调用方自己标断点，而 Codex 说的是 Responses，从来不标。
/// 不标的话，每一轮的工具定义、系统提示和整段历史都按全价重算 —— 又贵又慢，
/// 而「快」正是本机转这一道的理由。断点标在哪里交给上游的注入器。
const PROMPT_CACHE: OptimizerConfig = OptimizerConfig {
    enabled: true,
    thinking_optimizer: false,
    cache_injection: true,
};

/// 目录为该模型声明的输出上限；目录未收录时退回上游默认值。
fn codex_anthropic_max_tokens(model: &str) -> u64 {
    crate::tool_model_profile::capability_profile(model)
        .and_then(|profile| profile.max_output_tokens)
        .filter(|&tokens| tokens > 0)
        .unwrap_or(DEFAULT_CODEX_ANTHROPIC_MAX_TOKENS)
}

/// 把 Codex 的 Responses 请求转成站点 `/v1/messages` 能收的 Anthropic 请求。
///
/// 转换交给上游。它会**拒绝**几种转了也发不出去的请求（最常见的一种：不能关思考
/// 的型号，上一步工具调用却没带回签名过的思考块），调用方拿到 `Err` 就退回原样
/// 透传 —— 那是这条路出现之前的行为，站点自己转。
/// 将 Responses `input` 中途（首个非 system/developer 条目之后）出现的 `developer`/`system`
/// 消息原地降级为 `user`，避免上游把中途动态指令（`<permissions instructions>`、`<cwd>`、
/// `<collaboration_mode>` 等）提升进顶层 Anthropic `system`，进而每轮破坏 Anthropic
/// KV Prefix Cache。
///
/// 若中途 `developer`/`system` 夹在未配对的 `function_call` 与 `function_call_output`
/// 之间，延后到所有未配对工具调用都收到结果后再插入，确保符合 Anthropic
/// `tool_use` 后紧邻 `tool_result` 的相邻约束。
fn demote_mid_conversation_developer_items(body: &mut Value) {
    let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    let mut seen_conversation = false;
    let mut pending_call_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut deferred: Vec<Value> = Vec::new();
    let mut rewritten: Vec<Value> = Vec::with_capacity(items.len());

    for mut item in std::mem::take(items) {
        let role = item.get("role").and_then(Value::as_str);
        let is_system_like = matches!(role, Some("system" | "developer"));

        if is_system_like {
            if !seen_conversation {
                rewritten.push(item);
                continue;
            }
            if let Some(obj) = item.as_object_mut() {
                obj.insert("role".into(), Value::String("user".into()));
            }
            if !pending_call_ids.is_empty() {
                deferred.push(item);
            } else {
                rewritten.push(item);
            }
            continue;
        }

        seen_conversation = true;
        let item_type = item.get("type").and_then(Value::as_str);
        let call_id = item
            .get("call_id")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        match item_type {
            Some("function_call" | "custom_tool_call" | "tool_search_call")
                if item.get("status").and_then(Value::as_str) != Some("incomplete") =>
            {
                if let Some(id) = call_id {
                    pending_call_ids.insert(id);
                }
            }
            Some("function_call_output" | "custom_tool_call_output" | "tool_search_output") => {
                if let Some(id) = call_id {
                    pending_call_ids.remove(&id);
                }
            }
            _ => {}
        }
        rewritten.push(item);
        if pending_call_ids.is_empty() && !deferred.is_empty() {
            rewritten.append(&mut deferred);
        }
    }
    if !deferred.is_empty() {
        rewritten.append(&mut deferred);
    }
    *items = rewritten;
}

pub(crate) fn responses_to_messages(
    mut body: Value,
    model: &str,
) -> Result<ConvertedMessages, ProxyError> {
    // 必须在转换**之前**从原始 Responses 体里抽，转换会把工具名拍平。
    let tool_context = build_codex_tool_context_from_request(&body);
    let shape = InputShape::of(&body);
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    dedupe_duplicate_argument_keys(&mut body);
    if let Some(object) = body.as_object_mut() {
        object.insert("model".into(), Value::String(model.to_owned()));
    }
    demote_mid_conversation_developer_items(&mut body);
    let mut messages = responses_request_to_anthropic(body, codex_anthropic_max_tokens(model))?;
    flatten_tool_schemas(&mut messages);
    cache_injector::inject(&mut messages, &PROMPT_CACHE);
    Ok(ConvertedMessages {
        messages,
        stream,
        tool_context,
        shape,
    })
}

/// 工具参数表最外层的这三个组合关键字，Anthropic 不收。
const TOP_LEVEL_COMBINATORS: [&str; 3] = ["allOf", "anyOf", "oneOf"];
/// 展开 `$ref`、分支套分支时最多走这么深；写成环的参数表到这里就停。
const SCHEMA_FLATTEN_DEPTH: usize = 8;

/// 把每个工具的参数表改成 Anthropic 收的样子。
///
/// Anthropic 要求工具的 `input_schema` 最外层是一张普通的对象表，不能是
/// `oneOf` / `anyOf` / `allOf`，否则整个请求回 400：
/// `tools.N.custom.input_schema: input_schema does not support oneOf, allOf, or
/// anyOf at the top level`。Codex 自带的工具没有这种写法，用户接的 MCP 工具常有
/// （Pydantic、zod 的联合类型生成出来就是）。一个工具不合规，这一轮对话整个发不
/// 出去，而且每一轮都带着同一份工具表，所以是一直发不出去。
///
/// 上游的转换只保证最外层有 `type: object`，组合关键字原样带过去，所以在这里补。
fn flatten_tool_schemas(messages: &mut Value) {
    let Some(tools) = messages.get_mut("tools").and_then(Value::as_array_mut) else {
        return;
    };
    for tool in tools {
        if let Some(schema) = tool.get_mut("input_schema") {
            if let Some(flat) = flattened_schema(schema, schema, SCHEMA_FLATTEN_DEPTH) {
                *schema = flat;
            }
        }
    }
}

/// 最外层带组合关键字的参数表，展平成一张普通的对象表；本来就不带的回 `None`。
///
/// * 字段：各分支的字段并在一起，同名的先到先得，最外层自己写的优先；
/// * 必填：`allOf` 每个分支都得满足，取并集；`anyOf` / `oneOf` 只满足一个分支就行，
///   所以只有每个分支都要的才算必填；
/// * 分支写成 `$ref` 的（指向本表的 `$defs` / `definitions`）先展开再并。
///
/// 只动最外层：字段里面再嵌套的组合 Anthropic 是收的，原样留着。展平之后模型看到的
/// 是「这些字段都可以填」，比原来宽，但参数的形状没变，工具那边照旧能认。
fn flattened_schema(schema: &Value, root: &Value, depth: usize) -> Option<Value> {
    let object = schema.as_object()?;
    if !TOP_LEVEL_COMBINATORS
        .iter()
        .any(|key| object.contains_key(*key))
    {
        return None;
    }
    let mut flat = object.clone();
    let mut properties = flat
        .remove("properties")
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    let mut required = string_list(flat.remove("required").as_ref());
    let mut relax_additional_properties = false;
    for key in TOP_LEVEL_COMBINATORS {
        let Some(Value::Array(raw_branches)) = flat.remove(key) else {
            continue;
        };
        let branches: Vec<Value> = raw_branches
            .iter()
            .filter_map(|branch| object_branch(branch, root, depth))
            .collect();
        if branches.len() < raw_branches.len() {
            relax_additional_properties = true;
        }
        let mut shared: Option<Vec<String>> = None;
        for branch in &branches {
            if branch.get("additionalProperties") != Some(&json!(false)) {
                relax_additional_properties = true;
            }
            if let Some(Value::Object(fields)) = branch.get("properties") {
                for (name, field) in fields {
                    properties
                        .entry(name.clone())
                        .or_insert_with(|| field.clone());
                }
            }
            let needs = string_list(branch.get("required"));
            if key == "allOf" {
                required.extend(needs);
            } else {
                shared = Some(match shared {
                    None => needs,
                    Some(so_far) => so_far
                        .into_iter()
                        .filter(|name| needs.contains(name))
                        .collect(),
                });
            }
        }
        required.extend(shared.unwrap_or_default());
    }
    if relax_additional_properties && flat.get("additionalProperties") == Some(&json!(false)) {
        flat.remove("additionalProperties");
    }
    let mut seen = std::collections::HashSet::new();
    required.retain(|name| properties.contains_key(name) && seen.insert(name.clone()));
    flat.insert("type".into(), json!("object"));
    flat.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        flat.insert("required".into(), json!(required));
    }
    Some(Value::Object(flat))
}

/// 解码 URI Fragment JSON Pointer 中的百分号编码（RFC 6901 §6），如 `#/$defs/My%20Type`。
fn percent_decode_pointer(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 组合里的一个分支：展开 `$ref`（支持 `%XX` URI 片段解码），分支自己又是组合的先展平。
/// 不是对象表的分支（比如 `{"type": "null"}`）没有字段可并，丢掉。
fn object_branch(branch: &Value, root: &Value, depth: usize) -> Option<Value> {
    if depth == 0 {
        return None;
    }
    let branch = match branch.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let fragment = reference.strip_prefix('#')?;
            let decoded = percent_decode_pointer(fragment);
            root.pointer(&decoded)?
        }
        None => branch,
    };
    let branch = flattened_schema(branch, root, depth - 1).unwrap_or_else(|| branch.clone());
    let fields = branch.as_object()?;
    let is_object = fields.contains_key("properties")
        || fields.get("type").and_then(Value::as_str) == Some("object");
    is_object.then_some(branch)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// 非流式响应要整体读进来才能转换。流式的不经过这里。
const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024 * 1024;

/// 起一座 Codex 桥。骨架、起停、换凭据都在 `local_bridge`。
pub fn codex_runtime(address: &'static str, prefix: &'static str) -> LocalBridgeRuntime {
    LocalBridgeRuntime::new(address, prefix, router)
}

#[derive(Clone)]
struct CodexRouterState {
    bridge: SharedState,
    history: Arc<CodexChatHistoryStore>,
}

pub(crate) fn router(state: SharedState) -> Router {
    let router_state = CodexRouterState {
        bridge: state,
        history: Arc::new(CodexChatHistoryStore::default()),
    };
    Router::new()
        .fallback(any(dispatch_route))
        .with_state(router_state)
}

async fn dispatch_route(State(state): State<CodexRouterState>, request: Request<Body>) -> Response {
    dispatch_with_history(state.bridge, state.history, request).await
}

/// 请求路径写进日志时用的标签。
///
/// 返回 `&'static str` 是这个函数存在的理由，和 Claude 桥那边同一个道理：
/// 请求路径是外部可控的，绝不能原样落进日志，而借用不到请求里的字节，
/// 类型就替我们保证了这一点 —— 能返回的只有下面这张表里的常量。
fn log_label(method: &str, path: &str) -> &'static str {
    match (method, path) {
        ("POST", "/v1/responses") => "/v1/responses",
        ("POST", "/v1/responses/compact") => "/v1/responses/compact",
        ("GET", "/v1/models") => "/v1/models",
        _ => "<other>",
    }
}

#[cfg(test)]
async fn dispatch(State(state): State<SharedState>, request: Request<Body>) -> Response {
    dispatch_with_history(state, Arc::new(CodexChatHistoryStore::default()), request).await
}

async fn dispatch_with_history(
    state: SharedState,
    history: Arc<CodexChatHistoryStore>,
    request: Request<Body>,
) -> Response {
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
        ("POST", "/v1/responses") => responses(&state, history, request).await,
        ("POST", "/v1/responses/compact") => responses_compact(&state, request).await,
        _ => error(StatusCode::NOT_FOUND, "unsupported Codex endpoint"),
    }
}

/// 这个模型在本地转不转协议、转成哪一种。
///
/// 信号来自凭据里**逐模型**的 `codex_transport`，接入时探测的结果落在那儿。
/// **默认是「不转」** —— 桥先表现得和今天的直连一模一样，转换按模型逐个打开。
/// 反过来（默认转、按模型关）会让接进桥这一步本身就可能弄坏现在能用的模型。
///
/// 原生说 Responses 的模型走这条分支原样透传，**一个字节都不碰**：它们带的是
/// 真的 `encrypted_content`，转成 Chat 再转回来等于拿我们伪造的令牌换掉真货。
pub fn transport_for(credential: &ToolCredential, model: &str) -> CodexTransport {
    let transport = credential
        .models
        .iter()
        .find(|route| route.model_id == model)
        .and_then(|route| route.codex_transport.as_deref())
        .or(credential.codex_transport.as_deref());
    // 拿枚举问，不写字面量：这个字符串是接入流程写进凭据的
    // （`CodexTransport::credential_value`），两边各写一份迟早对不上，
    // 而对不上的症状是「探测明明判了走桥，桥却一直直连」—— 静默的。
    CodexTransport::from_credential_value(transport)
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

/// Codex 远程上下文压缩端点（`POST /v1/responses/compact`）：
/// 仅对原生 `DirectResponses` 模型原样透传到中转的 `/v1/responses/compact`（响应原样返回，
/// 不做二次解析，避免误伤原生中转返回的压缩结果）；Chat / Messages 桥接模型返回 404，
/// 让 Codex 干净退回本地压缩。
async fn responses_compact(state: &BridgeState, request: Request<Body>) -> Response {
    if !codex_authorized(request.headers(), state) {
        return error(StatusCode::UNAUTHORIZED, "local token required");
    }
    let app_headers = app_headers(request.headers());
    let bytes = match read_body("codex_bridge", request).await {
        Ok(bytes) => bytes,
        Err(BodyFailure::TooLarge) => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "request too large")
        }
        Err(BodyFailure::Unreadable) => {
            return error(StatusCode::BAD_REQUEST, "request body unreadable")
        }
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
    if transport_for(&credential, &model) != CodexTransport::DirectResponses {
        return error(StatusCode::NOT_FOUND, "unsupported Codex endpoint");
    }
    let body = maybe_dedupe_direct_responses_bytes(&credential.origin, bytes, parsed.as_ref());
    forward_verbatim_to(
        state,
        &credential,
        &app_headers,
        &model,
        body,
        false,
        "/responses/compact",
    )
    .await
}

async fn responses(
    state: &BridgeState,
    history: Arc<CodexChatHistoryStore>,
    request: Request<Body>,
) -> Response {
    if !codex_authorized(request.headers(), state) {
        return error(StatusCode::UNAUTHORIZED, "local token required");
    }
    let mut app_headers = app_headers(request.headers());
    let accept_sse = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));
    let bytes = match read_body("codex_bridge", request).await {
        Ok(bytes) => bytes,
        Err(BodyFailure::TooLarge) => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "request too large")
        }
        Err(BodyFailure::Unreadable) => {
            return error(StatusCode::BAD_REQUEST, "request body unreadable")
        }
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

    let transport = transport_for(&credential, &model);
    // 最常见的一条路：原样透传、站点也不要会话标记。整段请求体用不着建树，
    // 长会话动辄几 MB，省下的是每次请求都要付的那次完整解析。
    // 仅当非官方上游的原始字节中出现 `function_call` 且确实存在重复 JSON 键时，
    // 才按「后值覆盖」合并参数避免火山方舟等严格上游永久 400；正常请求保持逐字节透传。
    if transport == CodexTransport::DirectResponses
        && crate::provider_presets::session_header(&credential.origin).is_none()
    {
        let outgoing =
            maybe_dedupe_direct_responses_bytes(&credential.origin, bytes, parsed.as_ref());
        return forward_verbatim(
            state,
            &credential,
            &app_headers,
            &model,
            outgoing,
            accept_sse,
        )
        .await;
    }
    let mut body = match parsed {
        Some(body) => body,
        None => match serde_json::from_slice::<Value>(&bytes) {
            Ok(body) => body,
            Err(_) => return error(StatusCode::BAD_REQUEST, "request body must be JSON"),
        },
    };

    // 厂商要会话标记而 Codex 这次没带：补上，后面几条路都用得着。
    add_session_mark(&mut app_headers, &credential.origin, &body);

    match transport {
        CodexTransport::DirectResponses => {
            let outgoing =
                maybe_dedupe_direct_responses_bytes(&credential.origin, bytes, Some(&body));
            return forward_verbatim(
                state,
                &credential,
                &app_headers,
                &model,
                outgoing,
                accept_sse,
            )
            .await;
        }
        CodexTransport::MessagesBridge => {
            return match responses_to_messages(body, &model) {
                Ok(converted) => {
                    forward_as_messages(state, &credential, &app_headers, &model, converted).await
                }
                // 本机转不了的请求不在这里报错：什么都还没发出去，退回站点自己转的
                // 那条路，用户看到的最多是这一轮和以前一样慢。
                Err(declined) => {
                    log::warn!(
                        "codex_bridge stage=messages_conversion_declined reason={} \
                         fallback=direct_responses",
                        declined_reason(&declined)
                    );
                    let outgoing =
                        maybe_dedupe_direct_responses_bytes(&credential.origin, bytes, None);
                    forward_verbatim(
                        state,
                        &credential,
                        &app_headers,
                        &model,
                        outgoing,
                        accept_sse,
                    )
                    .await
                }
            };
        }
        CodexTransport::ChatBridge => {}
    }

    // 跨轮工具调用恢复：按客户端会话作用域，用已记录的上一轮 function_call / reasoning /
    // thought_signature 补全 Codex 的 `previous_response_id + function_call_output` 续轮请求。
    let session_scope = native_session_id(&app_headers);
    history
        .enrich_request(&mut body, session_scope.as_deref())
        .await;

    let shape = InputShape::of(&body);
    let mut converted = match responses_to_chat(body, &model) {
        Ok(converted) => converted,
        Err(failure) => return failure.into_response(),
    };
    // Moonshot / Kimi 的 Chat Completions 接口按 draft-07 校验工具 schema，拒绝 `$ref` 带同级字段；
    // 仅对命中 Moonshot / Kimi 域名的上游把 `$ref` 移进 `allOf`，其余上游保持逐字节不变。
    if requires_moonshot_ref_sibling_all_of(&credential.origin) {
        wrap_ref_siblings_in_chat_tools(&mut converted.chat);
    }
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
    let upstream = if upstream.status().is_success() {
        upstream
    } else {
        let status =
            StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        note_upstream_protocol_status(
            "codex_bridge",
            state,
            &credential.origin,
            &model,
            status.as_u16(),
        );
        let header_request_id = upstream_request_id_header(upstream.headers());
        let Ok(failed_bytes) = to_bytes_limited(upstream, MAX_ERROR_RESPONSE_BODY_BYTES).await
        else {
            note_rejection(
                "chat",
                status.as_u16(),
                b"",
                header_request_id.as_deref(),
                Some(shape),
            );
            return error(status, "upstream error");
        };
        note_rejection(
            "chat",
            status.as_u16(),
            &failed_bytes,
            header_request_id.as_deref(),
            Some(shape),
        );
        if let Some(overflow) =
            crate::local_bridge::context_overflow::parse_context_overflow(&failed_bytes)
        {
            let limit_key = if converted.chat.get("max_completion_tokens").is_some() {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            let requested_limit = converted.chat.get(limit_key).and_then(Value::as_u64);
            if overflow.messages < overflow.maximum && requested_limit == Some(overflow.completion)
            {
                let available = overflow.maximum - overflow.messages;
                if available > 0 && available < overflow.completion {
                    converted.chat[limit_key] = json!(available);
                    match post_upstream(state, &credential, &url, &app_headers, KeyHeader::Bearer)
                        .json(&converted.chat)
                        .send_with_fallback()
                        .await
                    {
                        Ok(retry) if retry.status().is_success() => retry,
                        Ok(retry) => {
                            let retry_status = StatusCode::from_u16(retry.status().as_u16())
                                .unwrap_or(StatusCode::BAD_GATEWAY);
                            let Ok(retry_bytes) =
                                to_bytes_limited(retry, MAX_ERROR_RESPONSE_BODY_BYTES).await
                            else {
                                return error(retry_status, "upstream error");
                            };
                            if crate::local_bridge::context_overflow::is_context_overflow(
                                &retry_bytes,
                            ) {
                                return context_length_exceeded_error(&retry_bytes);
                            }
                            return passthrough_error_bytes(retry_status, retry_bytes);
                        }
                        Err(_) => return context_length_exceeded_error(&failed_bytes),
                    }
                } else {
                    return context_length_exceeded_error(&failed_bytes);
                }
            } else {
                return context_length_exceeded_error(&failed_bytes);
            }
        } else if crate::local_bridge::context_overflow::is_context_overflow(&failed_bytes) {
            return context_length_exceeded_error(&failed_bytes);
        } else {
            // 中转的原话原样转达。它比我们更清楚为什么拒绝，替它改写只会让
            // 用户拿到一句更模糊的话。
            return passthrough_error_bytes(status, failed_bytes);
        }
    };
    verified(state);
    if stream {
        let chunks = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        let events = end_at_terminal_event("chat", converted.response_stream_from_chat(chunks));
        let recorded = record_responses_sse_stream(events, history, session_scope);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(recorded))
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"));
    }
    let Ok(bytes) = to_bytes_from(upstream).await else {
        return error(StatusCode::BAD_GATEWAY, "upstream response too large");
    };
    let Ok(chat) = serde_json::from_slice::<Value>(&bytes) else {
        return error(StatusCode::BAD_GATEWAY, "upstream response was not JSON");
    };
    match converted.response_from_chat(chat) {
        Ok(value) => {
            history
                .record_response(&value, session_scope.as_deref())
                .await;
            (StatusCode::OK, axum::Json(value)).into_response()
        }
        Err(failure) => failure.into_response(),
    }
}

/// 本机转换被拒的原因，写进日志用。
///
/// 只给类别，不给上游错误里的那句话：那句话里可能拼着请求里的工具名，而这座桥的
/// 日志不记请求里的任何字节。
fn declined_reason(error: &ProxyError) -> &'static str {
    match error {
        ProxyError::InvalidRequest(_) => "invalid_request",
        ProxyError::TransformError(_) => "transform_error",
        _ => "other",
    }
}

/// 探测和真实请求用同一个版本号（`tool_activation` 探 `/v1/messages` 时发的也是它）。
const ANTHROPIC_VERSION: &str = "2023-06-01";

const MAX_ERROR_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

/// 转好的请求发到站点的 `/v1/messages`，回来的再转回 Responses。
///
/// 认证方式和接入时探测用的一致：默认 `x-api-key`，只认 Bearer 的厂商发 Bearer。
/// 换一种方式发，探测的结论就不算数了。
async fn forward_as_messages(
    state: &BridgeState,
    credential: &ToolCredential,
    app_headers: &AppHeaders,
    model: &str,
    mut converted: ConvertedMessages,
) -> Response {
    let url = format!(
        "{}/v1/messages",
        crate::provider_presets::anthropic_base(&credential.origin)
            .unwrap_or_else(|| credential.origin.clone())
    );
    let key = if crate::provider_presets::anthropic_bearer(&credential.origin) {
        KeyHeader::Bearer
    } else {
        KeyHeader::ApiKey
    };
    let mut headers = app_headers.clone();
    if crate::tool_model_profile::is_native_claude(model)
        && crate::tool_model_profile::supports_one_m_context(model)
    {
        crate::local_bridge::context_overflow::ensure_one_m_beta(&mut headers);
    }

    let upstream = post_upstream(state, credential, &url, &headers, key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&converted.messages)
        .send_with_fallback()
        .await;
    let Ok(upstream) = upstream else {
        return error(StatusCode::BAD_GATEWAY, "upstream request failed");
    };
    let upstream = if upstream.status().is_success() {
        upstream
    } else {
        let status =
            StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        note_upstream_protocol_status(
            "codex_bridge",
            state,
            &credential.origin,
            model,
            status.as_u16(),
        );
        let header_request_id = upstream_request_id_header(upstream.headers());
        let Ok(failed_bytes) = to_bytes_limited(upstream, MAX_ERROR_RESPONSE_BODY_BYTES).await
        else {
            note_rejection(
                "messages",
                status.as_u16(),
                b"",
                header_request_id.as_deref(),
                Some(converted.shape),
            );
            return error(status, "upstream error");
        };
        note_rejection(
            "messages",
            status.as_u16(),
            &failed_bytes,
            header_request_id.as_deref(),
            Some(converted.shape),
        );

        if let Some(overflow) =
            crate::local_bridge::context_overflow::parse_context_overflow(&failed_bytes)
        {
            let requested_max = converted.messages.get("max_tokens").and_then(Value::as_u64);
            let thinking_budget = converted
                .messages
                .pointer("/thinking/budget_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if overflow.messages < overflow.maximum && requested_max == Some(overflow.completion) {
                let available = overflow.maximum - overflow.messages;
                if available > thinking_budget && available < overflow.completion {
                    converted.messages["max_tokens"] = json!(available);
                    match post_upstream(state, credential, &url, &headers, key)
                        .header("anthropic-version", ANTHROPIC_VERSION)
                        .json(&converted.messages)
                        .send_with_fallback()
                        .await
                    {
                        Ok(retry) if retry.status().is_success() => retry,
                        Ok(retry) => {
                            let retry_status = StatusCode::from_u16(retry.status().as_u16())
                                .unwrap_or(StatusCode::BAD_GATEWAY);
                            let Ok(retry_bytes) =
                                to_bytes_limited(retry, MAX_ERROR_RESPONSE_BODY_BYTES).await
                            else {
                                return error(retry_status, "upstream error");
                            };
                            if crate::local_bridge::context_overflow::is_context_overflow(
                                &retry_bytes,
                            ) {
                                return context_length_exceeded_error(&retry_bytes);
                            }
                            return refusal_in_responses_shape_from_bytes(
                                retry_status,
                                &retry_bytes,
                            );
                        }
                        Err(_) => {
                            return refusal_in_responses_shape_from_bytes(status, &failed_bytes);
                        }
                    }
                } else {
                    log::info!("codex_bridge stage=messages_context_overflow counts=parsed");
                    return context_length_exceeded_error(&failed_bytes);
                }
            } else {
                log::info!("codex_bridge stage=messages_context_overflow counts=parsed");
                return context_length_exceeded_error(&failed_bytes);
            }
        } else if crate::local_bridge::context_overflow::is_context_overflow(&failed_bytes) {
            log::info!("codex_bridge stage=messages_context_overflow counts=unparsed");
            return context_length_exceeded_error(&failed_bytes);
        } else {
            return refusal_in_responses_shape_from_bytes(status, &failed_bytes);
        }
    };
    verified(state);

    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // 站点标了 SSE，或者客户端要流而站点没明说是 JSON：边收边转，不缓冲。
    // 明说是 JSON 的整段读进来，下面再按客户端要的形状给。
    if content_type.contains("text/event-stream")
        || (converted.stream && !content_type.contains("json"))
    {
        let chunks = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        return event_stream(end_at_terminal_event(
            "messages",
            converted.response_stream_from_messages(chunks),
        ));
    }

    let Ok(bytes) = to_bytes_from(upstream).await else {
        return error(StatusCode::BAD_GATEWAY, "upstream response too large");
    };
    let message = match serde_json::from_slice::<Value>(&bytes) {
        Ok(message) => message,
        // 没标类型的 SSE：站点回的其实是一条流，聚回一条 message 再转。
        Err(_) => match std::str::from_utf8(&bytes)
            .ok()
            .filter(|text| looks_like_sse(text))
            .map(anthropic_sse_to_message_value)
        {
            Some(Ok(message)) => message,
            _ => return error(StatusCode::BAD_GATEWAY, "upstream response was not JSON"),
        },
    };
    if converted.stream {
        let events = converted.response_events_from_message(&message);
        return event_stream(stamp_sequence_numbers(futures::stream::iter(
            events.into_iter().map(Ok::<Bytes, std::io::Error>),
        )));
    }
    match converted.response_from_message(message) {
        Ok(value) => (StatusCode::OK, axum::Json(value)).into_response(),
        Err(failure) => failure.into_response(),
    }
}

fn event_stream(
    events: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(events))
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"))
}

/// 转好的流发出终止事件就收尾，不再等站点关连接。
///
/// 上游的转换器在 `message_stop` 之后还会一直读到站点断开才结束；有的中转（号池、
/// 带缓冲的反代）在 `message_stop` 之后不立刻关连接，Codex 这边就一直挂着，
/// 直到连接被谁掐断 —— 账单上那一次调用早就结束了，界面却要等几分钟才动。
/// Chat 那条路在 `[DONE]` 就收尾，这里把两条路对齐。终止事件之后转换器不会再产出
/// 任何东西，提前收尾丢不掉内容；断开上游的那条连接也只是读完了的响应。
fn end_at_terminal_event(
    route: &'static str,
    events: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    let started = std::time::Instant::now();
    async_stream::stream! {
        let mut events = std::pin::pin!(events);
        while let Some(item) = events.next().await {
            let terminal = matches!(&item, Ok(event) if is_terminal_event(event));
            yield item;
            if terminal {
                log::info!(
                    "codex_bridge stage=stream_finished route={route} elapsed_ms={}",
                    started.elapsed().as_millis()
                );
                return;
            }
        }
    }
}

fn is_terminal_event(event: &[u8]) -> bool {
    let first_line = event
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    matches!(
        first_line,
        b"event: response.completed" | b"event: response.failed" | b"event: response.incomplete"
    )
}

/// 一段没标 `text/event-stream` 的响应体，开头是不是 SSE 的字段行。
fn looks_like_sse(body: &str) -> bool {
    let body = body.trim_start_matches('\u{feff}').trim_start();
    ["data:", "event:", "id:", "retry:", ":"]
        .iter()
        .any(|field| body.starts_with(field))
}

fn refusal_in_responses_shape_from_bytes(status: StatusCode, bytes: &[u8]) -> Response {
    /// 不是 JSON 的错误体（网关的 HTML、纯文本）最多带这么多回去。
    const MAX_PLAIN_REFUSAL_CHARS: usize = 1024;
    let refusal = if bytes.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        Some(serde_json::from_slice::<Value>(bytes).unwrap_or_else(|_| {
            Value::String(
                String::from_utf8_lossy(bytes)
                    .chars()
                    .take(MAX_PLAIN_REFUSAL_CHARS)
                    .collect(),
            )
        }))
    };
    (
        status,
        axum::Json(chat_error_to_response_error(refusal.as_ref())),
    )
        .into_response()
}

fn context_length_exceeded_error(bytes: &[u8]) -> Response {
    const MAX_PLAIN_REFUSAL_CHARS: usize = 1024;
    let refusal = if bytes.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        Some(serde_json::from_slice::<Value>(bytes).unwrap_or_else(|_| {
            Value::String(
                String::from_utf8_lossy(bytes)
                    .chars()
                    .take(MAX_PLAIN_REFUSAL_CHARS)
                    .collect(),
            )
        }))
    };
    let mut mapped = chat_error_to_response_error(refusal.as_ref());
    if let Some(err) = mapped.get_mut("error").and_then(Value::as_object_mut) {
        err.insert("type".into(), json!("invalid_request_error"));
        err.insert("code".into(), json!("context_length_exceeded"));
        let empty = err
            .get("message")
            .and_then(Value::as_str)
            .is_none_or(|m| m.trim().is_empty());
        if empty {
            err.insert(
                "message".into(),
                json!("Your input exceeds the context window of this model. Please adjust your input and try again."),
            );
        }
    }
    (StatusCode::BAD_REQUEST, axum::Json(mapped)).into_response()
}

fn requires_moonshot_ref_sibling_all_of(origin: &str) -> bool {
    upstream_requires_ref_sibling_all_of(origin)
        || reqwest::Url::parse(origin.trim())
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| host == "kimi.ai" || host.ends_with(".kimi.ai"))
}

fn is_official_openai_origin(origin: &str) -> bool {
    reqwest::Url::parse(origin.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| host == "api.openai.com")
}

const ORPHAN_TOOL_OUTPUT_MARKER: &str = "[tool_result without a matching tool_call]";
const MESSAGE_CONTENT_PART_TYPES: &[&str] = &["input_text", "input_image", "input_file"];

fn orphan_tool_output_content(output: Option<&Value>) -> Vec<Value> {
    let text_part = |text: String| json!({"type": "input_text", "text": text});
    match output {
        Some(Value::String(text)) if !text.is_empty() => {
            vec![text_part(format!("{ORPHAN_TOOL_OUTPUT_MARKER}\n{text}"))]
        }
        Some(Value::Array(parts)) => {
            let mut content = vec![text_part(ORPHAN_TOOL_OUTPUT_MARKER.to_string())];
            content.extend(parts.iter().map(|part| {
                let is_message_part = part
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|ty| MESSAGE_CONTENT_PART_TYPES.contains(&ty));
                if is_message_part {
                    part.clone()
                } else {
                    text_part(part.to_string())
                }
            }));
            content
        }
        Some(Value::Null | Value::String(_)) | None => {
            vec![text_part(ORPHAN_TOOL_OUTPUT_MARKER.to_string())]
        }
        Some(other) => vec![text_part(format!("{ORPHAN_TOOL_OUTPUT_MARKER}\n{other}"))],
    }
}

/// 修复非官方上游原生 Responses `input` 里缺失/空白 `call_id` 的 `function_call_output`
/// （对齐 CC Switch v4.0.59 `rewrite_xai_call_id_less_tool_outputs`）：
/// - 仅改写 `type == "function_call_output"` 且 `call_id` 缺失、`null`、空串或纯空白的条目，
///   降级为普通 `role: "user"` 消息并完整保留 `output`（含数组形式的多模态内容）；
/// - 带非空 `call_id` 的 `function_call_output`（含 `previous_response_id` 续传场景）和
///   `tool_search_output`（`execution: "server", call_id: null`）保持原样不动。
///
/// 历史正常时返回 `false`，调用方保持原始字节逐字透传。
fn repair_responses_tool_call_ids(body: &mut Value) -> bool {
    let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("function_call_output") {
            continue;
        }
        let has_call_id = item
            .get("call_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty());
        if has_call_id {
            continue;
        }
        *item = json!({
            "type": "message",
            "role": "user",
            "content": orphan_tool_output_content(item.get("output")),
        });
        changed = true;
    }
    changed
}

/// 原生 Responses 透传前的最小化请求修补（重复参数键去重 + 缺失 `call_id` 的 `function_call_output` 兼容）：
/// OpenAI 官方直接原样透传；其他上游只有在原始字节里真的出现 `function_call`（含 `function_call_output`）
/// 且解析确认确实存在重复键或空 `call_id` 时才重写，其余请求保持原字节一字不动。
fn maybe_dedupe_direct_responses_bytes(
    origin: &str,
    bytes: Bytes,
    parsed: Option<&Value>,
) -> Bytes {
    if is_official_openai_origin(origin)
        || !bytes
            .windows(b"function_call".len())
            .any(|window| window == b"function_call")
    {
        return bytes;
    }
    let mut body = match parsed {
        Some(value) => value.clone(),
        None => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => value,
            Err(_) => return bytes,
        },
    };
    let deduped = dedupe_duplicate_argument_keys(&mut body) > 0;
    let repaired_calls = repair_responses_tool_call_ids(&mut body);
    if !deduped && !repaired_calls {
        return bytes;
    }
    serde_json::to_vec(&body).map(Bytes::from).unwrap_or(bytes)
}

/// 不需要转换的模型：请求体原样发给中转的 `/v1/responses`，响应原样回来。
///
/// 原样是重点 —— 反序列化再序列化一遍会重排字段、丢掉未知字段，而
/// `encrypted_content` 这类东西正是我们不认识也不该动的。
/// 非 OpenAI 官方上游的成功 SSE 流套一层 `create_late_arguments_repair_stream`，
/// 顺序正常的事件原样发出上游字节，仅在命中 MiniMax 迟到参数或 MiMo 空身份时修补。
async fn forward_verbatim(
    state: &BridgeState,
    credential: &ToolCredential,
    app_headers: &AppHeaders,
    model: &str,
    body: Bytes,
    accept_sse: bool,
) -> Response {
    forward_verbatim_to(
        state,
        credential,
        app_headers,
        model,
        body,
        accept_sse,
        "/responses",
    )
    .await
}

async fn forward_verbatim_to(
    state: &BridgeState,
    credential: &ToolCredential,
    app_headers: &AppHeaders,
    model: &str,
    body: Bytes,
    accept_sse: bool,
    suffix: &str,
) -> Response {
    let url = format!(
        "{}{suffix}",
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
        .body(body.clone())
        .send_with_fallback()
        .await;
    match upstream {
        Ok(upstream) => {
            note_upstream_protocol_status(
                "codex_bridge",
                state,
                &credential.origin,
                model,
                upstream.status().as_u16(),
            );
            if !upstream.status().is_success() {
                let via = if suffix == "/responses/compact" {
                    "compact"
                } else {
                    "direct"
                };
                return relay_rejection(upstream, via, InputShape::of_bytes(&body)).await;
            }
            let is_sse = upstream
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
            if upstream.status().is_success()
                && is_sse
                && !is_official_openai_origin(&credential.origin)
            {
                verified(state);
                let content_type = upstream
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("text/event-stream")
                    .to_owned();
                let chunks = upstream
                    .bytes_stream()
                    .map(|chunk| chunk.map_err(std::io::Error::other));
                let repaired = create_late_arguments_repair_stream(chunks);
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, content_type)
                    .body(Body::from_stream(repaired))
                    .unwrap_or_else(|_| {
                        error(StatusCode::INTERNAL_SERVER_ERROR, "response failed")
                    });
            }
            relay(state, upstream)
        }
        Err(_) => error(StatusCode::BAD_GATEWAY, "upstream request failed"),
    }
}

/// 站点拒了原样透传的请求：错误体读进来记下线索，再原样交回应用（状态码、类型、字节都不动）。
async fn relay_rejection(
    upstream: reqwest::Response,
    via: &str,
    shape: Option<InputShape>,
) -> Response {
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let header_request_id = upstream_request_id_header(upstream.headers());
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    let Ok(bytes) = to_bytes_limited(upstream, MAX_ERROR_RESPONSE_BODY_BYTES).await else {
        note_rejection(
            via,
            status.as_u16(),
            b"",
            header_request_id.as_deref(),
            shape,
        );
        return error(status, "upstream error");
    };
    note_rejection(
        via,
        status.as_u16(),
        &bytes,
        header_request_id.as_deref(),
        shape,
    );
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(bytes))
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"))
}

async fn to_bytes_from(upstream: reqwest::Response) -> Result<Bytes, ()> {
    to_bytes_limited(upstream, MAX_RESPONSE_BODY_BYTES).await
}

async fn to_bytes_limited(upstream: reqwest::Response, max_bytes: usize) -> Result<Bytes, ()> {
    let mut chunks = upstream.bytes_stream();
    let mut collected = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| ())?;
        if collected.len() + chunk.len() > max_bytes {
            return Err(());
        }
        collected.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(collected))
}

fn passthrough_error_bytes(status: StatusCode, bytes: Bytes) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response failed"))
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

/// 站点拒掉一次请求时，日志里留给开发看的线索（「复制诊断信息」会带上本次启动以来的警告）。
///
/// 站点的原话已经原样回给了应用，用户看得见；开发缺的是另外两样：站点那边的请求号
/// （拿去站点日志里查是哪一步拒的），和这次发出去的历史长什么样。后者只数个数、
/// 不记任何内容：工具调用和结果对不上（结果找不到调用、调用没有 `call_id`）这一类
/// 错误，光看个数就能分出是哪一种。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InputShape {
    items: usize,
    calls: usize,
    outputs: usize,
    /// 没有非空 `call_id` 的调用。
    empty_call: usize,
    /// 没有非空 `call_id` 的结果。
    empty_out: usize,
    /// 结果的 `call_id` 在这次的 `input` 里找不到对应的调用。
    orphan_out: usize,
    /// 调用在这次的 `input` 里没有结果。
    unanswered: usize,
    /// 带了 `previous_response_id`：调用可能在站点那边的上一轮里，孤儿结果未必是错。
    previous: bool,
}

const TOOL_CALL_TYPES: [&str; 3] = ["function_call", "custom_tool_call", "local_shell_call"];
const TOOL_OUTPUT_TYPES: [&str; 2] = ["function_call_output", "custom_tool_call_output"];

fn kind(item: &Value) -> &str {
    item.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn call_id(item: &Value) -> Option<&str> {
    item.get("call_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

impl InputShape {
    fn of(body: &Value) -> Self {
        let previous = body
            .get("previous_response_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty());
        let Some(items) = body.get("input").and_then(Value::as_array) else {
            return Self {
                previous,
                ..Self::default()
            };
        };
        let ids_of = |types: &[&str]| {
            items
                .iter()
                .filter(|item| types.contains(&kind(item)))
                .filter_map(call_id)
                .collect::<std::collections::HashSet<_>>()
        };
        let call_ids = ids_of(&TOOL_CALL_TYPES);
        let output_ids = ids_of(&TOOL_OUTPUT_TYPES);
        let mut shape = Self {
            items: items.len(),
            previous,
            ..Self::default()
        };
        for item in items {
            let kind = kind(item);
            if TOOL_CALL_TYPES.contains(&kind) {
                shape.calls += 1;
                match call_id(item) {
                    None => shape.empty_call += 1,
                    Some(id) if !output_ids.contains(id) => shape.unanswered += 1,
                    Some(_) => {}
                }
            } else if TOOL_OUTPUT_TYPES.contains(&kind) {
                shape.outputs += 1;
                match call_id(item) {
                    None => shape.empty_out += 1,
                    Some(id) if !call_ids.contains(id) => shape.orphan_out += 1,
                    Some(_) => {}
                }
            }
        }
        shape
    }

    fn of_bytes(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice::<Value>(bytes)
            .ok()
            .map(|body| Self::of(&body))
    }

    fn line(&self) -> String {
        format!(
            "codex_bridge stage=rejected_input items={} calls={} outputs={} empty_call={} \
             empty_out={} orphan_out={} unanswered={} prev={}",
            self.items,
            self.calls,
            self.outputs,
            self.empty_call,
            self.empty_out,
            self.orphan_out,
            self.unanswered,
            u8::from(self.previous),
        )
    }
}

/// new-api 一族把请求号放在这个响应头里，错误文案末尾还会再写一遍 `(request id: …)`。
const UPSTREAM_REQUEST_ID_HEADERS: [&str; 2] = ["x-oneapi-request-id", "x-request-id"];

fn is_upstream_request_id(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn upstream_request_id_header(headers: &reqwest::header::HeaderMap) -> Option<String> {
    UPSTREAM_REQUEST_ID_HEADERS
        .iter()
        .filter_map(|name| headers.get(*name)?.to_str().ok())
        .find(|value| is_upstream_request_id(value))
        .map(str::to_owned)
}

fn upstream_request_id(header: Option<&str>, body: &[u8]) -> Option<String> {
    if let Some(id) = header.filter(|id| is_upstream_request_id(id)) {
        return Some(id.to_owned());
    }
    let text = std::str::from_utf8(body).ok()?;
    let (_, rest) = text.split_once("request id:")?;
    let id: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    is_upstream_request_id(&id).then_some(id)
}

/// 站点错误体里的 `code` / `type`：只要像个代号的（字母数字和 `_.-`），
/// 自由文本不进日志。
fn upstream_error_code(body: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<Value>(body).ok()?;
    let error = value.get("error").unwrap_or(&value);
    ["code", "type"]
        .iter()
        .filter_map(|key| error.get(*key).and_then(Value::as_str))
        .find(|code| {
            (1..=40).contains(&code.len())
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
        .map(str::to_owned)
}

/// 两行都要挤进诊断摘要每行 160 字的上限，所以拆开写、键名从简。
fn rejection_lines(
    via: &str,
    status: u16,
    body: &[u8],
    header_request_id: Option<&str>,
    shape: Option<InputShape>,
) -> Vec<String> {
    let mut first = format!("codex_bridge stage=upstream_rejected via={via} status={status}");
    if let Some(code) = upstream_error_code(body) {
        first.push_str(&format!(" code={code}"));
    }
    if let Some(id) = upstream_request_id(header_request_id, body) {
        first.push_str(&format!(" upstream_request_id={id}"));
    }
    std::iter::once(first)
        .chain(shape.map(|shape| shape.line()))
        .collect()
}

fn note_rejection(
    via: &str,
    status: u16,
    body: &[u8],
    header_request_id: Option<&str>,
    shape: Option<InputShape>,
) {
    for line in rejection_lines(via, status, body, header_request_id, shape) {
        log::warn!("{line}");
    }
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

    /// 三条分支各有一个夹具：`kimi-k3` 转成 Chat，`claude-fable-5` 转成 Messages，
    /// `gpt-5.6-sol` 原样透传；`glm-5.3` 没标过。
    fn state() -> BridgeState {
        let route = |model: &str, transport: Option<&str>| ToolModelRoute {
            model_id: model.into(),
            billing_group: "group-a".into(),
            api_key: "sk-synthetic-a".into(),
            origin: "https://yeschoy.com".into(),
            claude_transport: None,
            codex_transport: transport.map(str::to_owned),
            workbuddy_transport: None,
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
                workbuddy_transport: None,
                models: vec![
                    route("kimi-k3", Some("chat_bridge")),
                    route("gpt-5.6-sol", Some("direct_responses")),
                    route("glm-5.3", None),
                    route("claude-fable-5", Some("messages_bridge")),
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

    /// 用户接的 MCP 工具，参数表最外层是联合类型。Anthropic 对这种表回 400，
    /// 一个工具不合规整轮对话都发不出去（线上见过：`tools.18.custom.input_schema:
    /// input_schema does not support oneOf, allOf, or anyOf at the top level`）。
    #[test]
    fn tool_schemas_with_a_top_level_union_are_flattened_for_anthropic() {
        let converted = responses_to_messages(
            json!({
                "model": "claude-opus-5-5",
                "stream": true,
                "input": [{"role": "user", "content": "hi"}],
                "tools": [
                    {"type": "function", "name": "plain", "parameters": {
                        "type": "object",
                        "properties": {"cmd": {"type": "string"}},
                        "required": ["cmd"]
                    }},
                    {"type": "function", "name": "union", "description": "d", "parameters": {
                        "anyOf": [
                            {"type": "object",
                             "properties": {"path": {"type": "string"}, "mode": {"type": "string"}},
                             "required": ["path", "mode"]},
                            {"type": "object",
                             "properties": {"path": {"type": "string"}, "url": {"type": "string"}},
                             "required": ["path", "url"]}
                        ]
                    }}
                ]
            }),
            "claude-opus-5-5",
        )
        .expect("the request converts");
        let tools = converted.messages["tools"].as_array().expect("tools");
        for tool in tools {
            let schema = &tool["input_schema"];
            assert_eq!(schema["type"], "object", "{tool}");
            for key in TOP_LEVEL_COMBINATORS {
                assert!(schema.get(key).is_none(), "{key} left in {tool}");
            }
        }
        // 没毛病的工具一个字都不动。
        assert_eq!(
            tools[0]["input_schema"],
            json!({"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]})
        );
        // 联合的：字段并在一起，只有每个分支都要的才必填。
        let union = &tools[1]["input_schema"];
        let mut fields: Vec<_> = union["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        fields.sort();
        assert_eq!(fields, ["mode", "path", "url"]);
        assert_eq!(union["required"], json!(["path"]));
        assert_eq!(tools[1]["description"], "d");
    }

    #[test]
    fn all_of_branches_must_all_hold_so_their_required_fields_add_up() {
        let schema = json!({
            "description": "kept",
            "properties": {"id": {"type": "integer"}},
            "required": ["id"],
            "allOf": [
                {"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]},
                {"properties": {"b": {"type": "boolean"}, "id": {"type": "string"}}, "required": ["b"]}
            ]
        });
        let flat = flattened_schema(&schema, &schema, SCHEMA_FLATTEN_DEPTH).expect("flattened");
        assert_eq!(
            flat,
            json!({
                "description": "kept",
                "type": "object",
                // 最外层自己写的 `id` 优先，分支里同名的不覆盖它。
                "properties": {
                    "id": {"type": "integer"},
                    "a": {"type": "string"},
                    "b": {"type": "boolean"}
                },
                "required": ["id", "a", "b"]
            })
        );
    }

    /// Pydantic 生成的联合：分支是指向 `$defs` 的引用，还带一个 `null` 分支。
    #[test]
    fn referenced_and_nested_branches_are_resolved_and_non_object_branches_dropped() {
        let schema = json!({
            "$defs": {
                "ByName": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
                "ById": {"oneOf": [
                    {"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]},
                    {"type": "object", "properties": {"uuid": {"type": "string"}}, "required": ["uuid"]}
                ]}
            },
            "oneOf": [
                {"$ref": "#/$defs/ByName"},
                {"$ref": "#/$defs/ById"},
                {"type": "null"}
            ]
        });
        let flat = flattened_schema(&schema, &schema, SCHEMA_FLATTEN_DEPTH).expect("flattened");
        let mut fields: Vec<_> = flat["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        fields.sort();
        assert_eq!(fields, ["id", "name", "uuid"]);
        // 没有哪个字段是每个分支都要的。
        assert!(flat.get("required").is_none());
        assert!(flat.get("oneOf").is_none());
        // 字段里引用得到的定义还留着。
        assert!(flat.get("$defs").is_some());
    }

    #[test]
    fn schemas_without_a_top_level_combinator_are_left_alone_and_cycles_end() {
        // 嵌在字段里的组合 Anthropic 收，不动。
        let nested = json!({"type": "object", "properties": {
            "value": {"anyOf": [{"type": "string"}, {"type": "number"}]}
        }});
        assert!(flattened_schema(&nested, &nested, SCHEMA_FLATTEN_DEPTH).is_none());
        // 自己引用自己的表：不会转个没完，展平成一张空表。
        let looped = json!({"$defs": {"Loop": {"anyOf": [{"$ref": "#/$defs/Loop"}]}},
                            "anyOf": [{"$ref": "#/$defs/Loop"}]});
        let flat = flattened_schema(&looped, &looped, SCHEMA_FLATTEN_DEPTH).expect("flattened");
        assert_eq!(flat["type"], "object");
        assert_eq!(flat["properties"], json!({}));
        assert!(flat.get("anyOf").is_none());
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
        use CodexTransport::{ChatBridge, DirectResponses, MessagesBridge};
        let mut state = state();
        let transport = |state: &BridgeState, model| transport_for(&state.credential, model);
        assert_eq!(transport(&state, "kimi-k3"), ChatBridge);
        assert_eq!(transport(&state, "claude-fable-5"), MessagesBridge);
        assert_eq!(transport(&state, "gpt-5.6-sol"), DirectResponses);
        // 没标过的模型：不转。
        assert_eq!(transport(&state, "glm-5.3"), DirectResponses);
        // 账号里有、目录和路由表里都还没有的模型：也不转。
        assert_eq!(transport(&state, "brand-new-model"), DirectResponses);
        // 凭据里是这一版不认识的值（比如被更新的版本写过）：不转，不猜。
        state.credential.models[0].codex_transport = Some("some_future_bridge".into());
        assert_eq!(transport(&state, "kimi-k3"), DirectResponses);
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
            )
            .route("/v1/messages", axum::routing::post(record("/v1/messages")));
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

    /// 线上 413 的回归：Codex 每一轮都把历史里的图片以 base64 内联重发，一段对话
    /// 攒到十几张截图请求体就过 32 MiB，而上下文才用了两成多。以前本机按字节拒成
    /// `413 request too large`，Codex 按 token 压缩、永远等不到压缩，于是每轮都失败。
    /// 现在本机上限放到 512 MiB，这种请求原样交给站点。
    #[tokio::test]
    async fn an_image_heavy_request_past_32_mib_still_reaches_the_station() {
        // 站点要先把请求体读完再回：不读就回、随即关连接的话，本机还在上传，
        // 会把这当成连接中断回 502，测的就不是上限了。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut seen) = tokio::sync::mpsc::unbounded_channel();
        // kimi-k3 在夹具里记的是 chat_bridge，两条路都接上，走哪条都能测到。
        let reply = move |body: &'static str| {
            let sent = sent.clone();
            move |headers: HeaderMap, request: axum::body::Bytes| {
                let sent = sent.clone();
                async move {
                    let authorization = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    sent.send((authorization, request.len())).unwrap();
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
            )
            .layer(axum::extract::DefaultBodyLimit::disable());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));
        let image = format!("data:image/png;base64,{}", "A".repeat(2 * 1024 * 1024));
        let input = (0..17)
            .map(|_| json!({"role": "user", "content": [{"type": "input_image", "image_url": image}]}))
            .collect::<Vec<_>>();

        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "kimi-k3", "input": input}),
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let (authorization, received) = seen.recv().await.unwrap();
        assert_eq!(authorization, "Bearer sk-synthetic-a");
        assert!(received > 32 * 1024 * 1024, "{received}");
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

    #[test]
    fn chat_maps_codex_persistent_to_the_highest_declared_effort() {
        for (model, expected) in [("gpt-6-astra", "ultra"), ("gpt-5.6-sol", "max")] {
            let chat = convert(model, "persistent", json!({}));
            assert_eq!(chat["reasoning_effort"], expected, "{model}");
        }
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
            // Responses 保留原值；Chat 只发模型目录实际支持的档位。
            for (effort, chat_effort) in [
                ("low", "low"),
                ("medium", "medium"),
                ("high", "high"),
                ("xhigh", "xhigh"),
                ("max", "max"),
                ("ultra", "ultra"),
                ("persistent", "ultra"),
            ] {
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
                    assert_eq!(sent["reasoning_effort"], chat_effort, "{effort}");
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

    /// 站点 `/v1/messages` 的桩：记下收到的请求头和请求体。
    ///
    /// 头也要记：这条路换了认证方式（`x-api-key`），而且本机桥的令牌绝不能跟着
    /// 请求出门 —— 只记请求体的桩看不出这两件事。
    async fn stub_messages(
        content_type: &'static str,
        reply: &'static str,
    ) -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<(HeaderMap, Bytes)>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sent, received) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(move |headers: HeaderMap, body: Bytes| {
                let sent = sent.clone();
                async move {
                    sent.send((headers, body)).unwrap();
                    ([(header::CONTENT_TYPE, content_type)], reply)
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (origin, received)
    }

    fn data_events(body: &[u8]) -> Vec<Value> {
        std::str::from_utf8(body)
            .unwrap()
            .split("\n\n")
            .filter_map(|block| block.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str(data).ok())
            .collect()
    }

    /// 标了 `messages_bridge` 的模型：请求去站点的 `/v1/messages`，带着这个模型
    /// 自己的 key 和缓存断点；回来的 Anthropic message 被转回 Responses 形状。
    #[tokio::test]
    async fn a_messages_bridge_model_is_converted_in_both_directions() {
        let (origin, mut received) = stub_messages(
            "application/json",
            r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude-fable-5","content":[{"type":"text","text":"你好"}],"stop_reason":"end_turn","usage":{"input_tokens":8,"output_tokens":2}}"#,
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
                json!({
                    "model": "claude-fable-5",
                    "instructions": "You are Codex.",
                    "input": "你好",
                    "reasoning": {"effort": "high"},
                    "tools": [{
                        "type": "function",
                        "name": "shell",
                        "description": "Run a command.",
                        "parameters": {"type": "object"}
                    }]
                }),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let (headers, sent) = received.recv().await.unwrap();
        // 探测时用的就是这一套：`x-api-key` 加版本号。
        assert_eq!(headers["x-api-key"], "sk-synthetic-a");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        // 本机桥的令牌是进门用的，不能跟着出门。
        assert!(headers.get(header::AUTHORIZATION).is_none());

        let sent: Value = serde_json::from_slice(&sent).unwrap();
        // 发出去的是 Anthropic 形状，模型是真实 id。
        assert_eq!(sent["model"], "claude-fable-5");
        assert!(sent.get("messages").is_some(), "{sent}");
        assert!(sent.get("input").is_none(), "{sent}");
        // Anthropic 没有 max_tokens 直接 400，而 Codex 从来不发上限。
        assert!(sent["max_tokens"].as_u64().is_some_and(|n| n > 0), "{sent}");
        // 缓存断点：工具定义、系统提示、最新一条消息各一个。少了它们每一轮都按
        // 全价重算，这条路就比站点自己转还慢。
        assert_eq!(sent["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(sent["system"][0]["text"], "You are Codex.");
        assert_eq!(sent["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            sent["messages"][0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );

        // 回来的是 Responses 形状 —— Codex 只认这个。
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["object"], "response");
        assert_eq!(value["output"][0]["type"], "message");
        assert_eq!(value["output"][0]["content"][0]["text"], "你好");

        assert!(matches!(events.try_recv(), Ok(VerificationEvent)));
    }

    /// Claude 真实会话里的 Messages SSE：先吐正文，再调一个带命名空间的工具。
    const MESSAGES_SSE: &str = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"id":"msg_gmail","type":"message","role":"assistant","model":"claude-fable-5","content":[],"usage":{"input_tokens":10,"output_tokens":0}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"查一下"}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":0}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_gmail","name":"mcp__codex_apps__gmail___search_emails","input":{}}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"in:inbox\"}"}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":1}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":12}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );

    fn streaming_claude_request() -> Value {
        json!({
            "model": "claude-fable-5",
            "stream": true,
            "input": "查一下收件箱",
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
        })
    }

    /// Messages 的流式整条路过 `dispatch`，守的是和 Chat 那条同样的四件事：
    /// 选了流式分支、`stream` 转发给了站点、回给 Codex 的是 `text/event-stream`、
    /// 工具上下文到了流式那条消费路径。
    #[tokio::test]
    async fn a_streamed_messages_response_becomes_responses_events_through_dispatch() {
        let (origin, mut received) = stub_messages("text/event-stream", MESSAGES_SSE).await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared.clone()),
            signed("/codex/v1/responses", &token, streaming_claude_request()),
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

        let (_, sent) = received.recv().await.unwrap();
        let sent: Value = serde_json::from_slice(&sent).unwrap();
        assert_eq!(sent["stream"], true, "{sent}");
        // 命名空间在 Anthropic 那边放不下，发出去的是拍平的名字。
        assert_eq!(
            sent["tools"][0]["name"],
            "mcp__codex_apps__gmail___search_emails"
        );

        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let events = data_events(&body);
        let kinds: Vec<&str> = events
            .iter()
            .filter_map(|event| event["type"].as_str())
            .collect();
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
            .unwrap_or_else(|| panic!("流里没有 function_call：{kinds:?}"));
        assert_eq!(call["call_id"], "toolu_gmail");
        assert_eq!(call["namespace"], "mcp__codex_apps__gmail");
        assert_eq!(call["name"], "_search_emails");
    }

    /// 有的中转发完 `message_stop` 不关连接。Codex 等的是这条流结束：
    /// 跟着站点一起挂着，一次早就结束的调用会让界面卡上几分钟。
    #[tokio::test]
    async fn a_messages_stream_ends_at_message_stop_even_if_the_relay_keeps_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/v1/messages",
            axum::routing::post(|| async {
                let lingering = futures::stream::iter([Ok::<_, std::io::Error>(
                    Bytes::from_static(MESSAGES_SSE.as_bytes()),
                )])
                .chain(futures::stream::pending());
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(lingering),
                )
            }),
        );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut state = pointed_at(&origin);
        state.client = reqwest::Client::builder().no_proxy().build().unwrap();
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared),
            signed("/codex/v1/responses", &token, streaming_claude_request()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = tokio::time::timeout(
            Duration::from_secs(3),
            to_bytes(response.into_body(), 1024 * 1024),
        )
        .await
        .expect("message_stop 之后流必须结束，不能等站点关连接")
        .unwrap();
        let events = data_events(&body);
        assert_eq!(
            events.last().and_then(|event| event["type"].as_str()),
            Some("response.completed"),
            "{events:?}"
        );
    }

    /// 有的网关不理会 `stream: true`，回一整条 JSON。Codex 等的是事件流：
    /// 原样把 JSON 给它，它会一直挂到超时。
    #[tokio::test]
    async fn a_whole_message_answering_a_streaming_request_still_arrives_as_events() {
        let (origin, _received) = stub_messages(
            "application/json",
            r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude-fable-5","content":[{"type":"text","text":"好的"}],"stop_reason":"end_turn","usage":{"input_tokens":8,"output_tokens":2}}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared.clone()),
            signed("/codex/v1/responses", &token, streaming_claude_request()),
        )
        .await;

        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/event-stream"),
        );
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let events = data_events(&body);
        let deltas: String = events
            .iter()
            .filter(|event| event["type"] == "response.output_text.delta")
            .filter_map(|event| event["delta"].as_str())
            .collect();
        assert_eq!(deltas, "好的");
        assert!(events
            .iter()
            .any(|event| event["type"] == "response.completed"));
    }

    /// 本机转不了的请求退回原样透传，**不在本机报错**。
    ///
    /// 这一条是真实会发生的：Fable 不能关思考，而它上一步调工具时没带思考块
    /// （自适应思考会跳过），上游的转换器就拒绝把这段历史发给 Anthropic。
    /// 什么都还没发出去，所以退回这条路出现之前的行为 —— 站点自己转 ——
    /// 用户最多是这一轮和以前一样慢，而不是会话就此断掉。
    #[tokio::test]
    async fn a_request_the_converter_declines_goes_to_the_relay_untouched() {
        let (origin, mut received) = stub_upstream(
            "application/json",
            r#"{"object":"response","output":[],"status":"completed"}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        // 手写原文，理由和「逐字节」那条一样：退回去的必须是 Codex 发来的字节。
        let sent_body = concat!(
            "{\"model\":\"claude-fable-5\",  \"input\":[",
            "{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"ls\"}]},",
            "{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"shell\",\"arguments\":\"{}\"},",
            "{\"type\":\"function_call_output\",\"call_id\":\"call_1\",\"output\":\"a.txt\"}],",
            "\"tools\":[{\"type\":\"function\",\"name\":\"shell\",\"parameters\":{\"type\":\"object\"}}]}"
        );
        // 前提：这段历史上游确实不肯转。上游哪天放行了，这条测试要换一个例子，
        // 而不是悄悄变成「什么都没测」。
        assert!(
            responses_to_messages(serde_json::from_str(sent_body).unwrap(), "claude-fable-5")
                .is_err()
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

    /// 站点在 Messages 这条路上拒绝时：状态码和它的原话照旧，形状换成 Codex 认的。
    ///
    /// Anthropic 的错误形状是 `{"type":"error","error":{…}}`。原样给 Codex，
    /// 它读不出里面那句话，用户看到的只剩一个 400。
    #[tokio::test]
    async fn a_refusal_on_the_messages_path_keeps_its_words_in_a_shape_codex_reads() {
        let (origin, _received) = stub_upstream_with_status(
            StatusCode::BAD_REQUEST,
            "application/json",
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 250000 tokens > 200000 maximum"}}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared.clone()),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "claude-fable-5", "input": "probe"}),
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value["error"]["message"],
            "prompt is too long: 250000 tokens > 200000 maximum"
        );
        assert_eq!(value["error"]["type"], "invalid_request_error");
        // 顶层不再是 Anthropic 的信封。
        assert!(value.get("type").is_none(), "{value}");
        assert_eq!(value["error"]["code"], "context_length_exceeded");
    }

    #[tokio::test]
    async fn messages_bridge_uses_catalog_max_output_tokens_sends_one_m_beta_and_retries_overflow()
    {
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_betas = Arc::new(tokio::sync::Mutex::new(Vec::<Option<String>>::new()));
        let seen_max_tokens = Arc::new(tokio::sync::Mutex::new(Vec::<Option<u64>>::new()));

        let attempts_c = attempts.clone();
        let betas_c = seen_betas.clone();
        let max_c = seen_max_tokens.clone();
        let app = Router::new().route(
            "/v1/messages",
            axum::routing::post(move |headers: HeaderMap, body: Bytes| {
                let attempts = attempts_c.clone();
                let betas = betas_c.clone();
                let max_tokens = max_c.clone();
                async move {
                    let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    betas.lock().await.push(
                        headers
                            .get("anthropic-beta")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let requested = parsed.get("max_tokens").and_then(Value::as_u64);
                    max_tokens.lock().await.push(requested);
                    if n == 0 {
                        let req = requested.unwrap_or(64000);
                        let msg = format!(
                            "This model's maximum context length is 200000 tokens. However, you requested {} tokens (190000 in the messages, {req} in the completion).",
                            190000 + req
                        );
                        (
                            StatusCode::BAD_REQUEST,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({"type": "error", "error": {"type": "invalid_request_error", "message": msg}}).to_string(),
                        )
                            .into_response()
                    } else {
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({
                                "id": "msg_retry_ok",
                                "type": "message",
                                "role": "assistant",
                                "model": "claude-sonnet-4-6",
                                "content": [{"type": "text", "text": "recovered"}],
                                "stop_reason": "end_turn",
                                "usage": {"input_tokens": 100, "output_tokens": 10}
                            })
                            .to_string(),
                        )
                            .into_response()
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut state = pointed_at(&origin);
        state.credential.models.push(ToolModelRoute {
            model_id: "claude-sonnet-4-6".into(),
            billing_group: "group-a".into(),
            api_key: "sk-synthetic-a".into(),
            origin: origin.clone(),
            claude_transport: None,
            codex_transport: Some("messages_bridge".into()),
            workbuddy_transport: None,
        });
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "claude-sonnet-4-6", "input": "hello", "stream": false}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let expected_catalog = codex_anthropic_max_tokens("claude-sonnet-4-6");
        assert!(expected_catalog > DEFAULT_CODEX_ANTHROPIC_MAX_TOKENS);
        assert_eq!(
            *seen_max_tokens.lock().await,
            vec![Some(expected_catalog), Some(10000)]
        );
        let betas = seen_betas.lock().await;
        assert!(
            betas[0]
                .as_deref()
                .is_some_and(|b| b.contains("context-1m-2025-08-07")),
            "expected 1M context beta header on native Claude model, got {:?}",
            betas[0]
        );
    }

    /// 不是 JSON 的拒绝（网关的 HTML、纯文本）也要让用户看到是什么，但有上限；
    /// 空的错误体给一句固定的话，而不是一个空消息。
    #[tokio::test]
    async fn a_refusal_that_is_not_json_is_still_readable() {
        for (reply, expected) in [
            ("Unauthorized", "Unauthorized"),
            ("", "Upstream returned an empty error response"),
        ] {
            let (origin, _received) =
                stub_upstream_with_status(StatusCode::UNAUTHORIZED, "text/plain", reply).await;
            let state = pointed_at(&origin);
            let token = state.local_token.clone();
            let shared = Arc::new(RwLock::new(Arc::new(state)));

            let response = dispatch(
                State(shared.clone()),
                signed(
                    "/codex/v1/responses",
                    &token,
                    json!({"model": "claude-fable-5", "input": "probe"}),
                ),
            )
            .await;

            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            let value: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["error"]["message"], expected, "{reply:?}");
        }
    }

    /// 中途插入的 developer 消息（如权限/目录变更提示）必须原地降级为 user，不能并入
    /// Anthropic 顶层 `system` 破坏前缀缓存；夹在工具调用与结果之间时要延后到结果之后。
    #[test]
    fn mid_conversation_developer_items_stay_out_of_anthropic_system_and_preserve_tool_adjacency() {
        let turn1 = responses_to_messages(
            json!({
                "model": "claude-sonnet-4-6",
                "instructions": "Base instructions.",
                "input": [
                    {"role": "developer", "content": "Leading policy."},
                    {"role": "user", "content": "hello"}
                ]
            }),
            "claude-sonnet-4-6",
        )
        .unwrap();
        let turn2 = responses_to_messages(
            json!({
                "model": "claude-sonnet-4-6",
                "instructions": "Base instructions.",
                "input": [
                    {"role": "developer", "content": "Leading policy."},
                    {"role": "user", "content": "hello"},
                    {"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{}"},
                    {"role": "developer", "content": "<permissions instructions>updated</permissions instructions>"},
                    {"type": "function_call_output", "call_id": "c1", "output": "file body"},
                    {"role": "user", "content": "continue"}
                ]
            }),
            "claude-sonnet-4-6",
        )
        .unwrap();

        assert_eq!(
            turn1.messages["system"], turn2.messages["system"],
            "mid-conversation developer notice must not mutate Anthropic system prefix"
        );
        // 工具结果必须紧跟在 tool_use 后的第一条 user 消息首块，不能被降级的 developer 插队。
        let messages = turn2.messages["messages"].as_array().unwrap();
        let tool_use_pos = messages
            .iter()
            .position(|m| {
                m["role"] == "assistant"
                    && m["content"]
                        .as_array()
                        .is_some_and(|c| c.iter().any(|b| b["type"] == "tool_use"))
            })
            .expect("assistant tool_use");
        let next_user = &messages[tool_use_pos + 1];
        assert_eq!(next_user["role"], "user");
        assert_eq!(next_user["content"][0]["type"], "tool_result");
        assert_eq!(next_user["content"][0]["tool_use_id"], "c1");
    }

    /// ChatBridge 接线 CodexChatHistoryStore 后，续轮仅发 `previous_response_id` +
    /// `function_call_output` 时能够自动补回上一轮的 assistant tool_call 与 reasoning_content。
    #[tokio::test]
    async fn chat_bridge_records_and_enriches_multi_turn_tool_calls_via_history_store() {
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let seen_c = seen.clone();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_c = attempts.clone();
        let app = Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let seen = seen_c.clone();
                let attempts = attempts_c.clone();
                async move {
                    let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    seen.lock().await.push(body);
                    if n == 0 {
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "id": "chatcmpl_turn1",
                                "model": "kimi-k3",
                                "choices": [{
                                    "index": 0,
                                    "message": {
                                        "role": "assistant",
                                        "reasoning_content": "need to inspect workspace",
                                        "content": null,
                                        "tool_calls": [{
                                            "id": "call_ls_1",
                                            "type": "function",
                                            "function": {
                                                "name": "list_dir",
                                                "arguments": "{\"path\":\".\"}"
                                            }
                                        }]
                                    },
                                    "finish_reason": "tool_calls"
                                }],
                                "usage": {"prompt_tokens": 10, "completion_tokens": 8}
                            })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "id": "chatcmpl_turn2",
                                "model": "kimi-k3",
                                "choices": [{
                                    "index": 0,
                                    "message": {"role": "assistant", "content": "done"},
                                    "finish_reason": "stop"
                                }],
                                "usage": {"prompt_tokens": 20, "completion_tokens": 4}
                            })),
                        )
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));
        let history = Arc::new(CodexChatHistoryStore::default());

        let turn1_req = Request::builder()
            .method("POST")
            .uri("/codex/v1/responses")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("session-id", "codex-sess-1")
            .body(Body::from(
                json!({
                    "model": "kimi-k3",
                    "stream": false,
                    "input": [{"role": "user", "content": "list files"}]
                })
                .to_string(),
            ))
            .unwrap();
        let turn1_resp = dispatch_with_history(shared.clone(), history.clone(), turn1_req).await;
        assert_eq!(turn1_resp.status(), StatusCode::OK);
        let turn1_bytes = to_bytes(turn1_resp.into_body(), 1024 * 1024).await.unwrap();
        let turn1_json: Value = serde_json::from_slice(&turn1_bytes).unwrap();
        let response_id = turn1_json["id"].as_str().expect("response id").to_owned();

        // 第二轮 Codex 只发 previous_response_id + function_call_output，不重发 function_call。
        let turn2_req = Request::builder()
            .method("POST")
            .uri("/codex/v1/responses")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("session-id", "codex-sess-1")
            .body(Body::from(
                json!({
                    "model": "kimi-k3",
                    "stream": false,
                    "previous_response_id": response_id,
                    "input": [{
                        "type": "function_call_output",
                        "call_id": "call_ls_1",
                        "output": "Cargo.toml"
                    }]
                })
                .to_string(),
            ))
            .unwrap();
        let turn2_resp = dispatch_with_history(shared, history, turn2_req).await;
        assert_eq!(turn2_resp.status(), StatusCode::OK);

        let recorded = seen.lock().await;
        assert_eq!(recorded.len(), 2);
        let turn2_messages = recorded[1]["messages"].as_array().unwrap();
        let assistant = turn2_messages
            .iter()
            .find(|m| m["role"] == "assistant")
            .expect("restored assistant tool call message");
        assert_eq!(assistant["tool_calls"][0]["id"], "call_ls_1");
        assert_eq!(assistant["reasoning_content"], "need to inspect workspace");
    }

    /// Gemini 3+ 走 ChatBridge 时补齐 thought_signature 占位且不注入 reasoning_content；
    /// Mistral 等严格模型也不带 reasoning_content。
    #[test]
    fn gemini_chat_bridge_fills_thought_signature_fallback_and_strips_reasoning_content() {
        let converted = responses_to_chat(
            json!({
                "model": "gemini-3.1-pro",
                "input": [
                    {"role": "user", "content": "read"},
                    {"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{}"},
                    {"type": "function_call_output", "call_id": "c1", "output": "ok"}
                ]
            }),
            "gemini-3.1-pro",
        )
        .unwrap();
        let assistant = converted.chat["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        assert!(assistant.get("reasoning_content").is_none());
        assert_eq!(
            assistant["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "skip_thought_signature_validator"
        );
    }

    /// 站点拒了原样透传的请求：状态码、类型、错误体一字不改地交回 Codex（记线索要先把体读进来，
    /// 读完还得原样吐出去）。
    #[tokio::test]
    async fn a_rejected_direct_request_reaches_codex_unchanged() {
        const REJECTED: &str = r#"{"error":{"message":"tool call mismatch (request id: 202612200524243219262358268d9d6qw064kLc)","type":"new_api_error","code":""}}"#;
        let (origin, _received) =
            stub_upstream_with_status(StatusCode::BAD_REQUEST, "application/json", REJECTED).await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));
        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "gpt-5.6-sol", "input": [
                    {"type": "function_call_output", "call_id": "call_gone", "output": "ok"}
                ]}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE].to_str().unwrap(),
            "application/json"
        );
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(std::str::from_utf8(&body).unwrap(), REJECTED);
    }

    #[test]
    fn the_input_shape_tells_which_tool_pairing_is_broken() {
        let body = json!({
            "previous_response_id": "resp_1",
            "input": [
                {"type": "message", "role": "user", "content": "hi"},
                {"type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": "ok"},
                {"type": "function_call", "call_id": " ", "name": "ls", "arguments": "{}"},
                {"type": "custom_tool_call", "call_id": "c2", "name": "patch", "input": ""},
                {"type": "function_call_output", "call_id": "c9", "output": "who?"},
                {"type": "function_call_output", "output": "no id"},
                {"type": "tool_search_output", "execution": "server", "call_id": null}
            ]
        });
        assert_eq!(
            InputShape::of(&body),
            InputShape {
                items: 8,
                calls: 3,
                outputs: 3,
                empty_call: 1,
                empty_out: 1,
                orphan_out: 1,
                unanswered: 1,
                previous: true,
            }
        );
        assert_eq!(
            InputShape::of(&json!({"input": "plain text"})),
            InputShape::default()
        );
        assert_eq!(InputShape::of_bytes(b"not json"), None);
    }

    /// 截图里那一次：站点回的是中文原话加 `(request id: …)`。日志只留代号、请求号和个数，
    /// 不留原话，两行都挤得进诊断摘要的 160 字。
    #[test]
    fn a_rejection_leaves_the_station_request_id_and_the_history_shape() {
        let body = "{\"error\":{\"message\":\"\u{5de5}\u{5177}\u{8c03}\u{7528} call_id \
                    (request id: 202612200524243219262358268d9d6qw064kLc)\",\
                    \"type\":\"new_api_error\",\"code\":\"\"}}";
        let shape = InputShape {
            items: 1234,
            calls: 56,
            outputs: 57,
            orphan_out: 1,
            previous: true,
            ..InputShape::default()
        };
        let lines = rejection_lines("direct", 400, body.as_bytes(), None, Some(shape));
        assert_eq!(
            lines,
            [
                "codex_bridge stage=upstream_rejected via=direct status=400 code=new_api_error \
                 upstream_request_id=202612200524243219262358268d9d6qw064kLc",
                "codex_bridge stage=rejected_input items=1234 calls=56 outputs=57 empty_call=0 \
                 empty_out=0 orphan_out=1 unanswered=0 prev=1",
            ]
        );
        assert!(lines
            .iter()
            .all(|line| line.chars().count() <= 160 && line.is_ascii()));

        // 响应头里的请求号优先；体里的自由文本、不像代号的 code 都不进日志。
        let lines = rejection_lines(
            "chat",
            502,
            br#"{"error":{"message":"see https://x","code":"bad thing here"}}"#,
            Some("req-abc12345"),
            None,
        );
        assert_eq!(
            lines,
            ["codex_bridge stage=upstream_rejected via=chat status=502 upstream_request_id=req-abc12345"]
        );
        assert_eq!(
            rejection_lines("messages", 400, b"<html>", Some("short"), None),
            ["codex_bridge stage=upstream_rejected via=messages status=400"]
        );
    }

    /// ChatBridge 遇到上下文溢出时归一化成 Codex 认得的 `context_length_exceeded` 错误码。
    #[tokio::test]
    async fn chat_bridge_normalizes_context_overflow_to_context_length_exceeded() {
        let (origin, _received) = stub_upstream_with_status(
            StatusCode::BAD_REQUEST,
            "application/json",
            r#"{"error":{"message":"This model's maximum context length is 128000 tokens. However, you requested 140000 tokens (130000 in the messages, 10000 in the completion)."}}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "kimi-k3", "input": "too long"}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"]["code"], "context_length_exceeded");
    }

    /// MCP 工具 schema 中的百分号编码 `$ref`（如空格 `%20`）应正确解码展开，
    /// 展平后若分支允许额外属性则移除互相冲突的顶层 `additionalProperties: false`。
    #[test]
    fn percent_encoded_ref_and_additional_properties_are_handled_when_flattening_tool_schemas() {
        let schema = json!({
            "$defs": {
                "By Name": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"]
                },
                "By Id": {
                    "type": "object",
                    "properties": {"id": {"type": "integer"}},
                    "required": ["id"]
                }
            },
            "additionalProperties": false,
            "oneOf": [
                {"$ref": "#/$defs/By%20Name"},
                {"$ref": "#/$defs/By%20Id"}
            ]
        });
        let flat = flattened_schema(&schema, &schema, SCHEMA_FLATTEN_DEPTH).expect("flattened");
        assert!(flat.get("oneOf").is_none());
        assert!(flat["properties"].get("name").is_some(), "{flat}");
        assert!(flat["properties"].get("id").is_some(), "{flat}");
        assert!(flat.get("additionalProperties").is_none(), "{flat}");
    }

    #[tokio::test]
    async fn converted_codex_streams_stamp_monotonic_sequence_numbers() {
        // ChatBridge SSE 出口必须为每个事件盖上从 0 开始单调递增的 sequence_number。
        let (chat_origin, _rx) = stub_upstream("text/event-stream", CHAT_SSE).await;
        let state = pointed_at(&chat_origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));
        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "kimi-k3", "stream": true, "input": "hi"}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let events: Vec<Value> = std::str::from_utf8(&body)
            .unwrap()
            .split("\n\n")
            .filter_map(|block| block.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str(data).ok())
            .collect();
        assert!(!events.is_empty());
        let seqs: Vec<Option<u64>> = events
            .iter()
            .map(|e| e.get("sequence_number").and_then(Value::as_u64))
            .collect();
        let expected: Vec<Option<u64>> = (0..events.len() as u64).map(Some).collect();
        assert_eq!(
            seqs, expected,
            "ChatBridge SSE sequence_number 必须连续单调"
        );

        // MessagesBridge 流式出口与 JSON-to-SSE 回退同样必须带连续单调 sequence_number。
        const ANTHROPIC_SSE: &str = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-fable-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let (msg_origin, _rx) = stub_upstream("text/event-stream", ANTHROPIC_SSE).await;
        let state = pointed_at(&msg_origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));
        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "claude-fable-5", "stream": true, "input": "hi"}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let events: Vec<Value> = std::str::from_utf8(&body)
            .unwrap()
            .split("\n\n")
            .filter_map(|block| block.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str(data).ok())
            .collect();
        assert!(!events.is_empty());
        let seqs: Vec<Option<u64>> = events
            .iter()
            .map(|e| e.get("sequence_number").and_then(Value::as_u64))
            .collect();
        let expected: Vec<Option<u64>> = (0..events.len() as u64).map(Some).collect();
        assert_eq!(
            seqs, expected,
            "MessagesBridge SSE sequence_number 必须连续单调"
        );
    }

    #[test]
    fn gemini_chat_tools_drop_non_string_enums_while_other_models_stay_identical() {
        let request = json!({
            "model": "gemini-3.1-pro",
            "tools": [{
                "type": "function",
                "name": "create_worktree",
                "description": "Create worktree",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "allowAsync": {"type": "boolean", "enum": [true]}
                    }
                }
            }],
            "input": [{"role": "user", "content": "hi"}]
        });
        let gemini = responses_to_chat(request.clone(), "gemini-3.1-pro").unwrap();
        let allow_async =
            &gemini.chat["tools"][0]["function"]["parameters"]["properties"]["allowAsync"];
        assert!(allow_async.get("enum").is_none(), "{allow_async}");
        assert_eq!(allow_async["type"], "boolean");
        assert!(allow_async["description"]
            .as_str()
            .unwrap_or_default()
            .contains("true"));

        let other = responses_to_chat(request, "kimi-k3").unwrap();
        assert_eq!(
            other.chat["tools"][0]["function"]["parameters"]["properties"]["allowAsync"]["enum"],
            json!([true])
        );
    }

    #[tokio::test]
    async fn direct_responses_dedupes_repeated_argument_keys_and_preserves_clean_bytes() {
        let (origin, mut received) = stub_upstream(
            "application/json",
            r#"{"object":"response","output":[],"status":"completed"}"#,
        )
        .await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        // 无重复键的 function_call 必须保持逐字节原样透传。
        let clean_body = concat!(
            "{\"model\":\"gpt-5.6-sol\",  \"input\":[{\"type\":\"function_call\",",
            "\"call_id\":\"c1\",\"name\":\"search\",\"arguments\":\"{\\\"b\\\":2,\\\"a\\\":1}\"}]}"
        );
        let resp = dispatch(
            State(shared.clone()),
            Request::builder()
                .method("POST")
                .uri("/codex/v1/responses")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(clean_body))
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let (_path, arrived) = received.recv().await.unwrap();
        assert_eq!(std::str::from_utf8(&arrived).unwrap(), clean_body);

        // 含重复键的 function_call.arguments 按后值覆盖合并，防止严格上游（如火山方舟）永久 400。
        let dup_body = json!({
            "model": "gpt-5.6-sol",
            "input": [{
                "type": "function_call",
                "call_id": "c2",
                "name": "web_run",
                "arguments": r#"{"time":null,"time":"later","limit":10}"#
            }]
        })
        .to_string();
        let resp = dispatch(
            State(shared),
            Request::builder()
                .method("POST")
                .uri("/codex/v1/responses")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(dup_body))
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let (_path, arrived) = received.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(&arrived).unwrap();
        assert_eq!(
            parsed["input"][0]["arguments"],
            r#"{"limit":10,"time":"later"}"#
        );
    }

    #[tokio::test]
    async fn direct_responses_sse_repairs_mimo_empty_identity_and_late_arguments() {
        const BROKEN_SSE: &str = concat!(
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
            "event: response.function_call_arguments.done\ndata: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_1\",\"output_index\":0,\"arguments\":\"\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"\",\"name\":\"\",\"arguments\":\"\"}}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"\",\"name\":\"\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}]}}\n\n",
        );
        let (origin, _rx) = stub_upstream("text/event-stream", BROKEN_SSE).await;
        let state = pointed_at(&origin);
        let token = state.local_token.clone();
        let shared = Arc::new(RwLock::new(Arc::new(state)));

        let response = dispatch(
            State(shared),
            signed(
                "/codex/v1/responses",
                &token,
                json!({"model": "gpt-5.6-sol", "stream": true, "input": "read a.rs"}),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let events: Vec<Value> = std::str::from_utf8(&body)
            .unwrap()
            .split("\n\n")
            .filter_map(|block| block.lines().find_map(|line| line.strip_prefix("data: ")))
            .filter_map(|data| serde_json::from_str(data).ok())
            .collect();
        let done_item = events
            .iter()
            .find(|e| e["type"] == "response.output_item.done")
            .expect("output_item.done");
        assert_eq!(done_item["item"]["name"], "read_file");
        assert_eq!(done_item["item"]["call_id"], "call_1");
        assert_eq!(done_item["item"]["arguments"], r#"{"path":"a.rs"}"#);
    }

    #[test]
    fn moonshot_ref_sibling_rewrite_covers_kimi_and_moonshot_origins() {
        assert!(requires_moonshot_ref_sibling_all_of(
            "https://api.moonshot.cn"
        ));
        assert!(requires_moonshot_ref_sibling_all_of(
            "https://api.moonshot.ai"
        ));
        assert!(requires_moonshot_ref_sibling_all_of("https://api.kimi.com"));
        assert!(requires_moonshot_ref_sibling_all_of("https://api.kimi.ai"));
        assert!(!requires_moonshot_ref_sibling_all_of("https://yeschoy.com"));

        let mut converted = responses_to_chat(
            json!({
                "model": "kimi-k3",
                "tools": [{
                    "type": "function",
                    "name": "automation_update",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "schedule": {"$ref": "#/$defs/sched", "type": "string"}
                        },
                        "$defs": {
                            "sched": {"type": "string"}
                        }
                    }
                }],
                "input": [{"role": "user", "content": "hi"}]
            }),
            "kimi-k3",
        )
        .unwrap();
        wrap_ref_siblings_in_chat_tools(&mut converted.chat);
        let schedule =
            &converted.chat["tools"][0]["function"]["parameters"]["properties"]["schedule"];
        assert!(schedule.get("$ref").is_none(), "{schedule}");
        assert_eq!(schedule["allOf"], json!([{"$ref": "#/$defs/sched"}]));
        assert_eq!(schedule["type"], "string");
    }

    #[test]
    fn direct_responses_repairs_empty_and_orphan_tool_call_ids() {
        // 1. 正常配对的 call_id 与 server-side tool_search_output 保持原始字节一字不动
        let clean = Bytes::from_static(
            br#"{"model":"gpt-5.4","input":[{"type":"tool_search_output","execution":"server","call_id":null,"status":"completed","tools":[]},{"type":"function_call","call_id":"c1","name":"ls","arguments":"{}"},{"type":"function_call_output","call_id":"c1","output":"ok"}]}"#,
        );
        let out = maybe_dedupe_direct_responses_bytes("https://yeschoy.com", clean.clone(), None);
        assert_eq!(out, clean);

        // 2. function_call_output 缺少/空/null/空白 call_id 时降级为 user 消息，同时保留同数组里带非空 call_id 的条目（如 previous_response_id 续传）
        for call_id in [None, Some(json!(null)), Some(json!("")), Some(json!("  "))] {
            let mut receipt = json!({
                "type": "function_call_output",
                "id": "fco_receipt",
                "name": "send_message_to_thread",
                "output": "<codex_delegation>Review the diff.</codex_delegation>"
            });
            if let Some(id) = call_id {
                receipt["call_id"] = id;
            }
            let raw = Bytes::from(
                serde_json::to_vec(&json!({
                    "model": "gpt-5.4",
                    "previous_response_id": "resp_previous",
                    "input": [
                        receipt,
                        {"type": "function_call_output", "call_id": "call_previous", "output": "kept"}
                    ]
                }))
                .unwrap(),
            );
            let repaired = maybe_dedupe_direct_responses_bytes("https://yeschoy.com", raw, None);
            let value: Value = serde_json::from_slice(&repaired).unwrap();
            assert_eq!(value["input"][0]["type"], "message");
            assert_eq!(value["input"][0]["role"], "user");
            assert_eq!(
                value["input"][0]["content"][0]["text"],
                "[tool_result without a matching tool_call]\n<codex_delegation>Review the diff.</codex_delegation>"
            );
            assert_eq!(value["input"][1]["type"], "function_call_output");
            assert_eq!(value["input"][1]["call_id"], "call_previous");
        }

        // 3. 官方 api.openai.com 不改写
        let official = Bytes::from_static(
            br#"{"model":"gpt-5.4","input":[{"type":"function_call_output","output":"receipt"}]}"#,
        );
        assert_eq!(
            maybe_dedupe_direct_responses_bytes("https://api.openai.com", official.clone(), None),
            official
        );
    }

    #[tokio::test]
    async fn responses_compact_forwards_verbatim_for_direct_responses_and_rejects_chat_bridge() {
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let seen_in_route = seen.clone();
        let app = axum::Router::new().route(
            "/v1/responses/compact",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let seen = seen_in_route.clone();
                async move {
                    seen.lock()
                        .await
                        .push(("/v1/responses/compact".into(), body));
                    axum::Json(json!({
                        "id": "cmp_1",
                        "object": "response.compaction",
                        "output": [{"type": "compaction", "encrypted_content": "enc_blob"}]
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut bridge_state = state();
        let origin = format!("http://{addr}");
        bridge_state.credential.origin = origin.clone();
        for route in &mut bridge_state.credential.models {
            route.origin = origin.clone();
        }
        let token = bridge_state.local_token.clone();
        let shared = Arc::new(tokio::sync::RwLock::new(Arc::new(bridge_state)));

        // DirectResponses（gpt-5.6-sol）原样透传到 /v1/responses/compact，响应原样返回
        let req = signed(
            "/codex/v1/responses/compact",
            &token,
            json!({
                "model": "gpt-5.6-sol",
                "input": [{"type": "function_call_output", "output": "receipt"}]
            }),
        );
        let resp = dispatch(State(shared.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let resp_json: Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(resp_json["output"][0]["encrypted_content"], "enc_blob");

        let recorded = seen.lock().await;
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "/v1/responses/compact");
        assert_eq!(recorded[0].1["input"][0]["type"], "message");
        assert_eq!(recorded[0].1["input"][0]["role"], "user");

        // ChatBridge（kimi-k3）返回 404，让 Codex 退回本地压缩
        let chat_req = signed(
            "/codex/v1/responses/compact",
            &token,
            json!({"model": "kimi-k3", "input": []}),
        );
        let chat_resp = dispatch(State(shared), chat_req).await;
        assert_eq!(chat_resp.status(), StatusCode::NOT_FOUND);

        server.abort();
    }
}
