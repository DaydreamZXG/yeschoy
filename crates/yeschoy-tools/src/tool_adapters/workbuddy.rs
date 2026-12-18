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
        model.insert(
            "supportsReasoning".into(),
            (!profile.reasoning_levels.is_empty()).into(),
        );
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

fn update_models(
    models: &mut Vec<Value>,
    credential: &ToolCredential,
) -> Result<Vec<ExpectedModel>, ()> {
    let ids = credential.model_ids();
    let selected = ids.iter().collect::<std::collections::HashSet<_>>();
    let mut previous = std::collections::HashMap::<String, Value>::new();
    let mut retained = Vec::with_capacity(models.len() + ids.len());
    for value in std::mem::take(models) {
        let id = value.get("id").and_then(Value::as_str).map(str::to_owned);
        if let Some(id) = id.filter(|id| selected.contains(id)) {
            previous.entry(id).or_insert(value);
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
    Ok(expected)
}

/// Rendered catalog bytes, plus the expected per-model wire metadata written
/// into it so the caller can read them back without re-parsing.
type RenderedCatalog = (Vec<u8>, Vec<ExpectedModel>);

fn render(existing: Option<&[u8]>, credential: &ToolCredential) -> Result<RenderedCatalog, ()> {
    let mut root = parse(existing)?;
    let expected = match &mut root {
        Value::Array(models) => update_models(models, credential)?,
        Value::Object(object) => {
            let models = object
                .entry("models")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or(())?;
            let expected = update_models(models, credential)?;
            if let Some(available) = object
                .get_mut("availableModels")
                .and_then(Value::as_array_mut)
            {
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

/// 按本机已经存在的配置目录决定写哪几份 `models.json`；两份都还没建过（刚装好还没打开）
/// 时两边都写，确保不论用户装的是国内版 WorkBuddy 还是海外版 WorkBuddy AI，首次打开都能直接读到。
fn catalog_paths(home: &Path) -> Vec<PathBuf> {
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
    let base = crate::provider_presets::openai_base(&credential.origin);
    if base.starts_with("http://127.") || base.starts_with("http://localhost") {
        return Err(AdapterFailure::ConfigurationFailed("invalid_request"));
    }
    let paths = catalog_paths(home);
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

/// `~/.workbuddy/models.json` 或 `~/.workbuddy-ai/models.json`。第一次接入时我们新建它，
/// 顶层是数组；之后 WorkBuddy 自己保存的是对象。
pub(crate) fn is_catalog(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "models.json")
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| CONFIG_DIRS.contains(&name))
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

    fn legacy_paths(&self, home: &Path) -> Result<Vec<PathBuf>, AdapterFailure> {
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
    }
}
