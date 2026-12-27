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

/// 为一条绑定给出初始协议与是否已由预设表或分组声明拍板。
///
/// `group_endpoints` 是站点 `/api/pricing` 里这个计费分组下这个型号的
/// `supported_endpoint_types`；不知道（粘贴密钥、`auto` 分组、型号不在价目表里）
/// 时传空切片，照旧探测。
pub(super) fn resolve_initial(
    origin: &str,
    tool_id: &str,
    model_id: &str,
    group_endpoints: &[String],
) -> ResolvedTransport {
    let Some(starting) = starting_transport(tool_id, model_id) else {
        return ResolvedTransport::settled(None);
    };
    if let Some(known) = preset_transport(origin, tool_id, model_id) {
        return ResolvedTransport::settled(Some(known));
    }
    if let Some(native) = group_native_transport(tool_id, model_id, group_endpoints) {
        return ResolvedTransport::settled(Some(native));
    }
    ResolvedTransport::unsettled(Some(starting))
}

/// 中转站分组的 `/v1/chat/completions` 入口（new-api 的 `EndpointTypeOpenAI`）。
const ENDPOINT_CHAT: &str = "openai";
/// 中转站分组的 `/v1/responses` 入口（new-api 的 `EndpointTypeOpenAIResponse`）。
const ENDPOINT_RESPONSES: &str = "openai-response";
/// 中转站分组的 `/v1/messages` 入口（new-api 的 `EndpointTypeAnthropic`）。
const ENDPOINT_ANTHROPIC: &str = "anthropic";

/// 分组原生说这个应用会说的协议时，直接定下用哪种，不探测、不转换，原样转发：
///
/// - Codex：分组有 Responses 入口。
/// - Claude Code / Claude 桌面版：分组有 Anthropic 入口。
/// - WorkBuddy（Chat、Responses 都会说）：分组有 Chat 入口就优先用 Chat，只有
///   Responses 入口时才用 Responses（WorkBuddy 内置的 `@openai/agents` SDK 在
///   Responses 模式收尾时会用严格 Zod schema 校验 `usage.input_tokens_details`，
///   中转站附带嵌套对象时会直接抛错中断整轮对话）。
/// - Cursor++（Chat、Anthropic 都会说）：Claude 系型号且分组有 Anthropic 入口时用
///   Anthropic，否则分组有 Chat 入口就用 Chat，只有 Anthropic 入口就用 Anthropic。
///
/// 依据是 new-api 的 `GetEndpointTypesByChannelType`：这份列表按分组里渠道的
/// **类型**算，写的是上游原生收哪几种格式（Codex 渠道只有 Responses 一族，
/// Anthropic 渠道是 Anthropic + Chat，号池类的 Sub2API/NewAPI 渠道全收）。
/// 分组声明了原生入口，就不该再拿一次简陋的探测去推翻它：号池分组可能按
/// 请求形状回 400/403，被判成「不支持」后型号会被永久钉到协议转换上。
///
/// 例外：Claude 系型号进 Codex 时，分组若同时有 Anthropic 入口，照旧先问
/// `/v1/messages` 走本机 Messages 桥 —— 站点替 Codex 转成 Claude 时不标缓存
/// 断点、丢 reasoning，本机转能保住它们。
pub(super) fn group_native_transport(
    tool_id: &str,
    model_id: &str,
    group_endpoints: &[String],
) -> Option<ModelTransport> {
    let declares = |endpoint: &str| group_endpoints.iter().any(|e| e == endpoint);
    match tool_id {
        "codex_desktop" => (declares(ENDPOINT_RESPONSES)
            && !(is_claude_model(model_id) && declares(ENDPOINT_ANTHROPIC)))
        .then_some(ModelTransport::Codex(CodexTransport::DirectResponses)),
        // 只有 Claude 系（和认不出的）型号才凭分组的 Anthropic 入口直连：号池类
        // 渠道的入口列表什么格式都写，GPT 分组照样列着 `anthropic`，真发过去却回
        // 403「This group does not allow /v1/messages dispatch」。GPT 和常见 Chat 系
        // 型号按探测的先后顺序挑分组声明了的 OpenAI 入口走本机转换，都没声明就去探。
        "claude_code" | "claude_desktop" => {
            let transport = match model_family(model_id) {
                ModelFamily::Claude | ModelFamily::Unknown => {
                    declares(ENDPOINT_ANTHROPIC).then_some(ClaudeTransport::DirectAnthropic)
                }
                ModelFamily::OpenAiResponses if declares(ENDPOINT_RESPONSES) => {
                    Some(ClaudeTransport::ResponsesBridge)
                }
                ModelFamily::OpenAiResponses | ModelFamily::KnownOpenAiChat => {
                    declares(ENDPOINT_CHAT).then_some(ClaudeTransport::ChatBridge)
                }
            }?;
            Some(ModelTransport::Claude(transport))
        }
        // WorkBuddy 内置的 `@openai/agents` SDK 在 Responses 模式收尾时会用严格 Zod schema
        // 校验 `usage.input_tokens_details`（要求值全为数字），中转站若带嵌套对象（如
        // `cache_write_tokens_details`）会直接抛出 ZodError 并中断整轮对话；Chat 模式只
        // 显式读 `cached_tokens` 数值字段，不受影响。因此只要分组有 Chat 入口就优先走 Chat，
        // 仅纯 Responses 渠道回退到 Responses。
        "workbuddy" => {
            let transport = if declares(ENDPOINT_CHAT) {
                WorkBuddyTransport::ChatCompletions
            } else if declares(ENDPOINT_RESPONSES) {
                WorkBuddyTransport::Responses
            } else {
                return None;
            };
            Some(ModelTransport::WorkBuddy(transport))
        }
        "cursorpp" => {
            let transport = if is_claude_model(model_id) && declares(ENDPOINT_ANTHROPIC) {
                ClaudeTransport::DirectAnthropic
            } else if declares(ENDPOINT_CHAT) {
                ClaudeTransport::ChatBridge
            } else if declares(ENDPOINT_ANTHROPIC) {
                ClaudeTransport::DirectAnthropic
            } else {
                return None;
            };
            Some(ModelTransport::Claude(transport))
        }
        _ => None,
    }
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
/// 统一先问 `/v1/chat/completions`，只有明确被拒且 `/v1/responses` 明确受理才切 Responses。
/// （WorkBuddy 的 Responses 模式在中转站扩展嵌套 `usage` 字段时会抛 ZodError 中断，
/// 因此仅纯 Responses 渠道回退到 Responses。）
pub(super) fn workbuddy_transport_from_probes(
    chat: ProbeOutcome,
    responses: Option<ProbeOutcome>,
) -> WorkBuddyTransport {
    if chat == ProbeOutcome::Rejected && responses == Some(ProbeOutcome::Accepted) {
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
            resolve_initial(
                "https://api.openai.com",
                "claude_code",
                "gpt-5.3-codex",
                &[]
            ),
            ResolvedTransport::settled(Some(ModelTransport::Claude(
                ClaudeTransport::ResponsesBridge
            )))
        );
        assert_eq!(
            resolve_initial("https://station.example", "pi", "gpt-5.3-codex", &[]),
            ResolvedTransport::settled(None)
        );
        assert_eq!(
            resolve_initial(
                "https://station.example",
                "claude_code",
                "gpt-5.3-codex",
                &[]
            ),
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
    fn a_group_that_declares_a_protocol_the_app_speaks_is_settled_without_probing() {
        let endpoints = |list: &[&str]| list.iter().map(|e| e.to_string()).collect::<Vec<_>>();
        // 线上 yeschoy.com 2026-12-20 的真实声明。
        let gpt_pool = endpoints(&[
            "openai",
            "openai-response",
            "openai-response-compact",
            "anthropic",
            "gemini",
            "openai-alpha-search",
        ]);
        let ccmax = endpoints(&["anthropic", "openai", "openai-response"]);
        let chat_only = endpoints(&["openai"]);
        let station = "https://station.example";

        let direct_codex = ResolvedTransport::settled(Some(ModelTransport::Codex(
            CodexTransport::DirectResponses,
        )));
        let direct_claude = ResolvedTransport::settled(Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        )));

        // 分组有 Responses 入口：Codex 原样转发，型号叫什么都一样。
        assert_eq!(
            resolve_initial(station, "codex_desktop", "gpt-6-astra", &gpt_pool),
            direct_codex
        );
        assert_eq!(
            resolve_initial(station, "codex_desktop", "my-pool-model", &gpt_pool),
            direct_codex
        );
        // 分组有 Anthropic 入口：Claude 系型号进 Claude Code / 桌面版原样转发；
        // GPT 型号不信号池写的 Anthropic 入口，走本机转换。
        let claude = |t| ResolvedTransport::settled(Some(ModelTransport::Claude(t)));
        for tool in ["claude_code", "claude_desktop"] {
            assert_eq!(
                resolve_initial(station, tool, "claude-fable-5", &ccmax),
                direct_claude
            );
            assert_eq!(
                resolve_initial(station, tool, "gpt-6-astra", &gpt_pool),
                claude(ClaudeTransport::ResponsesBridge)
            );
            let all = endpoints(&["anthropic", "openai", "openai-response"]);
            assert_eq!(
                resolve_initial(station, tool, "gpt-6-astra", &all),
                claude(ClaudeTransport::ResponsesBridge)
            );
            assert_eq!(
                resolve_initial(
                    station,
                    tool,
                    "gpt-6-astra",
                    &endpoints(&["anthropic", "openai"])
                ),
                claude(ClaudeTransport::ChatBridge)
            );
            assert_eq!(
                resolve_initial(station, tool, "deepseek-v4", &all),
                claude(ClaudeTransport::ChatBridge)
            );
            assert_eq!(
                resolve_initial(station, tool, "my-pool-model", &all),
                direct_claude
            );
            // 只写了 Anthropic 入口的 GPT 分组：不信，去探。
            assert!(
                !resolve_initial(station, tool, "gpt-6-astra", &endpoints(&["anthropic"])).settled
            );
        }
        // Claude 系型号进 Codex，分组也有 Anthropic 入口：照旧探测，好走本机 Messages 桥。
        assert!(!resolve_initial(station, "codex_desktop", "claude-fable-5", &ccmax).settled);
        // 分组没声明应用的原生入口，或者不知道：照旧探测。
        assert!(!resolve_initial(station, "codex_desktop", "gpt-6.1-terra", &chat_only).settled);
        // GPT 型号进 Claude Code、分组只有 Chat 入口：直接走本机 Chat 转换。
        assert_eq!(
            resolve_initial(station, "claude_code", "gpt-6.1-terra", &chat_only),
            ResolvedTransport::settled(Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)))
        );
        assert!(!resolve_initial(station, "codex_desktop", "gpt-6-astra", &[]).settled);
        assert!(!resolve_initial(station, "claude_code", "claude-fable-5", &[]).settled);

        // 分组有 Chat 入口：说 Chat 的应用直接用 Chat，不探。
        let deepseek_group = endpoints(&["anthropic", "openai", "openai-response"]);
        let workbuddy =
            |model: &str, list: &[String]| resolve_initial(station, "workbuddy", model, list);
        let wb = |t| ResolvedTransport::settled(Some(ModelTransport::WorkBuddy(t)));
        assert_eq!(
            workbuddy("deepseek-v4.1-flash", &deepseek_group),
            wb(WorkBuddyTransport::ChatCompletions)
        );
        assert_eq!(
            workbuddy("gpt-6.1-terra", &chat_only),
            wb(WorkBuddyTransport::ChatCompletions)
        );
        assert_eq!(
            workbuddy("gpt-6-astra", &gpt_pool),
            wb(WorkBuddyTransport::ChatCompletions)
        );
        assert_eq!(
            workbuddy("gpt-6-astra", &endpoints(&["openai-response"])),
            wb(WorkBuddyTransport::Responses)
        );
        assert_eq!(
            workbuddy("some-model", &endpoints(&["openai-response"])),
            wb(WorkBuddyTransport::Responses)
        );
        assert!(!workbuddy("deepseek-v4.1-flash", &endpoints(&["anthropic"])).settled);
        assert!(!workbuddy("deepseek-v4.1-flash", &[]).settled);

        let cursorpp =
            |model: &str, list: &[String]| resolve_initial(station, "cursorpp", model, list);
        let cp = |t| ResolvedTransport::settled(Some(ModelTransport::Claude(t)));
        assert_eq!(
            cursorpp("deepseek-v4.1-flash", &deepseek_group),
            cp(ClaudeTransport::ChatBridge)
        );
        assert_eq!(
            cursorpp("gpt-6.1-terra", &chat_only),
            cp(ClaudeTransport::ChatBridge)
        );
        assert_eq!(
            cursorpp("claude-fable-5", &ccmax),
            cp(ClaudeTransport::DirectAnthropic)
        );
        assert_eq!(
            cursorpp("some-model", &endpoints(&["anthropic"])),
            cp(ClaudeTransport::DirectAnthropic)
        );
        assert!(!cursorpp("gpt-6-astra", &endpoints(&["openai-response"])).settled);
        assert!(!cursorpp("deepseek-v4.1-flash", &[]).settled);
        // 内置云厂商听预设表的。
        assert_eq!(
            resolve_initial(
                "https://api.deepseek.com",
                "codex_desktop",
                "gpt-5.6-sol",
                &gpt_pool
            ),
            ResolvedTransport::settled(preset_transport(
                "https://api.deepseek.com",
                "codex_desktop",
                "gpt-5.6-sol"
            ))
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
    fn workbuddy_probe_decisions_prefer_chat_and_fallback_only_for_responses_only_models() {
        use ProbeOutcome::{Accepted, Inconclusive, Rejected};

        assert_eq!(
            workbuddy_transport_from_probes(Accepted, None),
            WorkBuddyTransport::ChatCompletions
        );
        assert_eq!(
            workbuddy_transport_from_probes(Inconclusive, None),
            WorkBuddyTransport::ChatCompletions
        );
        assert_eq!(
            workbuddy_transport_from_probes(Rejected, Some(Accepted)),
            WorkBuddyTransport::Responses
        );
        assert_eq!(
            workbuddy_transport_from_probes(Rejected, Some(Rejected)),
            WorkBuddyTransport::ChatCompletions
        );
        assert_eq!(
            workbuddy_transport_from_probes(Rejected, Some(Inconclusive)),
            WorkBuddyTransport::ChatCompletions
        );
    }
}
