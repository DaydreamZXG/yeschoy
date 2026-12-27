//! 粘贴密钥接入：用户自己的那把密钥直接写进应用，不向站点另铸密钥。
//!
//! 授权登录的站点能替每个应用、每个分组铸一把受限密钥；只给了一把密钥的站点
//! 做不到，也没有账户接口可问。所以这里只做 OpenAI 兼容接口能回答的两件事：
//! 这把密钥看不看得到这些模型，以及 Claude 该直连还是过桥。
use super::*;
use crate::net_route::SendWithFallback;

/// 没有账户，也就没有分组：所有模型共用这一把密钥。
pub(super) fn lease(key: &str) -> TokenLease {
    TokenLease {
        id: 0,
        key: key.to_owned(),
        // 不是我们铸的：失败回滚时不删，换新时也没有旧的要退。
        created: false,
        updated: None,
        retire_after_commit: Vec::new(),
    }
}

/// 每个绑定的分组各配一份同样的密钥，后面的流程照旧按分组找。
pub(super) fn leases(bindings: &[ModelBinding], key: &str) -> Vec<(String, TokenLease)> {
    let mut leases: Vec<(String, TokenLease)> = Vec::new();
    for binding in bindings {
        if !leases
            .iter()
            .any(|(group, _)| group == &binding.billing_group)
        {
            leases.push((binding.billing_group.clone(), lease(key)));
        }
    }
    leases
}

/// 一次 `/v1/models` 的结果怎么判。抽成纯函数，不联网也能测。
fn transports_from_catalogue(
    status: u16,
    catalogue: &Value,
    bindings: &[ModelBinding],
    tool_id: &str,
) -> Result<Vec<Option<ModelTransport>>, ActivationFailure> {
    if matches!(status, 401 | 403) {
        return Err(ActivationFailure::SignedOut);
    }
    if !(200..300).contains(&status) {
        return Err(ActivationFailure::ServerUnavailable);
    }
    let listed = crate::station_probe::model_ids(catalogue);
    if !bindings
        .iter()
        .all(|binding| listed.contains(&binding.model_id))
        || !model_supports_tool(catalogue, "", tool_id)
    {
        return Err(ActivationFailure::UnsupportedModel);
    }
    Ok(bindings
        .iter()
        .map(|binding| protocol::starting_transport(tool_id, &binding.model_id))
        .collect())
}

pub(super) async fn validate_models(
    origin: &str,
    key: &str,
    bindings: &[ModelBinding],
    tool_id: &str,
) -> Result<Vec<protocol::ResolvedTransport>, ActivationFailure> {
    let (status, catalogue) = native_account_json(
        Method::GET,
        &format!("{}/models", crate::provider_presets::openai_base(origin)),
        key,
        None,
    )
    .await
    .map_err(|_| ActivationFailure::ServerUnavailable)?;
    let _ = transports_from_catalogue(status, &catalogue, bindings, tool_id)?;
    Ok(bindings
        .iter()
        .map(|binding| protocol::resolve_initial(origin, tool_id, &binding.model_id, &[]))
        .collect())
}

/// Claude 该直连还是过桥。
///
/// 只有一种情况改走桥：站点**明确拒绝** Anthropic 格式、而 Chat 格式**明确可用**
/// —— 也就是只会说 OpenAI 格式的站。问不出结论一律停在直连，理由和 Codex
/// 那边一样：把能直连的错判成过桥是主动降级，反过来只是维持现状。
fn claude_transport_from_probes(
    messages: ProbeOutcome,
    chat: Option<ProbeOutcome>,
) -> ClaudeTransport {
    if messages == ProbeOutcome::Rejected && chat == Some(ProbeOutcome::Accepted) {
        ClaudeTransport::ChatBridge
    } else {
        ClaudeTransport::DirectAnthropic
    }
}

fn chat_first_transport_from_probes(
    chat: ProbeOutcome,
    messages: Option<ProbeOutcome>,
) -> ClaudeTransport {
    if chat == ProbeOutcome::Rejected && messages == Some(ProbeOutcome::Accepted) {
        ClaudeTransport::DirectAnthropic
    } else {
        ClaudeTransport::ChatBridge
    }
}

fn messages_probe_body(model: &str) -> Value {
    json!({
        "model": model,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
        "stream": false,
    })
}

/// 和真实请求用同一种认证方式探：Claude Desktop 与 Bearer 专用厂商发 Bearer，
/// Claude Code / Codex / Cursor++ 发 `x-api-key`（见 `claude_bridge::send_upstream`）。
/// 换一种方式探出来的结论不能代表应用真正发出去的那一种。
async fn probe_messages_once_with_bearer(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    bearer: bool,
) -> ProbeOutcome {
    let url = format!(
        "{}/v1/messages",
        crate::provider_presets::anthropic_base(origin).unwrap_or_else(|| origin.to_owned())
    );
    let request = client
        .post(url)
        .header("anthropic-version", "2023-06-01")
        .json(&messages_probe_body(model));
    let request = if bearer {
        request.bearer_auth(key)
    } else {
        request.header("x-api-key", key)
    };
    match tokio::time::timeout(PROBE_ATTEMPT_BUDGET, request.send_with_fallback()).await {
        Ok(Ok(response)) => probe_outcome_for(response.status()),
        _ => ProbeOutcome::Inconclusive,
    }
}

pub(super) async fn probe_messages_with_bearer(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    bearer: bool,
) -> (ProbeOutcome, u8) {
    for attempt in 1..=PROBE_ATTEMPTS {
        let outcome = probe_messages_once_with_bearer(client, origin, key, model, bearer).await;
        if outcome != ProbeOutcome::Inconclusive {
            return (outcome, attempt);
        }
        if attempt < PROBE_ATTEMPTS {
            tokio::time::sleep(PROBE_RETRY_DELAY).await;
        }
    }
    (ProbeOutcome::Inconclusive, PROBE_ATTEMPTS)
}

/// 按模型家族的原生协议顺序对 Claude 客户端做三路探测（Messages / Chat / Responses），
/// 优先复用本地跨应用协议缓存，只补探缺失的端点。
async fn probe_claude_transport(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    binding: &ModelBinding,
    key: &str,
    tool_id: &str,
    fallback: ClaudeTransport,
) -> (ClaudeTransport, bool) {
    use crate::protocol_cache::EndpointKind;

    let model = &binding.model_id;
    let order = protocol::claude_probe_order(model);
    let mut outcomes = Vec::with_capacity(order.len());
    let mut used_network = false;
    for candidate in order {
        let endpoint = match candidate {
            ClaudeTransport::DirectAnthropic => protocol::anthropic_endpoint(origin, tool_id),
            ClaudeTransport::ChatBridge => EndpointKind::OpenAiChat,
            ClaudeTransport::ResponsesBridge => EndpointKind::OpenAiResponses,
        };
        let (outcome, _, hit_network) = resolve_endpoint(
            cache,
            client,
            origin,
            &binding.billing_group,
            key,
            model,
            endpoint,
        )
        .await;
        used_network |= hit_network;
        outcomes.push(outcome);
        if outcome != ProbeOutcome::Rejected {
            break;
        }
    }
    let transport = protocol::claude_transport_from_ordered_probes(order, &outcomes, fallback);
    log::info!(
        "claude_probe model={model} order={order:?} outcomes={outcomes:?} cached={} transport={}",
        !used_network,
        transport.credential_value()
    );
    (transport, used_network)
}

/// Cursor++ 只有 Anthropic（x-api-key）与 OpenAI Chat 两种直连协议，不走 ResponsesBridge。
async fn probe_cursorpp_messages_first(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    billing_group: &str,
    key: &str,
    model: &str,
    tool_id: &str,
) -> (ClaudeTransport, bool) {
    use crate::protocol_cache::EndpointKind;

    let (messages, _, mut used_network) = resolve_endpoint(
        cache,
        client,
        origin,
        billing_group,
        key,
        model,
        protocol::anthropic_endpoint(origin, tool_id),
    )
    .await;
    let chat = if messages == ProbeOutcome::Rejected {
        let (outcome, _, chat_network) = resolve_endpoint(
            cache,
            client,
            origin,
            billing_group,
            key,
            model,
            EndpointKind::OpenAiChat,
        )
        .await;
        used_network |= chat_network;
        Some(outcome)
    } else {
        None
    };
    let transport = claude_transport_from_probes(messages, chat);
    log::info!(
        "cursorpp_probe model={model} messages={messages:?} chat={chat:?} cached={} transport={}",
        !used_network,
        transport.credential_value()
    );
    (transport, used_network)
}

async fn probe_chat_first_transport(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    billing_group: &str,
    key: &str,
    model: &str,
    tool_id: &str,
) -> (ClaudeTransport, bool) {
    use crate::protocol_cache::EndpointKind;

    let (chat, _, mut used_network) = resolve_endpoint(
        cache,
        client,
        origin,
        billing_group,
        key,
        model,
        EndpointKind::OpenAiChat,
    )
    .await;
    let messages = if chat == ProbeOutcome::Rejected {
        let (outcome, _, msg_network) = resolve_endpoint(
            cache,
            client,
            origin,
            billing_group,
            key,
            model,
            protocol::anthropic_endpoint(origin, tool_id),
        )
        .await;
        used_network |= msg_network;
        Some(outcome)
    } else {
        None
    };
    let transport = chat_first_transport_from_probes(chat, messages);
    log::info!(
        "cursorpp_probe model={model} chat={chat:?} messages={messages:?} cached={} transport={}",
        !used_network,
        transport.credential_value()
    );
    (transport, used_network)
}

async fn probe_workbuddy_transport(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    billing_group: &str,
    key: &str,
    model: &str,
) -> (tool_credentials::WorkBuddyTransport, bool) {
    use crate::protocol_cache::EndpointKind;

    let (chat, _, mut used_network) = resolve_endpoint(
        cache,
        client,
        origin,
        billing_group,
        key,
        model,
        EndpointKind::OpenAiChat,
    )
    .await;
    let responses = if chat == ProbeOutcome::Rejected {
        let (outcome, _, second_network) = resolve_endpoint(
            cache,
            client,
            origin,
            billing_group,
            key,
            model,
            EndpointKind::OpenAiResponses,
        )
        .await;
        used_network |= second_network;
        Some(outcome)
    } else {
        None
    };
    let transport = protocol::workbuddy_transport_from_probes(chat, responses);
    log::info!(
        "workbuddy_probe model={model} chat={chat:?} responses={responses:?} \
         cached={} transport={}",
        !used_network,
        transport.credential_value()
    );
    (transport, used_network)
}

/// 粘贴密钥的站和授权登录的站都探：每个型号用它自己分组的那把密钥。站点
/// 价格表里写的「支持 Claude 格式」不算数 —— 旧站 yeschoy.com 的 DeepSeek
/// Flash 分组写着支持，`/v1/messages` 实际回 404。
pub(super) async fn apply_claude_probes(
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    let Ok(client) = crate::account_v2::shared_http_client() else {
        return Vec::new();
    };
    apply_claude_probes_with_cache(
        crate::protocol_cache::global(),
        client,
        origin,
        tool_id,
        bindings,
        leases,
        transports,
    )
    .await
}

#[cfg(test)]
async fn apply_claude_probes_with(
    client: &reqwest::Client,
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
    let cache = crate::protocol_cache::ProtocolCache::in_memory();
    let _ = apply_claude_probes_with_cache(
        &cache, client, origin, tool_id, bindings, leases, transports,
    )
    .await;
}

async fn apply_claude_probes_with_cache(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    // 带着下标探、按下标写回，和 `apply_codex_probes_with` 同一个理由。
    let probes = bindings
        .iter()
        .enumerate()
        .filter_map(|(index, binding)| {
            let initial = match transports.get(index) {
                Some(Some(ModelTransport::Claude(t))) => *t,
                _ => return None,
            };
            let key = &leases
                .iter()
                .find(|(group, _)| group == &binding.billing_group)?
                .1
                .key;
            Some(async move {
                (
                    index,
                    probe_claude_transport(cache, client, origin, binding, key, tool_id, initial)
                        .await,
                )
            })
        })
        .collect::<Vec<_>>();
    let probed = probed_within(probes, PROBE_BATCH_BUDGET).await;
    let mut network_probed = Vec::new();
    for (index, (transport, used_network)) in probed {
        if let Some(slot) = transports.get_mut(index) {
            *slot = Some(ModelTransport::Claude(transport));
        }
        if used_network {
            if let Some(binding) = bindings.get(index) {
                network_probed.push(binding.model_id.clone());
            }
        }
    }
    network_probed
}

pub(super) async fn apply_cursorpp_probes(
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    let Ok(client) = crate::account_v2::shared_http_client() else {
        return Vec::new();
    };
    apply_cursorpp_probes_with_cache(
        crate::protocol_cache::global(),
        client,
        origin,
        tool_id,
        bindings,
        leases,
        transports,
    )
    .await
}

#[cfg(test)]
async fn apply_cursorpp_probes_with(
    client: &reqwest::Client,
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
    let cache = crate::protocol_cache::ProtocolCache::in_memory();
    let _ = apply_cursorpp_probes_with_cache(
        &cache, client, origin, tool_id, bindings, leases, transports,
    )
    .await;
}

async fn apply_cursorpp_probes_with_cache(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    let probes = bindings
        .iter()
        .enumerate()
        .filter_map(|(index, binding)| {
            let initial = match transports.get(index) {
                Some(Some(ModelTransport::Claude(t))) => *t,
                _ => return None,
            };
            let key = &leases
                .iter()
                .find(|(group, _)| group == &binding.billing_group)?
                .1
                .key;
            Some(async move {
                let probed = match initial {
                    ClaudeTransport::DirectAnthropic => {
                        probe_cursorpp_messages_first(
                            cache,
                            client,
                            origin,
                            &binding.billing_group,
                            key,
                            &binding.model_id,
                            tool_id,
                        )
                        .await
                    }
                    ClaudeTransport::ChatBridge | ClaudeTransport::ResponsesBridge => {
                        probe_chat_first_transport(
                            cache,
                            client,
                            origin,
                            &binding.billing_group,
                            key,
                            &binding.model_id,
                            tool_id,
                        )
                        .await
                    }
                };
                (index, probed)
            })
        })
        .collect::<Vec<_>>();
    let probed = probed_within(probes, PROBE_BATCH_BUDGET).await;
    let mut network_probed = Vec::new();
    for (index, (transport, used_network)) in probed {
        if let Some(slot) = transports.get_mut(index) {
            *slot = Some(ModelTransport::Claude(transport));
        }
        if used_network {
            if let Some(binding) = bindings.get(index) {
                network_probed.push(binding.model_id.clone());
            }
        }
    }
    network_probed
}

pub(super) async fn apply_workbuddy_probes(
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    let Ok(client) = crate::account_v2::shared_http_client() else {
        return Vec::new();
    };
    apply_workbuddy_probes_with_cache(
        crate::protocol_cache::global(),
        client,
        origin,
        bindings,
        leases,
        transports,
    )
    .await
}

#[cfg(test)]
async fn apply_workbuddy_probes_with(
    client: &reqwest::Client,
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
    let cache = crate::protocol_cache::ProtocolCache::in_memory();
    let _ = apply_workbuddy_probes_with_cache(&cache, client, origin, bindings, leases, transports)
        .await;
}

async fn apply_workbuddy_probes_with_cache(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    let probes = bindings
        .iter()
        .enumerate()
        .filter_map(|(index, binding)| {
            if !matches!(
                transports.get(index),
                Some(Some(ModelTransport::WorkBuddy(_)))
            ) {
                return None;
            }
            let key = &leases
                .iter()
                .find(|(group, _)| group == &binding.billing_group)?
                .1
                .key;
            Some(async move {
                (
                    index,
                    probe_workbuddy_transport(
                        cache,
                        client,
                        origin,
                        &binding.billing_group,
                        key,
                        &binding.model_id,
                    )
                    .await,
                )
            })
        })
        .collect::<Vec<_>>();
    let probed = probed_within(probes, PROBE_BATCH_BUDGET).await;
    let mut network_probed = Vec::new();
    for (index, (transport, used_network)) in probed {
        if let Some(slot) = transports.get_mut(index) {
            *slot = Some(ModelTransport::WorkBuddy(transport));
        }
        if used_network {
            if let Some(binding) = bindings.get(index) {
                network_probed.push(binding.model_id.clone());
            }
        }
    }
    network_probed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vendor_is_wired_from_the_table_and_never_probed_with_a_conversation() {
        use tool_credentials::CodexTransport;
        for (origin, tool, model, expected) in [
            (
                "https://open.bigmodel.cn",
                "codex_desktop",
                "glm-5",
                Some(ModelTransport::Codex(CodexTransport::ChatBridge)),
            ),
            (
                "https://openrouter.ai",
                "codex_desktop",
                "gpt-5",
                Some(ModelTransport::Codex(CodexTransport::DirectResponses)),
            ),
            (
                "https://open.bigmodel.cn",
                "claude_code",
                "glm-5",
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
            ),
            (
                "https://api.openai.com",
                "claude_desktop",
                "gpt-5",
                Some(ModelTransport::Claude(ClaudeTransport::ResponsesBridge)),
            ),
            (
                "https://api.openai.com",
                "claude_desktop",
                "gpt-4o",
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ),
            (
                "https://api.openai.com",
                "workbuddy",
                "gpt-5.3-codex",
                Some(ModelTransport::WorkBuddy(
                    tool_credentials::WorkBuddyTransport::Responses,
                )),
            ),
            (
                "https://api.openai.com",
                "workbuddy",
                "gpt-4o",
                Some(ModelTransport::WorkBuddy(
                    tool_credentials::WorkBuddyTransport::ChatCompletions,
                )),
            ),
            (
                "https://open.bigmodel.cn",
                "workbuddy",
                "glm-5",
                Some(ModelTransport::WorkBuddy(
                    tool_credentials::WorkBuddyTransport::ChatCompletions,
                )),
            ),
            (
                "https://openrouter.ai",
                "cursorpp",
                "anthropic/claude-sonnet-4.5",
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
            ),
            (
                "https://openrouter.ai",
                "cursorpp",
                "openai/gpt-5",
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ),
            (
                "https://api.openai.com",
                "cursorpp",
                "claude-sonnet-4.5",
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ),
            (
                "https://ollama.com",
                "cursorpp",
                "claude-sonnet-4.5",
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ),
            ("https://open.bigmodel.cn", "pi", "glm-5", None),
            ("https://relay.example.com", "codex_desktop", "gpt-5", None),
            (
                "https://relay.example.com",
                "claude_code",
                "claude-sonnet",
                None,
            ),
            (
                "https://relay.example.com",
                "cursorpp",
                "claude-sonnet",
                None,
            ),
        ] {
            assert_eq!(
                protocol::preset_transport(origin, tool, model),
                expected,
                "{origin} {tool} {model}"
            );
        }
    }

    fn binding(model: &str, group: &str) -> ModelBinding {
        ModelBinding {
            model_id: model.into(),
            billing_group: group.into(),
        }
    }

    #[test]
    fn a_pasted_key_is_never_deleted_or_retired() {
        let leases = leases(
            &[
                binding("a", "default"),
                binding("b", "default"),
                binding("c", "vip"),
            ],
            "sk-user-key",
        );
        assert_eq!(leases.len(), 2);
        for (_, lease) in &leases {
            assert_eq!(lease.key, "sk-user-key");
            assert!(!lease.created);
            assert!(lease.retire_after_commit.is_empty());
        }
    }

    #[test]
    fn the_catalogue_decides_what_the_key_can_use() {
        let catalogue = json!({"data": [{"id": "gpt-5"}, {"id": "claude-x"}]});
        let wanted = [binding("gpt-5", "default")];
        assert_eq!(
            transports_from_catalogue(200, &catalogue, &wanted, "codex_desktop").unwrap(),
            vec![Some(ModelTransport::Codex(
                tool_credentials::CodexTransport::DirectResponses
            ))]
        );
        assert_eq!(
            transports_from_catalogue(200, &catalogue, &wanted, "pi").unwrap(),
            vec![None]
        );
        let missing = [binding("not-here", "default")];
        assert!(matches!(
            transports_from_catalogue(200, &catalogue, &missing, "pi"),
            Err(ActivationFailure::UnsupportedModel)
        ));
        // 密钥被站点收回，和「站点暂时没答上来」是两件事。
        assert!(matches!(
            transports_from_catalogue(401, &Value::Null, &wanted, "pi"),
            Err(ActivationFailure::SignedOut)
        ));
        assert!(matches!(
            transports_from_catalogue(502, &Value::Null, &wanted, "pi"),
            Err(ActivationFailure::ServerUnavailable)
        ));
    }

    #[test]
    fn only_a_clear_no_plus_a_clear_yes_moves_claude_to_the_bridge() {
        use ProbeOutcome::{Accepted, Inconclusive, Rejected};
        assert_eq!(
            claude_transport_from_probes(Rejected, Some(Accepted)),
            ClaudeTransport::ChatBridge
        );
        for (messages, chat) in [
            (Accepted, None),
            (Inconclusive, None),
            (Rejected, Some(Rejected)),
            (Rejected, Some(Inconclusive)),
        ] {
            assert_eq!(
                claude_transport_from_probes(messages, chat),
                ClaudeTransport::DirectAnthropic,
                "{messages:?} {chat:?}"
            );
        }
    }

    /// 只会说 OpenAI 格式的站：`/v1/messages` 404，Chat 可用 → 过桥；
    /// 并且 Claude Code 探测时带的是 `x-api-key`，不是 Bearer。
    #[tokio::test]
    async fn an_openai_only_station_puts_claude_on_the_bridge() {
        use std::sync::{Arc, Mutex};

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let record = seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                    let record = record.clone();
                    async move {
                        record.lock().unwrap().push(format!(
                            "x-api-key={} bearer={}",
                            headers.contains_key("x-api-key"),
                            headers.contains_key("authorization")
                        ));
                        if body.contains("speaks-anthropic") {
                            axum::http::StatusCode::OK
                        } else {
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async { axum::http::StatusCode::OK }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let bindings = [
            binding("chat-only", "default"),
            binding("speaks-anthropic", "default"),
        ];
        let mut transports =
            vec![Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)); bindings.len()];
        apply_claude_probes_with(
            &client,
            &origin,
            "claude_code",
            &bindings,
            &leases(&bindings, "sk-user-key"),
            &mut transports,
        )
        .await;

        assert_eq!(
            transports,
            vec![
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
            ]
        );
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .all(|line| line == "x-api-key=true bearer=false"));
    }

    /// 授权登录的站：每个分组一把密钥，各探各的。价格表说两个型号都支持
    /// Claude 格式，但有一个分组的线路不收 `/v1/messages` —— 只有它过桥。
    #[tokio::test]
    async fn an_authorized_station_probes_each_group_with_its_own_key() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let key_of = |headers: &axum::http::HeaderMap, name: &str| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .trim_start_matches("Bearer ")
                .to_owned()
        };
        let router = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(move |headers: axum::http::HeaderMap| async move {
                    if key_of(&headers, "x-api-key") == "sk-default" {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(move |headers: axum::http::HeaderMap| async move {
                    if key_of(&headers, "authorization") == "sk-flash" {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::UNAUTHORIZED
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let bindings = [
            binding("deepseek-flash", "flash"),
            binding("claude-sonnet", "default"),
            binding("no-key-for-this-group", "missing"),
        ];
        let leases = vec![
            ("default".to_owned(), lease("sk-default")),
            ("flash".to_owned(), lease("sk-flash")),
        ];
        let mut transports =
            vec![Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)); bindings.len()];
        apply_claude_probes_with(
            &client,
            &origin,
            "claude_code",
            &bindings,
            &leases,
            &mut transports,
        )
        .await;

        assert_eq!(
            transports,
            vec![
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
            ]
        );
    }

    #[test]
    fn cursorpp_starts_claude_on_anthropic_and_other_models_on_openai_chat() {
        let catalogue = json!({"data": [
            {"id": "claude-sonnet-4-6"},
            {"id": "anthropic/claude-3-5-sonnet"},
            {"id": "gpt-5"},
            {"id": "deepseek-v4"}
        ]});
        let wanted = [
            binding("claude-sonnet-4-6", "default"),
            binding("anthropic/claude-3-5-sonnet", "default"),
            binding("gpt-5", "default"),
            binding("deepseek-v4", "default"),
        ];
        assert_eq!(
            transports_from_catalogue(200, &catalogue, &wanted, "cursorpp").unwrap(),
            vec![
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ]
        );
    }

    #[tokio::test]
    async fn cursorpp_probes_both_directions_for_anthropic_only_and_openai_only_relays() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(|body: String| async move {
                    if body.contains("claude-openai-only") {
                        axum::http::StatusCode::NOT_FOUND
                    } else {
                        axum::http::StatusCode::OK
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|body: String| async move {
                    if body.contains("anthropic-only-alias")
                        || body.contains("claude-anthropic-only")
                    {
                        axum::http::StatusCode::NOT_FOUND
                    } else {
                        axum::http::StatusCode::OK
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let bindings = [
            binding("claude-anthropic-only", "default"),
            binding("claude-openai-only", "default"),
            binding("anthropic-only-alias", "default"),
            binding("gpt-5", "default"),
        ];
        let mut transports: Vec<Option<ModelTransport>> = bindings
            .iter()
            .map(|b| protocol::starting_transport("cursorpp", &b.model_id))
            .collect();
        apply_cursorpp_probes_with(
            &client,
            &origin,
            "cursorpp",
            &bindings,
            &leases(&bindings, "sk-user-key"),
            &mut transports,
        )
        .await;

        assert_eq!(
            transports,
            vec![
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ]
        );
    }

    #[tokio::test]
    async fn claude_probes_pick_responses_bridge_for_gpt5_and_responses_only_models() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(|body: String| async move {
                    if body.contains("claude-sonnet") {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|body: String| async move {
                    if body.contains("deepseek-v4") || body.contains("gpt-5-chat-only") {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            )
            .route(
                "/v1/responses",
                axum::routing::post(|body: String| async move {
                    if body.contains("gpt-5.3-codex") || body.contains("responses-only-alias") {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let bindings = [
            binding("gpt-5.3-codex", "default"),
            binding("gpt-5-chat-only", "default"),
            binding("deepseek-v4", "default"),
            binding("claude-sonnet", "default"),
            binding("responses-only-alias", "default"),
        ];
        let mut transports =
            vec![Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)); bindings.len()];
        apply_claude_probes_with(
            &client,
            &origin,
            "claude_code",
            &bindings,
            &leases(&bindings, "sk-user-key"),
            &mut transports,
        )
        .await;

        assert_eq!(
            transports,
            vec![
                Some(ModelTransport::Claude(ClaudeTransport::ResponsesBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::ResponsesBridge)),
            ]
        );
    }

    #[tokio::test]
    async fn workbuddy_probes_prefer_chat_and_fallback_to_responses_when_chat_is_rejected() {
        use tool_credentials::WorkBuddyTransport;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/responses",
                axum::routing::post(|body: String| async move {
                    if body.contains("gpt-5.3-codex") || body.contains("responses-only") {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|body: String| async move {
                    if body.contains("responses-only") {
                        axum::http::StatusCode::NOT_FOUND
                    } else {
                        axum::http::StatusCode::OK
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let bindings = [
            binding("gpt-5.3-codex", "default"),
            binding("gpt-5.3-codex-responses-only", "default"),
            binding("gpt-5-chat-only", "default"),
            binding("deepseek-v4", "default"),
            binding("responses-only", "default"),
        ];
        let mut transports = vec![
            Some(ModelTransport::WorkBuddy(
                WorkBuddyTransport::ChatCompletions
            ));
            bindings.len()
        ];
        apply_workbuddy_probes_with(
            &client,
            &origin,
            &bindings,
            &leases(&bindings, "sk-user-key"),
            &mut transports,
        )
        .await;

        assert_eq!(
            transports,
            vec![
                Some(ModelTransport::WorkBuddy(
                    WorkBuddyTransport::ChatCompletions
                )),
                Some(ModelTransport::WorkBuddy(WorkBuddyTransport::Responses)),
                Some(ModelTransport::WorkBuddy(
                    WorkBuddyTransport::ChatCompletions
                )),
                Some(ModelTransport::WorkBuddy(
                    WorkBuddyTransport::ChatCompletions
                )),
                Some(ModelTransport::WorkBuddy(WorkBuddyTransport::Responses)),
            ]
        );
    }

    #[tokio::test]
    async fn cross_app_protocol_cache_avoids_duplicate_probes_between_claude_codex_and_workbuddy() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tool_credentials::{CodexTransport, WorkBuddyTransport};

        let hits = Arc::new(AtomicUsize::new(0));
        let h_msg = hits.clone();
        let h_resp = hits.clone();
        let h_chat = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(move |body: String| {
                    let h = h_msg.clone();
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        if body.contains("claude-sonnet-4-6") {
                            axum::http::StatusCode::OK
                        } else {
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }
                }),
            )
            .route(
                "/v1/responses",
                axum::routing::post(move |body: String| {
                    let h = h_resp.clone();
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        if body.contains("gpt-5.3-codex") {
                            axum::http::StatusCode::OK
                        } else {
                            axum::http::StatusCode::NOT_FOUND
                        }
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(move |_body: String| {
                    let h = h_chat.clone();
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::OK
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let cache = crate::protocol_cache::ProtocolCache::in_memory();
        let bindings = [
            binding("claude-sonnet-4-6", "default"),
            binding("gpt-5.3-codex", "default"),
            binding("deepseek-v4", "default"),
        ];
        let lease_list = leases(&bindings, "sk-user-key");

        // 1. Claude Code probes once per model (3 total HTTP requests).
        let mut claude_transports =
            vec![Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)); bindings.len()];
        let claude_probed = apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_code",
            &bindings,
            &lease_list,
            &mut claude_transports,
        )
        .await;
        assert_eq!(claude_probed.len(), 3);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(
            claude_transports,
            vec![
                Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic)),
                Some(ModelTransport::Claude(ClaudeTransport::ResponsesBridge)),
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
            ]
        );

        // 2. Codex Desktop reuses cached verdicts for claude & codex with 0 network probes!
        let codex_bindings = &bindings[..2];
        let mut codex_transports = vec![
            Some(ModelTransport::Codex(CodexTransport::DirectResponses));
            codex_bindings.len()
        ];
        let codex_probed = apply_codex_probes_with_cache(
            &cache,
            &client,
            &origin,
            codex_bindings,
            &lease_list,
            &mut codex_transports,
        )
        .await;
        assert!(codex_probed.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(
            codex_transports,
            vec![
                Some(ModelTransport::Codex(CodexTransport::MessagesBridge)),
                Some(ModelTransport::Codex(CodexTransport::DirectResponses)),
            ]
        );

        // 3. WorkBuddy reuses cached OpenAiChat for deepseek-v4 with 0 probes!
        let wb_bindings = [binding("deepseek-v4", "default")];
        let mut wb_transports = vec![Some(ModelTransport::WorkBuddy(
            WorkBuddyTransport::ChatCompletions,
        ))];
        let wb_probed = apply_workbuddy_probes_with_cache(
            &cache,
            &client,
            &origin,
            &wb_bindings,
            &lease_list,
            &mut wb_transports,
        )
        .await;
        assert!(wb_probed.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(
            wb_transports,
            vec![Some(ModelTransport::WorkBuddy(
                WorkBuddyTransport::ChatCompletions
            ))]
        );
    }

    #[tokio::test]
    async fn partial_cache_only_probes_missing_endpoint_across_tools() {
        use std::sync::{Arc, Mutex};
        use tool_credentials::{CodexTransport, WorkBuddyTransport};

        let asked = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let a_resp = asked.clone();
        let a_chat = asked.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/responses",
                axum::routing::post(move || {
                    let a = a_resp.clone();
                    async move {
                        a.lock().unwrap().push("/v1/responses");
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(move || {
                    let a = a_chat.clone();
                    async move {
                        a.lock().unwrap().push("/v1/chat/completions");
                        axum::http::StatusCode::OK
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let cache = crate::protocol_cache::ProtocolCache::in_memory();
        let bindings = [binding("deepseek-v4", "default")];
        let lease_list = leases(&bindings, "sk-user-key");

        // 1. WorkBuddy probes OpenAiChat -> Accepted.
        let mut wb_transports = vec![Some(ModelTransport::WorkBuddy(
            WorkBuddyTransport::ChatCompletions,
        ))];
        let wb_probed = apply_workbuddy_probes_with_cache(
            &cache,
            &client,
            &origin,
            &bindings,
            &lease_list,
            &mut wb_transports,
        )
        .await;
        assert_eq!(wb_probed, vec!["deepseek-v4"]);
        assert_eq!(*asked.lock().unwrap(), vec!["/v1/chat/completions"]);

        // 2. Codex needs OpenAiResponses (miss -> probes once -> 404) then OpenAiChat (HIT -> no probe!).
        let mut codex_transports =
            vec![Some(ModelTransport::Codex(CodexTransport::DirectResponses))];
        let codex_probed = apply_codex_probes_with_cache(
            &cache,
            &client,
            &origin,
            &bindings,
            &lease_list,
            &mut codex_transports,
        )
        .await;
        assert_eq!(codex_probed, vec!["deepseek-v4"]);
        assert_eq!(
            codex_transports,
            vec![Some(ModelTransport::Codex(CodexTransport::ChatBridge))]
        );
        assert_eq!(
            *asked.lock().unwrap(),
            vec!["/v1/chat/completions", "/v1/responses"]
        );
    }

    #[tokio::test]
    async fn inconclusive_probe_is_never_cached_and_invalidation_triggers_reprobe() {
        use std::sync::{
            atomic::{AtomicU8, Ordering},
            Arc,
        };

        // Phase 0: 429 (Inconclusive), Phase 1: /v1/responses 200, Phase 2: /v1/responses 404 + /v1/chat 200.
        let phase = Arc::new(AtomicU8::new(0));
        let p_resp = phase.clone();
        let p_chat = phase.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/responses",
                axum::routing::post(move || {
                    let p = p_resp.clone();
                    async move {
                        match p.load(Ordering::SeqCst) {
                            0 => axum::http::StatusCode::TOO_MANY_REQUESTS,
                            1 => axum::http::StatusCode::OK,
                            _ => axum::http::StatusCode::NOT_FOUND,
                        }
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(move || {
                    let p = p_chat.clone();
                    async move {
                        match p.load(Ordering::SeqCst) {
                            0 => axum::http::StatusCode::TOO_MANY_REQUESTS,
                            _ => axum::http::StatusCode::OK,
                        }
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let cache = crate::protocol_cache::ProtocolCache::in_memory();
        let bindings = [binding("gpt-5.3-codex", "default")];
        let lease_list = leases(&bindings, "sk-user-key");

        // Phase 0: 429 -> Inconclusive -> fallback DirectAnthropic AND cache stays empty.
        let mut t0 = vec![Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        ))];
        apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_code",
            &bindings,
            &lease_list,
            &mut t0,
        )
        .await;
        assert_eq!(
            t0,
            vec![Some(ModelTransport::Claude(
                ClaudeTransport::DirectAnthropic
            ))]
        );
        assert!(cache.is_empty());

        // Phase 1: station recovers with /v1/responses 200 -> resolves ResponsesBridge and caches it.
        phase.store(1, Ordering::SeqCst);
        let mut t1 = vec![Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        ))];
        apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_code",
            &bindings,
            &lease_list,
            &mut t1,
        )
        .await;
        assert_eq!(
            t1,
            vec![Some(ModelTransport::Claude(
                ClaudeTransport::ResponsesBridge
            ))]
        );
        assert!(!cache.is_empty());

        // Phase 2: upstream channel switches to Chat-only, but cache still serves ResponsesBridge until invalidated.
        phase.store(2, Ordering::SeqCst);
        let mut t2_cached = vec![Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        ))];
        let probed_cached = apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_code",
            &bindings,
            &lease_list,
            &mut t2_cached,
        )
        .await;
        assert!(probed_cached.is_empty());
        assert_eq!(
            t2_cached,
            vec![Some(ModelTransport::Claude(
                ClaudeTransport::ResponsesBridge
            ))]
        );

        // Runtime bridge invalidation clears the entry -> next activation re-probes and picks ChatBridge!
        assert!(cache.invalidate(&origin, Some("default"), "gpt-5.3-codex"));
        let mut t2_fresh = vec![Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        ))];
        let probed_fresh = apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_code",
            &bindings,
            &lease_list,
            &mut t2_fresh,
        )
        .await;
        assert_eq!(probed_fresh, vec!["gpt-5.3-codex"]);
        assert_eq!(
            t2_fresh,
            vec![Some(ModelTransport::Claude(ClaudeTransport::ChatBridge))]
        );
    }

    #[tokio::test]
    async fn claude_desktop_bearer_and_claude_code_apikey_anthropic_cache_slots_are_distinct() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(|headers: axum::http::HeaderMap| async move {
                    // Relay accepts x-api-key on /v1/messages, rejects Bearer on /v1/messages.
                    if headers.contains_key("x-api-key") {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::UNAUTHORIZED
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async { axum::http::StatusCode::OK }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let cache = crate::protocol_cache::ProtocolCache::in_memory();
        let bindings = [binding("claude-sonnet-4-6", "default")];
        let lease_list = leases(&bindings, "sk-user-key");

        let mut code_t = vec![Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        ))];
        apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_code",
            &bindings,
            &lease_list,
            &mut code_t,
        )
        .await;
        assert_eq!(
            code_t,
            vec![Some(ModelTransport::Claude(
                ClaudeTransport::DirectAnthropic
            ))]
        );

        // Claude Desktop uses Bearer on /v1/messages, so it probes AnthropicBearer separately and falls back to ChatBridge.
        let mut desktop_t = vec![Some(ModelTransport::Claude(
            ClaudeTransport::DirectAnthropic,
        ))];
        apply_claude_probes_with_cache(
            &cache,
            &client,
            &origin,
            "claude_desktop",
            &bindings,
            &lease_list,
            &mut desktop_t,
        )
        .await;
        assert_eq!(
            desktop_t,
            vec![Some(ModelTransport::Claude(ClaudeTransport::ChatBridge))]
        );
    }
}
