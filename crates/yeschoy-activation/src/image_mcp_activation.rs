//! 内置生图 MCP 的一站式接入、状态查询、断开还原与卸载清理编排。
//!
//! 职责边界：
//! - 鉴权：复用 `account_v2` 的站点账户会话（铸造/复用限域密钥）或粘贴密钥；
//! - 凭据：只写入系统钥匙串 `image_mcp_credentials`，从不把站点密钥写进任何 AI 工具配置或 IPC 响应；
//! - 配置：经 `image_mcp_configs` 对选中的 AI 工具（Claude Code / Codex / Cursor / Claude Desktop / OpenCode）
//!   执行原子事务写入与三方合并还原；
//! - 回滚：任何写入失败均显式回滚已落盘文件、恢复旧钥匙串凭据并撤回本次新铸/修改的站点令牌。

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use reqwest::{Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    account_v2::{
        activation_line_id_is_valid, ensure_session_epoch,
        key_session::{self, KeyAccess},
        native_account_json, native_session_access, native_session_epoch, AccountV2State,
        NativeSessionFailure,
    },
    connectivity_core::request_id_is_valid,
    legacy, platform, shutdown_coordinator,
    tool_registry::TOKEN_NAME_PREFIX,
    ACTIVATION_LOCK,
};
use yeschoy_credentials::{
    image_mcp_credentials::{self, ImageMcpCredential, ImageModelCredential, ImageProtocol},
    tool_credentials::CredentialFailure,
};
use yeschoy_tools::{
    common,
    image_mcp_configs::{
        self, ClientMcpStatus, DisconnectOutcome, ImageMcpClient, InjectedFileRecord,
        PreparedClientInjection,
    },
};

const SCHEMA_VERSION: u8 = 1;
const MAX_SELECTED_MODELS: usize = 32;
const TOKEN_PAGE_SIZE: usize = 100;
const TOKEN_PAGE_LIMIT: usize = 20;
const IMAGE_MCP_TOKEN_LABEL: &str = "ImageMCP";
const DEVICE_SCOPE_LEN: usize = 8;
const UNIDENTIFIED_DEVICE: &str = "00000000";
const JOURNAL_FILE_NAME: &str = "image-mcp-journal.json";

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageMcpStatusRequest {
    pub request_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageModelStatus {
    pub model_id: String,
    pub billing_group: String,
    pub protocol: ImageProtocol,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageMcpStatusResponse {
    pub schema_version: u8,
    pub request_id: String,
    pub configured: bool,
    pub line_id: Option<String>,
    pub origin: Option<String>,
    pub default_model: Option<String>,
    pub models: Vec<ImageModelStatus>,
    pub clients: Vec<ClientMcpStatus>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageModelSelection {
    pub model_id: String,
    pub billing_group: String,
    #[serde(default)]
    pub protocol: Option<ImageProtocol>,
    #[serde(default)]
    pub supported_endpoint_types: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageMcpConfigureRequest {
    pub request_id: String,
    pub line_id: String,
    pub default_model: String,
    pub models: Vec<ImageModelSelection>,
    pub clients: Vec<ImageMcpClient>,
    /// 为 true 时仅向 `clients` 注入/更新配置，不撤回其余已接入客户端。
    #[serde(default)]
    pub preserve_other_clients: bool,
}

/// 接入主模型（Codex / Claude Code）时顺带注入生图 MCP 的请求载荷。
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutoImageMcpInput {
    pub default_model: String,
    pub models: Vec<ImageModelSelection>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageMcpConfigureResponse {
    pub schema_version: u8,
    pub request_id: String,
    pub status: ImageMcpStatusResponse,
    pub applied_clients: Vec<ImageMcpClient>,
    pub restart_required_clients: Vec<ImageMcpClient>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageMcpDisconnectRequest {
    pub request_id: String,
    #[serde(default)]
    pub client: Option<ImageMcpClient>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageMcpDisconnectResponse {
    pub schema_version: u8,
    pub request_id: String,
    pub status: ImageMcpStatusResponse,
    pub restored_clients: Vec<ImageMcpClient>,
    pub preserved_clients: Vec<ImageMcpClient>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageMcpJournal {
    schema_version: u8,
    clients: BTreeMap<String, Vec<InjectedFileRecord>>,
}

impl ImageMcpJournal {
    fn new() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            clients: BTreeMap::new(),
        }
    }

    fn records_for(&self, client: ImageMcpClient) -> &[InjectedFileRecord] {
        self.clients
            .get(client.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn set_records(&mut self, client: ImageMcpClient, records: Vec<InjectedFileRecord>) {
        if records.is_empty() {
            self.clients.remove(client.as_str());
        } else {
            self.clients.insert(client.as_str().to_owned(), records);
        }
    }

    fn remove_client(&mut self, client: ImageMcpClient) {
        self.clients.remove(client.as_str());
    }
}

fn journal_path(data_root: &Path) -> PathBuf {
    data_root.join("state").join(JOURNAL_FILE_NAME)
}

fn load_journal(data_root: &Path) -> ImageMcpJournal {
    let path = journal_path(data_root);
    let Ok(Some(bytes)) = common::snapshot(&path) else {
        return ImageMcpJournal::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| ImageMcpJournal::new())
}

fn save_journal(data_root: &Path, journal: &ImageMcpJournal) -> Result<(), ()> {
    let path = journal_path(data_root);
    if journal.clients.is_empty() {
        return common::restore(&path, None).map_err(|_| ());
    }
    let mut bytes = serde_json::to_vec_pretty(journal).map_err(|_| ())?;
    bytes.push(b'\n');
    common::atomic_write(&path, &bytes).map_err(|_| ())
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn group_hash(group: &str) -> u32 {
    let hash = group.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    (hash >> 32) as u32 ^ hash as u32
}

fn token_prefix(group: &str) -> String {
    format!(
        "{TOKEN_NAME_PREFIX}{IMAGE_MCP_TOKEN_LABEL}-{:08x}",
        group_hash(group)
    )
}

fn device_scope(data_root: &Path) -> String {
    if cfg!(test) {
        return "f1e2d3c4".to_owned();
    }
    let path = data_root.join("device-id");
    if let Some(existing) = std::fs::read_to_string(&path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| {
            text.len() == DEVICE_SCOPE_LEN && text.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    {
        return existing;
    }
    let mut bytes = [0u8; 4];
    if getrandom::fill(&mut bytes).is_ok() {
        let minted: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        if std::fs::create_dir_all(data_root).is_ok()
            && common::atomic_write_bounded(&path, minted.as_bytes(), 64).is_ok()
        {
            return minted;
        }
    }
    if let Some(raw) = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let hash = raw.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
        return format!("{:08x}", hash as u32);
    }
    UNIDENTIFIED_DEVICE.to_owned()
}

#[derive(Debug)]
struct TokenLease {
    id: u64,
    key: String,
    created: bool,
    updated: Option<Value>,
    retire_after_commit: Vec<u64>,
}

trait ImageTokenApi {
    fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<Value>,
    ) -> impl std::future::Future<Output = Result<(u16, Value), &'static str>> + Send;
}

struct NativeImageTokenApi<'a> {
    access_token: &'a str,
}

impl ImageTokenApi for NativeImageTokenApi<'_> {
    async fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<Value>,
    ) -> Result<(u16, Value), &'static str> {
        native_account_json(method, url, self.access_token, body)
            .await
            .map_err(|()| "server_unavailable")
    }
}

fn server_success(status: u16, value: &Value) -> bool {
    (200..300).contains(&status) && value.get("success").and_then(Value::as_bool) != Some(false)
}

fn usable_api_key(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (trimmed.len() >= 16
        && trimmed.len() <= 256
        && !trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace()))
    .then_some(trimmed)
}

fn revealed_api_key(reply: &Value) -> Option<String> {
    let data = reply.get("data")?.as_object()?;
    let key = data.get("key")?.as_str()?;
    if data.get("verbatim").and_then(Value::as_bool) == Some(true) {
        usable_api_key(key).map(str::to_owned)
    } else {
        let clean = usable_api_key(key)?;
        Some(if clean.starts_with("sk-") {
            clean.to_owned()
        } else {
            format!("sk-{clean}")
        })
    }
}

fn owned_token(
    token: &serde_json::Map<String, Value>,
    prefix: &str,
    group: &str,
    exact: bool,
) -> bool {
    let actual = token.get("name").and_then(Value::as_str).unwrap_or("");
    let name_matches = if exact {
        actual == prefix
    } else {
        actual
            .strip_prefix(&format!("{prefix}-"))
            .is_some_and(|suffix| {
                suffix.len() == 16 && suffix.bytes().all(|c| c.is_ascii_hexdigit())
            })
    };
    name_matches && token.get("group").and_then(Value::as_str) == Some(group)
}

fn token_is_ours(token: &serde_json::Map<String, Value>, prefix: &str, scope: &str) -> bool {
    token
        .get("name")
        .and_then(Value::as_str)
        .and_then(|name| name.strip_prefix(&format!("{prefix}-")))
        .is_some_and(|suffix| suffix.starts_with(scope))
}

fn token_active(token: &serde_json::Map<String, Value>) -> bool {
    let expiry = token
        .get("expired_time")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    token.get("status").and_then(Value::as_i64) == Some(1)
        && (expiry == -1 || expiry > (now_epoch_ms() / 1000) as i64)
}

fn reusable_token(
    token: &serde_json::Map<String, Value>,
    prefix: &str,
    group: &str,
    model_ids: &[String],
    exact: bool,
) -> bool {
    if token.get("plan_scoped").and_then(Value::as_bool) == Some(true) {
        return token.get("status").and_then(Value::as_i64) == Some(1);
    }
    owned_token(token, prefix, group, exact)
        && token_active(token)
        && token.get("model_limits_enabled").and_then(Value::as_bool) == Some(true)
        && token
            .get("model_limits")
            .and_then(Value::as_str)
            .is_some_and(|actual| {
                let mut actual: Vec<&str> = actual.split(',').collect();
                let mut expected: Vec<&str> = model_ids.iter().map(String::as_str).collect();
                actual.sort_unstable();
                expected.sort_unstable();
                !actual.iter().any(|id| id.is_empty()) && actual == expected
            })
}

async fn list_tokens(
    api: &impl ImageTokenApi,
    origin: &str,
) -> Result<Vec<serde_json::Map<String, Value>>, &'static str> {
    let mut tokens = Vec::new();
    for page in 1..=TOKEN_PAGE_LIMIT {
        let mut url =
            Url::parse(&format!("{origin}/api/token/")).map_err(|_| "server_unavailable")?;
        url.query_pairs_mut()
            .append_pair("p", &page.to_string())
            .append_pair("size", &TOKEN_PAGE_SIZE.to_string());
        let (status, value) = api.request(Method::GET, url.as_str(), None).await?;
        if matches!(status, 401 | 403) {
            return Err("signed_out");
        }
        if !server_success(status, &value) {
            return Err("server_unavailable");
        }
        let items: Vec<serde_json::Map<String, Value>> = value
            .get("data")
            .and_then(Value::as_object)
            .and_then(|page_obj| page_obj.get("items"))
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_object).cloned().collect())
            .unwrap_or_default();
        let last_page = items.len() < TOKEN_PAGE_SIZE;
        tokens.extend(items);
        if last_page {
            break;
        }
    }
    tokens.sort_by_key(|token| token.get("id").and_then(Value::as_u64));
    tokens.dedup_by_key(|token| token.get("id").and_then(Value::as_u64));
    Ok(tokens)
}

async fn fetch_token_key(
    api: &impl ImageTokenApi,
    origin: &str,
    id: u64,
) -> Result<String, &'static str> {
    let (status, value) = api
        .request(Method::POST, &format!("{origin}/api/token/{id}/key"), None)
        .await?;
    if matches!(status, 401 | 403) {
        return Err("signed_out");
    }
    if !server_success(status, &value) {
        return Err("server_unavailable");
    }
    revealed_api_key(&value).ok_or("server_unavailable")
}

async fn acquire_group_token(
    api: &impl ImageTokenApi,
    origin: &str,
    group: &str,
    model_ids: &[String],
    scope: &str,
) -> Result<TokenLease, &'static str> {
    let prefix = token_prefix(group);
    let tokens = list_tokens(api, origin).await?;

    let mut owned: Vec<(u64, bool)> = tokens
        .iter()
        .filter(|token| owned_token(token, &prefix, group, false))
        .filter(|token| token_is_ours(token, &prefix, scope))
        .filter_map(|token| {
            token
                .get("id")
                .and_then(Value::as_u64)
                .map(|id| (id, reusable_token(token, &prefix, group, model_ids, false)))
        })
        .collect();
    owned.sort_unstable_by_key(|(id, _)| *id);

    if let Some(selected_id) = owned
        .iter()
        .rev()
        .find_map(|(id, reusable)| reusable.then_some(*id))
    {
        let retire: Vec<u64> = owned
            .into_iter()
            .filter_map(|(id, _)| (id != selected_id).then_some(id))
            .collect();
        return Ok(TokenLease {
            id: selected_id,
            key: fetch_token_key(api, origin, selected_id).await?,
            created: false,
            updated: None,
            retire_after_commit: retire,
        });
    }

    let stale_ids: Vec<u64> = owned.into_iter().map(|(id, _)| id).collect();

    if let Some((id, original)) = tokens
        .iter()
        .filter(|token| owned_token(token, &prefix, group, false))
        .filter(|token| token_is_ours(token, &prefix, scope))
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
            return Err("signed_out");
        }
        if !server_success(status, &value) {
            return Err("server_unavailable");
        }
        let key = fetch_token_key(api, origin, id).await?;
        return Ok(TokenLease {
            id,
            key,
            created: false,
            updated: Some(Value::Object(original.clone())),
            retire_after_commit: stale_ids.into_iter().filter(|s| *s != id).collect(),
        });
    }

    let mut nonce = [0u8; 4];
    getrandom::fill(&mut nonce).map_err(|_| "server_unavailable")?;
    let name = format!("{prefix}-{scope}{:08x}", u32::from_be_bytes(nonce));
    if shutdown_coordinator::global().is_shutting_down() {
        return Err("assistant_shutting_down");
    }
    let body = json!({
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
    });
    let (status, value) = api
        .request(Method::POST, &format!("{origin}/api/token/"), Some(body))
        .await?;
    if matches!(status, 401 | 403) {
        return Err("signed_out");
    }
    if !server_success(status, &value) {
        return Err("server_unavailable");
    }
    let created_id = value
        .get("data")
        .and_then(Value::as_object)
        .filter(|obj| obj.get("name").and_then(Value::as_str) == Some(name.as_str()))
        .and_then(|obj| obj.get("id").and_then(Value::as_u64));
    let id = match created_id {
        Some(id) => id,
        None => {
            let refreshed = list_tokens(api, origin).await?;
            refreshed
                .iter()
                .filter(|token| owned_token(token, &name, group, true))
                .filter_map(|token| token.get("id").and_then(Value::as_u64))
                .max()
                .ok_or("server_unavailable")?
        }
    };
    let key = match fetch_token_key(api, origin, id).await {
        Ok(key) => key,
        Err(err) => {
            let _ = api
                .request(Method::DELETE, &format!("{origin}/api/token/{id}"), None)
                .await;
            return Err(err);
        }
    };
    Ok(TokenLease {
        id,
        key,
        created: true,
        updated: None,
        retire_after_commit: stale_ids,
    })
}

async fn rollback_leases(api: &impl ImageTokenApi, origin: &str, leases: &[TokenLease]) {
    for lease in leases {
        if lease.created {
            let _ = api
                .request(
                    Method::DELETE,
                    &format!("{origin}/api/token/{}", lease.id),
                    None,
                )
                .await;
        } else if let Some(original) = &lease.updated {
            let _ = api
                .request(
                    Method::PUT,
                    &format!("{origin}/api/token/"),
                    Some(original.clone()),
                )
                .await;
        }
    }
}

async fn retire_stale_leases(api: &impl ImageTokenApi, origin: &str, leases: &[TokenLease]) {
    for lease in leases {
        for &stale_id in &lease.retire_after_commit {
            let _ = api
                .request(
                    Method::DELETE,
                    &format!("{origin}/api/token/{stale_id}"),
                    None,
                )
                .await;
        }
    }
}

fn status_response_from(
    request_id: String,
    cred: Option<ImageMcpCredential>,
    clients: Vec<ClientMcpStatus>,
) -> ImageMcpStatusResponse {
    match cred {
        Some(cred) => {
            let models = cred
                .models
                .into_iter()
                .map(|m| ImageModelStatus {
                    model_id: m.model_id,
                    billing_group: m.billing_group,
                    protocol: m.protocol,
                })
                .collect();
            ImageMcpStatusResponse {
                schema_version: SCHEMA_VERSION,
                request_id,
                configured: true,
                line_id: Some(cred.line_id),
                origin: Some(cred.origin),
                default_model: Some(cred.default_model),
                models,
                clients,
            }
        }
        None => ImageMcpStatusResponse {
            schema_version: SCHEMA_VERSION,
            request_id,
            configured: false,
            line_id: None,
            origin: None,
            default_model: None,
            models: Vec::new(),
            clients,
        },
    }
}

/// 查询当前生图 MCP 的凭据配置与 5 大工具接入状态（纯只读）。
pub async fn image_mcp_status_get(
    request: ImageMcpStatusRequest,
) -> Result<ImageMcpStatusResponse, String> {
    if !request_id_is_valid(&request.request_id) {
        return Err("invalid_image_mcp_request".into());
    }
    let home = platform::user_home().ok_or_else(|| "home_directory_unavailable".to_owned())?;
    let exe = std::env::current_exe().map_err(|_| "executable_path_unavailable".to_owned())?;
    let cred =
        image_mcp_credentials::load().map_err(|_| "secure_storage_unavailable".to_owned())?;
    let clients = image_mcp_configs::scan_all_statuses(&home, &exe);
    Ok(status_response_from(request.request_id, cred, clients))
}

fn validate_configure_request(request: &ImageMcpConfigureRequest) -> Result<(), &'static str> {
    if !request_id_is_valid(&request.request_id)
        || !activation_line_id_is_valid(&request.line_id)
        || request.default_model.trim().is_empty()
    {
        return Err("invalid_image_mcp_request");
    }
    if request.models.is_empty() || request.models.len() > MAX_SELECTED_MODELS {
        return Err("invalid_image_mcp_models");
    }
    let mut seen_models = HashSet::new();
    let mut default_found = false;
    for model in &request.models {
        let id = model.model_id.trim();
        let group = model.billing_group.trim();
        if id.is_empty() || group.is_empty() || !seen_models.insert(id.to_owned()) {
            return Err("invalid_image_mcp_models");
        }
        if id == request.default_model.trim() {
            default_found = true;
        }
    }
    if !default_found {
        return Err("invalid_image_mcp_models");
    }
    if request.clients.is_empty() {
        return Err("no_image_mcp_clients_selected");
    }
    let mut seen_clients = HashSet::new();
    for &client in &request.clients {
        if !client.is_supported_on_platform() {
            return Err("image_mcp_unsupported_platform");
        }
        if !seen_clients.insert(client) {
            return Err("invalid_image_mcp_request");
        }
    }
    Ok(())
}

/// 一键接入 / 更新内置生图 MCP：铸造限域密钥 → 写入钥匙串 → 原子注入所选客户端配置。
pub async fn image_mcp_configure(
    account: &AccountV2State,
    request: ImageMcpConfigureRequest,
) -> Result<ImageMcpConfigureResponse, String> {
    validate_configure_request(&request).map_err(str::to_owned)?;
    let _permit = shutdown_coordinator::global()
        .admit_operation()
        .map_err(|_| "assistant_shutting_down".to_owned())?;
    let _guard = ACTIVATION_LOCK.lock().await;
    let home = platform::user_home().ok_or_else(|| "home_directory_unavailable".to_owned())?;
    let data_root = legacy::data_root(&home);
    let exe = std::env::current_exe().map_err(|_| "executable_path_unavailable".to_owned())?;
    let epoch = native_session_epoch(account).map_err(|_| "server_unavailable".to_owned())?;

    let (origin, access_token, pasted_key) = match key_session::access(&request.line_id) {
        Ok(KeyAccess::Ready { origin, key }) => (origin, String::new(), Some(key)),
        Ok(KeyAccess::SignedOut) => return Err("signed_out".into()),
        Err(()) => return Err("secure_storage_unavailable".into()),
        Ok(KeyAccess::NotKeyLine) => {
            let (origin, access_token) = native_session_access(account, &request.line_id, epoch)
                .await
                .map_err(|failure| match failure {
                    NativeSessionFailure::SignedOut => "signed_out",
                    NativeSessionFailure::ServerUnavailable => "server_unavailable",
                    NativeSessionFailure::AccountChanged => "account_changed",
                })?;
            ensure_session_epoch(account, epoch).map_err(|_| "account_changed".to_owned())?;
            (origin, access_token, None)
        }
    };

    let api = NativeImageTokenApi {
        access_token: &access_token,
    };
    configure_with_deps(
        &request,
        &origin,
        pasted_key.as_deref(),
        &api,
        &home,
        &data_root,
        &exe,
        &mut |client| image_mcp_configs::prepare_injection(client, &home, &exe),
        &mut |client, records| image_mcp_configs::disconnect_client(client, &home, records),
        &mut || image_mcp_configs::scan_all_statuses(&home, &exe),
        &mut || image_mcp_credentials::load(),
        &mut |cred| image_mcp_credentials::store(cred),
        &mut || image_mcp_credentials::clear(),
    )
    .await
    .map_err(str::to_owned)
}

#[allow(clippy::too_many_arguments)]
async fn configure_with_deps<Api, Prep, Disc, Scan, LoadCred, StoreCred, DelCred>(
    request: &ImageMcpConfigureRequest,
    origin: &str,
    pasted_key: Option<&str>,
    api: &Api,
    home: &Path,
    data_root: &Path,
    exe: &Path,
    prepare_client: &mut Prep,
    disconnect_client: &mut Disc,
    scan_statuses: &mut Scan,
    load_cred: &mut LoadCred,
    store_cred: &mut StoreCred,
    delete_cred: &mut DelCred,
) -> Result<ImageMcpConfigureResponse, &'static str>
where
    Api: ImageTokenApi,
    Prep: FnMut(
        ImageMcpClient,
    ) -> Result<PreparedClientInjection, image_mcp_configs::ImageMcpConfigError>,
    Disc: FnMut(
        ImageMcpClient,
        &[InjectedFileRecord],
    ) -> Result<DisconnectOutcome, image_mcp_configs::ImageMcpConfigError>,
    Scan: FnMut() -> Vec<ClientMcpStatus>,
    LoadCred: FnMut() -> Result<Option<ImageMcpCredential>, CredentialFailure>,
    StoreCred: FnMut(&ImageMcpCredential) -> Result<(), CredentialFailure>,
    DelCred: FnMut() -> Result<(), CredentialFailure>,
{
    let _ = (home, exe);
    let previous_cred = load_cred().map_err(|_| "secure_storage_unavailable")?;

    // 按计费分组归拢型号，每组铸一把限定型号范围的站点密钥（粘贴密钥模式直接复用该密钥）。
    let mut group_models: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for sel in &request.models {
        group_models
            .entry(sel.billing_group.trim().to_owned())
            .or_default()
            .push(sel.model_id.trim().to_owned());
    }

    let mut group_keys: HashMap<String, String> = HashMap::new();
    let mut minted_leases: Vec<TokenLease> = Vec::new();
    if let Some(key) = pasted_key {
        for group in group_models.keys() {
            group_keys.insert(group.clone(), key.to_owned());
        }
    } else {
        let scope = device_scope(data_root);
        for (group, model_ids) in &group_models {
            match acquire_group_token(api, origin, group, model_ids, &scope).await {
                Ok(lease) => {
                    group_keys.insert(group.clone(), lease.key.clone());
                    minted_leases.push(lease);
                }
                Err(err) => {
                    rollback_leases(api, origin, &minted_leases).await;
                    return Err(err);
                }
            }
        }
    }

    let credential = ImageMcpCredential {
        version: ImageMcpCredential::CURRENT_VERSION,
        line_id: request.line_id.trim().to_owned(),
        origin: origin.trim_end_matches('/').to_owned(),
        default_model: request.default_model.trim().to_owned(),
        models: request
            .models
            .iter()
            .map(|sel| {
                let model_id = sel.model_id.trim().to_owned();
                let billing_group = sel.billing_group.trim().to_owned();
                let protocol = sel.protocol.unwrap_or_else(|| {
                    image_mcp_credentials::infer_protocol(&model_id, &sel.supported_endpoint_types)
                });
                let api_key = group_keys.get(&billing_group).cloned().unwrap_or_default();
                ImageModelCredential {
                    model_id,
                    billing_group,
                    api_key,
                    protocol,
                }
            })
            .collect(),
        pasted_key: pasted_key.is_some(),
        updated_at_epoch_ms: now_epoch_ms(),
    };
    if !image_mcp_credentials::record_is_valid(&credential) {
        rollback_leases(api, origin, &minted_leases).await;
        return Err("invalid_image_mcp_credential");
    }

    // 全部所选客户端在内存中准备完再落盘。
    let mut prepared: Vec<PreparedClientInjection> = Vec::with_capacity(request.clients.len());
    for &client in &request.clients {
        match prepare_client(client) {
            Ok(p) => prepared.push(p),
            Err(err) => {
                rollback_leases(api, origin, &minted_leases).await;
                return Err(err.reason_code());
            }
        }
    }

    // 先写钥匙串，再逐一提交客户端配置；任何失败显式回滚已写文件、恢复旧钥匙串并撤回本次令牌。
    if store_cred(&credential).is_err() {
        rollback_leases(api, origin, &minted_leases).await;
        return Err("secure_storage_unavailable");
    }

    let mut commit_failure: Option<(usize, &'static str)> = None;
    for (idx, item) in prepared.iter_mut().enumerate() {
        if let Err(err) = item.commit() {
            commit_failure = Some((idx, err.reason_code()));
            break;
        }
    }
    if let Some((committed_count, reason)) = commit_failure {
        for done in prepared[..committed_count].iter_mut().rev() {
            let _ = done.rollback();
        }
        match &previous_cred {
            Some(old) => {
                let _ = store_cred(old);
            }
            None => {
                let _ = delete_cred();
            }
        }
        rollback_leases(api, origin, &minted_leases).await;
        return Err(reason);
    }

    // 更新恢复日志，并清理用户取消勾选但此前已接入的客户端（WYSIWYG 同步）。
    let mut journal = load_journal(data_root);
    let selected_set: HashSet<ImageMcpClient> = request.clients.iter().copied().collect();
    for item in &prepared {
        // 已有记录时保留最初的 existed_before，避免二次更新把原本新建的文件误标成“原本就存在”。
        let existing_existed: HashMap<PathBuf, bool> = journal
            .records_for(item.client())
            .iter()
            .map(|r| (r.path.clone(), r.existed_before))
            .collect();
        let merged_records: Vec<InjectedFileRecord> = item
            .records()
            .iter()
            .map(|r| InjectedFileRecord {
                path: r.path.clone(),
                existed_before: existing_existed
                    .get(&r.path)
                    .copied()
                    .unwrap_or(r.existed_before),
            })
            .collect();
        journal.set_records(item.client(), merged_records);
    }

    if !request.preserve_other_clients {
        for client in ImageMcpClient::ALL {
            if selected_set.contains(&client) || !client.is_supported_on_platform() {
                continue;
            }
            let records = journal.records_for(client).to_vec();
            if disconnect_client(client, &records).is_ok() {
                journal.remove_client(client);
            }
        }
    }
    let _ = save_journal(data_root, &journal);

    if pasted_key.is_none() {
        retire_stale_leases(api, origin, &minted_leases).await;
    }

    let applied_clients = request.clients.clone();
    let restart_required_clients: Vec<ImageMcpClient> = applied_clients
        .iter()
        .copied()
        .filter(|client| client.requires_restart())
        .collect();
    let clients = scan_statuses();
    log::info!(
        "image_mcp stage=configured models={} clients={}",
        credential.models.len(),
        applied_clients.len()
    );
    Ok(ImageMcpConfigureResponse {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        status: status_response_from(request.request_id.clone(), Some(credential), clients),
        applied_clients,
        restart_required_clients,
    })
}

/// 断开指定客户端（或全部客户端）的生图 MCP 配置；所有客户端都断开后同步清理钥匙串凭据。
pub async fn image_mcp_disconnect(
    request: ImageMcpDisconnectRequest,
) -> Result<ImageMcpDisconnectResponse, String> {
    if !request_id_is_valid(&request.request_id) {
        return Err("invalid_image_mcp_request".into());
    }
    let _permit = shutdown_coordinator::global()
        .admit_operation()
        .map_err(|_| "assistant_shutting_down".to_owned())?;
    let _guard = ACTIVATION_LOCK.lock().await;
    let home = platform::user_home().ok_or_else(|| "home_directory_unavailable".to_owned())?;
    let data_root = legacy::data_root(&home);
    let exe = std::env::current_exe().map_err(|_| "executable_path_unavailable".to_owned())?;

    disconnect_with_deps(
        &request,
        &data_root,
        &mut |client, records| image_mcp_configs::disconnect_client(client, &home, records),
        &mut || image_mcp_configs::scan_all_statuses(&home, &exe),
        &mut || image_mcp_credentials::load(),
        &mut || image_mcp_credentials::clear(),
    )
    .map_err(str::to_owned)
}

fn disconnect_with_deps<Disc, Scan, LoadCred, DelCred>(
    request: &ImageMcpDisconnectRequest,
    data_root: &Path,
    disconnect_client: &mut Disc,
    scan_statuses: &mut Scan,
    load_cred: &mut LoadCred,
    delete_cred: &mut DelCred,
) -> Result<ImageMcpDisconnectResponse, &'static str>
where
    Disc: FnMut(
        ImageMcpClient,
        &[InjectedFileRecord],
    ) -> Result<DisconnectOutcome, image_mcp_configs::ImageMcpConfigError>,
    Scan: FnMut() -> Vec<ClientMcpStatus>,
    LoadCred: FnMut() -> Result<Option<ImageMcpCredential>, CredentialFailure>,
    DelCred: FnMut() -> Result<(), CredentialFailure>,
{
    let targets: Vec<ImageMcpClient> = match request.client {
        Some(client) => vec![client],
        None => ImageMcpClient::ALL
            .iter()
            .copied()
            .filter(|c| c.is_supported_on_platform())
            .collect(),
    };

    let mut journal = load_journal(data_root);
    let mut restored_clients = Vec::new();
    let mut preserved_clients = Vec::new();
    for client in targets {
        let records = journal.records_for(client).to_vec();
        match disconnect_client(client, &records) {
            Ok(DisconnectOutcome::Restored) => {
                restored_clients.push(client);
                journal.remove_client(client);
            }
            Ok(DisconnectOutcome::AlreadyClean) => {
                journal.remove_client(client);
            }
            Ok(DisconnectOutcome::PreservedUserEdit) => {
                preserved_clients.push(client);
                journal.remove_client(client);
            }
            Err(err) => return Err(err.reason_code()),
        }
    }
    let _ = save_journal(data_root, &journal);

    let clients = scan_statuses();
    let any_still_connected = clients.iter().any(|c| c.connected);
    if request.client.is_none() || !any_still_connected {
        delete_cred().map_err(|_| "secure_storage_unavailable")?;
    }
    let cred = load_cred().map_err(|_| "secure_storage_unavailable")?;
    log::info!(
        "image_mcp stage=disconnected restored={} preserved={}",
        restored_clients.len(),
        preserved_clients.len()
    );
    Ok(ImageMcpDisconnectResponse {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        status: status_response_from(request.request_id.clone(), cred, clients),
        restored_clients,
        preserved_clients,
    })
}

/// 接入主模型时支持默认联动注入生图 MCP 的工具映射（目前覆盖 Codex 与 Claude Code）。
pub(crate) fn image_client_for_tool(tool: crate::tool_registry::ToolId) -> Option<ImageMcpClient> {
    match tool {
        crate::tool_registry::ToolId::CodexDesktop => Some(ImageMcpClient::Codex),
        crate::tool_registry::ToolId::ClaudeCode => Some(ImageMcpClient::ClaudeCode),
        _ => None,
    }
}

fn validate_auto_input(input: &AutoImageMcpInput) -> Result<(), &'static str> {
    let default = input.default_model.trim();
    if default.is_empty() || input.models.is_empty() || input.models.len() > MAX_SELECTED_MODELS {
        return Err("invalid_image_mcp_models");
    }
    let mut seen = HashSet::new();
    let mut default_found = false;
    for model in &input.models {
        let id = model.model_id.trim();
        let group = model.billing_group.trim();
        if id.is_empty() || group.is_empty() || !seen.insert(id.to_owned()) {
            return Err("invalid_image_mcp_models");
        }
        if id == default {
            default_found = true;
        }
    }
    if !default_found {
        return Err("invalid_image_mcp_models");
    }
    Ok(())
}

fn can_reuse_existing_credential(
    existing: &ImageMcpCredential,
    line_id: &str,
    origin: &str,
    pasted_key: Option<&str>,
) -> bool {
    let normalized_origin = origin.trim_end_matches('/');
    image_mcp_credentials::record_is_valid(existing)
        && existing.line_id == line_id.trim()
        && existing.origin == normalized_origin
        && existing.pasted_key == pasted_key.is_some()
        && !existing.models.is_empty()
        && pasted_key.is_none_or(|key| existing.models.iter().all(|m| m.api_key == key))
}

/// 在 `activation_configure` 已持有 `ACTIVATION_LOCK` 并完成主配置落盘后，
/// 顺带为 Codex / Claude Code 注入 `yeschoy-image` MCP（不撤回其他已接入客户端）。
///
/// 若当前站点已存有有效的生图凭据，保留用户原有的生图模型配置，仅注入目标客户端条目，
/// 避免覆盖用户在生图面板里自定义过的模型列表，也不重复铸造令牌。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn configure_for_tool_activation(
    tool: crate::tool_registry::ToolId,
    request_id: &str,
    line_id: &str,
    origin: &str,
    access_token: &str,
    pasted_key: Option<&str>,
    input: &AutoImageMcpInput,
    home: &Path,
) -> Result<(), &'static str> {
    let Some(client) = image_client_for_tool(tool) else {
        return Ok(());
    };
    if !client.is_supported_on_platform() {
        return Err("image_mcp_unsupported_platform");
    }
    validate_auto_input(input)?;
    let data_root = legacy::data_root(home);
    let exe = std::env::current_exe().map_err(|_| "executable_path_unavailable")?;
    let api = NativeImageTokenApi { access_token };

    configure_for_tool_activation_with_deps(
        client,
        request_id,
        line_id,
        origin,
        pasted_key,
        input,
        home,
        &data_root,
        &exe,
        &api,
        &mut |c| image_mcp_configs::prepare_injection(c, home, &exe),
        &mut |c, records| image_mcp_configs::disconnect_client(c, home, records),
        &mut || image_mcp_configs::scan_all_statuses(home, &exe),
        &mut || image_mcp_credentials::load(),
        &mut |cred| image_mcp_credentials::store(cred),
        &mut || image_mcp_credentials::clear(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn configure_for_tool_activation_with_deps<
    Api,
    Prep,
    Disc,
    Scan,
    LoadCred,
    StoreCred,
    DelCred,
>(
    client: ImageMcpClient,
    request_id: &str,
    line_id: &str,
    origin: &str,
    pasted_key: Option<&str>,
    input: &AutoImageMcpInput,
    home: &Path,
    data_root: &Path,
    exe: &Path,
    api: &Api,
    prepare_client: &mut Prep,
    disconnect_client: &mut Disc,
    scan_statuses: &mut Scan,
    load_cred: &mut LoadCred,
    store_cred: &mut StoreCred,
    delete_cred: &mut DelCred,
) -> Result<(), &'static str>
where
    Api: ImageTokenApi,
    Prep: FnMut(
        ImageMcpClient,
    ) -> Result<PreparedClientInjection, image_mcp_configs::ImageMcpConfigError>,
    Disc: FnMut(
        ImageMcpClient,
        &[InjectedFileRecord],
    ) -> Result<DisconnectOutcome, image_mcp_configs::ImageMcpConfigError>,
    Scan: FnMut() -> Vec<ClientMcpStatus>,
    LoadCred: FnMut() -> Result<Option<ImageMcpCredential>, CredentialFailure>,
    StoreCred: FnMut(&ImageMcpCredential) -> Result<(), CredentialFailure>,
    DelCred: FnMut() -> Result<(), CredentialFailure>,
{
    let existing = load_cred().map_err(|_| "secure_storage_unavailable")?;
    if existing
        .as_ref()
        .is_some_and(|cred| can_reuse_existing_credential(cred, line_id, origin, pasted_key))
    {
        let mut prepared = prepare_client(client).map_err(|err| err.reason_code())?;
        prepared.commit().map_err(|err| err.reason_code())?;
        let mut journal = load_journal(data_root);
        let existing_existed: HashMap<PathBuf, bool> = journal
            .records_for(client)
            .iter()
            .map(|r| (r.path.clone(), r.existed_before))
            .collect();
        let merged_records: Vec<InjectedFileRecord> = prepared
            .records()
            .iter()
            .map(|r| InjectedFileRecord {
                path: r.path.clone(),
                existed_before: existing_existed
                    .get(&r.path)
                    .copied()
                    .unwrap_or(r.existed_before),
            })
            .collect();
        journal.set_records(client, merged_records);
        let _ = save_journal(data_root, &journal);
        log::info!(
            "image_mcp stage=auto_configured client={} reused_credentials=true",
            client.as_str()
        );
        return Ok(());
    }

    let req = ImageMcpConfigureRequest {
        request_id: request_id.to_owned(),
        line_id: line_id.to_owned(),
        default_model: input.default_model.clone(),
        models: input.models.clone(),
        clients: vec![client],
        preserve_other_clients: true,
    };
    configure_with_deps(
        &req,
        origin,
        pasted_key,
        api,
        home,
        data_root,
        exe,
        prepare_client,
        disconnect_client,
        scan_statuses,
        load_cred,
        store_cred,
        delete_cred,
    )
    .await?;
    log::info!(
        "image_mcp stage=auto_configured client={} reused_credentials=false",
        client.as_str()
    );
    Ok(())
}

/// 还原 Codex / Claude Code 时顺带撤回其 `yeschoy-image` MCP 条目（三方合并，不动用户其余 MCP）。
/// 仅当本机不再有任何已接入的生图 MCP 客户端时才清空钥匙串里的生图凭据。
pub(crate) fn disconnect_client_for_tool_restore(tool: crate::tool_registry::ToolId) {
    let Some(client) = image_client_for_tool(tool) else {
        return;
    };
    if !client.is_supported_on_platform() {
        return;
    }
    let Some(home) = platform::user_home() else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let data_root = legacy::data_root(&home);
    let mut journal = load_journal(&data_root);
    let records = journal.records_for(client).to_vec();
    match image_mcp_configs::disconnect_client(client, &home, &records) {
        Ok(outcome) => {
            journal.remove_client(client);
            let _ = save_journal(&data_root, &journal);
            let any_still_connected = image_mcp_configs::scan_all_statuses(&home, &exe)
                .iter()
                .any(|c| c.connected);
            if !any_still_connected {
                let _ = image_mcp_credentials::clear();
            }
            log::info!(
                "image_mcp stage=restore_disconnected client={} outcome={outcome:?}",
                client.as_str()
            );
        }
        Err(err) => {
            log::warn!(
                "image_mcp stage=restore_disconnect_failed client={} code={}",
                client.as_str(),
                err.reason_code()
            );
        }
    }
}

/// 启动时跟随当前可执行文件位置更新各工具里的 `yeschoy-image` 命令路径。
pub fn follow_client_location() {
    let Some(home) = platform::user_home() else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let updated = image_mcp_configs::follow_executable(&home, &exe);
    if updated > 0 {
        log::info!("image_mcp stage=followed_executable updated={updated}");
    }
}

/// 彻底卸载时清理所有客户端的 `yeschoy-image` 配置、恢复日志和钥匙串凭据。
pub fn disconnect_all_for_purge() -> Result<(), &'static str> {
    let Some(home) = platform::user_home() else {
        return Ok(());
    };
    let data_root = legacy::data_root(&home);
    let mut journal = load_journal(&data_root);
    for client in ImageMcpClient::ALL {
        if !client.is_supported_on_platform() {
            continue;
        }
        let records = journal.records_for(client).to_vec();
        image_mcp_configs::disconnect_client(client, &home, &records)
            .map_err(|err| err.reason_code())?;
        journal.remove_client(client);
    }
    let _ = save_journal(&data_root, &journal);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct FakeTokenApi {
        calls: Arc<Mutex<Vec<(String, String)>>>,
        next_id: Arc<Mutex<u64>>,
    }

    impl FakeTokenApi {
        fn new() -> Self {
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                next_id: Arc::new(Mutex::new(100)),
            }
        }
    }

    impl ImageTokenApi for FakeTokenApi {
        async fn request(
            &self,
            method: Method,
            url: &str,
            body: Option<Value>,
        ) -> Result<(u16, Value), &'static str> {
            self.calls
                .lock()
                .unwrap()
                .push((method.as_str().to_owned(), url.to_owned()));
            if method == Method::GET && url.contains("/api/token/") {
                return Ok((200, json!({"success": true, "data": {"items": []}})));
            }
            if method == Method::POST && url.ends_with("/api/token/") {
                let mut id = self.next_id.lock().unwrap();
                *id += 1;
                let name = body
                    .as_ref()
                    .and_then(|v| v.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("x");
                return Ok((
                    200,
                    json!({"success": true, "data": {"id": *id, "name": name}}),
                ));
            }
            if method == Method::POST && url.ends_with("/key") {
                return Ok((
                    200,
                    json!({"success": true, "data": {"key": "sk-minted-image-key-0123456789"}}),
                ));
            }
            if method == Method::DELETE {
                return Ok((200, json!({"success": true})));
            }
            Ok((404, json!({"success": false})))
        }
    }

    fn fake_exe() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\Program Files\YesChoy\YesChoy.exe")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/Applications/YesChoy.app/Contents/MacOS/yeschoy")
        }
    }

    #[tokio::test]
    async fn configure_and_disconnect_flow_mints_scoped_keys_and_restores_cleanly() {
        let dir = common::temporary_working_directory("image-mcp-act-ok").unwrap();
        let data_root = dir.join("data");
        let cc_path = dir.join(".claude.json");
        let cursor_path = dir.join(".cursor").join("mcp.json");
        common::atomic_write(&cc_path, br#"{"numStartups": 5}"#).unwrap();

        let exe = fake_exe();
        let api = FakeTokenApi::new();
        let cred_store: Arc<Mutex<Option<ImageMcpCredential>>> = Arc::new(Mutex::new(None));

        let req = ImageMcpConfigureRequest {
            request_id: "img_req_1".to_owned(),
            line_id: "station_https://example.com".to_owned(),
            default_model: "gpt-image-1.5".to_owned(),
            models: vec![
                ImageModelSelection {
                    model_id: "gpt-image-1.5".to_owned(),
                    billing_group: "default".to_owned(),
                    protocol: None,
                    supported_endpoint_types: vec!["openai".to_owned()],
                },
                ImageModelSelection {
                    model_id: "mj_imagine".to_owned(),
                    billing_group: "mj".to_owned(),
                    protocol: None,
                    supported_endpoint_types: vec!["midjourney".to_owned()],
                },
            ],
            clients: vec![ImageMcpClient::ClaudeCode, ImageMcpClient::Cursor],
            preserve_other_clients: false,
        };

        let paths_for = |client: ImageMcpClient| match client {
            ImageMcpClient::ClaudeCode => vec![cc_path.clone()],
            ImageMcpClient::Cursor => vec![cursor_path.clone()],
            _ => Vec::new(),
        };

        let res = configure_with_deps(
            &req,
            "https://example.com",
            None,
            &api,
            &dir,
            &data_root,
            &exe,
            &mut |c| image_mcp_configs::prepare_injection_at_paths(c, &paths_for(c), &exe),
            &mut |c, recs| image_mcp_configs::disconnect_at_paths(c, &paths_for(c), recs),
            &mut || {
                vec![
                    ClientMcpStatus {
                        client: ImageMcpClient::ClaudeCode,
                        supported: true,
                        detected: true,
                        connected: cc_path.is_file(),
                        needs_repair: false,
                        requires_restart: false,
                    },
                    ClientMcpStatus {
                        client: ImageMcpClient::Cursor,
                        supported: true,
                        detected: true,
                        connected: cursor_path.is_file(),
                        needs_repair: false,
                        requires_restart: true,
                    },
                ]
            },
            &mut || Ok(cred_store.lock().unwrap().clone()),
            &mut |c| {
                *cred_store.lock().unwrap() = Some(c.clone());
                Ok(())
            },
            &mut || {
                *cred_store.lock().unwrap() = None;
                Ok(())
            },
        )
        .await
        .expect("configure succeeds");

        assert!(res.status.configured);
        assert_eq!(res.status.models.len(), 2);
        assert_eq!(res.status.models[0].protocol, ImageProtocol::OpenaiImages);
        assert_eq!(res.status.models[1].protocol, ImageProtocol::MjAsync);
        assert_eq!(res.restart_required_clients, vec![ImageMcpClient::Cursor]);
        assert!(cursor_path.is_file());

        // 响应 JSON 中绝不能泄露任何密钥。
        let resp_json = serde_json::to_string(&res).unwrap();
        assert!(!resp_json.contains("sk-minted"));

        // 断开全部客户端，验证 newly-created cursor mcp.json 被删除、.claude.json 恢复原字段、钥匙串清空。
        let disc_req = ImageMcpDisconnectRequest {
            request_id: "img_disc_1".to_owned(),
            client: None,
        };
        let disc_res = disconnect_with_deps(
            &disc_req,
            &data_root,
            &mut |c, recs| image_mcp_configs::disconnect_at_paths(c, &paths_for(c), recs),
            &mut || Vec::new(),
            &mut || Ok(cred_store.lock().unwrap().clone()),
            &mut || {
                *cred_store.lock().unwrap() = None;
                Ok(())
            },
        )
        .expect("disconnect succeeds");

        assert!(!disc_res.status.configured);
        assert!(cred_store.lock().unwrap().is_none());
        assert!(!cursor_path.exists());
        let cc_restored: Value =
            serde_json::from_slice(&common::snapshot(&cc_path).unwrap().unwrap()).unwrap();
        assert_eq!(cc_restored["numStartups"], 5);
        assert!(cc_restored.get("mcpServers").is_none());
    }

    #[tokio::test]
    async fn configure_rolls_back_files_keyring_and_minted_tokens_when_second_client_fails() {
        let dir = common::temporary_working_directory("image-mcp-act-rb").unwrap();
        let data_root = dir.join("data");
        let cc_path = dir.join(".claude.json");
        let bad_cursor_path = dir.join(".cursor").join("mcp.json");
        common::atomic_write(&cc_path, br#"{"numStartups": 1}"#).unwrap();
        // Second client file is invalid JSON -> prepare fails before commit, OR simulate external change on commit!
        common::atomic_write(&bad_cursor_path, b"{}").unwrap();

        let exe = fake_exe();
        let api = FakeTokenApi::new();
        let cred_store: Arc<Mutex<Option<ImageMcpCredential>>> = Arc::new(Mutex::new(None));

        let req = ImageMcpConfigureRequest {
            request_id: "img_rb_1".to_owned(),
            line_id: "station_https://example.com".to_owned(),
            default_model: "gpt-image-1.5".to_owned(),
            models: vec![ImageModelSelection {
                model_id: "gpt-image-1.5".to_owned(),
                billing_group: "default".to_owned(),
                protocol: Some(ImageProtocol::OpenaiImages),
                supported_endpoint_types: vec![],
            }],
            clients: vec![ImageMcpClient::ClaudeCode, ImageMcpClient::Cursor],
            preserve_other_clients: false,
        };

        let res = configure_with_deps(
            &req,
            "https://example.com",
            None,
            &api,
            &dir,
            &data_root,
            &exe,
            &mut |c| match c {
                ImageMcpClient::ClaudeCode => image_mcp_configs::prepare_injection_at_paths(
                    c,
                    std::slice::from_ref(&cc_path),
                    &exe,
                ),
                ImageMcpClient::Cursor => {
                    let prepared = image_mcp_configs::prepare_injection_at_paths(
                        c,
                        std::slice::from_ref(&bad_cursor_path),
                        &exe,
                    )?;
                    // Mutate file on disk right after prepare so commit fails with ExternalChange!
                    common::atomic_write(&bad_cursor_path, br#"{"external": true}"#).unwrap();
                    Ok(prepared)
                }
                _ => unreachable!(),
            },
            &mut |_, _| Ok(DisconnectOutcome::AlreadyClean),
            &mut || Vec::new(),
            &mut || Ok(cred_store.lock().unwrap().clone()),
            &mut |c| {
                *cred_store.lock().unwrap() = Some(c.clone());
                Ok(())
            },
            &mut || {
                *cred_store.lock().unwrap() = None;
                Ok(())
            },
        )
        .await;

        assert_eq!(res.unwrap_err(), "image_mcp_config_external_change");
        // First client file must be rolled back to exact original bytes!
        assert_eq!(
            common::snapshot(&cc_path).unwrap().unwrap(),
            br#"{"numStartups": 1}"#
        );
        // Keyring must be restored to empty!
        assert!(cred_store.lock().unwrap().is_none());
        // Minted token must have been DELETEd!
        let calls = api.calls.lock().unwrap();
        assert!(calls
            .iter()
            .any(|(m, u)| m == "DELETE" && u.contains("/api/token/")));
    }

    #[tokio::test]
    async fn configure_with_preserve_other_clients_keeps_existing_clients() {
        let dir = common::temporary_working_directory("image-mcp-preserve").unwrap();
        let data_root = dir.join("data");
        let cc_path = dir.join(".claude.json");
        let codex_path = dir.join(".codex").join("config.toml");
        common::atomic_write(&cc_path, br#"{"numStartups": 1}"#).unwrap();
        common::atomic_write(&codex_path, b"model = \"gpt-5\"\n").unwrap();

        let exe = fake_exe();
        let api = FakeTokenApi::new();
        let cred_store: Arc<Mutex<Option<ImageMcpCredential>>> = Arc::new(Mutex::new(None));
        let paths_for = |client: ImageMcpClient| match client {
            ImageMcpClient::ClaudeCode => vec![cc_path.clone()],
            ImageMcpClient::Codex => vec![codex_path.clone()],
            _ => Vec::new(),
        };

        // 1. 先接入 Claude Code
        let req_cc = ImageMcpConfigureRequest {
            request_id: "img_preserve_1".to_owned(),
            line_id: "station_https://example.com".to_owned(),
            default_model: "gpt-image-2".to_owned(),
            models: vec![ImageModelSelection {
                model_id: "gpt-image-2".to_owned(),
                billing_group: "image".to_owned(),
                protocol: Some(ImageProtocol::OpenaiImages),
                supported_endpoint_types: vec!["image-generation".to_owned()],
            }],
            clients: vec![ImageMcpClient::ClaudeCode],
            preserve_other_clients: false,
        };
        configure_with_deps(
            &req_cc,
            "https://example.com",
            None,
            &api,
            &dir,
            &data_root,
            &exe,
            &mut |c| image_mcp_configs::prepare_injection_at_paths(c, &paths_for(c), &exe),
            &mut |c, recs| image_mcp_configs::disconnect_at_paths(c, &paths_for(c), recs),
            &mut || Vec::new(),
            &mut || Ok(cred_store.lock().unwrap().clone()),
            &mut |c| {
                *cred_store.lock().unwrap() = Some(c.clone());
                Ok(())
            },
            &mut || {
                *cred_store.lock().unwrap() = None;
                Ok(())
            },
        )
        .await
        .expect("cc configure succeeds");

        // 2. 再用 preserve_other_clients=true 接入 Codex，Claude Code 的配置必须保留
        let req_codex = ImageMcpConfigureRequest {
            request_id: "img_preserve_2".to_owned(),
            line_id: "station_https://example.com".to_owned(),
            default_model: "gpt-image-2".to_owned(),
            models: vec![ImageModelSelection {
                model_id: "gpt-image-2".to_owned(),
                billing_group: "image".to_owned(),
                protocol: Some(ImageProtocol::OpenaiImages),
                supported_endpoint_types: vec!["image-generation".to_owned()],
            }],
            clients: vec![ImageMcpClient::Codex],
            preserve_other_clients: true,
        };
        configure_with_deps(
            &req_codex,
            "https://example.com",
            None,
            &api,
            &dir,
            &data_root,
            &exe,
            &mut |c| image_mcp_configs::prepare_injection_at_paths(c, &paths_for(c), &exe),
            &mut |c, recs| image_mcp_configs::disconnect_at_paths(c, &paths_for(c), recs),
            &mut || Vec::new(),
            &mut || Ok(cred_store.lock().unwrap().clone()),
            &mut |c| {
                *cred_store.lock().unwrap() = Some(c.clone());
                Ok(())
            },
            &mut || {
                *cred_store.lock().unwrap() = None;
                Ok(())
            },
        )
        .await
        .expect("codex preserve configure succeeds");

        let cc_state = image_mcp_configs::inspect_entry_bytes(
            ImageMcpClient::ClaudeCode,
            &common::snapshot(&cc_path).unwrap().unwrap(),
        )
        .unwrap();
        let codex_state = image_mcp_configs::inspect_entry_bytes(
            ImageMcpClient::Codex,
            &common::snapshot(&codex_path).unwrap().unwrap(),
        )
        .unwrap();
        assert!(matches!(
            cc_state,
            image_mcp_configs::EntryState::Ours { .. }
        ));
        assert!(matches!(
            codex_state,
            image_mcp_configs::EntryState::Ours { .. }
        ));
    }

    #[tokio::test]
    async fn auto_configure_reuses_same_station_credentials_without_overwriting_models() {
        let dir = common::temporary_working_directory("image-mcp-auto-reuse").unwrap();
        let data_root = dir.join("data");
        let codex_path = dir.join(".codex").join("config.toml");
        common::atomic_write(&codex_path, b"model = \"gpt-5\"\n").unwrap();

        let exe = fake_exe();
        let api = FakeTokenApi::new();
        let existing_cred = ImageMcpCredential {
            version: ImageMcpCredential::CURRENT_VERSION,
            line_id: "station_https://example.com".to_owned(),
            origin: "https://example.com".to_owned(),
            default_model: "my-custom-flux".to_owned(),
            models: vec![ImageModelCredential {
                model_id: "my-custom-flux".to_owned(),
                billing_group: "vip-image".to_owned(),
                api_key: "sk-existing-custom-key-123456".to_owned(),
                protocol: ImageProtocol::OpenaiImages,
            }],
            pasted_key: false,
            updated_at_epoch_ms: 1,
        };
        let cred_store: Arc<Mutex<Option<ImageMcpCredential>>> =
            Arc::new(Mutex::new(Some(existing_cred.clone())));

        let input = AutoImageMcpInput {
            default_model: "gpt-image-2".to_owned(),
            models: vec![ImageModelSelection {
                model_id: "gpt-image-2".to_owned(),
                billing_group: "image".to_owned(),
                protocol: Some(ImageProtocol::OpenaiImages),
                supported_endpoint_types: vec!["image-generation".to_owned()],
            }],
        };

        configure_for_tool_activation_with_deps(
            ImageMcpClient::Codex,
            "act_auto_1",
            "station_https://example.com",
            "https://example.com",
            None,
            &input,
            &dir,
            &data_root,
            &exe,
            &api,
            &mut |c| {
                image_mcp_configs::prepare_injection_at_paths(
                    c,
                    std::slice::from_ref(&codex_path),
                    &exe,
                )
            },
            &mut |_, _| Ok(DisconnectOutcome::AlreadyClean),
            &mut || Vec::new(),
            &mut || Ok(cred_store.lock().unwrap().clone()),
            &mut |c| {
                *cred_store.lock().unwrap() = Some(c.clone());
                Ok(())
            },
            &mut || {
                *cred_store.lock().unwrap() = None;
                Ok(())
            },
        )
        .await
        .expect("auto configure succeeds");

        // 同站点已有凭据时不应发起令牌网络请求，也不应覆盖用户自定义模型列表。
        assert!(api.calls.lock().unwrap().is_empty());
        assert_eq!(cred_store.lock().unwrap().as_ref(), Some(&existing_cred));
        let codex_state = image_mcp_configs::inspect_entry_bytes(
            ImageMcpClient::Codex,
            &common::snapshot(&codex_path).unwrap().unwrap(),
        )
        .unwrap();
        assert!(matches!(
            codex_state,
            image_mcp_configs::EntryState::Ours { .. }
        ));
    }
}
