//! ZCode（智谱的桌面编程助手）：只改 `~/.zcode/v2/provider_config.json`。
//!
//! ZCode 每秒检查一次这个文件，存好就生效，不用重启。我们按「自定义供应商」
//! 写：一把密钥一家（`yeschoy`、`yeschoy-2`……），型号能力写在
//! `providerModelRules` 里，再把默认型号指到这次挑的那个。别家的供应商、
//! 用户自己的型号设置都不碰。文件里的格式见
//! <https://zcode.z.ai/cn/docs/configuration>。
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::recovery::{Legacy, LegacyOutcome};
use crate::{
    tool_adapters::{
        common::{self, ConfigFailure, FileTransaction},
        AdapterFailure,
    },
    tool_credentials::ToolCredential,
    tool_model_profile,
};

/// 我们那几家的 `providerId` 都以它开头：`yeschoy`、`yeschoy-2`……
pub(crate) const PROVIDER_PREFIX: &str = "yeschoy";
/// ZCode 型号列表里显示的供应商名，也用来认出哪几家是我们写的。
pub(crate) const PROVIDER_NAME: &str = "YesChoy";
const API_TYPE: &str = "openai-chat-completions";

pub(crate) fn config_dir(home: &Path) -> PathBuf {
    home.join(".zcode").join("v2")
}

pub(crate) fn config_path(home: &Path) -> PathBuf {
    config_dir(home).join("provider_config.json")
}

pub(crate) fn is_config_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "provider_config.json")
        && path
            .parent()
            .filter(|dir| dir.file_name().is_some_and(|name| name == "v2"))
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|name| name == ".zcode")
}

fn is_owned_id(id: &str) -> bool {
    id == PROVIDER_PREFIX
        || id
            .strip_prefix(PROVIDER_PREFIX)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|n| n.parse::<u32>().is_ok())
}

/// 一个方案一家，名字后面带上方案名，ZCode 里才分得清哪家是哪个方案。
fn provider_name(group: Option<&str>) -> String {
    // default 是站点的标准分组，内部名给人看没意思，就只叫 YesChoy。
    match group
        .map(str::trim)
        .filter(|g| !g.is_empty() && *g != "default")
    {
        Some(group) => format!("{PROVIDER_NAME} · {group}"),
        None => PROVIDER_NAME.to_owned(),
    }
}

fn is_owned_name(name: &str) -> bool {
    name == PROVIDER_NAME
        || name
            .strip_prefix(PROVIDER_NAME)
            .is_some_and(|rest| rest.starts_with(" · "))
}

pub(crate) fn is_owned_provider(rule: &Value) -> bool {
    rule["providerName"].as_str().is_some_and(is_owned_name)
        && rule["providerId"].as_str().is_some_and(is_owned_id)
}

pub struct Prepared {
    transaction: FileTransaction,
    path: PathBuf,
    expected: Vec<Value>,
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

/// 每一档发给站点的写法，跟本机转发给 OpenCode 这些改的一样（DeepSeek 关思考
/// 要 `thinking.disabled`，别家只认 `reasoning_effort`）。ZCode 只认 CEL：
/// 一档一个三元式，JSON 本身就是合法的 CEL 字面量。
fn reasoning_map(id: &str, levels: &[String]) -> String {
    levels.iter().rev().fold("{}".to_owned(), |rest, level| {
        let mut body = json!({});
        tool_model_profile::apply_chat_effort(&mut body, id, level);
        format!(
            "reasoningLevel == {} ? {} : {rest}",
            Value::from(level.as_str()),
            body
        )
    })
}

/// 按型号目录填的能力。目录里没有的型号什么都不写，交给 ZCode 自己的规则。
fn model_config(id: &str) -> Value {
    let Some(profile) = tool_model_profile::profile(id) else {
        return json!({});
    };
    let mut properties = Map::new();
    if let Some(value) = profile.effective_context_window() {
        properties.insert("contextWindow".into(), value.into());
    }
    if let Some(input) = &profile.input {
        properties.insert(
            "inputFormat".into(),
            json!({"supportsImage": input.iter().any(|item| item == "image")}),
        );
    }
    if let Some(value) = profile.tool_use {
        properties.insert("supportsToolCall".into(), value.into());
    }
    let mut options = Map::new();
    if let Some(value) = profile.max_output_tokens {
        options.insert("maxOutputTokens".into(), json!({"max": value}));
    }
    // 不写的话 ZCode 对自定义型号给「开 / 关」两档，还会把好几种思考参数一起发，
    // 不认这些参数的上游会直接报错。
    options.insert(
        "reasoningLevel".into(),
        if profile.reasoning_levels.is_empty() {
            json!({"values": ["disabled"], "map": "{}"})
        } else {
            json!({
                "values": profile.reasoning_levels,
                "map": reasoning_map(id, &profile.reasoning_levels),
            })
        },
    );
    let mut config = Map::new();
    if !properties.is_empty() {
        config.insert("properties".into(), Value::Object(properties));
    }
    config.insert("optionSpecs".into(), Value::Object(options));
    Value::Object(config)
}

/// ZCode 只认带思考档位的默认型号，没带就当没设，退回列表里第一家的第一个型号。
fn default_level(model_id: &str, config: &Value) -> Option<String> {
    let values: Vec<&str> = config["optionSpecs"]["reasoningLevel"]["values"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    // 各应用共用一套默认档位规则（GPT 一律 xhigh，其余比最高档低一档）。
    if let Some(want) = tool_model_profile::preferred_default_effort(model_id) {
        if values.contains(&want) {
            return Some(want.to_owned());
        }
    }
    ["medium", "high"]
        .into_iter()
        .find(|want| values.contains(want))
        .or_else(|| {
            values
                .iter()
                .copied()
                .find(|v| !matches!(*v, "none" | "disabled"))
        })
        .or_else(|| values.first().copied())
        .map(str::to_owned)
}

fn model_rule(provider_id: &str, model_id: &str) -> Value {
    json!({"providerId": provider_id, "modelId": model_id, "config": model_config(model_id)})
}

/// 一把密钥一家：每个价格方案各有一把。
fn owned_providers(base_url: &str, credential: &ToolCredential) -> Result<Vec<Value>, ()> {
    let mut groups: Vec<(String, Option<&str>, Vec<String>)> = Vec::new();
    for id in credential.model_ids() {
        let route = credential.resolve_model(&id).map_err(|_| ())?;
        let key = route.upstream_key().to_owned();
        let group = credential
            .models
            .iter()
            .find(|r| r.model_id == id)
            .map(|r| r.billing_group.as_str());
        match groups.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, _, models)) => models.push(id),
            None => groups.push((key, group, vec![id])),
        }
    }
    Ok(groups
        .into_iter()
        .map(|(key, group, models)| {
            json!({
                "providerId": PROVIDER_PREFIX,
                "providerName": provider_name(group),
                "config": {
                    "group": "standard-personal",
                    "access": {"type": "api-key", "apiKey": key},
                    "api": {"type": API_TYPE, "baseUrl": base_url},
                    "personalModelIds": models,
                },
            })
        })
        .collect())
}

/// 先沿用我们那几家原来的 id，再按 `yeschoy`、`yeschoy-2`……往下取，跳过用户
/// 自己那几家占着的。id 不变，ZCode 里记着的默认型号、排序就不会丢。
fn assign_ids(owned: &mut [Value], kept: Vec<String>, rules: &[Value]) {
    let taken: Vec<&str> = rules
        .iter()
        .filter_map(|rule| rule["providerId"].as_str())
        .collect();
    let fresh = (1u32..).map(|n| {
        if n == 1 {
            PROVIDER_PREFIX.to_owned()
        } else {
            format!("{PROVIDER_PREFIX}-{n}")
        }
    });
    let mut used: Vec<String> = Vec::new();
    let mut candidates = kept.into_iter().chain(fresh);
    for provider in owned {
        let id = candidates
            .by_ref()
            .find(|id| !taken.contains(&id.as_str()) && !used.contains(id))
            .unwrap_or_default();
        used.push(id.clone());
        provider["providerId"] = id.into();
    }
}

fn parse(existing: Option<&[u8]>) -> Result<Value, ()> {
    let root = match existing {
        None | Some([]) => json!({"schemaVersion": 1, "config": {}}),
        Some(bytes) => serde_json::from_slice::<Value>(bytes).map_err(|_| ())?,
    };
    root.get("config")
        .is_some_and(Value::is_object)
        .then_some(root)
        .ok_or(())
}

/// 拿到 `config` 下某一列规则，没有就建一个空的。
fn rules_at<'a>(
    config: &'a mut Map<String, Value>,
    group: &str,
    list: &str,
) -> Result<&'a mut Vec<Value>, ()> {
    config
        .entry(group)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(())?
        .entry(list)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or(())
}

fn owned_ids(rules: &[Value]) -> Vec<String> {
    rules
        .iter()
        .filter(|rule| is_owned_provider(rule))
        .filter_map(|rule| rule["providerId"].as_str().map(str::to_owned))
        .collect()
}

fn render(
    existing: Option<&[u8]>,
    credential: &ToolCredential,
    owned: &mut [Value],
) -> Result<Vec<u8>, ()> {
    let mut root = parse(existing)?;
    let config = root["config"].as_object_mut().ok_or(())?;
    let rules = rules_at(config, "providerConfigRules", "providerRules")?;
    let old = owned_ids(rules);
    rules.retain(|rule| !is_owned_provider(rule));
    assign_ids(owned, old.clone(), rules);
    for (index, provider) in owned.iter().enumerate() {
        rules.insert(index, provider.clone());
    }
    let ids: Vec<String> = old
        .into_iter()
        .chain(
            owned
                .iter()
                .filter_map(|p| p["providerId"].as_str().map(str::to_owned)),
        )
        .collect();
    let ours = |rule: &Value| {
        rule["providerId"]
            .as_str()
            .is_some_and(|id| ids.iter().any(|o| o == id))
    };
    // 同一个型号不能同时出现在智能和手动两列里，否则 ZCode 整份个人配置都不认。
    rules_at(config, "modelConfigRules", "manualProviderModelRules")?.retain(|rule| !ours(rule));
    let models = rules_at(config, "modelConfigRules", "providerModelRules")?;
    models.retain(|rule| !ours(rule));
    let mut selected = None;
    for provider in owned.iter() {
        let provider_id = provider["providerId"].as_str().unwrap_or_default();
        for model in provider["config"]["personalModelIds"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let model_id = model.as_str().unwrap_or_default();
            let rule = model_rule(provider_id, model_id);
            if model_id == credential.model_id {
                selected = default_level(model_id, &rule["config"]).map(|level| {
                    json!({
                        "providerId": provider_id,
                        "modelId": model_id,
                        "options": {"reasoningLevel": level},
                    })
                });
            }
            models.push(rule);
        }
    }
    match selected {
        Some(selection) => {
            config.insert("defaultModelSelection".into(), selection);
        }
        // 型号目录里没有这个型号，给不出 ZCode 认的档位；指着我们旧型号的默认就不留了。
        None => {
            if config.get("defaultModelSelection").is_some_and(ours) {
                config.remove("defaultModelSelection");
            }
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&root).map_err(|_| ())?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) fn prepare(
    home: &Path,
    credential: &ToolCredential,
) -> Result<Prepared, AdapterFailure> {
    let path = config_path(home);
    let before = common::snapshot(&path)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_read_failed"))?;
    let base_url = crate::provider_presets::openai_base(&credential.origin);
    let mut expected = owned_providers(&base_url, credential)
        .map_err(|_| AdapterFailure::ConfigurationFailed("invalid_request"))?;
    let after = render(before.as_deref(), credential, &mut expected)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_parse_failed"))?;
    let transaction =
        FileTransaction::stage_with_snapshot(path.clone(), before, after).map_err(config_error)?;
    Ok(Prepared {
        transaction,
        path,
        expected,
    })
}

/// 我们写的那几家都还在：id、接口、密钥一样，型号一个不少。
fn providers_present(expected: &[Value], root: &Value) -> bool {
    let Some(rules) = root["config"]["providerConfigRules"]["providerRules"].as_array() else {
        return false;
    };
    expected.iter().all(|want| {
        rules.iter().any(|have| {
            have["providerId"] == want["providerId"]
                && have["config"]["api"]["type"] == want["config"]["api"]["type"]
                && have["config"]["api"]["baseUrl"] == want["config"]["api"]["baseUrl"]
                && have["config"]["access"]["apiKey"] == want["config"]["access"]["apiKey"]
                && have["config"]["personalModelIds"]
                    .as_array()
                    .zip(want["config"]["personalModelIds"].as_array())
                    .is_some_and(|(h, w)| w.iter().all(|m| h.contains(m)))
        })
    })
}

/// ZCode 读到合法的文件会重新整理一遍，字节对不上不等于被别人改过：看我们写的
/// 那几家还在不在。
fn still_ours(path: &Path, ours: &[u8], now: &[u8]) -> Option<bool> {
    if !is_config_file(path) {
        return None;
    }
    let ours: Value = serde_json::from_slice(ours).ok()?;
    let expected: Vec<Value> = ours["config"]["providerConfigRules"]["providerRules"]
        .as_array()?
        .iter()
        .filter(|rule| is_owned_provider(rule))
        .cloned()
        .collect();
    if expected.is_empty() {
        return None;
    }
    let ids = owned_ids(&expected);
    let rules = |root: &Value| -> Vec<Value> {
        root["config"]["modelConfigRules"]["providerModelRules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|rule| {
                rule["providerId"]
                    .as_str()
                    .is_some_and(|id| ids.iter().any(|o| o == id))
            })
            .cloned()
            .collect()
    };
    let written = rules(&ours);
    Some(serde_json::from_slice::<Value>(now).is_ok_and(|now| {
        let current = rules(&now);
        // 用户在 ZCode 里改过哪个型号的设置，就不算我们的了，刷新也不去盖它。
        providers_present(&expected, &now)
            && written.iter().all(|want| {
                current.iter().any(|have| {
                    have["providerId"] == want["providerId"]
                        && have["modelId"] == want["modelId"]
                        && contains(&have["config"], &want["config"])
                })
            })
    }))
}

/// `now` 里有 `need` 写的每一项、值也一样；ZCode 补上的默认值不算改动。
fn contains(now: &Value, need: &Value) -> bool {
    match (now, need) {
        (Value::Object(now), Value::Object(need)) => need
            .iter()
            .all(|(key, value)| now.get(key).is_some_and(|have| contains(have, value))),
        (now, need) => now == need,
    }
}

impl Prepared {
    pub(crate) fn changes(&self) -> &[common::FileChange] {
        self.transaction.changes()
    }

    pub(crate) fn commit(&mut self) -> Result<(), AdapterFailure> {
        // ZCode 只从这个文件读密钥，跟 WorkBuddy 一样是明文。
        let _ = common::narrow_third_party_file(&self.path);
        self.transaction.commit().map_err(config_error)?;
        self.validate_existing()
    }

    /// ZCode 会把合法的文件重新整理一遍，所以只核对我们写的那几项还在。
    pub(crate) fn validate_existing(&self) -> Result<(), AdapterFailure> {
        let failed = AdapterFailure::ConfigurationFailed("configuration_readback_failed");
        let bytes = common::snapshot(&self.path)
            .map_err(|_| failed)?
            .ok_or(failed)?;
        let root: Value = serde_json::from_slice(&bytes).map_err(|_| failed)?;
        let present = providers_present(&self.expected, &root);
        present.then_some(()).ok_or(failed)
    }

    pub(crate) fn rollback(&mut self) -> Result<(), AdapterFailure> {
        self.transaction.rollback().map_err(config_error)
    }
}

/// 型号目录更新后，我们那几家的型号按新目录改能力（看图、思考档位、上下文长度）。
fn refreshed(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut root: Value = serde_json::from_slice(bytes).ok()?;
    let ids = owned_ids(root["config"]["providerConfigRules"]["providerRules"].as_array()?);
    let mut changed = false;
    for rule in root["config"]["modelConfigRules"]["providerModelRules"].as_array_mut()? {
        let ours = rule["providerId"]
            .as_str()
            .is_some_and(|id| ids.iter().any(|o| o == id));
        let Some(model) = rule["modelId"].as_str().filter(|_| ours).map(str::to_owned) else {
            continue;
        };
        let fresh = model_config(&model);
        if rule["config"] != fresh {
            rule["config"] = fresh;
            changed = true;
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&root).ok()?;
    bytes.push(b'\n');
    changed.then_some(bytes)
}

/// 去掉我们那几家，以及挂在它们名下的型号规则；默认型号还指着它们就一起去掉。
fn without_ours(root: &mut Value) {
    let Some(config) = root.get_mut("config").and_then(Value::as_object_mut) else {
        return;
    };
    let ids = config
        .get("providerConfigRules")
        .and_then(|rules| rules["providerRules"].as_array())
        .map(|rules| owned_ids(rules))
        .unwrap_or_default();
    if let Some(rules) = config
        .get_mut("providerConfigRules")
        .and_then(|rules| rules.get_mut("providerRules"))
        .and_then(Value::as_array_mut)
    {
        rules.retain(|rule| !is_owned_provider(rule));
    }
    let ours = |rule: &Value| {
        rule["providerId"]
            .as_str()
            .is_some_and(|id| ids.iter().any(|o| o == id))
    };
    for list in ["providerModelRules", "manualProviderModelRules"] {
        if let Some(rules) = config
            .get_mut("modelConfigRules")
            .and_then(|rules| rules.get_mut(list))
            .and_then(Value::as_array_mut)
        {
            rules.retain(|rule| !ours(rule));
        }
    }
    if config.get("defaultModelSelection").is_some_and(ours) {
        config.remove("defaultModelSelection");
    }
    if let Some(order) = config
        .get_mut("providerOrder")
        .and_then(Value::as_array_mut)
    {
        order.retain(|id| !id.as_str().is_some_and(|id| ids.iter().any(|o| o == id)));
    }
}

/// 断开时的收尾。ZCode 会重新整理文件、往我们那几家里补默认值，通用的三方合并
/// 会把这些当成用户改的留下，连同密钥。所以这个文件按「现在的样子去掉我们的」
/// 来还：用户后来加的供应商、改的设置都留着；接入前默认型号是别家的就放回去。
fn settle_restored(
    path: &Path,
    before: &Value,
    now: &Value,
    restored: &mut Value,
    preserved: &mut bool,
) {
    if !is_config_file(path) || !now["config"].is_object() {
        return;
    }
    let mut result = now.clone();
    without_ours(&mut result);
    let mut original = before.clone();
    without_ours(&mut original);
    let config = result["config"].as_object_mut().expect("checked above");
    if !config.contains_key("defaultModelSelection") {
        if let Some(selection) = original["config"].get("defaultModelSelection") {
            config.insert("defaultModelSelection".into(), selection.clone());
        }
    }
    *preserved |= result != original;
    *restored = result;
}

/// 还原引擎向 ZCode 要的东西（见 `recovery`）。
pub(crate) struct Recovery;

impl super::recovery::ToolRecovery for Recovery {
    fn still_ours(&self, path: &Path, ours: &[u8], now: &[u8]) -> Option<bool> {
        still_ours(path, ours, now)
    }

    fn refreshed(&self, _path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
        refreshed(bytes)
    }

    fn settle(&self, merge: &super::recovery::Merge, restored: &mut Value, preserved: &mut bool) {
        settle_restored(merge.path, merge.before, merge.now, restored, preserved);
    }

    fn legacy_clean(&self, _legacy: &Legacy, value: &mut Value) -> Result<LegacyOutcome, ()> {
        without_ours(value);
        Ok(LegacyOutcome::Edited)
    }
}

pub(crate) const DESKTOP: crate::desktop_app_discovery_core::DesktopSpec =
    crate::desktop_app_discovery_core::DesktopSpec {
        tool: crate::tool_registry::ToolId::Zcode,
        primary_v1: false,
        requires_reload: false,
        loopback_no_proxy: false,
        macos_app_names: &["ZCode.app"],
        macos_extra_bundle_ids: &[],
        windows: crate::desktop_app_discovery_core::WindowsDesktopSpec {
            executables: &["zcode.exe"],
            picker_filter: "ZCode.exe",
            app_paths_names: &["ZCode.exe"],
            relative_executables: &["ZCode.exe", "ZCode\\ZCode.exe"],
            local_app_data_paths: &["Programs\\ZCode\\ZCode.exe", "ZCode\\ZCode.exe"],
            program_files_paths: &["ZCode\\ZCode.exe"],
            protocol_schemes: &[],
            package_names: &["zcode", "dev.zcode.app"],
            matches_file_identity: |product, company, _| {
                product == "zcode" && (company.is_empty() || company.contains("zcode"))
            },
            matches_registered_name: |name, compact_publisher, _| {
                name == "zcode"
                    && (compact_publisher.is_empty() || compact_publisher.contains("zcode"))
            },
        },
        linux: Some(crate::desktop_app_discovery_core::LinuxDesktopSpec {
            fixed_paths: &["/opt/ZCode/zcode"],
            matches_filename: |lower| {
                lower == "zcode" || (lower.starts_with("zcode") && lower.ends_with(".appimage"))
            },
        }),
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

static INSTALL_GUIDE: super::InstallGuide =
    super::InstallGuide::hub("https://zcode.z.ai/cn/docs/install");

pub(crate) struct Adapter;

impl super::ToolAdapter for Adapter {
    fn id(&self) -> crate::tool_registry::ToolId {
        crate::tool_registry::ToolId::Zcode
    }

    fn prepare(
        &self,
        input: &super::PrepareInput<'_>,
    ) -> Result<Box<dyn super::PreparedChange>, AdapterFailure> {
        prepare(input.home, input.credential)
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

    fn install_guide(&self) -> Option<&'static super::InstallGuide> {
        Some(&INSTALL_GUIDE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_credentials::ToolModelRoute;

    fn credential() -> ToolCredential {
        let routes = [
            ("glm-5.3-flash", "a"),
            ("deepseek-v4-flash", "a"),
            ("gpt-6.2-sol", "b"),
        ]
        .into_iter()
        .map(|(id, group)| ToolModelRoute {
            model_id: id.into(),
            billing_group: format!("group-{group}"),
            api_key: format!("synthetic-zcode-key-{group}"),
            origin: "https://yeschoy.us".into(),
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
        })
        .collect::<Vec<_>>();
        ToolCredential {
            pasted_key: false,
            api_key: routes[2].api_key.clone(),
            origin: "https://yeschoy.us".into(),
            model_id: routes[2].model_id.clone(),
            local_gateway_token: None,
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
            models: routes,
        }
    }

    fn users_file() -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "config": {
                "providerConfigRules": {"providerRules": [{
                    "providerId": "mine", "providerName": "Mine",
                    "config": {"group": "standard-personal",
                        "access": {"type": "api-key", "apiKey": "keep"},
                        "api": {"type": "anthropic-messages", "baseUrl": "https://api.example.com"},
                        "personalModelIds": ["m"]}
                }]},
                "modelConfigRules": {
                    "providerModelRules": [{"providerId": "mine", "modelId": "m", "config": {"properties": {"contextWindow": 1}}}],
                    "manualProviderModelRules": []
                },
                "defaultModelSelection": {"providerId": "mine", "modelId": "m"}
            }
        }))
        .unwrap()
    }

    fn written(existing: Option<&[u8]>) -> Value {
        let mut owned = owned_providers("https://yeschoy.us/v1", &credential()).unwrap();
        serde_json::from_slice(&render(existing, &credential(), &mut owned).unwrap()).unwrap()
    }

    #[test]
    fn one_provider_per_key_ahead_of_the_users_own() {
        let root = written(Some(&users_file()));
        let config = &root["config"];
        let rules = config["providerConfigRules"]["providerRules"]
            .as_array()
            .unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0]["providerId"], "yeschoy");
        assert_eq!(
            rules[0]["config"]["api"]["baseUrl"],
            "https://yeschoy.us/v1"
        );
        assert_eq!(rules[0]["config"]["api"]["type"], "openai-chat-completions");
        assert_eq!(
            rules[0]["config"]["access"]["apiKey"],
            "synthetic-zcode-key-a"
        );
        assert_eq!(
            rules[0]["config"]["personalModelIds"],
            json!(["glm-5.3-flash", "deepseek-v4-flash"])
        );
        assert_eq!(rules[1]["providerId"], "yeschoy-2");
        assert_eq!(
            rules[1]["config"]["access"]["apiKey"],
            "synthetic-zcode-key-b"
        );
        assert_eq!(rules[2]["config"]["access"]["apiKey"], "keep");
        assert_eq!(
            config["defaultModelSelection"],
            json!({"providerId": "yeschoy-2", "modelId": "gpt-6.2-sol",
                "options": {"reasoningLevel": "xhigh"}})
        );
        assert_eq!(rules[0]["providerName"], "YesChoy · group-a");
        assert_eq!(rules[1]["providerName"], "YesChoy · group-b");
        assert_eq!(provider_name(Some("default")), "YesChoy");
        assert!(is_owned_provider(&rules[0]));
        assert!(is_owned_provider(
            &json!({"providerId": "yeschoy", "providerName": "YesChoy"})
        ));
        assert!(!is_owned_provider(
            &json!({"providerId": "yeschoy", "providerName": "YesChoyX"})
        ));
        assert!(!is_owned_provider(&rules[2]));
        let models = config["modelConfigRules"]["providerModelRules"]
            .as_array()
            .unwrap();
        assert_eq!(models.len(), 4);
        assert_eq!(models[0]["providerId"], "mine");
    }

    #[test]
    fn an_uncatalogued_model_drops_our_old_default() {
        let mut credential = credential();
        credential.model_id = "not-in-the-catalog".into();
        credential.models[2].model_id = "not-in-the-catalog".into();
        let before = serde_json::to_vec(&written(None)).unwrap();
        let mut owned = owned_providers("https://yeschoy.us/v1", &credential).unwrap();
        let root: Value =
            serde_json::from_slice(&render(Some(&before), &credential, &mut owned).unwrap())
                .unwrap();
        assert!(root["config"].get("defaultModelSelection").is_none());
        let mut owned = owned_providers("https://yeschoy.us/v1", &credential).unwrap();
        let root: Value =
            serde_json::from_slice(&render(Some(&users_file()), &credential, &mut owned).unwrap())
                .unwrap();
        assert_eq!(
            root["config"]["defaultModelSelection"],
            json!({"providerId": "mine", "modelId": "m"})
        );
    }

    #[test]
    fn starts_a_file_zcode_accepts_when_there_is_none() {
        let root = written(None);
        assert_eq!(root["schemaVersion"], 1);
        assert!(root["config"]["modelConfigRules"]["manualProviderModelRules"].is_array());
        assert!(parse(Some(b"[]")).is_err());
        assert!(parse(Some(b"{not json")).is_err());
    }

    #[test]
    fn reconnecting_replaces_ours_and_drops_manual_rules_for_them() {
        let first = serde_json::to_vec(&written(Some(&users_file()))).unwrap();
        let mut root: Value = serde_json::from_slice(&first).unwrap();
        root["config"]["modelConfigRules"]["manualProviderModelRules"] =
            json!([{"providerId": "yeschoy", "modelId": "glm-5.3-flash", "config": {}}]);
        let again = written(Some(&serde_json::to_vec(&root).unwrap()));
        assert_eq!(again, serde_json::from_slice::<Value>(&first).unwrap());
    }

    #[test]
    fn writes_catalog_capabilities_and_the_relays_reasoning_fields() {
        let gpt = model_config("gpt-6.2-sol");
        assert_eq!(gpt["properties"]["inputFormat"]["supportsImage"], true);
        let levels = gpt["optionSpecs"]["reasoningLevel"]["values"]
            .as_array()
            .unwrap();
        assert!(!levels.iter().any(|level| level == "none"));
        let map = gpt["optionSpecs"]["reasoningLevel"]["map"]
            .as_str()
            .unwrap();
        assert!(map.starts_with("reasoningLevel == \"low\" ? {\"reasoning_effort\":\"low\"} : "));
        assert!(!map.contains("enable_thinking"));
        assert!(levels.iter().any(|level| level == "ultra"));
        assert!(map.contains("reasoningLevel == \"ultra\" ? {\"reasoning_effort\":\"ultra\"}"));
        let deepseek = model_config("deepseek-v4-flash");
        let map = deepseek["optionSpecs"]["reasoningLevel"]["map"]
            .as_str()
            .unwrap();
        assert!(map.contains("reasoningLevel == \"none\" ? {\"thinking\":{\"type\":\"disabled\"}}"));
        assert_eq!(model_config("not-in-the-catalog"), json!({}));
    }

    #[test]
    fn refresh_rewrites_only_our_model_rules() {
        let mut root = written(Some(&users_file()));
        for rule in root["config"]["modelConfigRules"]["providerModelRules"]
            .as_array_mut()
            .unwrap()
        {
            rule["config"] = json!({"stale": true});
        }
        let fresh: Value =
            serde_json::from_slice(&refreshed(&serde_json::to_vec(&root).unwrap()).unwrap())
                .unwrap();
        let models = fresh["config"]["modelConfigRules"]["providerModelRules"]
            .as_array()
            .unwrap();
        assert_eq!(models[0]["config"], json!({"stale": true}));
        assert_eq!(models[3]["config"], model_config("gpt-6.2-sol"));
        assert!(refreshed(&serde_json::to_vec(&fresh).unwrap()).is_none());
    }

    #[test]
    fn restore_takes_ours_out_even_after_zcode_rewrote_them() {
        let before: Value = serde_json::from_slice(&users_file()).unwrap();
        let mut now = written(Some(&users_file()));
        now["config"]["providerConfigRules"]["providerRules"][0]["config"]["visibility"] =
            "visible".into();
        now["config"]["providerOrder"] = json!(["yeschoy", "mine", "later"]);
        let mut restored = now.clone();
        let mut preserved = false;
        settle_restored(
            &PathBuf::from("/h/.zcode/v2/provider_config.json"),
            &before,
            &now,
            &mut restored,
            &mut preserved,
        );
        let mut expected = before.clone();
        expected["config"]["providerOrder"] = json!(["mine", "later"]);
        assert_eq!(restored, expected);
        assert!(preserved);
        let mut untouched = now.clone();
        settle_restored(
            &PathBuf::from("/h/.ccursor/providers.json"),
            &before,
            &now,
            &mut untouched,
            &mut preserved,
        );
        assert_eq!(untouched, now);
    }

    #[test]
    fn a_file_zcode_tidied_up_still_counts_as_ours() {
        let path = PathBuf::from("/h/.zcode/v2/provider_config.json");
        let ours = serde_json::to_vec(&written(Some(&users_file()))).unwrap();
        let mut tidied = written(Some(&users_file()));
        tidied["config"]["providerConfigRules"]["providerRules"][0]["config"]["visibility"] =
            "visible".into();
        let tidied_bytes = serde_json::to_vec_pretty(&tidied).unwrap();
        assert_eq!(still_ours(&path, &ours, &tidied_bytes), Some(true));
        let mut edited = tidied.clone();
        edited["config"]["modelConfigRules"]["providerModelRules"][3]["config"]["properties"]
            ["contextWindow"] = 1.into();
        let edited = serde_json::to_vec(&edited).unwrap();
        assert_eq!(still_ours(&path, &ours, &edited), Some(false));
        tidied["config"]["providerConfigRules"]["providerRules"][1]["config"]["access"]["apiKey"] =
            "someone-else".into();
        let changed = serde_json::to_vec(&tidied).unwrap();
        assert_eq!(still_ours(&path, &ours, &changed), Some(false));
        assert_eq!(
            still_ours(&PathBuf::from("/h/.ccursor/providers.json"), &ours, &ours),
            None
        );
    }

    #[test]
    fn commit_and_rollback_on_disk() {
        let home = common::temporary_working_directory("zcode-commit").unwrap();
        let mut prepared = prepare(&home, &credential()).unwrap();
        prepared.commit().unwrap();
        assert!(config_path(&home).is_file());
        prepared.rollback().unwrap();
        assert!(!config_path(&home).exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
