use std::path::{Path, PathBuf};

#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};

use super::{
    common::FileChange,
    recovery::{any_file_mentions, remove_at, Legacy, LegacyOutcome},
};

use crate::{
    tool_adapters::{
        common::{self, ConfigFailure, FileTransaction},
        AdapterFailure,
    },
    tool_credentials,
};

pub struct Prepared {
    transaction: FileTransaction,
    models_path: PathBuf,
    settings_path: PathBuf,
    origin: String,
    model: String,
    model_ids: Vec<String>,
    helper: String,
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

fn parse_document(bytes: Option<&[u8]>) -> Result<Value, ()> {
    match bytes {
        Some(bytes) if !bytes.is_empty() => {
            let source = std::str::from_utf8(bytes).map_err(|_| ())?;
            let value: Value = json5::from_str(source).map_err(|_| ())?;
            value.is_object().then_some(value).ok_or(())
        }
        _ => Ok(Value::Object(Map::new())),
    }
}

fn pretty(value: &Value) -> Result<Vec<u8>, ()> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| ())?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[cfg(test)]
fn render_models(
    existing: Option<&[u8]>,
    origin: &str,
    model: &str,
    helper: &str,
) -> Result<Vec<u8>, ()> {
    render_model_catalog(existing, origin, &[model.to_owned()], helper)
}

fn render_model_catalog(
    existing: Option<&[u8]>,
    origin: &str,
    model_ids: &[String],
    helper: &str,
) -> Result<Vec<u8>, ()> {
    let mut root = parse_document(existing)?;
    let root = root.as_object_mut().ok_or(())?;
    let providers = root
        .entry("providers")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(())?;
    let provider = providers
        .entry("yeschoy")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(())?;
    provider.insert(
        "baseUrl".into(),
        crate::provider_presets::openai_base(origin).into(),
    );
    provider.insert("api".into(), "openai-completions".into());
    provider.insert("apiKey".into(), format!("!{helper}").into());
    provider.insert("authHeader".into(), true.into());
    // 厂商要会话标记的（OpenCode Go）：Pi 是自己直接连厂商的，桥补不上，只能写进
    // 它的设置里。设置里只能写固定值，所以这台电脑上一直是同一个；已经有的不换。
    if let Some(name) = crate::provider_presets::session_header(origin) {
        let headers = provider
            .entry("headers")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(headers) = headers.as_object_mut() {
            headers.entry(name).or_insert_with(|| {
                let mark = uuid::Uuid::new_v4().simple().to_string();
                format!("ses_{}", &mark[..26]).into()
            });
        }
    }
    let models = crate::tool_model_profile::native_chat_catalog(
        provider.get("models"),
        model_ids,
        crate::tool_model_profile::ModelConsumer::Pi,
    );
    provider.insert("models".into(), models);
    pretty(&Value::Object(root.clone()))
}

/// 型号目录更新后，`models.json` 里我们那一家的型号按新目录补一遍，跟重新接一样。
fn refreshed(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut root = parse_document(Some(bytes)).ok()?;
    let provider = root.get_mut("providers")?.get_mut("yeschoy")?;
    let ids: Vec<String> = provider
        .get("models")?
        .as_array()?
        .iter()
        .filter_map(|model| model["id"].as_str().map(str::to_owned))
        .collect();
    let previous = crate::tool_model_profile::without_profile_fields(
        provider.get("models")?,
        crate::tool_model_profile::ModelConsumer::Pi,
    );
    let models = crate::tool_model_profile::native_chat_catalog(
        Some(&previous),
        &ids,
        crate::tool_model_profile::ModelConsumer::Pi,
    );
    if provider["models"] == models {
        return None;
    }
    provider["models"] = models;
    pretty(&root).ok()
}

/// 每个型号要留给压缩的余量：Pi 在「已用 > 窗口 − reserveTokens」时压缩，所以
/// 余量 = 窗口 − 统一阈值。窗口按 `models.json` 里实际写下的算（用户自己填过的
/// `contextWindow` 会留着），算不出阈值的型号不写，用 Pi 自己的默认值。
fn compaction_reserves(models: &[u8]) -> Vec<(String, u64)> {
    let Ok(root) = serde_json::from_slice::<Value>(models) else {
        return Vec::new();
    };
    root["providers"]["yeschoy"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let id = model["id"].as_str()?;
            let window = model["contextWindow"].as_u64()?;
            let threshold = crate::tool_model_profile::auto_compact_threshold(window)?;
            Some((format!("yeschoy/{id}"), window - threshold))
        })
        .collect()
}

fn render_settings(existing: Option<&[u8]>, model: &str, models: &[u8]) -> Result<Vec<u8>, ()> {
    let mut root = parse_document(existing)?;
    let root = root.as_object_mut().ok_or(())?;
    root.insert("defaultProvider".into(), "yeschoy".into());
    root.insert("defaultModel".into(), model.into());
    let reserves = compaction_reserves(models);
    if !reserves.is_empty() {
        // 用户写坏了的 `compaction`（不是对象）不动它，Pi 自己会报。
        let overrides = root
            .entry("compaction")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .map(|compaction| {
                compaction
                    .entry("modelOverrides")
                    .or_insert_with(|| Value::Object(Map::new()))
            })
            .and_then(Value::as_object_mut);
        if let Some(overrides) = overrides {
            for (key, reserve) in reserves {
                if let Some(entry) = overrides
                    .entry(key)
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                {
                    entry.insert("reserveTokens".into(), reserve.into());
                }
            }
        }
    }
    pretty(&Value::Object(root.clone()))
}

pub(crate) fn prepare(home: &Path, origin: &str, model: &str) -> Result<Prepared, AdapterFailure> {
    prepare_inner(home, origin, model, &[model.to_owned()])
}

pub(crate) fn prepare_catalog(
    home: &Path,
    origin: &str,
    model: &str,
    model_ids: &[String],
) -> Result<Prepared, AdapterFailure> {
    crate::tool_adapters::catalog_rules::validate_catalog(model, model_ids)?;
    prepare_inner(home, origin, model, model_ids)
}

fn prepare_inner(
    home: &Path,
    origin: &str,
    model: &str,
    model_ids: &[String],
) -> Result<Prepared, AdapterFailure> {
    // Read through the login shell: an export in `.zshrc` is invisible to a
    // Dock-launched app, so this guard used to pass and the adapter wrote
    // ~/.pi/agent while Pi itself read the overridden directory.
    if crate::shell_environment::is_set_anywhere("PI_CODING_AGENT_DIR") {
        return Err(AdapterFailure::ExternalOverride);
    }
    let directory = home.join(".pi").join("agent");
    let models_path = directory.join("models.json");
    let settings_path = directory.join("settings.json");
    let models_before = common::snapshot(&models_path)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_read_failed"))?;
    let settings_before = common::snapshot(&settings_path)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_read_failed"))?;
    let helper = tool_credentials::shell_helper_command("pi")
        .map_err(|_| AdapterFailure::SecureStorageUnavailable)?;
    let models_after =
        render_model_catalog(models_before.as_deref(), origin, model_ids, &helper)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_parse_failed"))?;
    let settings_after = render_settings(settings_before.as_deref(), model, &models_after)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_parse_failed"))?;
    let mut transaction =
        FileTransaction::stage_with_snapshot(models_path.clone(), models_before, models_after)
            .map_err(config_error)?;
    transaction
        .push_with_snapshot(settings_path.clone(), settings_before, settings_after)
        .map_err(config_error)?;
    Ok(Prepared {
        transaction,
        models_path,
        settings_path,
        origin: origin.to_owned(),
        model: model.to_owned(),
        model_ids: model_ids.to_vec(),
        helper,
    })
}

impl Prepared {
    pub(crate) fn changes(&self) -> &[common::FileChange] {
        self.transaction.changes()
    }

    pub(crate) fn commit(&mut self) -> Result<(), AdapterFailure> {
        self.transaction.commit().map_err(config_error)?;
        self.validate_readback(true)
    }

    pub(crate) fn validate_existing(&self) -> Result<(), AdapterFailure> {
        self.validate_readback(false)
    }

    fn validate_readback(&self, strict_default: bool) -> Result<(), AdapterFailure> {
        let models = common::snapshot(&self.models_path)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_readback_failed"))?
            .ok_or(AdapterFailure::ConfigurationFailed(
                "configuration_readback_failed",
            ))?;
        let settings = common::snapshot(&self.settings_path)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_readback_failed"))?
            .ok_or(AdapterFailure::ConfigurationFailed(
                "configuration_readback_failed",
            ))?;
        let models: Value = serde_json::from_slice(&models)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_readback_failed"))?;
        let settings: Value = serde_json::from_slice(&settings)
            .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_readback_failed"))?;
        let provider = &models["providers"]["yeschoy"];
        let correct = provider["baseUrl"].as_str()
            == Some(crate::provider_presets::openai_base(&self.origin).as_str())
            && provider["api"].as_str() == Some("openai-completions")
            && provider["apiKey"].as_str() == Some(format!("!{}", self.helper).as_str())
            && provider["authHeader"].as_bool() == Some(true)
            && crate::tool_adapters::catalog_rules::catalog_matches(
                &provider["models"],
                Some("id"),
                &self.model_ids,
            )
            && settings["defaultProvider"].as_str() == Some("yeschoy")
            && crate::tool_adapters::catalog_rules::default_matches(
                settings["defaultModel"].as_str(),
                &self.model,
                &self.model_ids,
                strict_default,
            );
        if correct {
            Ok(())
        } else {
            Err(AdapterFailure::ConfigurationFailed(
                "configuration_readback_failed",
            ))
        }
    }

    pub(crate) fn rollback(&mut self) -> Result<(), AdapterFailure> {
        self.transaction.rollback().map_err(config_error)
    }
}

/// 每家供应商的 `apiKey` 写成 `!<命令>`。
fn follow_helper(
    _path: &Path,
    bytes: &[u8],
    current: &Path,
    quote: fn(&str) -> String,
) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let root: Value = serde_json::from_str(text).ok()?;
    let commands: Vec<&str> = root["providers"]
        .as_object()
        .into_iter()
        .flat_map(|providers| providers.values())
        .filter_map(|provider| provider["apiKey"].as_str()?.strip_prefix('!'))
        .collect();
    super::recovery::follow_commands_in_json(
        text,
        &commands,
        crate::tool_registry::ToolId::Pi,
        current,
        quote,
    )
}

/// 还原引擎向 Pi 要的东西（见 `recovery`）。
pub(crate) struct Recovery;

impl super::recovery::ToolRecovery for Recovery {
    fn refreshed(&self, _path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
        refreshed(bytes)
    }

    fn follower(&self) -> Option<super::recovery::FollowedFn> {
        Some(follow_helper)
    }

    fn legacy_clean(&self, legacy: &Legacy, value: &mut Value) -> Result<LegacyOutcome, ()> {
        let provider = &value["providers"]["yeschoy"];
        if provider["baseUrl"] == legacy.origin_v1 && legacy.helper_matches(&provider["apiKey"]) {
            remove_at(value, &["providers", "yeschoy"]);
        }
        if value["defaultProvider"] == "yeschoy" {
            remove_at(value, &["defaultProvider"]);
            if value["defaultModel"] == legacy.credential.model_id {
                remove_at(value, &["defaultModel"]);
            }
        }
        Ok(LegacyOutcome::Edited)
    }

    /// 退役的旧网关端口 15730。
    fn outdated_gateway(&self, files: &[FileChange]) -> bool {
        any_file_mentions(files, "127.0.0.1:15730")
    }
}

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

static INSTALL_GUIDE: super::InstallGuide = super::InstallGuide {
    packages: &[
        super::PlatformPackage {
            os: "macos",
            arch: Some("arm64"),
            url: "https://github.com/earendil-works/pi/releases/latest/download/pi-darwin-arm64.tar.gz",
        },
        super::PlatformPackage {
            os: "macos",
            arch: Some("x64"),
            url: "https://github.com/earendil-works/pi/releases/latest/download/pi-darwin-x64.tar.gz",
        },
        super::PlatformPackage {
            os: "linux",
            arch: Some("arm64"),
            url: "https://github.com/earendil-works/pi/releases/latest/download/pi-linux-arm64.tar.gz",
        },
        super::PlatformPackage {
            os: "linux",
            arch: Some("x64"),
            url: "https://github.com/earendil-works/pi/releases/latest/download/pi-linux-x64.tar.gz",
        },
        super::PlatformPackage {
            os: "windows",
            arch: Some("arm64"),
            url: "https://github.com/earendil-works/pi/releases/latest/download/pi-windows-arm64.zip",
        },
        super::PlatformPackage {
            os: "windows",
            arch: Some("x64"),
            url: "https://github.com/earendil-works/pi/releases/latest/download/pi-windows-x64.zip",
        },
    ],
    hub: "https://github.com/earendil-works/pi/releases/latest",
};

pub(crate) struct Adapter;

impl super::ToolAdapter for Adapter {
    fn id(&self) -> crate::tool_registry::ToolId {
        crate::tool_registry::ToolId::Pi
    }

    fn prepare(
        &self,
        input: &super::PrepareInput<'_>,
    ) -> Result<Box<dyn super::PreparedChange>, AdapterFailure> {
        let models = input.credential.model_ids();
        prepare_catalog(
            input.home,
            &input.credential.origin,
            &input.credential.model_id,
            &models,
        )
        .map(|prepared| Box::new(prepared) as Box<dyn super::PreparedChange>)
    }

    fn prepare_legacy(
        &self,
        home: &Path,
        credential: &crate::tool_credentials::ToolCredential,
    ) -> Result<Box<dyn super::PreparedChange>, AdapterFailure> {
        prepare(home, &credential.origin, &credential.model_id)
            .map(|prepared| Box::new(prepared) as Box<dyn super::PreparedChange>)
    }

    fn recovery(&self) -> &'static dyn super::recovery::ToolRecovery {
        &Recovery
    }

    fn handoff(&self) -> super::Handoff {
        super::Handoff::Terminal(super::terminal_launch::TerminalHandoff::PLAIN)
    }

    fn env_vars(&self) -> &'static [&'static str] {
        &["PI_CODING_AGENT_DIR"]
    }

    fn legacy_paths(&self, home: &Path) -> Result<Vec<PathBuf>, AdapterFailure> {
        Ok(vec![
            home.join(".pi/agent/models.json"),
            home.join(".pi/agent/settings.json"),
        ])
    }

    fn install_guide(&self) -> Option<&'static super::InstallGuide> {
        Some(&INSTALL_GUIDE)
    }

    /// Pi 直连厂商，但在配置 `headers` 里写上了会话标记。
    fn supports_session_header(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ru043_pi_reapply_preserves_caps_and_restores_original_bytes() {
        let home = common::temporary_working_directory("pi-profile-reapply").unwrap();
        let path = home.join(".pi/agent/models.json");
        let settings_path = home.join(".pi/agent/settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = br#"{"providers":{"yeschoy":{"models":[{"id":"gpt-6-astra","api":"old-api","baseUrl":"https://old.invalid/v1","headers":{"Authorization":"synthetic-old-key"},"maxTokens":4096,"contextWindow":65536,"compat":{"supportsDeveloperRole":false}}]},"other":{"apiKey":"synthetic-other"}}}"#;
        let settings = br#"{"thinkingLevel":"low","futureSetting":true}"#;
        std::fs::write(&path, original).unwrap();
        std::fs::write(&settings_path, settings).unwrap();
        let mut prepared = prepare_catalog(
            &home,
            "https://yeschoy.com",
            "gpt-6-astra",
            &["gpt-6-astra".into()],
        )
        .unwrap();
        prepared.commit().unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let model = &value["providers"]["yeschoy"]["models"][0];
        assert_eq!(model["maxTokens"], 4096);
        assert_eq!(model["contextWindow"], 65536);
        assert_eq!(model["thinkingLevelMap"]["max"], "max");
        assert_eq!(model["compat"]["supportsDeveloperRole"], false);
        for key in ["api", "baseUrl", "headers"] {
            assert!(model.get(key).is_none());
        }
        assert_eq!(
            value["providers"]["yeschoy"]["baseUrl"],
            format!("{}/v1", prepared.origin)
        );
        assert_eq!(value["providers"]["other"]["apiKey"], "synthetic-other");
        let saved: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        assert_eq!(saved["thinkingLevel"], "low");
        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read(&settings_path).unwrap(), settings);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn each_model_compacts_at_three_quarters_of_its_window_but_not_below_272k() {
        let home = common::temporary_working_directory("pi-compaction").unwrap();
        let settings_path = home.join(".pi/agent/settings.json");
        std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
        let settings = br#"{"compaction":{"keepRecentTokens":30000,"modelOverrides":{"other/x":{"reserveTokens":1},"yeschoy/gpt-6-astra":{"keepRecentTokens":9}}}}"#;
        std::fs::write(&settings_path, settings).unwrap();
        let ids: Vec<String> = ["gpt-6-astra", "deepseek-v4-flash", "unknown/model"]
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        let mut prepared =
            prepare_catalog(&home, "https://yeschoy.com", "gpt-6-astra", &ids).unwrap();
        prepared.commit().unwrap();
        let models: Value =
            serde_json::from_slice(&std::fs::read(&prepared.models_path).unwrap()).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        let overrides = &saved["compaction"]["modelOverrides"];
        // GPT 统一 1M 窗口：750k 压缩，留 250k。
        assert_eq!(overrides["yeschoy/gpt-6-astra"]["reserveTokens"], 250_000);
        // 用户在同一条里写的别的项、别家的覆盖、全局设置都留着。
        assert_eq!(overrides["yeschoy/gpt-6-astra"]["keepRecentTokens"], 9);
        assert_eq!(overrides["other/x"]["reserveTokens"], 1);
        assert_eq!(saved["compaction"]["keepRecentTokens"], 30000);
        for model in models["providers"]["yeschoy"]["models"].as_array().unwrap() {
            let id = model["id"].as_str().unwrap();
            let entry = &overrides[format!("yeschoy/{id}")];
            match model["contextWindow"].as_u64() {
                Some(window) if window > 272_000 => {
                    let threshold = window - entry["reserveTokens"].as_u64().unwrap();
                    assert!(threshold >= 272_000 && threshold < window, "{id}");
                    assert_eq!(threshold, (window / 4 * 3).max(272_000), "{id}");
                }
                _ => assert!(entry.get("reserveTokens").is_none(), "{id}"),
            }
        }
        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(&settings_path).unwrap(), settings);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn ru042_pi_catalog_keeps_real_ids_and_accepts_registered_native_default() {
        let home = common::temporary_working_directory("pi-model-set").unwrap();
        let ids = vec!["model-a".into(), "供应商/model-b".into()];
        let mut prepared = prepare_catalog(&home, "https://yeschoy.com", "model-a", &ids).unwrap();
        prepared.commit().unwrap();
        let models: Value =
            serde_json::from_slice(&std::fs::read(&prepared.models_path).unwrap()).unwrap();
        assert_eq!(
            models["providers"]["yeschoy"]["baseUrl"],
            "https://yeschoy.com/v1"
        );
        assert_eq!(
            models["providers"]["yeschoy"]["models"][1]["id"],
            "供应商/model-b"
        );
        let mut settings: Value =
            serde_json::from_slice(&std::fs::read(&prepared.settings_path).unwrap()).unwrap();
        settings["defaultModel"] = json!("供应商/model-b");
        std::fs::write(
            &prepared.settings_path,
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        assert!(prepared.validate_existing().is_ok());
        assert!(prepared.validate_readback(true).is_err());
        settings["defaultModel"] = json!("not-enrolled");
        std::fs::write(
            &prepared.settings_path,
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        assert!(prepared.validate_existing().is_err());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn pi_existing_validation_is_read_only_and_checks_both_owned_files() {
        let directory = common::temporary_working_directory("pi-readonly").unwrap();
        let models_path = directory.join("models.json");
        let settings_path = directory.join("settings.json");
        let origin = "https://yeschoy.com";
        let model = "fixture-model";
        let helper = "synthetic-helper credential-helper pi";
        let models = render_models(None, origin, model, helper).unwrap();
        let settings = render_settings(Some(br#"{"theme":"keep"}"#), model, &models).unwrap();
        std::fs::write(&models_path, &models).unwrap();
        std::fs::write(&settings_path, &settings).unwrap();
        let prepared = Prepared {
            transaction: FileTransaction::stage_with_snapshot(
                models_path.clone(),
                Some(models.clone()),
                models.clone(),
            )
            .unwrap(),
            models_path: models_path.clone(),
            settings_path: settings_path.clone(),
            origin: origin.into(),
            model: model.into(),
            model_ids: vec![model.into()],
            helper: helper.into(),
        };
        assert!(prepared.validate_existing().is_ok());
        assert_eq!(std::fs::read(&models_path).unwrap(), models);
        assert_eq!(std::fs::read(&settings_path).unwrap(), settings);
        for (path, bytes) in [(&models_path, models), (&settings_path, settings)] {
            let changed = String::from_utf8(bytes.clone())
                .unwrap()
                .replace(model, "different-model");
            std::fs::write(path, &changed).unwrap();
            assert!(prepared.validate_existing().is_err());
            assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
            std::fs::write(path, bytes).unwrap();
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_vendor_that_wants_a_session_mark_gets_one_that_survives_reapplying() {
        let render = |existing: Option<&[u8]>, origin: &str| {
            let bytes = render_models(existing, origin, "glm-5", "helper").unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()["providers"]["yeschoy"].clone()
        };
        let first = render(None, "https://opencode.ai");
        let mark = first["headers"]["x-opencode-session"].as_str().unwrap();
        assert!(mark.starts_with("ses_") && mark.len() == 30, "{mark}");
        assert_eq!(first["baseUrl"], "https://opencode.ai/inference/go/v1");

        let existing = serde_json::to_vec(&serde_json::json!({
            "providers": {"yeschoy": {"headers": {"x-opencode-session": mark, "x-mine": "1"}}}
        }))
        .unwrap();
        let again = render(Some(&existing), "https://opencode.ai");
        assert_eq!(again["headers"]["x-opencode-session"], mark);
        assert_eq!(again["headers"]["x-mine"], "1");

        assert!(render(None, "https://relay.example.com")
            .get("headers")
            .is_none());
    }

    #[test]
    fn provider_merge_keeps_other_providers_and_has_no_literal_key() {
        let before = br#"{
          // existing user provider
          providers: { local: { baseUrl: 'http://127.0.0.1:11434/v1' } },
          future: true,
        }"#;
        let bytes = render_models(
            Some(before),
            "https://yeschoy.com",
            "glm-5.3",
            "'/Applications/野菜 API.app/client' credential-helper pi",
        )
        .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["future"], true);
        assert_eq!(
            value["providers"]["local"]["baseUrl"],
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(value["providers"]["yeschoy"]["models"][0]["id"], "glm-5.3");
        assert!(!String::from_utf8(bytes).unwrap().contains("sk-secret"));
    }
}
