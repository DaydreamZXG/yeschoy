//! 生图 MCP 的站点凭据：分块存进系统钥匙串，密钥永不落盘到各 AI 工具的 MCP 配置里。
//!
//! 和 `tool_credentials` 保持同一套安全不变量：
//! - 服务名按 `com.yeschoy.desktop.<用途>.v<N>` 命名；
//! - 按 2048 字节分块 + SHA-256 校验，满足 Windows 凭据管理器 2560 字节上限；
//! - `Debug` 输出屏蔽所有 `api_key`；
//! - `origin` 只收规范 HTTPS 域名（不收 IP 字面量、非标准端口或路径）。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tool_credentials::CredentialFailure;

const SERVICE: &str = "com.yeschoy.desktop.image-mcp.v1";
const ACCOUNT: &str = "default";
const SCHEMA_VERSION: u8 = 1;
const CHUNK_BYTES: usize = 2048;
const MAX_PAYLOAD: usize = 64 * 2048;
const MAX_MODELS: usize = 32;

/// 生图模型对应的中转站上游协议。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageProtocol {
    /// OpenAI Images API：`POST /v1/images/generations` 与 `POST /v1/images/edits`。
    OpenaiImages,
    /// new-api / Midjourney Proxy 异步任务：`POST /mj/submit/imagine`、`POST /mj/submit/action`、`GET /mj/task/{id}/fetch`。
    MjAsync,
}

impl ImageProtocol {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenaiImages => "openai_images",
            Self::MjAsync => "mj_async",
        }
    }

    pub fn from_str_value(value: &str) -> Option<Self> {
        match value {
            "openai_images" => Some(Self::OpenaiImages),
            "mj_async" => Some(Self::MjAsync),
            _ => None,
        }
    }
}

/// 按型号名和分组声明推断生图协议。
/// 优先识别 Midjourney / Niji 异步渠道，其余走 OpenAI Images 标准接口。
pub fn infer_protocol(model_id: &str, endpoints: &[String]) -> ImageProtocol {
    let bare = model_id
        .rsplit_once('/')
        .map_or(model_id, |(_, tail)| tail)
        .trim()
        .to_ascii_lowercase();
    let endpoint_is_mj = endpoints.iter().any(|endpoint| {
        let lower = endpoint.to_ascii_lowercase();
        lower == "mj" || lower == "midjourney" || lower.contains("midjourney")
    });
    if endpoint_is_mj
        || bare == "mj"
        || bare.starts_with("mj_")
        || bare.starts_with("mj-")
        || bare.starts_with("midjourney")
        || bare == "niji"
        || bare.starts_with("niji_")
        || bare.starts_with("niji-")
    {
        ImageProtocol::MjAsync
    } else {
        ImageProtocol::OpenaiImages
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageModelCredential {
    pub model_id: String,
    pub billing_group: String,
    pub api_key: String,
    pub protocol: ImageProtocol,
}

impl std::fmt::Debug for ImageModelCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageModelCredential")
            .field("model_id", &self.model_id)
            .field("billing_group", &self.billing_group)
            .field("api_key", &"<redacted>")
            .field("protocol", &self.protocol)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageMcpCredential {
    pub version: u8,
    pub line_id: String,
    pub origin: String,
    pub default_model: String,
    pub models: Vec<ImageModelCredential>,
    /// 粘贴密钥线路的密钥属于用户自己，断开时绝不去站点删它。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pasted_key: bool,
    pub updated_at_epoch_ms: u64,
}

impl std::fmt::Debug for ImageMcpCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageMcpCredential")
            .field("version", &self.version)
            .field("line_id", &self.line_id)
            .field("origin", &self.origin)
            .field("default_model", &self.default_model)
            .field("models", &self.models)
            .field("pasted_key", &self.pasted_key)
            .field("updated_at_epoch_ms", &self.updated_at_epoch_ms)
            .finish()
    }
}

impl ImageMcpCredential {
    pub const CURRENT_VERSION: u8 = SCHEMA_VERSION;

    /// 按请求型号找对应凭据；未指定时回落到用户选定的默认生图型号。
    pub fn resolve_model(&self, requested: Option<&str>) -> Option<&ImageModelCredential> {
        let target = requested
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(self.default_model.as_str());
        self.models
            .iter()
            .find(|item| item.model_id == target)
            .or_else(|| {
                self.models
                    .iter()
                    .find(|item| item.model_id.eq_ignore_ascii_case(target))
            })
    }

    pub fn unique_billing_groups(&self) -> Vec<String> {
        let mut groups = Vec::new();
        for model in &self.models {
            if !groups.iter().any(|group| group == &model.billing_group) {
                groups.push(model.billing_group.clone());
            }
        }
        groups
    }
}

pub fn record_is_valid(record: &ImageMcpCredential) -> bool {
    if record.version != SCHEMA_VERSION {
        return false;
    }
    if record.line_id.is_empty()
        || record.line_id.chars().count() > 256
        || record.line_id.chars().any(char::is_control)
    {
        return false;
    }
    if crate::origin_rules::connect_origin_is_acceptable(&record.origin).as_deref()
        != Some(record.origin.as_str())
    {
        return false;
    }
    if record.models.is_empty() || record.models.len() > MAX_MODELS {
        return false;
    }
    let mut seen = HashSet::new();
    for entry in &record.models {
        if entry.model_id.is_empty()
            || entry.model_id.chars().count() > 200
            || entry.model_id.chars().any(char::is_control)
            || !seen.insert(entry.model_id.as_str())
        {
            return false;
        }
        if entry.billing_group.is_empty()
            || entry.billing_group.chars().count() > 128
            || entry.billing_group.chars().any(char::is_control)
        {
            return false;
        }
        if !(16..=256).contains(&entry.api_key.len())
            || entry
                .api_key
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return false;
        }
    }
    record
        .models
        .iter()
        .any(|entry| entry.model_id == record.default_model)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StorageManifest {
    storage_version: u8,
    generation: String,
    chunks: usize,
    sha256: String,
}

trait SecretStore {
    fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure>;
    fn set(&self, name: &str, value: &str) -> Result<(), CredentialFailure>;
    fn delete(&self, name: &str) -> Result<(), CredentialFailure>;
}

struct OsSecrets;

impl SecretStore for OsSecrets {
    fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure> {
        crate::legacy::read_secret(SERVICE, name).map_err(|_| CredentialFailure::Unavailable)
    }

    fn set(&self, name: &str, value: &str) -> Result<(), CredentialFailure> {
        crate::legacy::write_secret(SERVICE, name, value)
            .map_err(|_| CredentialFailure::Unavailable)
    }

    fn delete(&self, name: &str) -> Result<(), CredentialFailure> {
        crate::legacy::delete_secret(SERVICE, name).map_err(|_| CredentialFailure::Unavailable)
    }
}

fn manifest(value: &str) -> Result<Option<StorageManifest>, CredentialFailure> {
    let doc: serde_json::Value =
        serde_json::from_str(value).map_err(|_| CredentialFailure::Invalid)?;
    if doc.get("storageVersion").is_none() {
        return Ok(None);
    }
    let m: StorageManifest = serde_json::from_value(doc).map_err(|_| CredentialFailure::Invalid)?;
    if m.storage_version != 1
        || m.generation.len() != 32
        || !m.generation.bytes().all(|b| b.is_ascii_hexdigit())
        || m.chunks == 0
        || m.chunks > MAX_PAYLOAD / CHUNK_BYTES + 1
        || m.sha256.len() != 64
    {
        return Err(CredentialFailure::Invalid);
    }
    Ok(Some(m))
}

fn chunk_name(m: &StorageManifest, index: usize) -> String {
    format!("{ACCOUNT}.{}.{}", m.generation, index)
}

fn read_logical_payload(store: &impl SecretStore) -> Result<Option<String>, CredentialFailure> {
    let before = store.get(ACCOUNT)?;
    let result = payload_from_root(store, before.as_deref());
    if result.is_err() {
        let after = store.get(ACCOUNT)?;
        if after != before {
            return payload_from_root(store, after.as_deref());
        }
    }
    result
}

fn payload_from_root(
    store: &impl SecretStore,
    root: Option<&str>,
) -> Result<Option<String>, CredentialFailure> {
    let Some(root) = root else {
        return Ok(None);
    };
    let Some(m) = manifest(root)? else {
        return Ok(Some(root.to_owned()));
    };
    let mut value = String::new();
    for index in 0..m.chunks {
        let part = store
            .get(&chunk_name(&m, index))?
            .ok_or(CredentialFailure::Invalid)?;
        if part.len() > CHUNK_BYTES || value.len() + part.len() > MAX_PAYLOAD {
            return Err(CredentialFailure::Invalid);
        }
        value.push_str(&part);
    }
    if format!("{:x}", Sha256::digest(value.as_bytes())) != m.sha256 {
        return Err(CredentialFailure::Invalid);
    }
    Ok(Some(value))
}

fn remove_chunks(store: &impl SecretStore, root: Option<&str>) {
    if let Some(m) = root.and_then(|r| manifest(r).ok().flatten()) {
        for index in 0..m.chunks {
            let _ = store.delete(&chunk_name(&m, index));
        }
    }
}

fn publish_payload(
    store: &impl SecretStore,
    payload: Option<&str>,
) -> Result<(), CredentialFailure> {
    if payload.is_some_and(|p| p.len() > MAX_PAYLOAD) {
        return Err(CredentialFailure::Invalid);
    }
    let before = store.get(ACCOUNT)?;
    let mut staged: Vec<String> = Vec::new();
    let next = if let Some(value) = payload {
        if value.len() <= CHUNK_BYTES {
            Some(value.to_owned())
        } else {
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(|_| CredentialFailure::Unavailable)?;
            let generation = nonce.iter().map(|b| format!("{b:02x}")).collect();
            let mut m = StorageManifest {
                storage_version: 1,
                generation,
                chunks: 0,
                sha256: format!("{:x}", Sha256::digest(value.as_bytes())),
            };
            let mut rest = value;
            while !rest.is_empty() {
                let mut end = rest.len().min(CHUNK_BYTES);
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                let name = chunk_name(&m, m.chunks);
                if let Err(err) = store.set(&name, &rest[..end]) {
                    for name in &staged {
                        let _ = store.delete(name);
                    }
                    return Err(err);
                }
                staged.push(name);
                m.chunks += 1;
                rest = &rest[end..];
            }
            Some(serde_json::to_string(&m).map_err(|_| CredentialFailure::Invalid)?)
        }
    } else {
        None
    };

    let committed = match next.as_deref() {
        Some(value) => store.set(ACCOUNT, value),
        None => store.delete(ACCOUNT),
    };
    if let Err(err) = committed {
        for name in &staged {
            let _ = store.delete(name);
        }
        return Err(err);
    }
    remove_chunks(store, before.as_deref());
    Ok(())
}

fn load_in(store: &impl SecretStore) -> Result<Option<ImageMcpCredential>, CredentialFailure> {
    let Some(raw) = read_logical_payload(store)? else {
        return Ok(None);
    };
    let parsed: ImageMcpCredential =
        serde_json::from_str(&raw).map_err(|_| CredentialFailure::Invalid)?;
    if !record_is_valid(&parsed) {
        return Err(CredentialFailure::Invalid);
    }
    Ok(Some(parsed))
}

fn store_in(
    store: &impl SecretStore,
    record: &ImageMcpCredential,
) -> Result<(), CredentialFailure> {
    if !record_is_valid(record) {
        return Err(CredentialFailure::Invalid);
    }
    let payload = serde_json::to_string(record).map_err(|_| CredentialFailure::Invalid)?;
    publish_payload(store, Some(&payload))
}

fn clear_in(store: &impl SecretStore) -> Result<(), CredentialFailure> {
    publish_payload(store, None)
}

pub fn load() -> Result<Option<ImageMcpCredential>, CredentialFailure> {
    load_in(&OsSecrets)
}

pub fn store(record: &ImageMcpCredential) -> Result<(), CredentialFailure> {
    store_in(&OsSecrets, record)
}

pub fn clear() -> Result<(), CredentialFailure> {
    clear_in(&OsSecrets)
}

pub fn restore(previous: Option<&ImageMcpCredential>) -> Result<(), CredentialFailure> {
    match previous {
        Some(record) => store(record),
        None => clear(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MemoryStore {
        entries: Mutex<HashMap<String, String>>,
    }

    impl SecretStore for MemoryStore {
        fn get(&self, name: &str) -> Result<Option<String>, CredentialFailure> {
            Ok(self.entries.lock().unwrap().get(name).cloned())
        }

        fn set(&self, name: &str, value: &str) -> Result<(), CredentialFailure> {
            self.entries
                .lock()
                .unwrap()
                .insert(name.to_owned(), value.to_owned());
            Ok(())
        }

        fn delete(&self, name: &str) -> Result<(), CredentialFailure> {
            self.entries.lock().unwrap().remove(name);
            Ok(())
        }
    }

    fn sample_credential(model_count: usize) -> ImageMcpCredential {
        let models = (0..model_count)
            .map(|i| ImageModelCredential {
                model_id: if i == 0 {
                    "gpt-image-1.5".to_owned()
                } else {
                    format!("mj_imagine_{i}")
                },
                billing_group: if i == 0 {
                    "default".to_owned()
                } else {
                    "mj".to_owned()
                },
                api_key: format!("sk-{:0>48}", i),
                protocol: if i == 0 {
                    ImageProtocol::OpenaiImages
                } else {
                    ImageProtocol::MjAsync
                },
            })
            .collect();
        ImageMcpCredential {
            version: ImageMcpCredential::CURRENT_VERSION,
            line_id: "mainland_optimized".to_owned(),
            origin: "https://yeschoy.com".to_owned(),
            default_model: "gpt-image-1.5".to_owned(),
            models,
            pasted_key: false,
            updated_at_epoch_ms: 1_770_000_000_000,
        }
    }

    #[test]
    fn round_trip_small_and_chunked_records_in_memory_store() {
        let store = MemoryStore::default();
        let small = sample_credential(2);
        store_in(&store, &small).expect("store small");
        assert_eq!(load_in(&store).expect("load small"), Some(small));

        // 24 个模型会超过 2048 字节，触发分块与校验。
        let large = sample_credential(24);
        store_in(&store, &large).expect("store chunked");
        assert!(store.entries.lock().unwrap().len() > 2);
        assert_eq!(load_in(&store).expect("load chunked"), Some(large));

        clear_in(&store).expect("clear");
        assert_eq!(load_in(&store).expect("load after clear"), None);
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[test]
    fn debug_output_redacts_api_keys() {
        let cred = sample_credential(2);
        let rendered = format!("{cred:?}");
        assert!(!rendered.contains("sk-0000"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn rejects_invalid_origin_or_missing_default_model() {
        let mut bad_origin = sample_credential(1);
        bad_origin.origin = "http://127.0.0.1:8080".to_owned();
        assert!(!record_is_valid(&bad_origin));

        let mut bad_default = sample_credential(1);
        bad_default.default_model = "not-in-list".to_owned();
        assert!(!record_is_valid(&bad_default));

        let mut bad_key = sample_credential(1);
        bad_key.models[0].api_key = "short".to_owned();
        assert!(!record_is_valid(&bad_key));
    }

    #[test]
    fn infers_mj_and_openai_protocols_from_model_and_endpoints() {
        assert_eq!(infer_protocol("mj_imagine", &[]), ImageProtocol::MjAsync);
        assert_eq!(infer_protocol("midjourney-v7", &[]), ImageProtocol::MjAsync);
        assert_eq!(infer_protocol("niji-6", &[]), ImageProtocol::MjAsync);
        assert_eq!(
            infer_protocol("custom-draw", &["midjourney".to_owned()]),
            ImageProtocol::MjAsync
        );
        assert_eq!(
            infer_protocol("gpt-image-1.5", &["openai".to_owned()]),
            ImageProtocol::OpenaiImages
        );
        assert_eq!(
            infer_protocol("flux-pro-1.1", &[]),
            ImageProtocol::OpenaiImages
        );
    }

    #[test]
    fn resolve_model_falls_back_to_default_and_matches_case_insensitively() {
        let cred = sample_credential(2);
        assert_eq!(
            cred.resolve_model(None).map(|m| m.model_id.as_str()),
            Some("gpt-image-1.5")
        );
        assert_eq!(
            cred.resolve_model(Some("GPT-IMAGE-1.5"))
                .map(|m| m.model_id.as_str()),
            Some("gpt-image-1.5")
        );
        assert_eq!(
            cred.resolve_model(Some("mj_imagine_1")).map(|m| m.protocol),
            Some(ImageProtocol::MjAsync)
        );
        assert_eq!(cred.resolve_model(Some("unknown")), None);
    }
}
