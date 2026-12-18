//! 跨应用本地协议能力缓存（`~/.yeschoy/state/protocol-cache.json`）。
//!
//! 接入 Claude / Codex / WorkBuddy / Cursor++ 时，需要知道某个中转站分组下的某型号
//! 到底受理哪几个协议端点（Anthropic Messages / OpenAI Responses / OpenAI Chat）。
//! 不同应用共用同一套按 `(origin, billing_group, model_id)` 维度的原始端点结论：
//!
//! * 缓存只记已确认的事实（`Accepted` / `Rejected`），绝不缓存超时、限流或 5xx 等
//!   `Inconclusive` 结果；
//! * 每个端点结论单独记录时间戳，默认 24 小时后自动失效；
//! * 本地转发在运行期收到上游 `404` / `405` 时立即失效对应条目，下次重连重新探测；
//! * 文件不存密钥、令牌或请求内容，损坏时按空缓存恢复，绝不阻塞启动或接入。

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "protocol-cache.json";
const SCHEMA_VERSION: u8 = 1;
const MAX_ENTRIES: usize = 512;
/// 允许的系统时钟回拨容忍窗口（5 分钟）；远超当前时间的损坏时间戳按失效处理。
const FUTURE_SKEW_SLACK_MS: u64 = 5 * 60 * 1000;

/// 单条端点结论的默认有效期（24 小时）。
pub const TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// 站点上的协议端点种类。
///
/// `/v1/messages` 按认证头拆成两种：Claude Code / Codex 桥 / Cursor++ 发 `x-api-key`，
/// Claude Desktop 与 Bearer 专用厂商发 `Authorization: Bearer`。两者在部分严格中转上
/// 行为不同，分开记才能既跨应用复用又不误伤只认某一种头的站点。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    AnthropicApiKey,
    AnthropicBearer,
    OpenAiResponses,
    OpenAiChat,
}

/// 单个端点的明确探测结论（不含 `Inconclusive`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CachedVerdict {
    Accepted,
    Rejected,
}

/// 查表返回的未过期端点结论快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CachedEndpoints {
    pub anthropic_api_key: Option<CachedVerdict>,
    pub anthropic_bearer: Option<CachedVerdict>,
    pub openai_responses: Option<CachedVerdict>,
    pub openai_chat: Option<CachedVerdict>,
}

impl CachedEndpoints {
    pub fn get(&self, endpoint: EndpointKind) -> Option<CachedVerdict> {
        match endpoint {
            EndpointKind::AnthropicApiKey => self.anthropic_api_key,
            EndpointKind::AnthropicBearer => self.anthropic_bearer,
            EndpointKind::OpenAiResponses => self.openai_responses,
            EndpointKind::OpenAiChat => self.openai_chat,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimedVerdict {
    verdict: CachedVerdict,
    updated_at_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredEndpoints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anthropic_api_key: Option<TimedVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anthropic_bearer: Option<TimedVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openai_responses: Option<TimedVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openai_chat: Option<TimedVerdict>,
}

impl StoredEndpoints {
    fn set(&mut self, endpoint: EndpointKind, verdict: CachedVerdict, now_ms: u64) {
        let timed = Some(TimedVerdict {
            verdict,
            updated_at_ms: now_ms,
        });
        match endpoint {
            EndpointKind::AnthropicApiKey => self.anthropic_api_key = timed,
            EndpointKind::AnthropicBearer => self.anthropic_bearer = timed,
            EndpointKind::OpenAiResponses => self.openai_responses = timed,
            EndpointKind::OpenAiChat => self.openai_chat = timed,
        }
    }

    fn fresh_snapshot(&self, now_ms: u64) -> CachedEndpoints {
        let fresh = |slot: Option<TimedVerdict>| {
            slot.filter(|item| is_fresh(item.updated_at_ms, now_ms))
                .map(|item| item.verdict)
        };
        CachedEndpoints {
            anthropic_api_key: fresh(self.anthropic_api_key),
            anthropic_bearer: fresh(self.anthropic_bearer),
            openai_responses: fresh(self.openai_responses),
            openai_chat: fresh(self.openai_chat),
        }
    }

    fn retain_fresh(&mut self, now_ms: u64) {
        for slot in [
            &mut self.anthropic_api_key,
            &mut self.anthropic_bearer,
            &mut self.openai_responses,
            &mut self.openai_chat,
        ] {
            if slot.is_some_and(|item| !is_fresh(item.updated_at_ms, now_ms)) {
                *slot = None;
            }
        }
    }

    fn latest_updated_at_ms(&self) -> Option<u64> {
        [
            self.anthropic_api_key,
            self.anthropic_bearer,
            self.openai_responses,
            self.openai_chat,
        ]
        .into_iter()
        .flatten()
        .map(|item| item.updated_at_ms)
        .max()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    origin: String,
    billing_group: String,
    model_id: String,
    endpoints: StoredEndpoints,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheFile {
    schema_version: u8,
    #[serde(default)]
    entries: Vec<Entry>,
}

struct State {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
}

/// 协议能力缓存实例。生产代码经 [`global()`] 共用一份落盘状态，测试可单独构造
/// [`ProtocolCache::in_memory()`] 保证完全隔离。
pub struct ProtocolCache {
    state: Mutex<State>,
}

impl Default for ProtocolCache {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl ProtocolCache {
    pub fn in_memory() -> Self {
        Self {
            state: Mutex::new(State {
                path: None,
                entries: Vec::new(),
            }),
        }
    }

    /// 启动时从 `state_dir/protocol-cache.json` 载入。文件缺失或损坏按空缓存处理。
    pub fn initialize(&self, state_dir: Option<PathBuf>) {
        self.initialize_at(state_dir, now_ms());
    }

    pub fn initialize_at(&self, state_dir: Option<PathBuf>, now_ms: u64) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let path = state_dir.map(|dir| dir.join(FILE_NAME));
        guard.entries.clear();
        if let Some(text) = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
            if let Ok(file) = serde_json::from_str::<CacheFile>(&text) {
                if file.schema_version == SCHEMA_VERSION {
                    let mut loaded: Vec<Entry> = file
                        .entries
                        .into_iter()
                        .filter_map(|mut entry| {
                            entry.origin = normalize_origin(&entry.origin);
                            entry.billing_group = normalize_group(&entry.billing_group);
                            entry.model_id = normalize_model(&entry.model_id);
                            if entry.origin.is_empty() || entry.model_id.is_empty() {
                                return None;
                            }
                            Some(entry)
                        })
                        .collect();
                    prune(&mut loaded, now_ms);
                    guard.entries = loaded;
                }
            }
        }
        guard.path = path;
    }

    pub fn lookup(&self, origin: &str, billing_group: &str, model_id: &str) -> CachedEndpoints {
        self.lookup_at(now_ms(), origin, billing_group, model_id)
    }

    pub fn lookup_at(
        &self,
        now_ms: u64,
        origin: &str,
        billing_group: &str,
        model_id: &str,
    ) -> CachedEndpoints {
        let origin = normalize_origin(origin);
        let group = normalize_group(billing_group);
        let model = normalize_model(model_id);
        if origin.is_empty() || model.is_empty() {
            return CachedEndpoints::default();
        }
        let Ok(guard) = self.state.lock() else {
            return CachedEndpoints::default();
        };
        guard
            .entries
            .iter()
            .find(|entry| {
                entry.origin == origin && entry.billing_group == group && entry.model_id == model
            })
            .map(|entry| entry.endpoints.fresh_snapshot(now_ms))
            .unwrap_or_default()
    }

    pub fn record(
        &self,
        origin: &str,
        billing_group: &str,
        model_id: &str,
        endpoint: EndpointKind,
        verdict: CachedVerdict,
    ) {
        self.record_at(now_ms(), origin, billing_group, model_id, endpoint, verdict);
    }

    pub fn record_at(
        &self,
        now_ms: u64,
        origin: &str,
        billing_group: &str,
        model_id: &str,
        endpoint: EndpointKind,
        verdict: CachedVerdict,
    ) {
        let origin = normalize_origin(origin);
        let group = normalize_group(billing_group);
        let model = normalize_model(model_id);
        if origin.is_empty() || model.is_empty() {
            return;
        }
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        if let Some(entry) = guard.entries.iter_mut().find(|entry| {
            entry.origin == origin && entry.billing_group == group && entry.model_id == model
        }) {
            entry.endpoints.set(endpoint, verdict, now_ms);
        } else {
            let mut endpoints = StoredEndpoints::default();
            endpoints.set(endpoint, verdict, now_ms);
            guard.entries.push(Entry {
                origin,
                billing_group: group,
                model_id: model,
                endpoints,
            });
        }
        prune(&mut guard.entries, now_ms);
        persist(&guard);
    }

    /// 失效缓存条目，返回是否实际移除了至少一条记录。
    ///
    /// 传入具体 `billing_group` 时只失效该分组下的此模型；为 `None`（或空白）时
    /// 失效该站点上该模型的全部分组条目（兼容不含逐模型路由列表的老凭据）。
    pub fn invalidate(&self, origin: &str, billing_group: Option<&str>, model_id: &str) -> bool {
        let origin = normalize_origin(origin);
        let model = normalize_model(model_id);
        if origin.is_empty() || model.is_empty() {
            return false;
        }
        let group = billing_group.map(normalize_group).filter(|g| !g.is_empty());
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        let before = guard.entries.len();
        guard.entries.retain(|entry| {
            if entry.origin != origin || entry.model_id != model {
                return true;
            }
            match &group {
                Some(target) => entry.billing_group != *target,
                None => false,
            }
        });
        let removed = guard.entries.len() < before;
        if removed {
            persist(&guard);
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.state
            .lock()
            .map(|guard| guard.entries.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn global() -> &'static ProtocolCache {
    static GLOBAL: OnceLock<ProtocolCache> = OnceLock::new();
    GLOBAL.get_or_init(ProtocolCache::in_memory)
}

pub fn initialize(state_dir: Option<PathBuf>) {
    global().initialize(state_dir);
}

pub fn lookup(origin: &str, billing_group: &str, model_id: &str) -> CachedEndpoints {
    global().lookup(origin, billing_group, model_id)
}

pub fn record(
    origin: &str,
    billing_group: &str,
    model_id: &str,
    endpoint: EndpointKind,
    verdict: CachedVerdict,
) {
    global().record(origin, billing_group, model_id, endpoint, verdict);
}

pub fn invalidate(origin: &str, billing_group: Option<&str>, model_id: &str) -> bool {
    global().invalidate(origin, billing_group, model_id)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn normalize_origin(origin: &str) -> String {
    origin.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn normalize_group(group: &str) -> String {
    group.trim().to_owned()
}

fn normalize_model(model: &str) -> String {
    model.trim().to_owned()
}

fn is_fresh(updated_at_ms: u64, now_ms: u64) -> bool {
    if updated_at_ms > now_ms.saturating_add(FUTURE_SKEW_SLACK_MS) {
        return false;
    }
    now_ms.saturating_sub(updated_at_ms) < TTL_MS
}

fn prune(entries: &mut Vec<Entry>, now_ms: u64) {
    for entry in entries.iter_mut() {
        entry.endpoints.retain_fresh(now_ms);
    }
    entries.retain(|entry| entry.endpoints.latest_updated_at_ms().is_some());
    if entries.len() > MAX_ENTRIES {
        entries.sort_by_key(|entry| entry.endpoints.latest_updated_at_ms().unwrap_or(0));
        let extra = entries.len().saturating_sub(MAX_ENTRIES);
        entries.drain(..extra);
    }
}

fn persist(guard: &State) {
    let Some(path) = &guard.path else { return };
    let file = CacheFile {
        schema_version: SCHEMA_VERSION,
        entries: guard.entries.clone(),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(text) = serde_json::to_string(&file) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if write_private(&tmp, text.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeschoy-protocol-cache-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn records_and_looks_up_per_endpoint_verdicts_across_normalized_keys() {
        let cache = ProtocolCache::in_memory();
        let t0 = 1_700_000_000_000;
        cache.record_at(
            t0,
            " https://Station.Example/ ",
            " default ",
            " gpt-5.3-codex ",
            EndpointKind::OpenAiResponses,
            CachedVerdict::Accepted,
        );
        cache.record_at(
            t0 + 1_000,
            "https://station.example",
            "default",
            "gpt-5.3-codex",
            EndpointKind::AnthropicApiKey,
            CachedVerdict::Rejected,
        );

        let hit = cache.lookup_at(
            t0 + 2_000,
            "https://station.example",
            "default",
            "gpt-5.3-codex",
        );
        assert_eq!(
            hit.get(EndpointKind::OpenAiResponses),
            Some(CachedVerdict::Accepted)
        );
        assert_eq!(
            hit.get(EndpointKind::AnthropicApiKey),
            Some(CachedVerdict::Rejected)
        );
        assert_eq!(hit.get(EndpointKind::AnthropicBearer), None);
        assert_eq!(hit.get(EndpointKind::OpenAiChat), None);

        // Different billing group does not share verdicts.
        assert_eq!(
            cache.lookup_at(
                t0 + 2_000,
                "https://station.example",
                "vip",
                "gpt-5.3-codex"
            ),
            CachedEndpoints::default()
        );
    }

    #[test]
    fn ttl_expires_each_endpoint_independently_after_24_hours() {
        let cache = ProtocolCache::in_memory();
        let t0 = 1_700_000_000_000;
        let hour = 60 * 60 * 1000;

        cache.record_at(
            t0,
            "https://station.example",
            "default",
            "claude-sonnet-4-6",
            EndpointKind::AnthropicApiKey,
            CachedVerdict::Accepted,
        );
        cache.record_at(
            t0 + 23 * hour,
            "https://station.example",
            "default",
            "claude-sonnet-4-6",
            EndpointKind::OpenAiChat,
            CachedVerdict::Accepted,
        );

        // At T+23h59m both are still fresh.
        let before_expiry = cache.lookup_at(
            t0 + TTL_MS - 1,
            "https://station.example",
            "default",
            "claude-sonnet-4-6",
        );
        assert_eq!(
            before_expiry.anthropic_api_key,
            Some(CachedVerdict::Accepted)
        );
        assert_eq!(before_expiry.openai_chat, Some(CachedVerdict::Accepted));

        // At T+24h the first endpoint expires while the second stays fresh until T+47h.
        let at_expiry = cache.lookup_at(
            t0 + TTL_MS,
            "https://station.example",
            "default",
            "claude-sonnet-4-6",
        );
        assert_eq!(at_expiry.anthropic_api_key, None);
        assert_eq!(at_expiry.openai_chat, Some(CachedVerdict::Accepted));

        // At T+47h both are expired.
        let both_expired = cache.lookup_at(
            t0 + 23 * hour + TTL_MS,
            "https://station.example",
            "default",
            "claude-sonnet-4-6",
        );
        assert_eq!(both_expired, CachedEndpoints::default());
    }

    #[test]
    fn invalidation_clears_specific_group_or_all_groups_and_persists() {
        let dir = scratch("invalidate");
        let cache = ProtocolCache::in_memory();
        let t0 = 1_700_000_000_000;
        cache.initialize_at(Some(dir.clone()), t0);

        cache.record_at(
            t0,
            "https://station.example",
            "default",
            "gpt-5.3-codex",
            EndpointKind::OpenAiResponses,
            CachedVerdict::Accepted,
        );
        cache.record_at(
            t0,
            "https://station.example",
            "vip",
            "gpt-5.3-codex",
            EndpointKind::OpenAiResponses,
            CachedVerdict::Accepted,
        );
        cache.record_at(
            t0,
            "https://station.example",
            "default",
            "claude-sonnet-4-6",
            EndpointKind::AnthropicApiKey,
            CachedVerdict::Accepted,
        );

        // Group-scoped invalidation removes only "vip".
        assert!(cache.invalidate("https://station.example", Some("vip"), "gpt-5.3-codex"));
        assert!(!cache.invalidate("https://station.example", Some("vip"), "gpt-5.3-codex"));
        assert_eq!(
            cache.lookup_at(t0 + 10, "https://station.example", "vip", "gpt-5.3-codex"),
            CachedEndpoints::default()
        );
        assert_eq!(
            cache
                .lookup_at(
                    t0 + 10,
                    "https://station.example",
                    "default",
                    "gpt-5.3-codex"
                )
                .openai_responses,
            Some(CachedVerdict::Accepted)
        );

        // Wildcard group invalidation removes remaining groups for that model only.
        assert!(cache.invalidate("https://station.example", None, "gpt-5.3-codex"));
        assert_eq!(
            cache.lookup_at(
                t0 + 10,
                "https://station.example",
                "default",
                "gpt-5.3-codex"
            ),
            CachedEndpoints::default()
        );

        // Reload from disk verifies invalidation persisted and sibling model survived.
        let reloaded = ProtocolCache::in_memory();
        reloaded.initialize_at(Some(dir.clone()), t0 + 10);
        assert_eq!(
            reloaded.lookup_at(
                t0 + 10,
                "https://station.example",
                "default",
                "gpt-5.3-codex"
            ),
            CachedEndpoints::default()
        );
        assert_eq!(
            reloaded
                .lookup_at(
                    t0 + 10,
                    "https://station.example",
                    "default",
                    "claude-sonnet-4-6"
                )
                .anthropic_api_key,
            Some(CachedVerdict::Accepted)
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prunes_oldest_entries_beyond_capacity_and_persists_across_reload() {
        let dir = scratch("prune");
        let cache = ProtocolCache::in_memory();
        let t0 = 1_700_000_000_000;
        cache.initialize_at(Some(dir.clone()), t0);

        for index in 0..(MAX_ENTRIES + 5) {
            cache.record_at(
                t0 + (index as u64) * 10,
                "https://station.example",
                "default",
                &format!("model-{index}"),
                EndpointKind::OpenAiChat,
                CachedVerdict::Accepted,
            );
        }
        assert_eq!(cache.len(), MAX_ENTRIES);

        let now = t0 + (MAX_ENTRIES as u64 + 10) * 10;
        // Oldest 5 entries were evicted; newest survive.
        for evicted in 0..5 {
            assert_eq!(
                cache.lookup_at(
                    now,
                    "https://station.example",
                    "default",
                    &format!("model-{evicted}")
                ),
                CachedEndpoints::default()
            );
        }
        assert_eq!(
            cache
                .lookup_at(
                    now,
                    "https://station.example",
                    "default",
                    &format!("model-{}", MAX_ENTRIES + 4)
                )
                .openai_chat,
            Some(CachedVerdict::Accepted)
        );

        let reloaded = ProtocolCache::in_memory();
        reloaded.initialize_at(Some(dir.clone()), now);
        assert_eq!(reloaded.len(), MAX_ENTRIES);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_or_unknown_schema_file_recovers_as_empty_cache() {
        let dir = scratch("corrupt");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, b"{not valid json").unwrap();

        let cache = ProtocolCache::in_memory();
        cache.initialize_at(Some(dir.clone()), 1_700_000_000_000);
        assert!(cache.is_empty());

        std::fs::write(&path, br#"{"schemaVersion":99,"entries":[]}"#).unwrap();
        cache.initialize_at(Some(dir.clone()), 1_700_000_000_000);
        assert!(cache.is_empty());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn future_skewed_timestamps_are_rejected_as_stale() {
        let cache = ProtocolCache::in_memory();
        let t0 = 1_700_000_000_000;
        cache.record_at(
            t0 + FUTURE_SKEW_SLACK_MS + 1_000,
            "https://station.example",
            "default",
            "gpt-5",
            EndpointKind::OpenAiResponses,
            CachedVerdict::Accepted,
        );
        assert_eq!(
            cache.lookup_at(t0, "https://station.example", "default", "gpt-5"),
            CachedEndpoints::default()
        );
    }
}
