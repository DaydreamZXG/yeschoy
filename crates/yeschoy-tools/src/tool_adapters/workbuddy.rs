use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};

use super::recovery::{Legacy, LegacyOutcome};
use crate::{
    tool_adapters::{
        common::{self, ConfigFailure, FileTransaction},
        AdapterFailure,
    },
    tool_credentials::ToolCredential,
    tool_model_profile,
};

const VENDOR: &str = "野菜API";
/// Shown in WorkBuddy's model picker ahead of the model id it appends itself.
const VENDOR_MARK: &str = "YesChoy";
/// 国内版用 `~/.workbuddy`，海外版（WorkBuddy AI）用 `~/.workbuddy-ai`。
const CONFIG_DIRS: [&str; 2] = [".workbuddy", ".workbuddy-ai"];
/// WorkBuddy 查找配置目录时按顺序优先看这两个环境变量（前者优先于后者），
/// 均未设置时才回退到 `~/.workbuddy` / `~/.workbuddy-ai`。
const CONFIG_DIR_VARIABLES: [&str; 2] = ["WORKBUDDY_CONFIG_DIR", "CODEBUDDY_CONFIG_DIR"];
/// WorkBuddy 界面与会话配置识别的思考档位；目录里的 `none` / `adaptive` / `ultra`
/// 不属于 WorkBuddy 的档位枚举，不原样写进 `reasoning.supportedEfforts`。
const WORKBUDDY_EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

struct ExpectedModel {
    id: String,
    key: String,
    url: String,
    transport: crate::tool_credentials::WorkBuddyTransport,
}

pub struct Prepared {
    transaction: FileTransaction,
    paths: Vec<PathBuf>,
    expected: Vec<ExpectedModel>,
}

fn config_error(error: ConfigFailure) -> AdapterFailure {
    match error {
        ConfigFailure::ExternalChange => AdapterFailure::ExternalOverride,
        ConfigFailure::Read => AdapterFailure::ConfigurationFailed("configuration_read_failed"),
        ConfigFailure::Parse => AdapterFailure::ConfigurationFailed("configuration_parse_failed"),
        ConfigFailure::Write => AdapterFailure::ConfigurationFailed("configuration_write_failed"),
        ConfigFailure::Readback => {
            AdapterFailure::ConfigurationFailed("configuration_readback_failed")
        }
        ConfigFailure::Rollback => {
            AdapterFailure::ConfigurationFailed("configuration_rollback_failed")
        }
    }
}

fn endpoint_for(origin: &str, transport: crate::tool_credentials::WorkBuddyTransport) -> String {
    let base = crate::provider_presets::openai_base(origin);
    match transport {
        crate::tool_credentials::WorkBuddyTransport::ChatCompletions => {
            format!("{base}/chat/completions")
        }
        crate::tool_credentials::WorkBuddyTransport::Responses => format!("{base}/responses"),
    }
}

fn parse(existing: Option<&[u8]>) -> Result<Value, ()> {
    match existing {
        None | Some([]) => Ok(Value::Array(Vec::new())),
        Some(bytes) => serde_json::from_slice(bytes).map_err(|_| ()),
    }
}

fn configured_model(
    id: &str,
    key: &str,
    url: &str,
    transport: crate::tool_credentials::WorkBuddyTransport,
    previous: Option<&Value>,
) -> Value {
    let mut model = previous
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    model.insert("id".into(), id.into());
    // Just the vendor mark. WorkBuddy renders its picker as `<name>:<id>`, so
    // carrying a display name here said the same thing twice and truncated:
    // "YesChoy DeepSeek V4.1 Flash:deepseek-v4.1-flash". As "YesChoy" it reads
    // "YesChoy:deepseek-v4.1-flash" -- whose model it is, and which one, with no
    // room wasted on repeating it.
    model.insert("name".into(), VENDOR_MARK.into());
    model.insert("vendor".into(), VENDOR.into());
    model.insert("url".into(), url.into());
    model.insert("apiKey".into(), key.into());
    // Full /v1/chat/completions or /v1/responses URL. WorkBuddy otherwise appends a path again.
    model.insert("useCustomProtocol".into(), true.into());
    match transport {
        crate::tool_credentials::WorkBuddyTransport::Responses => {
            model.insert("api".into(), "openai-responses".into());
        }
        crate::tool_credentials::WorkBuddyTransport::ChatCompletions => {
            if model.get("api").and_then(Value::as_str) == Some("openai-responses") {
                model.remove("api");
            }
        }
    }

    apply_profile(&mut model, id);
    Value::Object(model)
}

/// 按型号目录填的那几项：先拿掉，目录里有的再写上。
fn apply_profile(model: &mut Map<String, Value>, id: &str) {
    for owned in [
        "supportsToolCall",
        "supportsImages",
        "supportsReasoning",
        "onlyReasoning",
        "reasoning",
        "maxInputTokens",
        "maxOutputTokens",
    ] {
        model.remove(owned);
    }
    if let Some(profile) = tool_model_profile::profile(id) {
        if let Some(value) = profile.tool_use {
            model.insert("supportsToolCall".into(), value.into());
        }
        model.insert(
            "supportsImages".into(),
            profile
                .input
                .as_ref()
                .is_some_and(|items| items.iter().any(|item| item == "image"))
                .into(),
        );
        let supports_reasoning = !profile.reasoning_levels.is_empty();
        model.insert("supportsReasoning".into(), supports_reasoning.into());
        if supports_reasoning {
            let can_disable = profile.reasoning_levels.iter().any(|level| level == "none");
            if !can_disable {
                model.insert("onlyReasoning".into(), true.into());
            }
            let mut efforts = Vec::new();
            for level in &profile.reasoning_levels {
                if WORKBUDDY_EFFORTS.contains(&level.as_str()) && !efforts.contains(level) {
                    efforts.push(level.clone());
                }
            }
            let mut reasoning = Map::new();
            if !efforts.is_empty() {
                reasoning.insert(
                    "supportedEfforts".into(),
                    efforts
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect::<Vec<_>>()
                        .into(),
                );
            }
            if let Some(default) = profile.default_reasoning.as_deref() {
                if WORKBUDDY_EFFORTS.contains(&default)
                    && (efforts.is_empty() || efforts.iter().any(|level| level == default))
                {
                    reasoning.insert("defaultEffort".into(), default.into());
                }
            }
            if !can_disable {
                reasoning.insert("canDisableThinking".into(), false.into());
            }
            if !reasoning.is_empty() {
                model.insert("reasoning".into(), Value::Object(reasoning));
            }
        }
        if let Some(value) = profile.effective_context_window() {
            model.insert("maxInputTokens".into(), value.into());
        }
        if let Some(value) = profile.max_output_tokens {
            model.insert("maxOutputTokens".into(), value.into());
        }
    }
}

/// 型号目录更新后，我们写的那些型号（厂商是我们）按新目录改能力项，别家的不碰。
fn refreshed(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut root = parse(Some(bytes)).ok()?;
    let models = match &mut root {
        Value::Array(models) => models,
        Value::Object(object) => object.get_mut("models")?.as_array_mut()?,
        _ => return None,
    };
    let mut changed = false;
    for model in models {
        let Some(model) = model.as_object_mut() else {
            continue;
        };
        if model.get("vendor").and_then(Value::as_str) != Some(VENDOR) {
            continue;
        }
        let Some(id) = model.get("id").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let before = model.clone();
        apply_profile(model, &id);
        changed |= *model != before;
    }
    let mut bytes = serde_json::to_vec_pretty(&root).ok()?;
    bytes.push(b'\n');
    changed.then_some(bytes)
}

fn is_ours(value: &Value) -> bool {
    value.get("vendor").and_then(Value::as_str) == Some(VENDOR)
}

fn update_models(
    models: &mut Vec<Value>,
    credential: &ToolCredential,
) -> Result<(Vec<ExpectedModel>, BTreeSet<String>), ()> {
    let ids = credential.model_ids();
    let selected = ids.iter().collect::<std::collections::HashSet<_>>();
    let mut previous = std::collections::HashMap::<String, Value>::new();
    let mut removed = BTreeSet::<String>::new();
    let mut retained = Vec::with_capacity(models.len() + ids.len());
    for value in std::mem::take(models) {
        let id = value.get("id").and_then(Value::as_str).map(str::to_owned);
        if let Some(id) = id.as_ref().filter(|id| selected.contains(*id)) {
            previous.entry(id.clone()).or_insert(value);
        } else if is_ours(&value) {
            // 之前由 YesChoy 写入、本次取消勾选的型号同步清理，免得在 WorkBuddy 里残留失效密钥条目；
            // 用户自己手配的其他 vendor 条目原样保留。
            if let Some(id) = id {
                removed.insert(id);
            }
        } else {
            retained.push(value);
        }
    }
    let mut expected = Vec::with_capacity(ids.len());
    for id in ids {
        let route = credential.resolve_model(&id).map_err(|_| ())?;
        let transport = crate::tool_credentials::WorkBuddyTransport::from_credential_value(
            route.workbuddy_transport.as_deref(),
        );
        let url = endpoint_for(&route.origin, transport);
        retained.push(configured_model(
            &id,
            route.upstream_key(),
            &url,
            transport,
            previous.get(&id),
        ));
        expected.push(ExpectedModel {
            id,
            key: route.upstream_key().to_owned(),
            url,
            transport,
        });
    }
    *models = retained;
    Ok((expected, removed))
}

/// Rendered catalog bytes, plus the expected per-model wire metadata written
/// into it so the caller can read them back without re-parsing.
type RenderedCatalog = (Vec<u8>, Vec<ExpectedModel>);

fn render(existing: Option<&[u8]>, credential: &ToolCredential) -> Result<RenderedCatalog, ()> {
    let mut root = parse(existing)?;
    let expected = match &mut root {
        Value::Array(models) => update_models(models, credential)?.0,
        Value::Object(object) => {
            let models = object
                .entry("models")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or(())?;
            let (expected, removed) = update_models(models, credential)?;
            let still_present = if removed.is_empty() {
                BTreeSet::new()
            } else {
                models
                    .iter()
                    .filter_map(|model| model.get("id").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
            };
            if let Some(available) = object
                .get_mut("availableModels")
                .and_then(Value::as_array_mut)
            {
                if !removed.is_empty() {
                    available.retain(|value| {
                        value
                            .as_str()
                            .is_none_or(|id| !removed.contains(id) || still_present.contains(id))
                    });
                }
                for item in &expected {
                    if !available
                        .iter()
                        .any(|value| value.as_str() == Some(&item.id))
                    {
                        available.push(item.id.clone().into());
                    }
                }
            }
            expected
        }
        _ => return Err(()),
    };
    let mut bytes = serde_json::to_vec_pretty(&root).map_err(|_| ())?;
    bytes.push(b'\n');
    Ok((bytes, expected))
}

fn model_array(root: &Value) -> Option<&Vec<Value>> {
    match root {
        Value::Array(models) => Some(models),
        Value::Object(object) => object.get("models")?.as_array(),
        _ => None,
    }
}

fn validate_config_dir(raw: &std::ffi::OsStr) -> Result<Option<PathBuf>, AdapterFailure> {
    let path = match raw.to_str() {
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            PathBuf::from(trimmed)
        }
        None => {
            let path = PathBuf::from(raw);
            if path.as_os_str().is_empty() {
                return Ok(None);
            }
            path
        }
    };
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(AdapterFailure::ExternalOverride);
    }
    Ok(Some(path))
}

fn configured_config_dir() -> Result<Option<PathBuf>, AdapterFailure> {
    for variable in CONFIG_DIR_VARIABLES {
        if let Some(raw) = crate::shell_environment::var_os(variable) {
            if let Some(dir) = validate_config_dir(&raw)? {
                return Ok(Some(dir));
            }
        }
    }
    Ok(None)
}

/// 按本机已经存在的配置目录决定写哪几份 `models.json`；若用户设置了
/// `WORKBUDDY_CONFIG_DIR` / `CODEBUDDY_CONFIG_DIR` 则直接写该目录；两份默认目录
/// 都还没建过（刚装好还没打开）时两边都写，确保国内版和海外版首次打开都能直接读到。
fn catalog_paths_in(home: &Path, configured: Option<&Path>) -> Vec<PathBuf> {
    if let Some(dir) = configured {
        return vec![dir.join("models.json")];
    }
    let existing = CONFIG_DIRS
        .into_iter()
        .map(|dir| home.join(dir))
        .filter(|dir| dir.is_dir())
        .map(|dir| dir.join("models.json"))
        .collect::<Vec<_>>();
    if existing.is_empty() {
        CONFIG_DIRS
            .into_iter()
            .map(|dir| home.join(dir).join("models.json"))
            .collect()
    } else {
        existing
    }
}

pub(crate) fn prepare_catalog(
    home: &Path,
    credential: &ToolCredential,
) -> Result<Prepared, AdapterFailure> {
    let configured = configured_config_dir()?;
    prepare_catalog_in(home, configured.as_deref(), credential)
}

fn prepare_catalog_in(
    home: &Path,
    configured: Option<&Path>,
    credential: &ToolCredential,
) -> Result<Prepared, AdapterFailure> {
    let base = crate::provider_presets::openai_base(&credential.origin);
    if base.starts_with("http://127.") || base.starts_with("http://localhost") {
        return Err(AdapterFailure::ConfigurationFailed("invalid_request"));
    }
    let paths = catalog_paths_in(home, configured);
    let mut transaction = FileTransaction::default();
    let mut expected = Vec::new();
    for path in &paths {
        let before = common::snapshot(path)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_read_failed"))?;
        let (after, rendered_expected) = render(before.as_deref(), credential)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_parse_failed"))?;
        if rendered_expected.iter().any(|item| {
            item.url.starts_with("http://127.") || item.url.starts_with("http://localhost")
        }) {
            return Err(AdapterFailure::ConfigurationFailed("invalid_request"));
        }
        transaction
            .push_with_snapshot(path.clone(), before, after)
            .map_err(config_error)?;
        expected = rendered_expected;
    }
    Ok(Prepared {
        transaction,
        paths,
        expected,
    })
}

impl Prepared {
    pub(crate) fn changes(&self) -> &[common::FileChange] {
        self.transaction.changes()
    }

    pub(crate) fn commit(&mut self) -> Result<(), AdapterFailure> {
        // WorkBuddy has no credential-helper indirection, so unlike every other
        // adapter this file holds the live relay key in clear text.
        //
        // Narrowed before the write, because `atomic_write` copies the target's
        // mode onto the replacement — tightening here covers the new content
        // too. See `narrow_third_party_file` for why this deliberately stops at
        // the POSIX mode and does not touch a Windows DACL.
        //
        // Best effort, unlike the break-glass copy. That file is optional and
        // fails closed; this one *is* the activation — refusing to write it
        // would just mean WorkBuddy cannot be connected at all. The user is told
        // in `readyWorkBuddy` that this app keeps its key on disk.
        for path in &self.paths {
            let _ = common::narrow_third_party_file(path);
        }
        self.transaction.commit().map_err(config_error)?;
        self.validate_existing()
    }

    pub(crate) fn validate_existing(&self) -> Result<(), AdapterFailure> {
        for path in &self.paths {
            self.validate_path(path)?;
        }
        Ok(())
    }

    fn validate_path(&self, path: &Path) -> Result<(), AdapterFailure> {
        let bytes = common::snapshot(path)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_readback_failed"))?
            .ok_or(AdapterFailure::ConfigurationFailed(
                "configuration_readback_failed",
            ))?;
        let root: Value = serde_json::from_slice(&bytes)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_readback_failed"))?;
        let models = model_array(&root).ok_or(AdapterFailure::ConfigurationFailed(
            "configuration_readback_failed",
        ))?;
        let valid = self.expected.iter().all(|expected| {
            let matching = models
                .iter()
                .filter(|model| model.get("id").and_then(Value::as_str) == Some(&expected.id))
                .collect::<Vec<_>>();
            if matching.len() != 1 {
                return false;
            }
            let api_matches = match expected.transport {
                crate::tool_credentials::WorkBuddyTransport::Responses => {
                    matching[0].get("api").and_then(Value::as_str) == Some("openai-responses")
                }
                crate::tool_credentials::WorkBuddyTransport::ChatCompletions => {
                    matching[0].get("api").and_then(Value::as_str) != Some("openai-responses")
                }
            };
            matching[0].get("vendor").and_then(Value::as_str) == Some(VENDOR)
                && matching[0].get("url").and_then(Value::as_str) == Some(expected.url.as_str())
                && matching[0].get("apiKey").and_then(Value::as_str) == Some(expected.key.as_str())
                && matching[0]
                    .get("useCustomProtocol")
                    .and_then(Value::as_bool)
                    == Some(true)
                && api_matches
        });
        valid
            .then_some(())
            .ok_or(AdapterFailure::ConfigurationFailed(
                "configuration_readback_failed",
            ))
    }

    pub(crate) fn rollback(&mut self) -> Result<(), AdapterFailure> {
        self.transaction.rollback().map_err(config_error)
    }
}

fn is_catalog_with(path: &Path, configured: Option<&Path>) -> bool {
    if path.file_name().is_none_or(|name| name != "models.json") {
        return false;
    }
    if configured.is_some_and(|dir| path.parent() == Some(dir)) {
        return true;
    }
    path.parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| CONFIG_DIRS.contains(&name))
}

/// `~/.workbuddy/models.json`、`~/.workbuddy-ai/models.json`，或 `WORKBUDDY_CONFIG_DIR` /
/// `CODEBUDDY_CONFIG_DIR` 下的 `models.json`。第一次接入时我们新建它，顶层是数组；之后
/// WorkBuddy 自己保存的是对象。
pub(crate) fn is_catalog(path: &Path) -> bool {
    is_catalog_with(path, configured_config_dir().ok().flatten().as_deref())
}

fn json_string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// 接入时我们往 `availableModels` 里加了几个型号；还原时一并拿走，用户自己加的留着。
fn remove_inserted_available_models(before: &Value, after: &Value, mut restored: Value) -> Value {
    let Some(available) = restored
        .as_object_mut()
        .and_then(|object| object.get_mut("availableModels"))
        .and_then(Value::as_array_mut)
    else {
        return restored;
    };
    let inserted = json_string_set(after.get("availableModels"))
        .difference(&json_string_set(before.get("availableModels")))
        .cloned()
        .collect::<BTreeSet<_>>();
    if inserted.is_empty() {
        return restored;
    }
    available.retain(|value| {
        value
            .as_str()
            .map(|id| !inserted.contains(id))
            .unwrap_or(true)
    });
    restored
}

/// 还原引擎向 WorkBuddy 要的东西（见 `recovery`）。
pub(crate) struct Recovery;

impl super::recovery::ToolRecovery for Recovery {
    fn refreshed(&self, _path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
        refreshed(bytes)
    }

    fn settle(&self, merge: &super::recovery::Merge, restored: &mut Value, _preserved: &mut bool) {
        if is_catalog(merge.path) {
            *restored = remove_inserted_available_models(
                merge.before,
                merge.ours,
                std::mem::take(restored),
            );
        }
    }

    fn legacy_clean(&self, legacy: &Legacy, value: &mut Value) -> Result<LegacyOutcome, ()> {
        let expected_chat_url = format!("{}/chat/completions", legacy.origin_v1);
        let expected_responses_url = format!("{}/responses", legacy.origin_v1);
        let owned = |model: &Value| {
            let Some(id) = model.get("id").and_then(Value::as_str) else {
                return false;
            };
            let Ok(route) = legacy.credential.resolve_model(id) else {
                return false;
            };
            let url = model.get("url").and_then(Value::as_str);
            model.get("vendor").and_then(Value::as_str) == Some(VENDOR)
                && (url == Some(expected_chat_url.as_str())
                    || url == Some(expected_responses_url.as_str()))
                && model.get("apiKey").and_then(Value::as_str) == Some(route.upstream_key())
        };
        match value {
            Value::Array(models) => models.retain(|model| !owned(model)),
            Value::Object(object) => {
                let models = object
                    .get_mut("models")
                    .and_then(Value::as_array_mut)
                    .ok_or(())?;
                models.retain(|model| !owned(model));
                if let Some(available) = object
                    .get_mut("availableModels")
                    .and_then(Value::as_array_mut)
                {
                    available.retain(|id| {
                        id.as_str()
                            .map(|id| legacy.credential.resolve_model(id).is_err())
                            .unwrap_or(true)
                    });
                }
            }
            _ => return Err(()),
        }
        Ok(LegacyOutcome::Edited)
    }
}

pub(crate) const DESKTOP: crate::desktop_app_discovery_core::DesktopSpec =
    crate::desktop_app_discovery_core::DesktopSpec {
        tool: crate::tool_registry::ToolId::Workbuddy,
        primary_v1: false,
        requires_reload: false,
        loopback_no_proxy: false,
        macos_app_names: &["WorkBuddy.app", "WorkBuddy AI.app"],
        macos_extra_bundle_ids: &["com.workbuddy.workbuddy-ai", "com.workbuddy.workbuddy"],
        windows: crate::desktop_app_discovery_core::WindowsDesktopSpec {
            executables: &["workbuddy.exe", "workbuddyai.exe", "workbuddy ai.exe"],
            picker_filter: "WorkBuddy.exe;WorkBuddyAI.exe;WorkBuddy AI.exe",
            app_paths_names: &["WorkBuddy.exe", "WorkBuddyAI.exe", "WorkBuddy AI.exe"],
            relative_executables: &[
                "WorkBuddy.exe",
                "app\\WorkBuddy.exe",
                "WorkBuddy\\WorkBuddy.exe",
                "WorkBuddyAI.exe",
                "app\\WorkBuddyAI.exe",
                "WorkBuddyAI\\WorkBuddyAI.exe",
                "WorkBuddy AI\\WorkBuddyAI.exe",
                "WorkBuddy AI.exe",
                "WorkBuddy AI\\WorkBuddy AI.exe",
            ],
            local_app_data_paths: &[
                "Programs\\WorkBuddy\\WorkBuddy.exe",
                "WorkBuddy\\WorkBuddy.exe",
                "Programs\\WorkBuddy AI\\WorkBuddyAI.exe",
                "Programs\\WorkBuddyAI\\WorkBuddyAI.exe",
                "Programs\\workbuddy-ai\\WorkBuddyAI.exe",
                "WorkBuddy AI\\WorkBuddyAI.exe",
                "WorkBuddyAI\\WorkBuddyAI.exe",
                "Programs\\WorkBuddy AI\\WorkBuddy AI.exe",
            ],
            program_files_paths: &[
                "WorkBuddy\\WorkBuddy.exe",
                "WorkBuddy AI\\WorkBuddyAI.exe",
                "WorkBuddyAI\\WorkBuddyAI.exe",
                "WorkBuddy AI\\WorkBuddy AI.exe",
            ],
            protocol_schemes: &["workbuddy", "workbuddy-ai"],
            package_names: &[
                "workbuddy",
                "tencent.workbuddy",
                "tencentworkbuddy",
                "workbuddyai",
                "workbuddy.workbuddyai",
                "tencent.workbuddyai",
                "tencentworkbuddyai",
            ],
            matches_file_identity: |product, company, raw_company| {
                matches!(
                    product,
                    "workbuddy" | "tencentworkbuddy" | "workbuddyai" | "tencentworkbuddyai"
                ) && (company.contains("tencent") || raw_company.contains("腾讯"))
            },
            matches_registered_name: |name, compact_publisher, raw_publisher| {
                matches!(
                    name,
                    "workbuddy" | "tencentworkbuddy" | "workbuddyai" | "tencentworkbuddyai"
                ) && (compact_publisher.is_empty()
                    || compact_publisher.contains("tencent")
                    || raw_publisher.contains("腾讯"))
            },
        },
        linux: None,
    };

impl super::PreparedChange for Prepared {
    fn changes(&self) -> &[common::FileChange] {
        Prepared::changes(self)
    }

    fn commit(&mut self) -> Result<(), AdapterFailure> {
        Prepared::commit(self)
    }

    fn rollback(&mut self) -> Result<(), AdapterFailure> {
        Prepared::rollback(self)
    }

    fn validate_existing(&self) -> Result<(), AdapterFailure> {
        Prepared::validate_existing(self)
    }
}

static INSTALL_GUIDE: super::InstallGuide = super::InstallGuide::hub("https://www.workbuddy.cn/");

pub(crate) struct Adapter;

impl super::ToolAdapter for Adapter {
    fn id(&self) -> crate::tool_registry::ToolId {
        crate::tool_registry::ToolId::Workbuddy
    }

    fn prepare(
        &self,
        input: &super::PrepareInput<'_>,
    ) -> Result<Box<dyn super::PreparedChange>, AdapterFailure> {
        prepare_catalog(input.home, input.credential)
            .map(|prepared| Box::new(prepared) as Box<dyn super::PreparedChange>)
    }

    fn recovery(&self) -> &'static dyn super::recovery::ToolRecovery {
        &Recovery
    }

    fn desktop(&self) -> Option<&'static crate::desktop_app_discovery_core::DesktopSpec> {
        Some(&DESKTOP)
    }

    fn handoff(&self) -> super::Handoff {
        super::Handoff::OpenUnlessRunning
    }

    fn env_vars(&self) -> &'static [&'static str] {
        &CONFIG_DIR_VARIABLES
    }

    fn legacy_paths(&self, home: &Path) -> Result<Vec<PathBuf>, AdapterFailure> {
        if let Some(dir) = configured_config_dir()? {
            return Ok(vec![dir.join("models.json")]);
        }
        Ok(CONFIG_DIRS
            .into_iter()
            .map(|dir| home.join(dir).join("models.json"))
            .collect())
    }

    fn install_guide(&self) -> Option<&'static super::InstallGuide> {
        Some(&INSTALL_GUIDE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_credentials::ToolModelRoute;
    use serde_json::json;

    fn credential() -> ToolCredential {
        let routes = ["gpt-6-astra", "deepseek-v4.1-flash"]
            .into_iter()
            .map(|id| ToolModelRoute {
                model_id: id.into(),
                billing_group: format!("group-{id}"),
                api_key: format!("synthetic-workbuddy-key-{id}"),
                origin: "https://yeschoy.com".into(),
                claude_transport: None,
                codex_transport: None,
                workbuddy_transport: None,
            })
            .collect::<Vec<_>>();
        ToolCredential {
            pasted_key: false,
            api_key: routes[0].api_key.clone(),
            origin: "https://yeschoy.com".into(),
            model_id: routes[0].model_id.clone(),
            local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
            models: routes,
        }
    }

    #[test]
    fn responses_transport_writes_openai_responses_api_and_endpoint_per_model() {
        let home = common::temporary_working_directory("workbuddy-responses").unwrap();
        let path = home.join(".workbuddy-ai/models.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let routes = vec![
            ToolModelRoute {
                model_id: "gpt-5.3-codex".into(),
                billing_group: "codex-group".into(),
                api_key: "synthetic-workbuddy-key-codex".into(),
                origin: "https://yeschoy.com".into(),
                claude_transport: None,
                codex_transport: None,
                workbuddy_transport: Some("responses".into()),
            },
            ToolModelRoute {
                model_id: "deepseek-v4.1-flash".into(),
                billing_group: "ds-group".into(),
                api_key: "synthetic-workbuddy-key-ds".into(),
                origin: "https://yeschoy.com".into(),
                claude_transport: None,
                codex_transport: None,
                workbuddy_transport: Some("chat_completions".into()),
            },
        ];
        let cred = ToolCredential {
            pasted_key: false,
            api_key: routes[0].api_key.clone(),
            origin: "https://yeschoy.com".into(),
            model_id: routes[0].model_id.clone(),
            local_gateway_token: Some(format!("ycg-{}", "a".repeat(64))),
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: Some("responses".into()),
            models: routes,
        };
        let mut prepared = prepare_catalog(&home, &cred).unwrap();
        prepared.commit().unwrap();
        let root: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let models = root.as_array().unwrap();
        let codex = models.iter().find(|m| m["id"] == "gpt-5.3-codex").unwrap();
        assert_eq!(codex["url"], "https://yeschoy.com/v1/responses");
        assert_eq!(codex["api"], "openai-responses");
        assert_eq!(codex["useCustomProtocol"], true);
        let ds = models
            .iter()
            .find(|m| m["id"] == "deepseek-v4.1-flash")
            .unwrap();
        assert_eq!(ds["url"], "https://yeschoy.com/v1/chat/completions");
        assert!(ds.get("api").is_none());
        assert_eq!(ds["useCustomProtocol"], true);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn direct_array_preserves_unrelated_models_and_preferences_then_rolls_back() {
        let home = common::temporary_working_directory("workbuddy-array").unwrap();
        let path = home.join(".workbuddy/models.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = br#"[{"id":"other","vendor":"Other","apiKey":"keep"},{"id":"gpt-6-astra","temperature":0.2,"apiKey":"old"}]"#;
        std::fs::write(&path, original).unwrap();
        let mut prepared = prepare_catalog(&home, &credential()).unwrap();
        prepared.commit().unwrap();
        let root: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let models = root.as_array().unwrap();
        assert_eq!(
            models.len(),
            3,
            "selected models must be replaced, not duplicated"
        );
        assert_eq!(
            models
                .iter()
                .filter(|model| model["id"] == "gpt-6-astra")
                .count(),
            1
        );
        assert_eq!(models[0]["apiKey"], "keep");
        let astra = models.iter().find(|m| m["id"] == "gpt-6-astra").unwrap();
        let deepseek = models
            .iter()
            .find(|m| m["id"] == "deepseek-v4.1-flash")
            .unwrap();
        assert_eq!(astra["temperature"], 0.2);
        assert_eq!(astra["apiKey"], "synthetic-workbuddy-key-gpt-6-astra");
        assert_eq!(
            deepseek["apiKey"],
            "synthetic-workbuddy-key-deepseek-v4.1-flash"
        );
        assert_eq!(astra["url"], "https://yeschoy.com/v1/chat/completions");
        assert_eq!(astra["useCustomProtocol"], true);
        // WorkBuddy appends `:<id>` itself, so the name carries only the mark.
        assert_eq!(astra["name"], "YesChoy");
        assert_eq!(deepseek["name"], "YesChoy");
        // The id is what tells them apart, and it must stay the exact wire id.
        assert_eq!(astra["id"], "gpt-6-astra");
        assert_eq!(deepseek["id"], "deepseek-v4.1-flash");
        assert_ne!(astra["apiKey"], deepseek["apiKey"]);
        assert!(!String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains("127.0.0.1"));
        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn documented_wrapper_and_available_models_are_preserved() {
        let source = serde_json::to_vec(&json!({
            "models": [{"id":"other","custom":true}],
            "availableModels": ["other"],
            "future": {"keep": true}
        }))
        .unwrap();
        let (bytes, _) = render(Some(&source), &credential()).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["future"]["keep"], true);
        let available = value["availableModels"].as_array().unwrap();
        assert_eq!(
            available.iter().filter(|id| *id == "gpt-6-astra").count(),
            1
        );
        assert_eq!(value["models"][0]["custom"], true);
    }

    #[test]
    fn reconnect_prunes_unselected_yeschoy_models_while_keeping_user_models() {
        let source = serde_json::to_vec(&json!({
            "models": [
                {"id": "user-custom", "vendor": "Other", "apiKey": "user-key"},
                {"id": "gpt-6.2-astra", "vendor": "Other", "apiKey": "user-dup-key"},
                {"id": "gpt-6.2-astra", "vendor": VENDOR, "apiKey": "old-yeschoy-key"},
                {"id": "removed-old", "vendor": VENDOR, "apiKey": "old-removed-key"}
            ],
            "availableModels": ["user-custom", "gpt-6.2-astra", "removed-old"]
        }))
        .unwrap();
        let (bytes, _) = render(Some(&source), &credential()).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let models = value["models"].as_array().unwrap();
        assert!(models
            .iter()
            .any(|m| m["id"] == "user-custom" && m["vendor"] == "Other"));
        assert!(models
            .iter()
            .any(|m| m["id"] == "gpt-6.2-astra" && m["vendor"] == "Other"));
        assert!(!models
            .iter()
            .any(|m| m["id"] == "gpt-6.2-astra" && m["vendor"] == VENDOR));
        assert!(!models.iter().any(|m| m["id"] == "removed-old"));
        assert!(models
            .iter()
            .any(|m| m["id"] == "gpt-6-astra" && m["vendor"] == VENDOR));
        assert!(models
            .iter()
            .any(|m| m["id"] == "deepseek-v4.1-flash" && m["vendor"] == VENDOR));

        let available = value["availableModels"].as_array().unwrap();
        assert!(available.iter().any(|id| id == "user-custom"));
        // 还有别家同 id 型号存在时，不删 availableModels 里的该 id。
        assert!(available.iter().any(|id| id == "gpt-6.2-astra"));
        // 仅由 YesChoy 写入且被取消勾选的型号，同步从 availableModels 移除。
        assert!(!available.iter().any(|id| id == "removed-old"));
        assert!(available.iter().any(|id| id == "gpt-6-astra"));
        assert!(available.iter().any(|id| id == "deepseek-v4.1-flash"));
    }

    #[test]
    fn malformed_or_tampered_catalog_fails_closed() {
        assert!(render(Some(br#"{"models":"wrong"}"#), &credential()).is_err());
        let home = common::temporary_working_directory("workbuddy-tamper").unwrap();
        let mut prepared = prepare_catalog(&home, &credential()).unwrap();
        prepared.commit().unwrap();
        let path = home.join(".workbuddy/models.json");
        let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value[0]["url"] = "https://other.invalid/v1/chat/completions".into();
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(prepared.validate_existing().is_err());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn oversea_workbuddy_ai_directory_is_configured_without_creating_cn_dir() {
        let home = common::temporary_working_directory("workbuddy-ai-only").unwrap();
        let ai_path = home.join(".workbuddy-ai/models.json");
        std::fs::create_dir_all(ai_path.parent().unwrap()).unwrap();
        let original = br#"[{"id":"custom-model","vendor":"Custom","apiKey":"keep"}]"#;
        std::fs::write(&ai_path, original).unwrap();

        let mut prepared = prepare_catalog(&home, &credential()).unwrap();
        assert_eq!(prepared.changes().len(), 1);
        assert_eq!(prepared.changes()[0].path, ai_path);
        prepared.commit().unwrap();
        assert!(!home.join(".workbuddy").exists());
        assert!(prepared.validate_existing().is_ok());

        let root: Value = serde_json::from_slice(&std::fs::read(&ai_path).unwrap()).unwrap();
        let models = root.as_array().unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0]["id"], "custom-model");

        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(&ai_path).unwrap(), original);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn both_cn_and_oversea_directories_are_updated_and_rolled_back_together() {
        let home = common::temporary_working_directory("workbuddy-both-dirs").unwrap();
        let cn_path = home.join(".workbuddy/models.json");
        let ai_path = home.join(".workbuddy-ai/models.json");
        std::fs::create_dir_all(cn_path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(ai_path.parent().unwrap()).unwrap();
        let cn_original = br#"[{"id":"cn-only","vendor":"Custom","apiKey":"keep-cn"}]"#;
        let ai_original = br#"[{"id":"ai-only","vendor":"Custom","apiKey":"keep-ai"}]"#;
        std::fs::write(&cn_path, cn_original).unwrap();
        std::fs::write(&ai_path, ai_original).unwrap();

        let mut prepared = prepare_catalog(&home, &credential()).unwrap();
        assert_eq!(prepared.changes().len(), 2);
        prepared.commit().unwrap();
        assert!(prepared.validate_existing().is_ok());

        for (path, kept) in [(&cn_path, "cn-only"), (&ai_path, "ai-only")] {
            let root: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let models = root.as_array().unwrap();
            assert_eq!(models.len(), 3);
            assert!(models.iter().any(|m| m["id"] == kept));
            assert!(models.iter().any(|m| m["id"] == "gpt-6-astra"));
        }

        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(&cn_path).unwrap(), cn_original);
        assert_eq!(std::fs::read(&ai_path).unwrap(), ai_original);

        // Tampering with either file fails validation.
        let mut prepared = prepare_catalog(&home, &credential()).unwrap();
        prepared.commit().unwrap();
        let mut tampered: Value =
            serde_json::from_slice(&std::fs::read(&ai_path).unwrap()).unwrap();
        tampered[1]["url"] = "https://other.invalid/v1/chat/completions".into();
        std::fs::write(&ai_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert!(prepared.validate_existing().is_err());

        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn is_catalog_matches_both_cn_and_oversea_models_json() {
        assert!(is_catalog(Path::new("/Users/a/.workbuddy/models.json")));
        assert!(is_catalog(Path::new("/Users/a/.workbuddy-ai/models.json")));
        assert!(!is_catalog(Path::new("/Users/a/.codebuddy/models.json")));
        assert!(!is_catalog(Path::new(
            "/Users/a/.workbuddy-ai/settings.json"
        )));
        let custom = Path::new("/opt/workbuddy-custom");
        assert!(is_catalog_with(
            Path::new("/opt/workbuddy-custom/models.json"),
            Some(custom)
        ));
        assert!(!is_catalog_with(
            Path::new("/opt/workbuddy-custom/settings.json"),
            Some(custom)
        ));
    }

    #[test]
    fn apply_profile_maps_reasoning_efforts_and_only_reasoning_from_catalog() {
        // 不可关闭思考且含 defaultReasoning 与超出 WorkBuddy 枚举的 `ultra`：
        // 写 onlyReasoning=true、canDisableThinking=false，并过滤掉 `ultra`。
        let mut forced = Map::new();
        apply_profile(&mut forced, "gpt-6.1-sol");
        assert_eq!(forced.get("supportsReasoning"), Some(&json!(true)));
        assert_eq!(forced.get("onlyReasoning"), Some(&json!(true)));
        assert_eq!(
            forced.get("reasoning"),
            Some(&json!({
                "supportedEfforts": ["low", "medium", "high", "xhigh", "max"],
                "defaultEffort": "medium",
                "canDisableThinking": false
            }))
        );

        // 允许关闭思考（含 `none`）：不写 onlyReasoning 和 canDisableThinking，档位列表去掉 `none`。
        let mut toggleable = Map::new();
        apply_profile(&mut toggleable, "gpt-6-sol");
        assert_eq!(toggleable.get("supportsReasoning"), Some(&json!(true)));
        assert!(toggleable.get("onlyReasoning").is_none());
        assert_eq!(
            toggleable.get("reasoning"),
            Some(&json!({
                "supportedEfforts": ["low", "medium", "high", "xhigh", "max"],
                "defaultEffort": "medium"
            }))
        );

        // 仅含 `none` / `adaptive`：支持思考但无可映射档位，且允许关闭思考，不写空的 reasoning 对象。
        let mut adaptive = Map::new();
        apply_profile(&mut adaptive, "minimax-m3");
        assert_eq!(adaptive.get("supportsReasoning"), Some(&json!(true)));
        assert!(adaptive.get("onlyReasoning").is_none());
        assert!(adaptive.get("reasoning").is_none());

        // 非思考模型与未知模型会清掉残留的 onlyReasoning / reasoning。
        let mut non_reasoning = Map::new();
        non_reasoning.insert("onlyReasoning".into(), json!(true));
        non_reasoning.insert("reasoning".into(), json!({"defaultEffort": "high"}));
        apply_profile(&mut non_reasoning, "qwen3-coder-plus");
        assert_eq!(non_reasoning.get("supportsReasoning"), Some(&json!(false)));
        assert!(non_reasoning.get("onlyReasoning").is_none());
        assert!(non_reasoning.get("reasoning").is_none());

        let mut unknown = Map::new();
        unknown.insert("onlyReasoning".into(), json!(true));
        unknown.insert("reasoning".into(), json!({"defaultEffort": "high"}));
        apply_profile(&mut unknown, "totally-unknown-model");
        assert!(unknown.get("supportsReasoning").is_none());
        assert!(unknown.get("onlyReasoning").is_none());
        assert!(unknown.get("reasoning").is_none());
    }

    #[test]
    fn custom_config_dir_writes_only_configured_catalog_and_rejects_unsafe_paths() {
        let home = common::temporary_working_directory("workbuddy-custom-dir").unwrap();
        let custom_dir = home.join("custom-wb-dir");
        std::fs::create_dir_all(&custom_dir).unwrap();
        // 默认目录也存在，但指定了环境变量目录时只改自定义目录。
        std::fs::create_dir_all(home.join(".workbuddy")).unwrap();

        let mut prepared = prepare_catalog_in(&home, Some(&custom_dir), &credential()).unwrap();
        assert_eq!(prepared.changes().len(), 1);
        assert_eq!(prepared.changes()[0].path, custom_dir.join("models.json"));
        prepared.commit().unwrap();
        assert!(!home.join(".workbuddy/models.json").exists());
        assert!(custom_dir.join("models.json").is_file());
        prepared.rollback().unwrap();
        assert!(!custom_dir.join("models.json").exists());

        // 空白环境变量视作未设置；相对路径与含 `..` 的路径按外部覆盖拒掉。
        assert_eq!(
            validate_config_dir(std::ffi::OsStr::new("   ")).unwrap(),
            None
        );
        assert_eq!(
            validate_config_dir(custom_dir.as_os_str()).unwrap(),
            Some(custom_dir.clone())
        );
        assert!(matches!(
            validate_config_dir(std::ffi::OsStr::new("relative/workbuddy")),
            Err(AdapterFailure::ExternalOverride)
        ));
        assert!(matches!(
            validate_config_dir(std::ffi::OsStr::new("/tmp/workbuddy/../escape")),
            Err(AdapterFailure::ExternalOverride)
        ));

        std::fs::remove_dir_all(home).unwrap();
    }
}
