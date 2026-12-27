//! 站点令牌：命名、按设备查找、铸造、删除和退役。
//! 令牌在按次计费的站点上真实存在，所以每一把都要能认领、能收回。

use super::*;

#[cfg(test)]
pub(super) fn token_name(tool_id: &str) -> &'static str {
    match tool_id {
        "claude_code" => "野菜API Claude Code",
        "claude_desktop" => "野菜API Claude Desktop",
        "codex_desktop" => "野菜API Codex Desktop",
        "pi" => "野菜API Pi",
        "opencode" => "野菜API OpenCode",
        "dsh_web" => "野菜API DSH web",
        "workbuddy" => "野菜API WorkBuddy",
        "dsh_desktop" => "野菜API DSH Desktop",
        "cline" => "野菜API Cline",
        "hermes" => "野菜API Hermes",
        "openclaw" => "野菜API OpenClaw",
        "cursorpp" => "野菜API Cursor++",
        "zcode" => "野菜API ZCode",
        _ => "野菜API Desktop",
    }
}

pub(super) fn token_list_url(origin: &str, page: usize) -> Result<String, ActivationFailure> {
    let mut url = Url::parse(&format!("{origin}/api/token/"))
        .map_err(|_| ActivationFailure::ServerUnavailable)?;
    url.query_pairs_mut()
        .append_pair("p", &page.to_string())
        .append_pair("size", &TOKEN_PAGE_SIZE.to_string());
    Ok(url.to_string())
}

/// 账户上的全部密钥，逐页拉完，本地再认。
///
/// 以前拿名字前缀去 `/api/token/search?keyword=…` 找自己的密钥。中转
/// （yeschoy/new-api `ccd535e`）把那个接口改成了两条规则：关键词不带 `%`
/// 就按**整个名字**精确匹配；每用户每分钟只准搜 10 次，超了回 429 空响应。
/// 于是前缀查找永远查不到 —— 每次接入都铸一把新的，旧的一把也退不掉；
/// 一次接四个分组，每组三次搜索，第 11 次撞上 429，第四个分组就被当成
/// `server_unavailable` 跳过。2026-09-20 22:43 真机日志里那行
/// `token_group_skipped group_hash=915eb5e2` 就是这么来的。
///
/// 列表接口没有这两条：只受全局限流（每 IP 每 30 秒 300 次），返回完整的
/// 名字、分组和模型范围。本地过滤既不依赖中转的匹配语义，也不消耗搜索配额。
pub(super) async fn list_tokens(
    api: &impl TokenApi,
    origin: &str,
) -> Result<Vec<serde_json::Map<String, Value>>, ActivationFailure> {
    let mut tokens = Vec::new();
    for page in 1..=TOKEN_PAGE_LIMIT {
        let url = token_list_url(origin, page)?;
        let (status, value) = api.request(Method::GET, &url, None).await?;
        if matches!(status, 401 | 403) {
            return Err(ActivationFailure::SignedOut);
        }
        if !server_success(status, &value) {
            log_token_rejection("list", status, &value);
            return Err(ActivationFailure::ServerUnavailable);
        }
        let items = data(&value)
            .and_then(Value::as_object)
            .and_then(|page| page.get("items"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_object)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let last_page = items.len() < TOKEN_PAGE_SIZE;
        tokens.extend(items);
        if last_page {
            break;
        }
    }
    // 翻页期间别处插进一把新密钥，页就会错开一位，同一把出现两次。按 id 去重，
    // 免得退役队列里有重复的 DELETE。
    tokens.sort_by_key(|token| token.get("id").and_then(Value::as_u64));
    tokens.dedup_by_key(|token| token.get("id").and_then(Value::as_u64));
    Ok(tokens)
}

/// 在拉回来的列表里认自己的密钥。纯函数，好测。
///
/// `exact` 为 true 时按整个名字找刚铸好的那一把；为 false 时按前缀扫，并且
/// 只认本机的（见 `token_is_ours`）。返回选中复用的一把，以及其余该退役的。
pub(super) fn select_token(
    tokens: &[serde_json::Map<String, Value>],
    name: &str,
    group: &str,
    model_ids: &[String],
    exact: bool,
) -> (Option<u64>, Vec<u64>) {
    let mut owned = tokens
        .iter()
        .filter(|token| owned_token(token, name, group, exact))
        // An exact lookup addresses one known name, so it is already scoped.
        // A prefix sweep is the dangerous one: it sees every computer's keys.
        .filter(|token| exact || token_is_ours(token, name))
        .filter_map(|token| {
            token
                .get("id")
                .and_then(Value::as_u64)
                .map(|id| (id, reusable_token(token, name, group, model_ids, exact)))
        })
        .collect::<Vec<_>>();
    owned.sort_unstable_by_key(|(id, _)| *id);
    let selected = owned
        .iter()
        .rev()
        .find_map(|(id, reusable)| reusable.then_some(*id));
    let retire = owned
        .into_iter()
        .filter_map(|(id, _)| (Some(id) != selected).then_some(id))
        .collect();
    (selected, retire)
}

/// 中转拒绝一次密钥操作时，把状态码和它的原话记进日志 —— **只进日志**。
/// 那是自由文本，会变，所以判断仍然只看 `success`；可能带账户信息，所以
/// 界面上不出现。没有这一行，铸不出密钥的十几种原因在日志里长得一模一样。
pub(super) fn log_token_rejection(op: &str, status: u16, value: &Value) {
    let message = value
        .as_object()
        .and_then(|object| object.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .take(200)
        .collect::<String>();
    log::warn!("activation stage=token_api_rejected op={op} status={status} message={message}");
}

/// 日志里给密钥操作起个名。只看方法和路径形状，不带 id，不带查询串。
pub(super) fn token_operation(method: &Method, url: &str) -> &'static str {
    let path = Url::parse(url)
        .map(|url| url.path().to_owned())
        .unwrap_or_default();
    match (method.as_str(), path.as_str()) {
        ("GET", "/api/token/") => "list",
        ("POST", "/api/token/") => "create",
        ("POST", path) if path.ends_with("/key") => "key",
        ("DELETE", _) => "delete",
        _ => "other",
    }
}

pub(super) fn token_code(tool_id: &str) -> &'static str {
    ToolId::from_slug(tool_id).map_or("tool", |tool| tool.spec().token_code)
}

/// 密钥名里看得见的那一截。
///
/// 中转对 token 名字有 50 **字节**的硬上限（`controller/token.go`，Go 的
/// `len()` 是字节数，一个汉字 3 字节），所以这里不带空格：最长的
/// `ClaudeDesktop` 配上其余部分正好 49 字节，一个字节的余量都别再占。
pub(super) fn token_label(tool_id: &str) -> &'static str {
    ToolId::from_slug(tool_id).map_or("Desktop", |tool| tool.spec().token_label)
}

/// 分组哈希。只是个查找标签，真正比对的永远是中转返回的完整分组名。
///
/// 从 16 位十六进制缩到 8 位，腾出的 8 个字节给了前面的应用名。账户上的分组
/// 是个位数，32 位空间碰撞概率可以忽略；真撞上了也只是两个分组共用一个查找
/// 前缀，而 `owned_token` 随后还会逐个核对完整分组名，不会串。
pub(super) fn group_hash(group: &str) -> u32 {
    let hash = group.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    (hash >> 32) as u32 ^ hash as u32
}

/// 0.4.22 及更早铸的名字：`野菜API cx-<16位哈希>`。仍然要认得，否则升级一次
/// 就在账户上留一把没人认领的旧密钥，旁边再铸一把新的。
pub(super) fn legacy_token_prefix(tool_id: &str, group: &str) -> String {
    let hash = group.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    format!("{TOKEN_NAME_PREFIX}{}-{hash:016x}", token_code(tool_id))
}

/// 密钥名的前半截。后半截恒定是 `-<设备8位><随机8位>`，那是身份，不能动。
///
/// 旧名字 `野菜API cx-e8039bc07a1b2c3d-…` 在后台里看得见的只有
/// `野菜API cx-…`，一列密钥长得一模一样，认不出哪把给哪个应用。现在写应用名：
///
///     野菜API Codex-e8039bc0-1a2b3c4d5e6f7a8b
pub(super) fn token_prefix(tool_id: &str, group: &str) -> String {
    format!(
        "{TOKEN_NAME_PREFIX}{}-{:08x}",
        token_label(tool_id),
        group_hash(group)
    )
}

pub(super) const DEVICE_SCOPE_LEN: usize = 8;
pub(super) const UNIDENTIFIED_DEVICE: &str = "00000000";
pub(super) static DEVICE_SCOPE: OnceLock<String> = OnceLock::new();

/// Eight hex characters identifying this installation, stable across restarts.
///
/// Token names carry it so one computer can tell its own keys from another's.
/// Without it every machine claimed every key matching `野菜API <tool>-<group>-`
/// and deleted the ones it did not recognise — so signing in on a second
/// computer and choosing a slightly different model set silently revoked the
/// first computer's key, and that machine started failing with no message.
///
/// It lives in a plain file rather than the keyring on purpose: losing it would
/// orphan this machine's keys, and the keyring is the one store we already know
/// can disappear (see `connection_recovery`). Hostname is the fallback, and a
/// fixed placeholder the last resort — two unidentified machines then behave the
/// way every machine used to, which is the bug, but only for a machine with
/// neither a writable home directory nor a hostname.
pub(super) fn device_scope() -> &'static str {
    DEVICE_SCOPE.get_or_init(|| {
        // 测试进程不能读写真实 HOME 下的 device-id：给一个固定标识。
        // 读取和铸造的逻辑由 `device_scope_at` 在临时目录里单独测。
        if cfg!(test) {
            return "f1e2d3c4".to_owned();
        }
        crate::platform::user_home()
            .and_then(|home| device_scope_at(&crate::legacy::data_root(&home)))
            .or_else(hostname_scope)
            .unwrap_or_else(|| UNIDENTIFIED_DEVICE.to_owned())
    })
}

/// 读 `root/device-id`；没有或内容不对就铸一个写进去。`None` 表示数据目录
/// 写不进去，调用方退到主机名。
pub(super) fn device_scope_at(root: &std::path::Path) -> Option<String> {
    let path = root.join("device-id");
    if let Some(existing) = std::fs::read_to_string(&path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| {
            text.len() == DEVICE_SCOPE_LEN && text.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    {
        return Some(existing);
    }
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).ok()?;
    let minted = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    std::fs::create_dir_all(root).ok()?;
    crate::tool_adapters::common::atomic_write_bounded(&path, minted.as_bytes(), 64).ok()?;
    Some(minted)
}

pub(super) fn hostname_scope() -> Option<String> {
    let raw = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let hash = trimmed.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    Some(format!("{:08x}", hash as u32))
}

/// True when this token's name carries *this* machine's scope.
///
/// The suffix stays sixteen hex characters, so a client that predates this
/// change still parses the new names; the first eight are now the device and the
/// last eight the nonce. A name without our scope belongs to another computer —
/// or to this one before it had an identity — and is never reused and never
/// retired. That leaves one inert key per tool and group behind at upgrade,
/// which the user can delete in the web console; deleting it here would risk
/// deleting the key another computer is using right now, which is the whole
/// problem being fixed.
pub(super) fn token_is_ours(token: &serde_json::Map<String, Value>, prefix: &str) -> bool {
    token
        .get("name")
        .and_then(Value::as_str)
        .and_then(|name| name.strip_prefix(&format!("{prefix}-")))
        .is_some_and(|suffix| suffix.starts_with(device_scope()))
}

pub(super) fn owned_token(
    token: &serde_json::Map<String, Value>,
    name: &str,
    group: &str,
    exact: bool,
) -> bool {
    let actual = token.get("name").and_then(Value::as_str).unwrap_or("");
    let name_matches = if exact {
        actual == name
    } else {
        actual
            .strip_prefix(&format!("{name}-"))
            .is_some_and(|suffix| {
                suffix.len() == 16 && suffix.bytes().all(|c| c.is_ascii_hexdigit())
            })
    };
    name_matches && token.get("group").and_then(Value::as_str) == Some(group)
}

/// 还在有效期、没被停用的密钥 —— 型号列表对不对另说。
fn token_active(token: &serde_json::Map<String, Value>) -> bool {
    let expiry = token
        .get("expired_time")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    token.get("status").and_then(Value::as_i64) == Some(1)
        && (expiry == -1 || expiry > (now_epoch_ms() / 1000) as i64)
}

pub(super) fn reusable_token(
    token: &serde_json::Map<String, Value>,
    name: &str,
    group: &str,
    model_ids: &[String],
    exact: bool,
) -> bool {
    // A station on the neutral contract scopes a key by plan only: there is no
    // model list to compare, so an active key on the right plan is reusable.
    if token.get("plan_scoped").and_then(Value::as_bool) == Some(true) {
        return token.get("status").and_then(Value::as_i64) == Some(1);
    }
    owned_token(token, name, group, exact)
        && token_active(token)
        && token.get("model_limits_enabled").and_then(Value::as_bool) == Some(true)
        && token
            .get("model_limits")
            .and_then(Value::as_str)
            .is_some_and(|actual| {
                let mut actual = actual.split(',').collect::<Vec<_>>();
                let mut expected = model_ids.iter().map(String::as_str).collect::<Vec<_>>();
                actual.sort_unstable();
                expected.sort_unstable();
                !actual.iter().any(|id| id.is_empty()) && actual == expected
            })
}

pub(super) fn token_request(name: &str, group: &str, model_ids: &[String]) -> Value {
    json!({
        "name": name,
        "remain_quota": 0,
        "expired_time": -1,
        "unlimited_quota": true,
        "model_limits_enabled": true,
        "model_limits": model_ids.join(","),
        "allow_ips": "",
        "group": group,
        "auto_groups": [],
        "cross_group_retry": false
    })
}

/// A secret that can be written into an application's configuration.
pub(super) fn usable_api_key(value: &str) -> Option<&str> {
    let value = value.trim();
    (value.len() >= 16
        && value.len() <= 256
        && !value
            .chars()
            .any(|character| character.is_control() || character.is_whitespace()))
    .then_some(value)
}

/// The original contract returns a key without its `sk-` prefix.
pub(super) fn normalize_api_key(value: &str) -> Option<String> {
    let value = usable_api_key(value)?;
    Some(if value.starts_with("sk-") {
        value.to_owned()
    } else {
        format!("sk-{value}")
    })
}

/// The key in a reveal reply. A station on the neutral contract returns the
/// secret exactly as applications must send it, and says so with `verbatim`.
pub(super) fn revealed_api_key(reply: &Value) -> Option<String> {
    let reply = data(reply)?.as_object()?;
    let key = reply.get("key")?.as_str()?;
    if reply.get("verbatim").and_then(Value::as_bool) == Some(true) {
        usable_api_key(key).map(str::to_owned)
    } else {
        normalize_api_key(key)
    }
}

pub(super) async fn fetch_token_key(
    api: &impl TokenApi,
    origin: &str,
    id: u64,
) -> Result<String, ActivationFailure> {
    let (status, value) = api
        .request(Method::POST, &format!("{origin}/api/token/{id}/key"), None)
        .await?;
    if matches!(status, 401 | 403) {
        return Err(ActivationFailure::SignedOut);
    }
    if !server_success(status, &value) {
        log_token_rejection("key", status, &value);
        return Err(ActivationFailure::ServerUnavailable);
    }
    revealed_api_key(&value).ok_or(ActivationFailure::ServerUnavailable)
}

/// 后台在退「上一个方案」的密钥时握着它。
///
/// 那次清理在 `ACTIVATION_LOCK` 之外跑。用户马上又换回原来的方案的话，下一次
/// 接入会在账户里看到那把还没删掉的密钥并拿来复用，接着清理把它删了 —— 应用
/// 刚接好就认证失败。所以取密钥之前先等清理做完，再去看账户里还剩什么。
pub(super) static DROPPED_GROUP_CLEANUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn acquire_token(
    api: &impl TokenApi,
    origin: &str,
    tool_id: &str,
    group: &str,
    model_ids: &[String],
) -> Result<TokenLease, ActivationFailure> {
    drop(DROPPED_GROUP_CLEANUP.lock().await);
    acquire_token_using(api, origin, tool_id, group, model_ids).await
}

/// 这个错误是整单的，不是某个分组的。
///
/// 分组循环把 `acquire_token` 的每个 `Err` 都记成「这个分组跳过」，其余照常。
/// 对创建被拒、读密钥失败、中转不可用这是对的 —— 换个分组可能就好了。
/// 但 401/403 说的是会话没了，「助手正在退出」说的是不该再动账户：换哪个
/// 分组都一样，接着循环只会对着一个失效的会话再发几轮请求，最后把一句
/// 「请重新登录」藏进 `skipped` 里，界面照常宣布「接入完成」。
pub(super) fn token_failure_is_global(failure: &ActivationFailure) -> bool {
    matches!(
        failure,
        ActivationFailure::SignedOut
            | ActivationFailure::ConfigurationFailed("assistant_shutting_down")
    )
}

pub(super) trait TokenApi {
    fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<Value>,
    ) -> impl std::future::Future<Output = Result<(u16, Value), ActivationFailure>> + Send;
}

pub(super) struct NativeTokenApi<'a> {
    pub(super) access_token: &'a str,
}
impl TokenApi for NativeTokenApi<'_> {
    async fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<Value>,
    ) -> Result<(u16, Value), ActivationFailure> {
        let op = token_operation(&method, url);
        native_account_json(method, url, self.access_token, body)
            .await
            .map_err(|_| {
                // 传输层失败：网络、超时，或者中转回了个不是 JSON 的东西 ——
                // 限流的 429 就是空响应。状态码到不了这一层，至少记下是哪一步。
                log::warn!("activation stage=token_api_transport_failed op={op}");
                ActivationFailure::ServerUnavailable
            })
    }
}

pub(super) async fn acquire_token_using(
    api: &impl TokenApi,
    origin: &str,
    tool_id: &str,
    group: &str,
    model_ids: &[String],
) -> Result<TokenLease, ActivationFailure> {
    let prefix = token_prefix(tool_id, group);
    let tokens = list_tokens(api, origin).await?;
    let (current, current_stale) = select_token(&tokens, &prefix, group, model_ids, false);
    // Also look under the name 0.4.22 and earlier used: the key is still good,
    // and the name is only a label. Adopting it costs nothing, while skipping
    // this would leave an orphaned key on the account at every upgrade and mint
    // a duplicate beside it. Keys keep their old name until something else
    // replaces them -- renaming is not worth a round trip. When both shapes
    // exist the current one wins and the legacy one is retired with the rest.
    let legacy = legacy_token_prefix(tool_id, group);
    let (adoptable, legacy_stale) = select_token(&tokens, &legacy, group, model_ids, false);
    let existing = current.or(adoptable);
    let retire_after_commit = current_stale
        .into_iter()
        .chain(legacy_stale)
        .chain(adoptable.filter(|id| Some(*id) != existing))
        .collect::<Vec<_>>();
    if let Some(id) = existing {
        // Reuse only an exact group and model scope; broad legacy keys are
        // retired after the new local transaction commits successfully.
        return Ok(TokenLease {
            id,
            key: fetch_token_key(api, origin, id).await?,
            created: false,
            updated: None,
            retire_after_commit,
        });
    }

    // 型号集合变了的在用自己的密钥：原地把型号列表改成这次要的，不再新铸一把 ——
    // 否则账号里每改一次型号就多一把钥匙。接入后面失败时，按 updated 存着的
    // 改动前内容 PUT 回去（restore_updated_tokens）。
    if let Some((id, original)) = tokens
        .iter()
        .filter(|token| owned_token(token, &prefix, group, false))
        .filter(|token| token_is_ours(token, &prefix))
        .filter(|token| token_active(token))
        .filter_map(|token| {
            token
                .get("id")
                .and_then(Value::as_u64)
                .map(|id| (id, token))
        })
        .max_by_key(|(id, _)| *id)
    {
        let mut body = original.clone();
        body.insert("model_limits_enabled".into(), Value::Bool(true));
        body.insert("model_limits".into(), Value::String(model_ids.join(",")));
        let (status, value) = api
            .request(
                Method::PUT,
                &format!("{origin}/api/token/"),
                Some(Value::Object(body)),
            )
            .await?;
        if matches!(status, 401 | 403) {
            return Err(ActivationFailure::SignedOut);
        }
        if !server_success(status, &value) {
            log_token_rejection("update", status, &value);
            return Err(ActivationFailure::ServerUnavailable);
        }
        return Ok(TokenLease {
            id,
            key: fetch_token_key(api, origin, id).await?,
            created: false,
            updated: Some(Value::Object(original.clone())),
            retire_after_commit: retire_after_commit
                .into_iter()
                .filter(|stale| *stale != id)
                .collect(),
        });
    }

    // Sixteen hex characters as before, now split: this machine's scope, then a
    // nonce. Same shape, so older clients still recognise the name; new clients
    // can tell whose key it is.
    let mut nonce = [0u8; 4];
    getrandom::fill(&mut nonce).map_err(|_| ActivationFailure::ServerUnavailable)?;
    let name = format!(
        "{prefix}-{}{:08x}",
        device_scope(),
        u32::from_be_bytes(nonce)
    );

    if shutdown_coordinator::global().is_shutting_down() {
        return Err(ActivationFailure::ConfigurationFailed(
            "assistant_shutting_down",
        ));
    }
    let (status, value) = api
        .request(
            Method::POST,
            &format!("{origin}/api/token/"),
            Some(token_request(&name, group, model_ids)),
        )
        .await?;
    if matches!(status, 401 | 403) {
        return Err(ActivationFailure::SignedOut);
    }
    if !server_success(status, &value) {
        log_token_rejection("create", status, &value);
        return Err(ActivationFailure::ServerUnavailable);
    }
    let id = match created_token_id(&value, &name) {
        Some(id) => id,
        None => {
            // Standard NewAPI returns success with no data/key. Read the exact
            // newly created name back, including its group, then use the
            // dedicated key API.
            let tokens = list_tokens(api, origin).await?;
            select_token(&tokens, &name, group, model_ids, true)
                .0
                .ok_or(ActivationFailure::ServerUnavailable)?
        }
    };
    let key = match fetch_token_key(api, origin, id).await {
        Ok(key) => key,
        Err(error) => {
            let _ = api
                .request(Method::DELETE, &format!("{origin}/api/token/{id}"), None)
                .await;
            return Err(error);
        }
    };
    Ok(TokenLease {
        id,
        key,
        created: true,
        updated: None,
        retire_after_commit,
    })
}

/// YesChoy 的中转（yeschoy/new-api）创建密钥时把新密钥整个回传在 `data` 里，
/// 标准 NewAPI 什么都不回。有就直接用，省一次列表；名字对不上就当没有。
pub(super) fn created_token_id(value: &Value, name: &str) -> Option<u64> {
    let created = data(value)?.as_object()?;
    (created.get("name").and_then(Value::as_str) == Some(name))
        .then(|| created.get("id").and_then(Value::as_u64))
        .flatten()
}

pub(super) async fn delete_created_token(api: &impl TokenApi, origin: &str, lease: &TokenLease) {
    if lease.created {
        let _ = api
            .request(
                Method::DELETE,
                &format!("{origin}/api/token/{}", lease.id),
                None,
            )
            .await;
    }
}

pub(super) async fn delete_created_tokens(
    api: &impl TokenApi,
    origin: &str,
    leases: &[(String, TokenLease)],
) {
    futures::future::join_all(
        leases
            .iter()
            .map(|(_, lease)| delete_created_token(api, origin, lease)),
    )
    .await;
}

/// 收回时与删新铸密钥并列的一步：这次接入原地改过的密钥，按改动前的内容 PUT 回去。
/// 失败和删除失败一样只吞掉：密钥还在，只是型号范围不同，用户重试接入时会再对上。
pub(super) async fn restore_updated_tokens(
    api: &impl TokenApi,
    origin: &str,
    leases: &[(String, TokenLease)],
) {
    futures::future::join_all(leases.iter().map(|(_, lease)| async move {
        let Some(original) = &lease.updated else {
            return;
        };
        let _ = api
            .request(
                Method::PUT,
                &format!("{origin}/api/token/"),
                Some(original.clone()),
            )
            .await;
    }))
    .await;
}

pub(super) fn retire_superseded_tokens(
    origin: &str,
    access_token: &str,
    leases: &[(String, TokenLease)],
) {
    let ids = leases
        .iter()
        .flat_map(|(_, lease)| lease.retire_after_commit.iter().copied())
        .collect::<std::collections::HashSet<_>>();
    if ids.is_empty() {
        return;
    }
    let origin = origin.to_owned();
    let access_token = access_token.to_owned();
    // Old scoped keys are no longer on the critical path once the new local
    // transaction has committed. Retire them in the background so several
    // bounded DELETE calls cannot hold the application restart for minutes.
    //
    // 起止各记一行。以前只在失败时 warn，日志里零命中既可能是「从没尝试」也
    // 可能是「全成功了」—— 2026-09-20 排查旧密钥堆积时就分不开这两种。
    tokio::spawn(async move {
        let attempted = ids.len();
        let mut retired_count = 0usize;
        log::info!("tool_token_cleanup stage=retire_start count={attempted}");
        for id in ids {
            let retired = native_account_json(
                Method::DELETE,
                &format!("{origin}/api/token/{id}"),
                &access_token,
                None,
            )
            .await;
            if matches!(retired, Ok((status, ref value)) if server_success(status, value)) {
                retired_count += 1;
            } else {
                log::warn!("tool_token_cleanup stage=retire_failed");
            }
        }
        log::info!("tool_token_cleanup stage=retire_done retired={retired_count} of={attempted}");
    });
}

/// 上一次接入用过、这一次不再用的分组。
///
/// `acquire_token` 只退同一个分组里的旧密钥，断开时的回收只看当前凭据里的
/// 分组。换一次价格方案，上一个分组的那把就两头都不归，一直启用着留在账户里
/// —— 2026-11-22 实测旧站时就这样多出来一把。
///
/// 粘贴的密钥是用户自己的，不是我们铸的；换了站点，那些密钥在另一个账户里，
/// 这次的会话够不着。两种都不动。
pub(super) fn dropped_groups_credential(
    previous: &ToolCredential,
    origin: &str,
    bindings: &[ModelBinding],
) -> Option<ToolCredential> {
    if previous.pasted_key || previous.origin != origin {
        return None;
    }
    let mut dropped = previous.clone();
    dropped.models.retain(|model| {
        !bindings
            .iter()
            .any(|binding| binding.billing_group == model.billing_group)
    });
    (!dropped.models.is_empty()).then_some(dropped)
}

/// 和 `retire_superseded_tokens` 一样放到后台、只在本地事务提交之后做。
///
/// 锁在这里就拿到（这时还握着 `ACTIVATION_LOCK`），再带进后台任务：这样下一次
/// 接入不可能抢在清理前面去读账户里的密钥。
pub(super) async fn retire_dropped_group_tokens(
    origin: &str,
    access_token: &str,
    tool_id: &str,
    previous: Option<&ToolCredential>,
    bindings: &[ModelBinding],
) {
    let Some(dropped) =
        previous.and_then(|previous| dropped_groups_credential(previous, origin, bindings))
    else {
        return;
    };
    let origin = origin.to_owned();
    let access_token = access_token.to_owned();
    let tool_id = tool_id.to_owned();
    let cleaning = DROPPED_GROUP_CLEANUP.lock().await;
    tokio::spawn(async move {
        let _cleaning = cleaning;
        let complete = revoke_owned_tool_tokens(&origin, &access_token, &tool_id, &dropped).await;
        log::info!("tool_token_cleanup stage=dropped_groups_done complete={complete}");
    });
}

pub(super) async fn revoke_owned_tool_tokens(
    origin: &str,
    access_token: &str,
    tool_id: &str,
    credential: &ToolCredential,
) -> bool {
    if credential.models.is_empty() {
        return true;
    }
    let api = NativeTokenApi { access_token };
    let mut grouped = std::collections::BTreeMap::<String, Vec<String>>::new();
    for model in &credential.models {
        grouped
            .entry(model.billing_group.clone())
            .or_default()
            .push(model.model_id.clone());
    }
    let Ok(tokens) = list_tokens(&api, origin).await else {
        return false;
    };
    let mut complete = true;
    for (group, mut model_ids) in grouped {
        model_ids.sort_unstable();
        model_ids.dedup();
        // Both name shapes are this machine's; a disconnect leaves neither behind.
        let ids = [
            token_prefix(tool_id, &group),
            legacy_token_prefix(tool_id, &group),
        ]
        .iter()
        .flat_map(|prefix| {
            let (selected, stale) = select_token(&tokens, prefix, &group, &model_ids, false);
            selected.into_iter().chain(stale)
        })
        .collect::<Vec<_>>();
        for id in ids {
            match api
                .request(Method::DELETE, &format!("{origin}/api/token/{id}"), None)
                .await
            {
                Ok((status, value)) if server_success(status, &value) => {}
                _ => complete = false,
            }
        }
    }
    complete
}
