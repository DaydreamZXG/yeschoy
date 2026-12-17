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

pub(super) fn is_claude_model(id: &str) -> bool {
    let name = id
        .rsplit_once('/')
        .map_or(id, |(_, tail)| tail)
        .to_ascii_lowercase();
    name == "claude"
        || name.starts_with("claude-")
        || name.starts_with("claude_")
        || name.starts_with("claude.")
}

pub(super) fn cursorpp_starting_transport(model_id: &str) -> ClaudeTransport {
    if is_claude_model(model_id) {
        ClaudeTransport::DirectAnthropic
    } else {
        ClaudeTransport::ChatBridge
    }
}

/// 起点和账户路径一样保守：Codex、Claude 都先按直连，探测之后才可能改。
fn starting_transport(tool_id: &str, model_id: &str) -> Option<ModelTransport> {
    match tool_id {
        "codex_desktop" => Some(ModelTransport::Codex(
            tool_credentials::CodexTransport::DirectResponses,
        )),
        "claude_code" | "claude_desktop" => {
            Some(ModelTransport::Claude(ClaudeTransport::DirectAnthropic))
        }
        "cursorpp" => Some(ModelTransport::Claude(cursorpp_starting_transport(
            model_id,
        ))),
        _ => None,
    }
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
        .map(|binding| starting_transport(tool_id, &binding.model_id))
        .collect())
}

pub(super) async fn validate_models(
    origin: &str,
    key: &str,
    bindings: &[ModelBinding],
    tool_id: &str,
) -> Result<Vec<Option<ModelTransport>>, ActivationFailure> {
    let (status, catalogue) = native_account_json(
        Method::GET,
        &format!("{}/models", crate::provider_presets::openai_base(origin)),
        key,
        None,
    )
    .await
    .map_err(|_| ActivationFailure::ServerUnavailable)?;
    let mut transports = transports_from_catalogue(status, &catalogue, bindings, tool_id)?;
    for (binding, slot) in bindings.iter().zip(&mut transports) {
        if let Some(known) = preset_transport(origin, tool_id, &binding.model_id) {
            *slot = Some(known);
        }
    }
    Ok(transports)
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
            tool_credentials::CodexTransport::DirectResponses
        } else {
            tool_credentials::CodexTransport::ChatBridge
        })),
        "claude_code" | "claude_desktop" => Some(ModelTransport::Claude(
            if crate::provider_presets::anthropic_base(origin).is_some() {
                ClaudeTransport::DirectAnthropic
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
        _ => None,
    }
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

/// 和真实请求用同一种认证方式探：Claude Desktop 发 Bearer，Claude Code 发
/// `x-api-key`，只认 Bearer 的厂商两个都发 Bearer（见
/// `claude_bridge::send_upstream`）。换一种方式探出来的结论
/// 不能代表应用真正发出去的那一种。
async fn probe_messages_once(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    tool_id: &str,
) -> ProbeOutcome {
    let url = format!(
        "{}/v1/messages",
        crate::provider_presets::anthropic_base(origin).unwrap_or_else(|| origin.to_owned())
    );
    let request = client
        .post(url)
        .header("anthropic-version", "2023-06-01")
        .json(&messages_probe_body(model));
    let request =
        if tool_id == "claude_desktop" || crate::provider_presets::anthropic_bearer(origin) {
            request.bearer_auth(key)
        } else {
            request.header("x-api-key", key)
        };
    match tokio::time::timeout(PROBE_ATTEMPT_BUDGET, request.send_with_fallback()).await {
        Ok(Ok(response)) => probe_outcome_for(response.status()),
        _ => ProbeOutcome::Inconclusive,
    }
}

pub(super) async fn probe_messages(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    tool_id: &str,
) -> ProbeOutcome {
    let mut messages = ProbeOutcome::Inconclusive;
    for attempt in 1..=PROBE_ATTEMPTS {
        messages = probe_messages_once(client, origin, key, model, tool_id).await;
        if messages != ProbeOutcome::Inconclusive {
            break;
        }
        if attempt < PROBE_ATTEMPTS {
            tokio::time::sleep(PROBE_RETRY_DELAY).await;
        }
    }
    messages
}

async fn probe_claude_transport(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    tool_id: &str,
) -> ClaudeTransport {
    let messages = probe_messages(client, origin, key, model, tool_id).await;
    let chat = if messages == ProbeOutcome::Rejected {
        Some(
            probe_until_conclusive(client, origin, key, model, false)
                .await
                .0,
        )
    } else {
        None
    };
    let transport = claude_transport_from_probes(messages, chat);
    log::info!(
        "claude_probe model={model} messages={messages:?} chat={chat:?} transport={}",
        transport.credential_value()
    );
    transport
}

async fn probe_chat_first_transport(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    tool_id: &str,
) -> ClaudeTransport {
    let chat = probe_until_conclusive(client, origin, key, model, false)
        .await
        .0;
    let messages = if chat == ProbeOutcome::Rejected {
        Some(probe_messages(client, origin, key, model, tool_id).await)
    } else {
        None
    };
    let transport = chat_first_transport_from_probes(chat, messages);
    log::info!(
        "cursorpp_probe model={model} chat={chat:?} messages={messages:?} transport={}",
        transport.credential_value()
    );
    transport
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
) {
    let Ok(client) = crate::account_v2::shared_http_client() else {
        return;
    };
    apply_claude_probes_with(client, origin, tool_id, bindings, leases, transports).await
}

async fn apply_claude_probes_with(
    client: &reqwest::Client,
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
    // 带着下标探、按下标写回，和 `apply_codex_probes_with` 同一个理由。
    let probes = bindings
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            matches!(
                transports.get(*index),
                Some(Some(ModelTransport::Claude(
                    ClaudeTransport::DirectAnthropic
                )))
            )
        })
        .filter_map(|(index, binding)| {
            let key = &leases
                .iter()
                .find(|(group, _)| group == &binding.billing_group)?
                .1
                .key;
            Some(async move {
                (
                    index,
                    probe_claude_transport(client, origin, key, &binding.model_id, tool_id).await,
                )
            })
        })
        .collect::<Vec<_>>();
    let probed = probed_within(probes, PROBE_BATCH_BUDGET).await;
    for (index, probed) in probed {
        if let Some(slot) = transports.get_mut(index) {
            *slot = Some(ModelTransport::Claude(probed));
        }
    }
}

pub(super) async fn apply_cursorpp_probes(
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
    let Ok(client) = crate::account_v2::shared_http_client() else {
        return;
    };
    apply_cursorpp_probes_with(client, origin, tool_id, bindings, leases, transports).await
}

async fn apply_cursorpp_probes_with(
    client: &reqwest::Client,
    origin: &str,
    tool_id: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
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
                        probe_claude_transport(client, origin, key, &binding.model_id, tool_id)
                            .await
                    }
                    ClaudeTransport::ChatBridge => {
                        probe_chat_first_transport(client, origin, key, &binding.model_id, tool_id)
                            .await
                    }
                };
                (index, probed)
            })
        })
        .collect::<Vec<_>>();
    let probed = probed_within(probes, PROBE_BATCH_BUDGET).await;
    for (index, probed) in probed {
        if let Some(slot) = transports.get_mut(index) {
            *slot = Some(ModelTransport::Claude(probed));
        }
    }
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
                Some(ModelTransport::Claude(ClaudeTransport::ChatBridge)),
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
                preset_transport(origin, tool, model),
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
            .map(|b| starting_transport("cursorpp", &b.model_id))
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
}
