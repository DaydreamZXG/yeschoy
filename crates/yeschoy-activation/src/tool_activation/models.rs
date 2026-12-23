//! 接入时的型号检查与协议探测：站点给的定价表决定每个型号走哪种格式，
//! 需要时再发一次真实请求确认（结论落进凭据，转发按型号读它）。

use super::*;

pub(super) fn data(value: &Value) -> Option<&Value> {
    let object = value.as_object()?;
    object
        .get("success")?
        .as_bool()?
        .then(|| object.get("data"))
        .flatten()
}

pub(super) fn server_success(status: u16, value: &Value) -> bool {
    (200..300).contains(&status)
        && value
            .as_object()
            .and_then(|object| object.get("success"))
            .and_then(Value::as_bool)
            == Some(true)
}

pub(super) async fn validate_models(
    origin: &str,
    access_token: &str,
    models: &[ModelBinding],
    tool_id: &str,
) -> Result<Vec<protocol::ResolvedTransport>, ActivationFailure> {
    let (status, value) = native_account_json(
        Method::GET,
        &format!("{origin}/api/user/models"),
        access_token,
        None,
    )
    .await
    .map_err(|_| ActivationFailure::ServerUnavailable)?;
    if matches!(status, 401 | 403) {
        return Err(ActivationFailure::SignedOut);
    }
    if !server_success(status, &value) {
        return Err(ActivationFailure::ServerUnavailable);
    }
    let available = data(&value)
        .and_then(Value::as_array)
        .is_some_and(|available| {
            models.iter().all(|binding| {
                available
                    .iter()
                    .any(|m| m.as_str() == Some(&binding.model_id))
            })
        });
    if !available {
        return Err(ActivationFailure::UnsupportedModel);
    }
    let (pricing_status, pricing) = native_account_json(
        Method::GET,
        &format!("{origin}/api/pricing"),
        access_token,
        None,
    )
    .await
    .map_err(|_| ActivationFailure::ServerUnavailable)?;
    if matches!(pricing_status, 401 | 403) {
        return Err(ActivationFailure::SignedOut);
    }
    if !server_success(pricing_status, &pricing) {
        return Err(ActivationFailure::ServerUnavailable);
    }
    models
        .iter()
        .map(|binding| {
            // The billing group is no longer checked against the catalogue.
            // `/api/pricing` only lists models it has priced, so a model the
            // account can use may have no groups here at all -- and refusing
            // then means refusing at apply what the picker already offered,
            // with nothing the user could have done differently. The relay
            // decides whether a group is valid, and says so plainly when it
            // is not. Same reasoning as the model gate; see
            // docs/model-gate-withdrawn.md.
            if !model_supports_tool(&pricing, &binding.model_id, tool_id) {
                return Err(ActivationFailure::UnsupportedModel);
            }
            Ok(protocol::resolve_initial(
                origin,
                tool_id,
                &binding.model_id,
                &crate::account_v2::group_endpoint_types(
                    &pricing,
                    &binding.model_id,
                    &binding.billing_group,
                ),
            ))
        })
        .collect()
}

/// Every model the account lists can be activated for every target.
///
/// There used to be a protocol gate here, mirrored in the renderer. It was
/// withdrawn (see `docs/model-gate-withdrawn.md`): it never got
/// a verdict right, and every error ran the same way -- treating what we did
/// not know as something that does not work. The relay does not gate on
/// `supported_endpoint_types` either (zero references under `relay/`; only
/// two display controllers read it), every channel adaptor converts between
/// the four entry formats, and the relay adds models faster than it describes
/// them, so any rule built on that field greys more working models over time.
///
/// A model that genuinely cannot serve a request now fails at the relay with
/// a message saying so, which is more honest than us pre-emptying it on a
/// field that was never meant to answer this question. See the TypeScript
/// file for the findings, in case this is ever reopened.
pub(super) fn model_supports_tool(_pricing: &Value, _model_id: &str, tool_id: &str) -> bool {
    ToolId::from_slug(tool_id).is_some()
}

pub(super) use super::protocol::ProbeOutcome;

/// 一个状态码归到哪一档。
///
/// 抽成纯函数是为了把 429 和 408 这两个例外钉住：它们是 4xx，说的却不是
/// 「这个协议不行」—— 429 是「问得太急」，408 是「这次没等到」。归成 `Rejected`
/// 的后果真发生过：十几个模型一起探，中转按用户限流回 429，Responses 被判成
/// 拒绝，稍后发的 Chat 那一探刚好没被限、通过了，于是模型被**永久**钉到桥上
/// （探测结果落盘、之后不再探），而用户什么都没做错。
pub(super) fn probe_outcome_for(status: reqwest::StatusCode) -> ProbeOutcome {
    if status.is_success() {
        ProbeOutcome::Accepted
    } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
    {
        ProbeOutcome::Inconclusive
    } else if status.is_client_error() {
        ProbeOutcome::Rejected
    } else {
        ProbeOutcome::Inconclusive
    }
}

/// 由两次探测的结论决定这个模型怎么走。
///
/// 抽成纯函数是因为判定规则比网络那层重要得多，而且必须能不联网测。
///
/// 规则只有一条能翻转路由：**Responses 被明确拒绝、而 Chat 明确可用**。
/// 其余一律停在直连 —— 也就是今天的行为。方向是有意选的：
///
/// - 错判成桥，代价是把一个本来原生说 Responses 的模型转一圈，
///   它真的 `encrypted_content` 会被我们伪造的令牌换掉，**是主动降级**。
/// - 错判成直连，代价是这个模型维持现状（本来就不能用），**不造成回退**。
///
/// 两种错不对称，所以宁可漏判。
pub(super) fn transport_from_probes(
    responses: ProbeOutcome,
    chat: Option<ProbeOutcome>,
) -> tool_credentials::CodexTransport {
    if responses == ProbeOutcome::Rejected && chat == Some(ProbeOutcome::Accepted) {
        tool_credentials::CodexTransport::ChatBridge
    } else {
        tool_credentials::CodexTransport::DirectResponses
    }
}

/// 探测用的最小请求体。
///
/// `max_output_tokens` 取 16：Responses API 的下限就是它（上游
/// 有一条 `clamp sub-floor max_tokens to the Responses API minimum` 的修复），
/// 再小会被当成参数错误而不是路由错误，把探测本身变成噪音。
///
/// **这次探测会真的产生一点点用量。** 实测那几种失败（`unknown provider
/// for model gi/…`、`分组 default 下无可用渠道`）都发生在路由阶段、还没到
/// 上游，不计费；只有成功的那次会生成十几个 token。每个模型至多一到两次，
/// 只在接入时发生。
pub(super) fn probe_body(model: &str, responses: bool) -> Value {
    if responses {
        json!({
            "model": model,
            "input": "hi",
            "max_output_tokens": 16,
            "stream": false,
        })
    } else {
        json!({
            "model": model,
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 16,
            "stream": false,
        })
    }
}

/// 单次探测的时间预算。
///
/// 共用客户端自带 20 秒超时，对一个 16 token 的请求太宽裕了：真机上
/// `hy4-preview` 那次耗了约 18 秒才得出 `Inconclusive`，接入被它一个人拖住。
/// 收到 8 秒，一次问不出来就换下一次问 —— 总预算反而只比原来多几秒，
/// 却能问三遍。
pub(super) const PROBE_ATTEMPT_BUDGET: Duration = Duration::from_secs(8);
/// 最多问几遍。只有 `Inconclusive` 才会重问。
pub(super) const PROBE_ATTEMPTS: u8 = 3;
/// 两次之间歇一下，让瞬时抖动过去；短到不会让用户觉得卡住。
pub(super) const PROBE_RETRY_DELAY: Duration = Duration::from_millis(300);

/// 问到有结论为止，最多 `PROBE_ATTEMPTS` 次。
///
/// **为什么要重问**：`Inconclusive` 说明的是「这次没问到」，而探测结果是
/// **落盘的、之后不再探**。也就是说接入那一瞬间网抖了一下，这个模型就永久
/// 停在直连 —— 而用户看到的只是「这个模型在 Codex 里用不了」，没有任何线索
/// 指向「当时没问出结论」。保守方向（不确定就不翻转）是对的，
/// 但「漏判之后没有第二次机会」是缺口，不是保守。
pub(super) async fn probe_until_conclusive(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    responses: bool,
) -> (ProbeOutcome, u8) {
    for attempt in 1..=PROBE_ATTEMPTS {
        let outcome = probe_once(client, origin, key, model, responses).await;
        if outcome != ProbeOutcome::Inconclusive {
            return (outcome, attempt);
        }
        if attempt < PROBE_ATTEMPTS {
            tokio::time::sleep(PROBE_RETRY_DELAY).await;
        }
    }
    (ProbeOutcome::Inconclusive, PROBE_ATTEMPTS)
}

pub(super) async fn probe_once(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
    responses: bool,
) -> ProbeOutcome {
    let path = if responses {
        "/v1/responses"
    } else {
        "/v1/chat/completions"
    };
    let url = format!("{}{path}", origin.trim_end_matches('/'));
    let sent = tokio::time::timeout(
        PROBE_ATTEMPT_BUDGET,
        client
            .post(url)
            .bearer_auth(key)
            .json(&probe_body(model, responses))
            .send_with_fallback(),
    )
    .await;
    match sent {
        Ok(Ok(response)) => probe_outcome_for(response.status()),
        // 网络错误、超时都归到「没问出结论」，见 `ProbeOutcome`。
        _ => ProbeOutcome::Inconclusive,
    }
}

/// 同时在路上的探测数。
///
/// 第一版是全部 `join_all`：一次接入绑十几个模型就同时发十几个请求，中转按
/// 用户限流，探测于是**自己制造**了 429 —— 而 429 当时又被读成「拒绝」。
/// 取 4：2 的时候绑十来个型号要排二三十秒；4 仍远低于当初全放开触发限流的量。
pub(super) const PROBE_CONCURRENCY: usize = 4;

/// 一整批探测最多花多久。
///
/// 每个型号自己有上限（三遍、每遍 8 秒），但型号多的站加起来没有：两百个型号
/// 遇上一个不回话的站，能让用户在「接入中」等上几十分钟。到点还没问出来的，
/// 和问不出结论的一样停在直连；问出来的结论有 24 小时缓存，下次接入不再重问。
/// 30 秒时，一个不回话的型号就能让每次接入都等满半分钟。
pub(super) const PROBE_BATCH_BUDGET: Duration = Duration::from_secs(15);

/// 限并发、限总时长地跑一批探测，返回到点前问出来的那些（带着各自的下标）。
pub(super) async fn probed_within<T>(
    probes: Vec<impl std::future::Future<Output = (usize, T)>>,
    budget: Duration,
) -> Vec<(usize, T)> {
    use futures::StreamExt;
    futures::stream::iter(probes)
        .buffer_unordered(PROBE_CONCURRENCY)
        .take_until(Box::pin(tokio::time::sleep(budget)))
        .collect()
        .await
}

/// 查跨应用本地协议缓存；未命中才发最小实探，并只把明确结论（`Accepted`/`Rejected`）
/// 写回缓存。返回值里的 `(outcome, tries, used_network)` 中 `used_network` 标明本次是否
/// 真的发起了网络请求（缓存命中时为 `false`，且不记入 `probe_marks`）。
pub(super) async fn resolve_endpoint(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    billing_group: &str,
    key: &str,
    model: &str,
    endpoint: crate::protocol_cache::EndpointKind,
) -> (ProbeOutcome, u8, bool) {
    use crate::protocol_cache::{CachedVerdict, EndpointKind};

    if let Some(verdict) = cache.lookup(origin, billing_group, model).get(endpoint) {
        let outcome = match verdict {
            CachedVerdict::Accepted => ProbeOutcome::Accepted,
            CachedVerdict::Rejected => ProbeOutcome::Rejected,
        };
        return (outcome, 0, false);
    }

    let (outcome, tries) = match endpoint {
        EndpointKind::AnthropicApiKey => {
            pasted_key::probe_messages_with_bearer(client, origin, key, model, false).await
        }
        EndpointKind::AnthropicBearer => {
            pasted_key::probe_messages_with_bearer(client, origin, key, model, true).await
        }
        EndpointKind::OpenAiResponses => {
            probe_until_conclusive(client, origin, key, model, true).await
        }
        EndpointKind::OpenAiChat => probe_until_conclusive(client, origin, key, model, false).await,
    };

    match outcome {
        ProbeOutcome::Accepted => {
            cache.record(
                origin,
                billing_group,
                model,
                endpoint,
                CachedVerdict::Accepted,
            );
        }
        ProbeOutcome::Rejected => {
            cache.record(
                origin,
                billing_group,
                model,
                endpoint,
                CachedVerdict::Rejected,
            );
        }
        ProbeOutcome::Inconclusive => {}
    }

    (outcome, tries, true)
}

/// 把探测结果写回这一批模型的传输方式，返回实际发起了网络探测请求的模型 ID 列表。
///
/// Claude 的那一半在 `pasted_key::apply_claude_probes`。
///
/// 探测失败不让接入失败 —— 探不出来就停在直连，也就是今天的行为。
/// 为了一次「问不出结论」而挡住用户接入，是拿一个可恢复的未知换一个确定的
/// 失败，不划算。
pub(super) async fn apply_codex_probes(
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    let Ok(client) = crate::account_v2::shared_http_client() else {
        return Vec::new();
    };
    apply_codex_probes_with_cache(
        crate::protocol_cache::global(),
        client,
        origin,
        bindings,
        leases,
        transports,
    )
    .await
}

/// `apply_codex_probes` 去掉取共享客户端与全局缓存那一步：测试要把它指向本地桩。
#[cfg(test)]
pub(super) async fn apply_codex_probes_with(
    client: &reqwest::Client,
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) {
    let cache = crate::protocol_cache::ProtocolCache::in_memory();
    let _ =
        apply_codex_probes_with_cache(&cache, client, origin, bindings, leases, transports).await;
}

pub(super) async fn apply_codex_probes_with_cache(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [Option<ModelTransport>],
) -> Vec<String> {
    // 带着下标探、按下标写回。
    //
    // 第一版是「筛出要探的 → join_all → 再遍历一遍按同样的条件写回」，
    // 那样两处条件必须永远一致：筛选里多一个「有 lease」的判断，
    // 回写里没有，某个 binding 没 lease 时结果就会整体错位，
    // **探测结论被安到别的模型头上**。今天每个 binding 都有 lease，
    // 但那是另一个函数的不变量。按下标配对，这类错误就不可能发生。
    let probes = bindings
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            // 只探本来判成直连的。以后若有别的来源已经判成桥，不覆盖它。
            matches!(
                transports.get(*index),
                Some(Some(ModelTransport::Codex(
                    tool_credentials::CodexTransport::DirectResponses
                )))
            )
        })
        .filter_map(|(index, binding)| {
            let lease = leases
                .iter()
                .find(|(group, _)| group == &binding.billing_group)?;
            Some(async move {
                (
                    index,
                    probe_codex_transport_cached(
                        cache,
                        client,
                        origin,
                        &binding.billing_group,
                        &lease.1.key,
                        &binding.model_id,
                    )
                    .await,
                )
            })
        })
        // 先收成 Vec：让 `filter` 里对 `transports` 的借用在 await 之前结束，
        // 而不是被流一路带过去。
        .collect::<Vec<_>>();
    // 并发探，但有上限（`PROBE_CONCURRENCY`）：一次接入可能绑了十几个模型，
    // 串行会把接入时间拖成十几倍；全放开又会撞上中转的限流，让探测自己
    // 制造出它要判读的错误。
    let probed = probed_within(probes, PROBE_BATCH_BUDGET).await;
    let mut network_probed = Vec::new();
    for (index, (transport, used_network)) in probed {
        if let Some(slot) = transports.get_mut(index) {
            *slot = Some(ModelTransport::Codex(transport));
        }
        if used_network {
            if let Some(binding) = bindings.get(index) {
                network_probed.push(binding.model_id.clone());
            }
        }
    }
    network_probed
}

/// 接入时对一个模型探一次：中转的 `/v1/responses` 到底能不能用。
///
/// **为什么必须探，不能查元数据**：`supported_endpoint_types` 在中转的
/// `relay/` 下零引用，是展示元数据；实测 `/api/pricing` 的 27 个模型里
/// 没有任何一个带 `openai-response` —— 拿它当信号会把 27 个全灰掉。
/// 这个字段已经判错过三次，每次都是同一个方向：把不知道的当成不行。
///
/// Chat 那一探**只在 Responses 被明确拒绝时才发**，所以能用的模型
/// 只花一次请求。
///
/// **Claude 系型号先问 `/v1/messages`**，受理了就在本机把 Responses 转成
/// Anthropic 格式（`MessagesBridge`），不再问 Responses。这一类不能照上面的规矩
/// 「Responses 能用就直连」：站点的 `/v1/responses` 对 Claude 多半也回 200，
/// 但那是站点替 Codex 转了一道。中转（yeschoy/new-api，2026-12 核对过它的
/// `oai_responses/to_claude_messages_req.go`）转的时候不标缓存断点、把 reasoning
/// 项直接丢掉，于是每一轮都按全价重算、思考也接不上 —— 用户看到的就是慢。
/// 这里不存在「把原生说 Responses 的模型转一圈」的风险：Claude 的上游说的就是
/// Messages，站点那份 Responses 本来就是转出来的。
///
/// 只有**明确受理**才改路；被拒、问不出结论都照旧往下问 Responses，
/// 和这条规矩出现之前一模一样。
#[cfg(test)]
pub(super) async fn probe_codex_transport(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    model: &str,
) -> tool_credentials::CodexTransport {
    let cache = crate::protocol_cache::ProtocolCache::in_memory();
    probe_codex_transport_cached(&cache, client, origin, "", key, model)
        .await
        .0
}

async fn probe_codex_transport_cached(
    cache: &crate::protocol_cache::ProtocolCache,
    client: &reqwest::Client,
    origin: &str,
    billing_group: &str,
    key: &str,
    model: &str,
) -> (tool_credentials::CodexTransport, bool) {
    use crate::protocol_cache::EndpointKind;

    let mut used_network = false;
    if protocol::is_claude_model(model) {
        // 认证方式跟着应用走：Codex 的桥发 Messages 时用的也是这一种。
        let (messages, _, messages_network) = resolve_endpoint(
            cache,
            client,
            origin,
            billing_group,
            key,
            model,
            protocol::anthropic_endpoint(origin, "codex_desktop"),
        )
        .await;
        used_network |= messages_network;
        if messages == ProbeOutcome::Accepted {
            let transport = tool_credentials::CodexTransport::MessagesBridge;
            log::info!(
                "codex_probe model={model} messages={messages:?} cached={} transport={}",
                !used_network,
                transport.credential_value()
            );
            return (transport, used_network);
        }
        log::info!(
            "codex_probe model={model} messages={messages:?} cached={} next=responses",
            !messages_network
        );
    }
    let (responses, responses_tries, responses_network) = resolve_endpoint(
        cache,
        client,
        origin,
        billing_group,
        key,
        model,
        EndpointKind::OpenAiResponses,
    )
    .await;
    used_network |= responses_network;
    let chat = if responses == ProbeOutcome::Rejected {
        let (outcome, tries, chat_network) = resolve_endpoint(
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
        Some((outcome, tries))
    } else {
        None
    };
    let chat_outcome = chat.map(|(outcome, _)| outcome);
    let transport = transport_from_probes(responses, chat_outcome);
    // 只记常量名、结论与次数，不记模型之外的任何东西；
    // 报错正文一个字都不进日志。次数要记：看日志的人得能分辨
    // 「一问就知道」和「问了三遍还是不知道」。
    log::info!(
        "codex_probe model={model} responses={responses:?} tries={responses_tries} \
         chat={chat_outcome:?} chat_tries={} cached={} transport={}",
        chat.map(|(_, tries)| tries).unwrap_or(0),
        !used_network,
        transport.credential_value()
    );
    // 问了三遍仍然没有结论 ⇒ 这个模型停在直连**不是因为它适合直连**，
    // 而是因为我们不知道。这两件事在凭据里长得一模一样，只有这行日志能分辨。
    // 用户回头说「这个模型用不了」时，看到这行就知道该让他重新接入一次。
    if responses == ProbeOutcome::Inconclusive {
        log::warn!(
            "codex_probe model={model} result=never_answered tries={responses_tries} \
             note=left_on_direct_because_unknown_not_because_suitable"
        );
    }
    // 两个端点都明确拒绝 = 这个模型对 Codex 根本不可用，桥也救不了
    // （实测有两个就是这样：定价或渠道没配，与协议无关）。
    // **不因此挡住接入** —— 我们这次只发了一个十六 token 的最小请求，
    // 拿它的失败去否决用户的选择，等于用一次猜测替用户做决定，而探测本身
    // 也可能因为请求太小被拒。但这行日志要能一眼看出来：用户回头说
    // 「这个模型在 Codex 里用不了」时，答案已经在日志里了。
    if responses == ProbeOutcome::Rejected && chat_outcome == Some(ProbeOutcome::Rejected) {
        log::warn!("codex_probe model={model} result=unusable_on_both_endpoints");
    }
    (transport, used_network)
}
