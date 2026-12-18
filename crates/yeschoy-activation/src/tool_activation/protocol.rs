//! 协议能力解析与路由决策（纯逻辑，零网络/I/O 依赖）。
//!
//! 优先级从高到低：
//! 1. 内置云厂商预设表（`provider_presets`）：厂商支持的协议已知，绝不发探测对话。
//! 2. 其余中转站 / 粘贴密钥：先查本地跨应用协议缓存（`protocol_cache`，24h TTL），
//!    仅对未命中的端点按模型家族顺序做最小实探，把明确的 `Accepted`/`Rejected`
//!    结论回填缓存；遇 429/超时/5xx 保持保守默认且绝不入缓存。

use crate::{
    claude_bridge::ClaudeTransport,
    protocol_cache::EndpointKind,
    tool_adapters::ModelTransport,
    tool_credentials::{CodexTransport, WorkBuddyTransport},
};

/// 一次探测请求的结论。
///
/// 分三档而不是「成/败」两档，是因为**只有中间那档才该改变路由**：
/// 网络抖动、超时、5xx 说明的是「这次没问到」，不是「这个协议不行」。
/// 拿它们去翻转传输方式，用户会在网不好的时候被永久切到桥上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProbeOutcome {
    /// 端点受理了这个模型。
    Accepted,
    /// 端点明确拒绝（4xx，429/408 除外）—— 路由不认、渠道没配、协议没实现。
    Rejected,
    /// 没问出结论：超时、网络错误、5xx、429、408。
    Inconclusive,
}

/// 一个模型绑定的协议结论：既记录当前选出的传输方式，也记录它是否已经由
/// 权威来源（云厂商预设表）拍板，避免对已拍板的绑定再走探测流程。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ResolvedTransport {
    pub(super) transport: Option<ModelTransport>,
    pub(super) settled: bool,
}

impl ResolvedTransport {
    pub(super) const fn settled(transport: Option<ModelTransport>) -> Self {
        Self {
            transport,
            settled: true,
        }
    }

    pub(super) const fn unsettled(transport: Option<ModelTransport>) -> Self {
        Self {
            transport,
            settled: false,
        }
    }
}

/// 模型家族的默认协议倾向，决定无缓存时的探测先后顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModelFamily {
    Claude,
    OpenAiResponses,
    KnownOpenAiChat,
    Unknown,
}

pub(super) fn model_family(model_id: &str) -> ModelFamily {
    let name = model_id
        .rsplit_once('/')
        .map_or(model_id, |(_, tail)| tail)
        .trim()
        .to_ascii_lowercase();
    if name == "claude"
        || name.starts_with("claude-")
        || name.starts_with("claude_")
        || name.starts_with("claude.")
    {
        ModelFamily::Claude
    } else if name.contains("codex")
        || name.starts_with("gpt-5")
        || name.starts_with("gpt-6")
        || name.starts_with("gpt-daybreak")
        || matches!(name.as_str(), "o1" | "o3" | "o4")
        || name.starts_with("o1-")
        || name.starts_with("o3-")
        || name.starts_with("o4-")
    {
        ModelFamily::OpenAiResponses
    } else if name.starts_with("deepseek")
        || name.starts_with("qwen")
        || name.starts_with("qwq")
        || name.starts_with("kimi")
        || name.starts_with("moonshot")
        || name.starts_with("glm")
        || name.starts_with("grok")
        || name.starts_with("doubao")
        || name.starts_with("gpt-4")
        || name.starts_with("gpt-3")
        || name.starts_with("llama")
        || name.starts_with("mistral")
    {
        ModelFamily::KnownOpenAiChat
    } else {
        ModelFamily::Unknown
    }
}

pub(super) fn is_claude_model(id: &str) -> bool {
    model_family(id) == ModelFamily::Claude
}

/// 该应用在给定站点调用 `/v1/messages` 时使用的认证头种类。
/// 与 `claude_bridge::upstream_wants_bearer` 保持同一条判断规则。
pub(super) fn anthropic_endpoint(origin: &str, tool_id: &str) -> EndpointKind {
    if tool_id == "claude_desktop" || crate::provider_presets::anthropic_bearer(origin) {
        EndpointKind::AnthropicBearer
    } else {
        EndpointKind::AnthropicApiKey
    }
}

pub(super) fn cursorpp_starting_transport(model_id: &str) -> ClaudeTransport {
    if is_claude_model(model_id) {
        ClaudeTransport::DirectAnthropic
    } else {
        ClaudeTransport::ChatBridge
    }
}

/// 探测前（以及探测全无结论时）各应用的保守起点。
pub(super) fn starting_transport(tool_id: &str, model_id: &str) -> Option<ModelTransport> {
    match tool_id {
        "codex_desktop" => Some(ModelTransport::Codex(CodexTransport::DirectResponses)),
        "claude_code" | "claude_desktop" => {
            Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic))
        }
        "cursorpp" => Some(ModelTransport::Claude(cursorpp_starting_transport(
            model_id,
        ))),
        "workbuddy" => Some(ModelTransport::WorkBuddy(
            WorkBuddyTransport::ChatCompletions,
        )),
        _ => None,
    }
}

/// 云厂商说哪种格式是表里写好的，不用发一段对话去问。套餐的额度是按请求算的，
/// 条款也只许编程工具用它：客户端自己不该拿这把密钥发任何对话。
pub(super) fn preset_transport(
    origin: &str,
    tool_id: &str,
    model_id: &str,
) -> Option<ModelTransport> {
    let preset = crate::provider_presets::for_origin(origin)?;
    match tool_id {
        "codex_desktop" => Some(ModelTransport::Codex(if preset.responses {
            CodexTransport::DirectResponses
        } else {
            CodexTransport::ChatBridge
        })),
        "claude_code" | "claude_desktop" => Some(ModelTransport::Claude(
            if crate::provider_presets::anthropic_base(origin).is_some() {
                ClaudeTransport::DirectAnthropic
            } else if preset.responses && model_family(model_id) == ModelFamily::OpenAiResponses {
                ClaudeTransport::ResponsesBridge
            } else {
                ClaudeTransport::ChatBridge
            },
        )),
        "cursorpp" => Some(ModelTransport::Claude(
            if is_claude_model(model_id)
                && crate::provider_presets::anthropic_base(origin).is_some()
                && !crate::provider_presets::anthropic_bearer(origin)
            {
                ClaudeTransport::DirectAnthropic
            } else {
                ClaudeTransport::ChatBridge
            },
        )),
        "workbuddy" => Some(ModelTransport::WorkBuddy(
            if preset.responses && model_family(model_id) == ModelFamily::OpenAiResponses {
                WorkBuddyTransport::Responses
            } else {
                WorkBuddyTransport::ChatCompletions
            },
        )),
        _ => None,
    }
}

/// 为一条绑定给出初始协议与是否已由预设表拍板。
pub(super) fn resolve_initial(origin: &str, tool_id: &str, model_id: &str) -> ResolvedTransport {
    let Some(starting) = starting_transport(tool_id, model_id) else {
        return ResolvedTransport::settled(None);
    };
    if let Some(known) = preset_transport(origin, tool_id, model_id) {
        return ResolvedTransport::settled(Some(known));
    }
    ResolvedTransport::unsettled(Some(starting))
}

/// Claude 客户端（Claude Code / Claude Desktop）的协议探测顺序。
pub(super) fn claude_probe_order(model_id: &str) -> [ClaudeTransport; 3] {
    match model_family(model_id) {
        ModelFamily::OpenAiResponses => [
            ClaudeTransport::ResponsesBridge,
            ClaudeTransport::ChatBridge,
            ClaudeTransport::DirectAnthropic,
        ],
        ModelFamily::KnownOpenAiChat => [
            ClaudeTransport::ChatBridge,
            ClaudeTransport::DirectAnthropic,
            ClaudeTransport::ResponsesBridge,
        ],
        ModelFamily::Claude | ModelFamily::Unknown => [
            ClaudeTransport::DirectAnthropic,
            ClaudeTransport::ChatBridge,
            ClaudeTransport::ResponsesBridge,
        ],
    }
}

/// 按探测顺序解读 1–3 次探测结果：
/// - 第一个 `Accepted` 直接胜出；
/// - 遇 `Inconclusive` 立刻停止并回退 `fallback`（不因限流/抖动误切协议）；
/// - 只有 `Rejected` 才继续试下一个端点。
pub(super) fn claude_transport_from_ordered_probes(
    order: [ClaudeTransport; 3],
    outcomes: &[ProbeOutcome],
    fallback: ClaudeTransport,
) -> ClaudeTransport {
    for (candidate, outcome) in order.into_iter().zip(outcomes.iter().copied()) {
        match outcome {
            ProbeOutcome::Accepted => return candidate,
            ProbeOutcome::Inconclusive => return fallback,
            ProbeOutcome::Rejected => continue,
        }
    }
    fallback
}

/// WorkBuddy 的协议探测结论：
/// - GPT-5/6/Codex/o 系列先问 `/v1/responses`，受理就用 Responses；
/// - 其余模型先问 `/v1/chat/completions`，只有明确被拒且 `/v1/responses` 明确受理才切 Responses。
pub(super) fn workbuddy_transport_from_probes(
    model_id: &str,
    first: ProbeOutcome,
    second: Option<ProbeOutcome>,
) -> WorkBuddyTransport {
    if model_family(model_id) == ModelFamily::OpenAiResponses {
        if first == ProbeOutcome::Accepted {
            WorkBuddyTransport::Responses
        } else {
            WorkBuddyTransport::ChatCompletions
        }
    } else if first == ProbeOutcome::Rejected && second == Some(ProbeOutcome::Accepted) {
        WorkBuddyTransport::Responses
    } else {
        WorkBuddyTransport::ChatCompletions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_resolution_settles_presets_and_non_probed_tools() {
        assert_eq!(
            resolve_initial("https://api.openai.com", "claude_code", "gpt-5.3-codex"),
            ResolvedTransport::settled(Some(ModelTransport::Claude(
                ClaudeTransport::ResponsesBridge
            )))
        );
        assert_eq!(
            resolve_initial("https://station.example", "pi", "gpt-5.3-codex"),
            ResolvedTransport::settled(None)
        );
        assert_eq!(
            resolve_initial("https://station.example", "claude_code", "gpt-5.3-codex"),
            ResolvedTransport::unsettled(Some(ModelTransport::Claude(
                ClaudeTransport::DirectAnthropic
            )))
        );
        assert_eq!(
            anthropic_endpoint("https://station.example", "claude_code"),
            EndpointKind::AnthropicApiKey
        );
        assert_eq!(
            anthropic_endpoint("https://station.example", "claude_desktop"),
            EndpointKind::AnthropicBearer
        );
        assert_eq!(
            anthropic_endpoint("https://station.example", "codex_desktop"),
            EndpointKind::AnthropicApiKey
        );
    }

    #[test]
    fn ordered_claude_probes_follow_model_family_and_never_flip_on_inconclusive() {
        use ProbeOutcome::{Accepted, Inconclusive, Rejected};

        let gpt5 = claude_probe_order("gpt-5.3-codex");
        assert_eq!(
            gpt5,
            [
                ClaudeTransport::ResponsesBridge,
                ClaudeTransport::ChatBridge,
                ClaudeTransport::DirectAnthropic,
            ]
        );
        assert_eq!(
            claude_transport_from_ordered_probes(
                gpt5,
                &[Accepted],
                ClaudeTransport::DirectAnthropic
            ),
            ClaudeTransport::ResponsesBridge
        );
        assert_eq!(
            claude_transport_from_ordered_probes(
                gpt5,
                &[Rejected, Accepted],
                ClaudeTransport::DirectAnthropic
            ),
            ClaudeTransport::ChatBridge
        );
        assert_eq!(
            claude_transport_from_ordered_probes(
                gpt5,
                &[Inconclusive],
                ClaudeTransport::DirectAnthropic
            ),
            ClaudeTransport::DirectAnthropic
        );

        let ds = claude_probe_order("deepseek-v4.1-flash");
        assert_eq!(
            ds,
            [
                ClaudeTransport::ChatBridge,
                ClaudeTransport::DirectAnthropic,
                ClaudeTransport::ResponsesBridge,
            ]
        );
        assert_eq!(
            claude_transport_from_ordered_probes(ds, &[Accepted], ClaudeTransport::DirectAnthropic),
            ClaudeTransport::ChatBridge
        );
        assert_eq!(
            claude_transport_from_ordered_probes(
                ds,
                &[Rejected, Accepted],
                ClaudeTransport::DirectAnthropic
            ),
            ClaudeTransport::DirectAnthropic
        );

        let claude = claude_probe_order("claude-sonnet-4-6");
        assert_eq!(
            claude,
            [
                ClaudeTransport::DirectAnthropic,
                ClaudeTransport::ChatBridge,
                ClaudeTransport::ResponsesBridge,
            ]
        );
        assert_eq!(
            claude_transport_from_ordered_probes(
                claude,
                &[Rejected, Rejected, Accepted],
                ClaudeTransport::DirectAnthropic
            ),
            ClaudeTransport::ResponsesBridge
        );
    }

    #[test]
    fn workbuddy_probe_decisions_select_responses_for_codex_and_responses_only_models() {
        use ProbeOutcome::{Accepted, Inconclusive, Rejected};

        assert_eq!(
            workbuddy_transport_from_probes("gpt-5.3-codex", Accepted, None),
            WorkBuddyTransport::Responses
        );
        assert_eq!(
            workbuddy_transport_from_probes("gpt-5.3-codex", Rejected, None),
            WorkBuddyTransport::ChatCompletions
        );
        assert_eq!(
            workbuddy_transport_from_probes("gpt-5.3-codex", Inconclusive, None),
            WorkBuddyTransport::ChatCompletions
        );
        assert_eq!(
            workbuddy_transport_from_probes("deepseek-chat", Accepted, None),
            WorkBuddyTransport::ChatCompletions
        );
        assert_eq!(
            workbuddy_transport_from_probes("custom-responses-only", Rejected, Some(Accepted)),
            WorkBuddyTransport::Responses
        );
    }
}
