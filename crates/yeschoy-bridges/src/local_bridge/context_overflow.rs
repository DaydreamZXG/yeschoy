//! 共用的上下文超限解析、识别与 Anthropic 1M Beta 头注入。
//!
//! Claude 桥（直连 / Chat / Responses）与 Codex 桥（MessagesBridge）都要识别上游的
//! 上下文溢出报错、在安全余量内缩减 `max_tokens` 做一次补偿重试，并对支持 1M 上下文的
//! 原生 Claude 模型补齐 `context-1m-2025-08-07` Beta 头。放在 `local_bridge` 里共用，
//! 避免两座桥重复实现或相互引用引入环依赖。

use axum::http::header;

use super::pipeline::AppHeaders;

pub(crate) const ONE_M_CONTEXT_BETA: &str = "context-1m-2025-08-07";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContextOverflow {
    pub(crate) maximum: u64,
    pub(crate) requested: u64,
    pub(crate) messages: u64,
    pub(crate) completion: u64,
}

fn leading_u64(value: &str) -> Option<u64> {
    let digits = value
        .as_bytes()
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    (digits > 0).then(|| value[..digits].parse().ok()).flatten()
}

pub(crate) fn parse_context_overflow(body: &[u8]) -> Option<ContextOverflow> {
    let text = String::from_utf8_lossy(body);
    let maximum_marker = "maximum context length is ";
    let requested_marker = "However, you requested ";
    let messages_marker = " tokens (";
    let completion_marker = " in the messages, ";

    let start = text.find(maximum_marker)?;
    let text = &text[start + maximum_marker.len()..];
    let maximum = leading_u64(text)?;
    let text = &text[text.find(requested_marker)? + requested_marker.len()..];
    let requested = leading_u64(text)?;
    let text = &text[text.find(messages_marker)? + messages_marker.len()..];
    let messages = leading_u64(text)?;
    let text = &text[text.find(completion_marker)? + completion_marker.len()..];
    let completion = leading_u64(text)?;
    if requested <= maximum || messages.checked_add(completion)? != requested {
        return None;
    }
    Some(ContextOverflow {
        maximum,
        requested,
        messages,
        completion,
    })
}

/// 识别不带权威 token 计数的上下文超限报错。
pub(crate) fn is_context_overflow(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body).to_lowercase();
    [
        "prompt is too long",
        "maximum context length",
        "context_length_exceeded",
        "context length exceeded",
        "context window exceeded",
        "exceeds the context window",
        "reduce the length of the messages",
        "上下文过长",
        "上下文长度",
        "超出最大上下文",
        "超过最大上下文",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

pub(crate) fn ensure_one_m_beta(headers: &mut AppHeaders) {
    let name = header::HeaderName::from_static("anthropic-beta");
    let merged = match headers.iter().find(|(existing, _)| *existing == name) {
        Some((_, value)) => {
            let mut value = value.to_str().unwrap_or_default().to_owned();
            if value
                .split(',')
                .any(|candidate| candidate.trim() == ONE_M_CONTEXT_BETA)
            {
                return;
            }
            if !value.trim().is_empty() {
                value.push(',');
            }
            value.push_str(ONE_M_CONTEXT_BETA);
            value
        }
        None => ONE_M_CONTEXT_BETA.to_owned(),
    };
    let Ok(merged) = header::HeaderValue::from_str(&merged) else {
        return;
    };
    match headers.iter_mut().find(|(existing, _)| *existing == name) {
        Some((_, value)) => *value = merged,
        None => headers.push((name, merged)),
    }
}
