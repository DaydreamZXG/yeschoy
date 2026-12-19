//! OpenCode：写 `~/.config/opencode/opencode.json`（已有 `opencode.jsonc` 时写它）。
//!
//! 只动我们自己的那一块：`provider.yeschoy` 和顶层 `model`。用户自己的其他
//! provider、主题、快捷键等一律原样保留。恢复时整份文件按接入前的字节还原
//! （由 `FileTransaction` / 连接恢复记录负责）。
//!
//! 密钥：`apiKey` 写的是**本地令牌**，请求先到 `opencode_bridge`，
//! 由桥从系统钥匙串取出真正的中转站 key 再转发。中转站 key 不落盘。
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::recovery::{remove_at, Legacy, LegacyOutcome};

use crate::{
    opencode_bridge::PROXY_BASE,
    tool_adapters::{
        common::{self, ConfigFailure, FileTransaction},
        AdapterFailure,
    },
};

pub(crate) const PROVIDER_ID: &str = "yeschoy";
/// OpenCode 认这个变量指的设置文件，不再读默认位置。只写在 rc 文件里的，
/// 从 Dock 启动时要靠登录 shell 才看得到，所以 `shell_environment` 必须问它。
pub(crate) const CONFIG_VARIABLE: &str = "OPENCODE_CONFIG";

pub struct Prepared {
    transaction: FileTransaction,
    path: PathBuf,
    model: String,
    model_ids: Vec<String>,
    local_token: String,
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

/// OpenCode 读取的全局配置目录。
pub(crate) fn config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("opencode")
}

/// 已有 `opencode.jsonc` 就写它（OpenCode 两个都认），否则写 `opencode.json`。
pub(crate) fn config_path(home: &Path) -> PathBuf {
    let directory = config_dir(home);
    let jsonc = directory.join("opencode.jsonc");
    let json = directory.join("opencode.json");
    if jsonc.is_file() && !json.exists() {
        jsonc
    } else {
        json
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

/// 型号条目里按型号目录填的项。
const PROFILE_FIELDS: [&str; 6] = [
    "name",
    "reasoning",
    "variants",
    "modalities",
    "attachment",
    "limit",
];

/// 自建的厂商 OpenCode 什么都不知道：思考档位得一档一档写出来才有得选，能看图
/// 得写明（不写它就不让发图），上下文长度不写它就不知道什么时候该压缩。
fn model_entry(id: &str) -> Value {
    let mut entry = serde_json::json!({ "name": id });
    let profile = crate::tool_model_profile::resolve_profile_with_aliases(id);
    let levels: Vec<&str> = match profile {
        Some(profile) => profile
            .reasoning_levels
            .iter()
            .map(String::as_str)
            .collect(),
        None => crate::tool_model_profile::fallback_reasoning_levels(id)
            .0
            .to_vec(),
    };
    if !levels.is_empty() {
        let variants: Map<String, Value> = levels
            .iter()
            .map(|level| {
                (
                    (*level).to_owned(),
                    serde_json::json!({ "reasoningEffort": level }),
                )
            })
            .collect();
        entry["reasoning"] = true.into();
        entry["variants"] = Value::Object(variants);
    }
    let Some(profile) = profile else {
        return entry;
    };
    if let Some(input) = &profile.input {
        let input: Vec<&str> = input
            .iter()
            .map(String::as_str)
            .filter(|kind| ["text", "image", "audio", "video", "pdf"].contains(kind))
            .collect();
        entry["attachment"] = input.contains(&"image").into();
        entry["modalities"] = serde_json::json!({ "input": input, "output": ["text"] });
    }
    if let (Some(context), Some(output)) = (
        profile.effective_context_window(),
        profile.max_output_tokens,
    ) {
        entry["limit"] = serde_json::json!({ "context": context, "output": output });
    }
    entry
}

/// 型号目录更新后，把我们那一家里每个型号按目录填的项改成新的。
fn refreshed(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut root = parse_document(Some(bytes)).ok()?;
    let provider = root.get_mut("provider")?.get_mut(PROVIDER_ID)?;
    if provider["options"]["baseURL"].as_str() != Some(PROXY_BASE) {
        return None;
    }
    let mut changed = false;
    for (id, entry) in provider.get_mut("models")?.as_object_mut()? {
        let fresh = model_entry(id);
        let Some(entry) = entry.as_object_mut() else {
            continue;
        };
        changed |=
            crate::tool_adapters::catalog_rules::replace_fields(entry, &fresh, &PROFILE_FIELDS);
    }
    let mut bytes = serde_json::to_vec_pretty(&root).ok()?;
    bytes.push(b'\n');
    changed.then_some(bytes)
}

pub(crate) fn render(
    existing: Option<&[u8]>,
    model: &str,
    model_ids: &[String],
    local_token: &str,
) -> Result<Vec<u8>, ()> {
    let mut root = parse_document(existing)?;
    let object = root.as_object_mut().ok_or(())?;
    object
        .entry("$schema")
        .or_insert_with(|| "https://opencode.ai/config.json".into());
    let providers = object
        .entry("provider")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(())?;
    let mut models = Map::new();
    for id in model_ids {
        models.insert(id.clone(), model_entry(id));
    }
    providers.insert(
        PROVIDER_ID.into(),
        serde_json::json!({
            "npm": "@ai-sdk/openai-compatible",
            "name": "野菜API",
            "options": { "baseURL": PROXY_BASE, "apiKey": local_token },
            "models": models,
        }),
    );
    object.insert("model".into(), format!("{PROVIDER_ID}/{model}").into());
    let mut bytes = serde_json::to_vec_pretty(&root).map_err(|_| ())?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) fn prepare_catalog(
    home: &Path,
    model: &str,
    model_ids: &[String],
    local_token: Option<&str>,
) -> Result<Prepared, AdapterFailure> {
    crate::tool_adapters::catalog_rules::validate_catalog(model, model_ids)?;
    // 用户用 OPENCODE_CONFIG 指到了别处：我们写的那份它不会读。
    if crate::shell_environment::is_set_anywhere(CONFIG_VARIABLE) {
        return Err(AdapterFailure::ExternalOverride);
    }
    let local_token = local_token
        .filter(|value| value.starts_with("ycg-") && value.len() == 68)
        .ok_or(AdapterFailure::SecureStorageUnavailable)?
        .to_owned();
    let path = config_path(home);
    let before = common::snapshot(&path)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_read_failed"))?;
    let after = render(before.as_deref(), model, model_ids, &local_token)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_parse_failed"))?;
    let transaction =
        FileTransaction::stage_with_snapshot(path.clone(), before, after).map_err(config_error)?;
    Ok(Prepared {
        transaction,
        path,
        model: model.to_owned(),
        model_ids: model_ids.to_vec(),
        local_token,
    })
}

/// 重启桌面助手后，OpenCode 若仍指着我们这座桥，就把桥重新起起来。
/// 只看 OpenCode 自己的配置：用户已经换走了，就不占端口。
pub async fn resume_if_configured() {
    let Some(credential) = configured_credential() else {
        return;
    };
    let bridge = crate::opencode_bridge::global();
    match bridge.start(credential).await {
        Ok(_) => {}
        Err(crate::local_bridge::BridgeFailure::PortBusy) => {
            crate::local_bridge::retry_while_port_busy(
                bridge.clone(),
                "opencode_bridge",
                configured_credential,
            );
        }
        Err(error) => log::warn!("opencode_bridge stage=resume_start_failed reason={error:?}"),
    }
}

/// 存着的凭据，前提是它的设置还指向本机桥。
fn configured_credential() -> Option<crate::tool_credentials::ToolCredential> {
    let credential = crate::tool_credentials::load("opencode").ok()?;
    let home = crate::platform::user_home()?;
    let bytes = std::fs::read(config_path(&home)).ok()?;
    points_at_our_bridge(&bytes).then_some(credential)
}

/// 当前选中的模型是不是我们的 provider，且它还指着本地桥。
pub(crate) fn points_at_our_bridge(bytes: &[u8]) -> bool {
    parse_document(Some(bytes)).is_ok_and(|value| {
        value["model"]
            .as_str()
            .is_some_and(|model| model.starts_with(&format!("{PROVIDER_ID}/")))
            && value["provider"][PROVIDER_ID]["options"]["baseURL"].as_str() == Some(PROXY_BASE)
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
        let failed = AdapterFailure::ConfigurationFailed("configuration_readback_failed");
        let bytes = common::snapshot(&self.path)
            .map_err(|_| failed)?
            .ok_or(failed)?;
        let value = parse_document(Some(&bytes)).map_err(|_| failed)?;
        let provider = &value["provider"][PROVIDER_ID];
        let listed: Vec<String> = provider["models"]
            .as_object()
            .map(|models| models.keys().cloned().collect())
            .unwrap_or_default();
        let mut expected = self.model_ids.clone();
        expected.sort();
        let mut actual = listed.clone();
        actual.sort();
        let default = value["model"]
            .as_str()
            .and_then(|model| model.strip_prefix(&format!("{PROVIDER_ID}/")));
        let correct = provider["options"]["baseURL"].as_str() == Some(PROXY_BASE)
            && provider["options"]["apiKey"].as_str() == Some(self.local_token.as_str())
            && provider["npm"].as_str() == Some("@ai-sdk/openai-compatible")
            && actual == expected
            && crate::tool_adapters::catalog_rules::default_matches(
                default,
                &self.model,
                &self.model_ids,
                strict_default,
            );
        if correct {
            Ok(())
        } else {
            Err(failed)
        }
    }

    pub(crate) fn rollback(&mut self) -> Result<(), AdapterFailure> {
        self.transaction.rollback().map_err(config_error)
    }
}

/// 还原引擎向 OpenCode 要的东西（见 `recovery`）。
pub(crate) struct Recovery;

impl super::recovery::ToolRecovery for Recovery {
    fn refreshed(&self, _path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
        refreshed(bytes)
    }

    /// 只拿走我们自己那块：指向本地转发的 `provider.yeschoy`，以及仍然选着它的顶层
    /// `model`。用户后来自己加的东西原样留下。
    fn legacy_clean(&self, _legacy: &Legacy, value: &mut Value) -> Result<LegacyOutcome, ()> {
        if value["provider"]["yeschoy"]["options"]["baseURL"] == PROXY_BASE {
            remove_at(value, &["provider", "yeschoy"]);
        }
        if value["model"]
            .as_str()
            .is_some_and(|model| model.starts_with("yeschoy/"))
        {
            remove_at(value, &["model"]);
        }
        Ok(LegacyOutcome::Edited)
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

static RUNTIME: super::GlobalBridgeRuntime = super::GlobalBridgeRuntime {
    port: 15732,
    needs_shell: false,
    bridge: crate::opencode_bridge::global,
    resume: || Box::pin(resume_if_configured()),
};

static INSTALL_GUIDE: super::InstallGuide =
    super::InstallGuide::hub("https://opencode.ai/download");

pub(crate) struct Adapter;

impl super::ToolAdapter for Adapter {
    fn id(&self) -> crate::tool_registry::ToolId {
        crate::tool_registry::ToolId::Opencode
    }

    fn prepare(
        &self,
        input: &super::PrepareInput<'_>,
    ) -> Result<Box<dyn super::PreparedChange>, AdapterFailure> {
        let models = input.credential.model_ids();
        // 只写本地令牌：中转站 key 留在钥匙串里，由 opencode_bridge 转发时取。
        prepare_catalog(
            input.home,
            &input.credential.model_id,
            &models,
            input.credential.local_gateway_token.as_deref(),
        )
        .map(|prepared| Box::new(prepared) as Box<dyn super::PreparedChange>)
    }

    fn prepare_legacy(
        &self,
        home: &Path,
        credential: &crate::tool_credentials::ToolCredential,
    ) -> Result<Box<dyn super::PreparedChange>, AdapterFailure> {
        prepare_catalog(
            home,
            &credential.model_id,
            std::slice::from_ref(&credential.model_id),
            credential.local_gateway_token.as_deref(),
        )
        .map(|prepared| Box::new(prepared) as Box<dyn super::PreparedChange>)
    }

    fn recovery(&self) -> &'static dyn super::recovery::ToolRecovery {
        &Recovery
    }

    fn runtime(&self) -> Option<&'static dyn super::LocalRuntime> {
        Some(&RUNTIME)
    }

    fn handoff(&self) -> super::Handoff {
        super::Handoff::Terminal(super::terminal_launch::TerminalHandoff::PLAIN)
    }

    fn env_vars(&self) -> &'static [&'static str] {
        &[CONFIG_VARIABLE]
    }

    fn install_guide(&self) -> Option<&'static super::InstallGuide> {
        Some(&INSTALL_GUIDE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> String {
        format!("ycg-{}", "a".repeat(64))
    }

    #[test]
    fn gpt6_offers_ultra_and_older_gpt_does_not() {
        let gpt6 = model_entry("gpt-6-astra");
        assert_eq!(gpt6["variants"]["ultra"]["reasoningEffort"], "ultra");
        assert_eq!(gpt6["variants"]["max"]["reasoningEffort"], "max");
        let future = model_entry("gpt-7-nova");
        assert_eq!(future["variants"]["ultra"]["reasoningEffort"], "ultra");
        assert!(model_entry("gpt-5.5")["variants"].get("ultra").is_none());
    }

    #[test]
    fn merge_keeps_user_settings_and_writes_no_relay_key() {
        let before = br#"{
          // user settings
          theme: 'tokyonight',
          provider: { ollama: { npm: '@ai-sdk/openai-compatible', options: { baseURL: 'http://127.0.0.1:11434/v1' } } },
        }"#;
        let bytes = render(
            Some(before),
            "glm-5.3",
            &["glm-5.3".into(), "kimi-k3".into()],
            &token(),
        )
        .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["theme"], "tokyonight");
        assert_eq!(
            value["provider"]["ollama"]["options"]["baseURL"],
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            value["provider"]["yeschoy"]["options"]["baseURL"],
            PROXY_BASE
        );
        assert_eq!(value["model"], "yeschoy/glm-5.3");
        let kimi = &value["provider"]["yeschoy"]["models"]["kimi-k3"];
        assert_eq!(kimi["reasoning"], true);
        assert_eq!(kimi["variants"]["max"]["reasoningEffort"], "max");
        assert!(kimi["variants"].get("none").is_none());
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("sk-"), "relay key must never be written");
    }

    #[test]
    fn apply_then_rollback_restores_original_bytes() {
        let home = common::temporary_working_directory("opencode-apply").unwrap();
        let path = config_dir(&home).join("opencode.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = b"{\"theme\":\"keep\"}";
        std::fs::write(&path, original).unwrap();
        let ids = vec!["model-a".to_string(), "供应商/model-b".to_string()];
        let mut prepared = prepare_catalog(&home, "model-a", &ids, Some(&token())).unwrap();
        prepared.commit().unwrap();
        assert!(prepared.validate_existing().is_ok());
        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn resume_only_when_still_selected() {
        let ours = render(None, "m", &["m".into()], &token()).unwrap();
        assert!(points_at_our_bridge(&ours));
        let mut switched: Value = serde_json::from_slice(&ours).unwrap();
        switched["model"] = "anthropic/claude".into();
        assert!(!points_at_our_bridge(
            &serde_json::to_vec(&switched).unwrap()
        ));
    }

    #[test]
    fn missing_local_token_is_refused() {
        let home = common::temporary_working_directory("opencode-token").unwrap();
        assert!(matches!(
            prepare_catalog(&home, "m", &["m".into()], None),
            Err(AdapterFailure::SecureStorageUnavailable)
        ));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn prefers_existing_jsonc() {
        let home = common::temporary_working_directory("opencode-jsonc").unwrap();
        std::fs::create_dir_all(config_dir(&home)).unwrap();
        std::fs::write(config_dir(&home).join("opencode.jsonc"), b"{}").unwrap();
        assert!(config_path(&home).ends_with("opencode.jsonc"));
        std::fs::remove_dir_all(home).unwrap();
    }
}
