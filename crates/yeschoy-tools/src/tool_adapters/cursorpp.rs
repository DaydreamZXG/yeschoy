//! Cursor++ (`@cometix/ccursor`): only a copy the user installed themselves.
//!
//! YesChoy never installs it or patches Cursor. It only adds its own
//! providers to `~/.ccursor/providers.json`, which Cursor++ re-reads on its
//! own every two seconds, so nothing has to be restarted.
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

pub(crate) const VENDOR: &str = "野菜API";
/// Ids of the providers we own start with this; `yeschoy`, `yeschoy-2`, ...
pub(crate) const PROVIDER_PREFIX: &str = "yeschoy";

pub fn config_dir(home: &Path) -> PathBuf {
    home.join(".ccursor")
}

pub fn providers_path(home: &Path) -> PathBuf {
    config_dir(home).join("providers.json")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProviderKind {
    OpenAiChat,
    Anthropic,
}

impl ProviderKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai-chat",
            Self::Anthropic => "anthropic",
        }
    }
}

fn is_owned_provider(provider: &Value) -> bool {
    provider.get("name").and_then(Value::as_str) == Some(VENDOR)
        && matches!(
            provider.get("type").and_then(Value::as_str),
            Some("openai-chat" | "anthropic")
        )
        && provider
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| {
                id == PROVIDER_PREFIX
                    || id
                        .strip_prefix(PROVIDER_PREFIX)
                        .and_then(|rest| rest.strip_prefix('-'))
                        .is_some_and(|n| n.parse::<u32>().is_ok())
            })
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

fn model_entry(id: &str) -> Value {
    let mut model = Map::new();
    model.insert("id".into(), id.into());
    model.insert("apiModel".into(), id.into());
    let profile = tool_model_profile::profile(id);
    let name = profile
        .as_ref()
        .map(|p| p.display_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| id.to_owned());
    model.insert("displayName".into(), name.into());
    model.insert("defaultOn".into(), true.into());
    if let Some(profile) = &profile {
        if let Some(value) = profile.effective_context_window() {
            model.insert("contextTokenLimit".into(), value.into());
        }
        if let Some(value) = profile.max_output_tokens {
            model.insert("maxOutputTokens".into(), value.into());
        }
    }
    Value::Object(model)
}

/// 型号目录更新后，我们那几家里的型号按新目录改显示名和长度上限。
fn refreshed(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut root: Value = serde_json::from_slice(bytes).ok()?;
    let mut changed = false;
    for provider in root.get_mut("providers")?.as_array_mut()? {
        if provider["name"].as_str() != Some(VENDOR)
            || !provider["id"]
                .as_str()
                .is_some_and(|id| id.starts_with(PROVIDER_PREFIX))
        {
            continue;
        }
        let Some(models) = provider.get_mut("models").and_then(Value::as_array_mut) else {
            continue;
        };
        for model in models {
            let Some(id) = model["id"].as_str().map(str::to_owned) else {
                continue;
            };
            let Some(model) = model.as_object_mut() else {
                continue;
            };
            changed |= crate::tool_adapters::catalog_rules::replace_fields(
                model,
                &model_entry(&id),
                &["displayName", "contextTokenLimit", "maxOutputTokens"],
            );
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&root).ok()?;
    bytes.push(b'\n');
    changed.then_some(bytes)
}

fn provider_endpoint(route: &ToolCredential) -> (ProviderKind, String) {
    if route.claude_transport.as_deref() == Some("direct_anthropic")
        && !crate::provider_presets::anthropic_bearer(&route.origin)
    {
        if let Some(base_url) = crate::provider_presets::anthropic_base(&route.origin) {
            return (ProviderKind::Anthropic, base_url);
        }
    }
    (
        ProviderKind::OpenAiChat,
        crate::provider_presets::openai_base(&route.origin),
    )
}

/// One provider per (scoped key, wire protocol): each billing group has its own key,
/// and Anthropic vs OpenAI Chat routes need separate Cursor++ providers.
fn owned_providers(credential: &ToolCredential) -> Result<Vec<Value>, ()> {
    let mut groups: Vec<(String, ProviderKind, String, Vec<Value>)> = Vec::new();
    for id in credential.model_ids() {
        let route = credential.resolve_model(&id).map_err(|_| ())?;
        let key = route.upstream_key().to_owned();
        let (kind, base_url) = provider_endpoint(&route);
        match groups
            .iter_mut()
            .find(|(k, p, u, _)| *k == key && *p == kind && *u == base_url)
        {
            Some((_, _, _, models)) => models.push(model_entry(&id)),
            None => groups.push((key, kind, base_url, vec![model_entry(&id)])),
        }
    }
    Ok(groups
        .into_iter()
        .map(|(key, kind, base_url, models)| {
            json!({
                "id": PROVIDER_PREFIX,
                "name": VENDOR,
                "type": kind.as_str(),
                "baseUrl": base_url,
                "auth": {"kind": "apiKey", "value": key},
                "models": models,
            })
        })
        .collect())
}

/// Keeps the ids our providers already have, then takes `yeschoy`,
/// `yeschoy-2`, ... skipping any id one of the user's own providers has:
/// Cursor++ and the restore both key providers by id, and a stable id lets a
/// later readback recognise what was written.
fn assign_ids(owned: &mut [Value], kept: Vec<String>, providers: &[Value]) {
    let taken: Vec<&str> = providers
        .iter()
        .filter_map(|provider| provider.get("id").and_then(Value::as_str))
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
        provider["id"] = id.into();
    }
}

fn render(existing: Option<&[u8]>, owned: &mut [Value]) -> Result<Vec<u8>, ()> {
    let mut root = match existing {
        None | Some([]) => json!({"$schemaVersion": 1, "providers": []}),
        Some(bytes) => serde_json::from_slice::<Value>(bytes).map_err(|_| ())?,
    };
    let object = root.as_object_mut().ok_or(())?;
    let providers = object
        .entry("providers")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or(())?;
    let kept = providers
        .iter()
        .filter(|provider| is_owned_provider(provider))
        .filter_map(|provider| provider.get("id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    providers.retain(|provider| !is_owned_provider(provider));
    assign_ids(owned, kept, providers);
    // Cursor++ takes the first provider that lists a model id: ours go first,
    // so a model the user picked here is served by the key just issued.
    for (index, provider) in owned.iter().enumerate() {
        providers.insert(index, provider.clone());
    }
    let mut bytes = serde_json::to_vec_pretty(&root).map_err(|_| ())?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) fn prepare(
    home: &Path,
    credential: &ToolCredential,
) -> Result<Prepared, AdapterFailure> {
    if !config_dir(home).is_dir() {
        return Err(AdapterFailure::ConfigurationFailed(
            "configuration_read_failed",
        ));
    }
    let path = providers_path(home);
    let before = common::snapshot(&path)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_read_failed"))?;
    let mut expected = owned_providers(credential)
        .map_err(|_| AdapterFailure::ConfigurationFailed("invalid_request"))?;
    let after = render(before.as_deref(), &mut expected)
        .map_err(|_| AdapterFailure::ConfigurationFailed("configuration_parse_failed"))?;
    let transaction =
        FileTransaction::stage_with_snapshot(path.clone(), before, after).map_err(config_error)?;
    Ok(Prepared {
        transaction,
        path,
        expected,
    })
}

impl Prepared {
    pub(crate) fn changes(&self) -> &[common::FileChange] {
        self.transaction.changes()
    }

    pub(crate) fn commit(&mut self) -> Result<(), AdapterFailure> {
        // The file holds the scoped key in clear text, like WorkBuddy's.
        let _ = common::narrow_third_party_file(&self.path);
        self.transaction.commit().map_err(config_error)?;
        self.validate_existing()
    }

    pub(crate) fn validate_existing(&self) -> Result<(), AdapterFailure> {
        let failed = AdapterFailure::ConfigurationFailed("configuration_readback_failed");
        let bytes = common::snapshot(&self.path)
            .map_err(|_| failed)?
            .ok_or(failed)?;
        let root: Value = serde_json::from_slice(&bytes).map_err(|_| failed)?;
        let providers = root
            .get("providers")
            .and_then(Value::as_array)
            .ok_or(failed)?;
        let present = self.expected.iter().all(|want| {
            providers.iter().any(|have| {
                have["id"] == want["id"]
                    && have["type"] == want["type"]
                    && have["baseUrl"] == want["baseUrl"]
                    && have["auth"] == want["auth"]
                    && have["models"]
                        .as_array()
                        .zip(want["models"].as_array())
                        .is_some_and(|(h, w)| {
                            w.iter().all(|m| h.iter().any(|x| x["id"] == m["id"]))
                        })
            })
        });
        present.then_some(()).ok_or(failed)
    }

    pub(crate) fn rollback(&mut self) -> Result<(), AdapterFailure> {
        self.transaction.rollback().map_err(config_error)
    }
}

/// 还原引擎向 Cursor++ 要的东西（见 `recovery`）。
pub(crate) struct Recovery;

impl super::recovery::ToolRecovery for Recovery {
    fn refreshed(&self, _path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
        refreshed(bytes)
    }

    fn legacy_clean(&self, _legacy: &Legacy, value: &mut Value) -> Result<LegacyOutcome, ()> {
        if let Some(providers) = value.get_mut("providers").and_then(Value::as_array_mut) {
            providers.retain(|provider| !is_owned_provider(provider));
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

static INSTALL_GUIDE: super::InstallGuide =
    super::InstallGuide::hub("https://github.com/CometixSpace/CCursor");

#[cfg(any(target_os = "macos", test))]
fn find_cursor_bundle(home: Option<&Path>, system_apps: &Path) -> Option<PathBuf> {
    let system = system_apps.join("Cursor.app");
    if system.is_dir() {
        return Some(system);
    }
    home.map(|dir| dir.join("Applications").join("Cursor.app"))
        .filter(|path| path.is_dir())
}

/// 真正拉起本机 Cursor 桌面应用（配置已经借助 Cursor++ 写进 `~/.ccursor/providers.json`）。
pub fn launch_cursor() -> Result<(), AdapterFailure> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        use std::time::Duration;

        let timeout = Duration::from_secs(15);
        if let Some(bundle) = find_cursor_bundle(
            crate::platform::user_home().as_deref(),
            Path::new("/Applications"),
        ) {
            let mut command = Command::new("/usr/bin/open");
            command.arg(bundle);
            return super::desktop_launch::run_open_command(command, timeout);
        }
        let mut by_bundle = Command::new("/usr/bin/open");
        by_bundle.args(["-b", "com.todesktop.230313mzl4w4u92"]);
        if super::desktop_launch::run_open_command(by_bundle, timeout).is_ok() {
            return Ok(());
        }
        let mut by_name = Command::new("/usr/bin/open");
        by_name.args(["-a", "Cursor"]);
        super::desktop_launch::run_open_command(by_name, timeout)
            .map_err(|_| AdapterFailure::LaunchError("launch_target_missing"))
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut candidates = Vec::new();
        for (var, rel) in [
            ("LOCALAPPDATA", r"Programs\cursor\Cursor.exe"),
            ("ProgramFiles", r"cursor\Cursor.exe"),
            ("ProgramFiles(x86)", r"cursor\Cursor.exe"),
        ] {
            if let Some(base) = std::env::var_os(var).filter(|value| !value.is_empty()) {
                candidates.push(PathBuf::from(base).join(rel));
            }
        }
        candidates.extend(crate::tool_discovery::discover_executable_paths("cursor"));
        let Some(target) = candidates.into_iter().find(|path| path.is_file()) else {
            return Err(AdapterFailure::LaunchError("launch_target_missing"));
        };
        let mut command = Command::new(target);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        command
            .spawn()
            .map(|_| ())
            .map_err(|_| AdapterFailure::LaunchError("desktop_launch_start_failed"))
    }
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};

        let mut candidates = crate::tool_discovery::discover_executable_paths("cursor");
        for fallback in [
            "/usr/bin/cursor",
            "/usr/local/bin/cursor",
            "/opt/Cursor/cursor",
        ] {
            candidates.push(PathBuf::from(fallback));
        }
        let Some(target) = candidates.into_iter().find(|path| path.is_file()) else {
            return Err(AdapterFailure::LaunchError("launch_target_missing"));
        };
        Command::new(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|_| AdapterFailure::LaunchError("desktop_launch_start_failed"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err(AdapterFailure::UnsupportedProfile)
    }
}

pub(crate) struct Adapter;

impl super::ToolAdapter for Adapter {
    fn id(&self) -> crate::tool_registry::ToolId {
        crate::tool_registry::ToolId::Cursorpp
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

    fn handoff(&self) -> super::Handoff {
        super::Handoff::CursorApp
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
            ("kimi-k3", "a"),
            ("claude-opus-5-5", "b"),
        ]
        .into_iter()
        .map(|(id, group)| ToolModelRoute {
            model_id: id.into(),
            billing_group: format!("group-{group}"),
            api_key: format!("synthetic-cursorpp-key-{group}"),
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
            local_gateway_token: None,
            claude_transport: None,
            codex_transport: None,
            workbuddy_transport: None,
            models: routes,
        }
    }

    #[test]
    fn needs_an_existing_cursorpp_install() {
        let home = common::temporary_working_directory("cursorpp-missing").unwrap();
        assert!(prepare(&home, &credential()).is_err());
        assert!(!providers_path(&home).exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn adds_one_provider_per_key_first_and_keeps_the_users_own() {
        let home = common::temporary_working_directory("cursorpp-merge").unwrap();
        std::fs::create_dir_all(config_dir(&home)).unwrap();
        let original = br#"{"$schemaVersion":1,"providers":[{"id":"mine","name":"Mine","type":"anthropic","baseUrl":"https://api.anthropic.com","auth":{"kind":"apiKey","value":"keep"},"models":[{"id":"kimi-k3"}]}],"future":true}"#;
        std::fs::write(providers_path(&home), original).unwrap();
        let mut prepared = prepare(&home, &credential()).unwrap();
        prepared.commit().unwrap();
        let root: Value =
            serde_json::from_slice(&std::fs::read(providers_path(&home)).unwrap()).unwrap();
        let providers = root["providers"].as_array().unwrap();
        assert_eq!(providers.len(), 3);
        assert_eq!(providers[0]["id"], "yeschoy");
        assert_eq!(providers[0]["type"], "openai-chat");
        assert_eq!(providers[0]["baseUrl"], "https://yeschoy.com/v1");
        assert_eq!(providers[0]["auth"]["value"], "synthetic-cursorpp-key-a");
        assert_eq!(providers[0]["models"].as_array().unwrap().len(), 2);
        assert_eq!(providers[0]["models"][0]["apiModel"], "glm-5.3-flash");
        assert_eq!(providers[1]["id"], "yeschoy-2");
        assert_eq!(providers[1]["auth"]["value"], "synthetic-cursorpp-key-b");
        assert_eq!(providers[2]["auth"]["value"], "keep");
        assert_eq!(root["future"], true);
        assert!(is_owned_provider(&providers[1]));
        assert!(!is_owned_provider(&providers[2]));
        prepared.rollback().unwrap();
        assert_eq!(std::fs::read(providers_path(&home)).unwrap(), original);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn reconnecting_replaces_ours_instead_of_stacking() {
        let owned = || owned_providers(&credential()).unwrap();
        let first = render(None, &mut owned()).unwrap();
        let again = render(Some(&first), &mut owned()).unwrap();
        assert_eq!(first, again);
    }

    #[test]
    fn never_takes_an_id_one_of_the_users_providers_has() {
        for (name, kind) in [("My relay", "anthropic"), (VENDOR, "openai-responses")] {
            let existing = serde_json::to_vec(&json!({"providers": [
                {"id": "yeschoy", "name": name, "type": kind, "models": []},
                {"id": "yeschoy-3", "name": "Other", "type": "gemini", "models": []}
            ]}))
            .unwrap();
            let mut owned = owned_providers(&credential()).unwrap();
            let root: Value =
                serde_json::from_slice(&render(Some(&existing), &mut owned).unwrap()).unwrap();
            let ids: Vec<&str> = root["providers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["id"].as_str().unwrap())
                .collect();
            assert_eq!(
                ids,
                ["yeschoy-2", "yeschoy-4", "yeschoy", "yeschoy-3"],
                "{name}"
            );
            assert_eq!(root["providers"][2]["name"], name);
        }
    }

    #[test]
    fn keeps_our_id_after_the_user_frees_a_lower_one() {
        let existing = serde_json::to_vec(&json!({"providers": [
            {"id": "yeschoy", "name": "My relay", "type": "anthropic", "models": []}
        ]}))
        .unwrap();
        let owned = || owned_providers(&credential()).unwrap();
        let first: Value =
            serde_json::from_slice(&render(Some(&existing), &mut owned()).unwrap()).unwrap();
        let ours = first["providers"][0].clone();
        assert_eq!(ours["id"], "yeschoy-2");
        let freed = serde_json::to_vec(&json!({"providers": [ours]})).unwrap();
        let mut again = owned();
        render(Some(&freed), &mut again).unwrap();
        assert_eq!(again[0]["id"], "yeschoy-2");
    }

    #[test]
    fn uses_anthropic_provider_for_direct_anthropic_routes_and_splits_mixed_protocols() {
        let home = common::temporary_working_directory("cursorpp-anthropic").unwrap();
        std::fs::create_dir_all(config_dir(&home)).unwrap();
        let routes = vec![
            ToolModelRoute {
                model_id: "claude-sonnet-4-6".into(),
                billing_group: "default".into(),
                api_key: "synthetic-cursorpp-key-a".into(),
                origin: "https://relay.example.com".into(),
                claude_transport: Some("direct_anthropic".into()),
                codex_transport: None,
                workbuddy_transport: None,
            },
            ToolModelRoute {
                model_id: "gpt-5".into(),
                billing_group: "default".into(),
                api_key: "synthetic-cursorpp-key-a".into(),
                origin: "https://relay.example.com".into(),
                claude_transport: Some("chat_bridge".into()),
                codex_transport: None,
                workbuddy_transport: None,
            },
        ];
        let cred = ToolCredential {
            pasted_key: false,
            api_key: routes[0].api_key.clone(),
            origin: routes[0].origin.clone(),
            model_id: routes[0].model_id.clone(),
            local_gateway_token: None,
            claude_transport: routes[0].claude_transport.clone(),
            codex_transport: None,
            workbuddy_transport: None,
            models: routes,
        };
        let mut prepared = prepare(&home, &cred).unwrap();
        prepared.commit().unwrap();
        let root: Value =
            serde_json::from_slice(&std::fs::read(providers_path(&home)).unwrap()).unwrap();
        let providers = root["providers"].as_array().unwrap();
        assert_eq!(providers.len(), 2);
        assert_eq!(providers[0]["id"], "yeschoy");
        assert_eq!(providers[0]["type"], "anthropic");
        assert_eq!(providers[0]["baseUrl"], "https://relay.example.com");
        assert_eq!(providers[0]["models"][0]["id"], "claude-sonnet-4-6");
        assert_eq!(providers[1]["id"], "yeschoy-2");
        assert_eq!(providers[1]["type"], "openai-chat");
        assert_eq!(providers[1]["baseUrl"], "https://relay.example.com/v1");
        assert_eq!(providers[1]["models"][0]["id"], "gpt-5");
        assert!(is_owned_provider(&providers[0]));
        assert!(is_owned_provider(&providers[1]));

        let mut cleaned = root.clone();
        crate::tool_adapters::recovery::ToolRecovery::legacy_clean(
            &Recovery,
            &Legacy {
                tool: crate::tool_registry::ToolId::Cursorpp,
                path: &providers_path(&home),
                credential: &cred,
                origin_v1: format!("{}/v1", cred.origin),
                owns_mode: false,
            },
            &mut cleaned,
        )
        .unwrap();
        assert_eq!(cleaned["providers"].as_array().unwrap().len(), 0);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn falls_back_to_openai_chat_when_vendor_lacks_x_api_key_anthropic_endpoint() {
        for (origin, expected_base) in [
            ("https://api.openai.com", "https://api.openai.com/v1"),
            ("https://ollama.com", "https://ollama.com/v1"),
        ] {
            let cred = ToolCredential {
                pasted_key: true,
                api_key: "synthetic-cursorpp-key-a".into(),
                origin: origin.into(),
                model_id: "claude-sonnet-4-6".into(),
                local_gateway_token: None,
                claude_transport: Some("direct_anthropic".into()),
                codex_transport: None,
                workbuddy_transport: None,
                models: vec![],
            };
            let providers = owned_providers(&cred).unwrap();
            assert_eq!(providers.len(), 1, "{origin}");
            assert_eq!(providers[0]["type"], "openai-chat", "{origin}");
            assert_eq!(providers[0]["baseUrl"], expected_base, "{origin}");
        }
    }

    #[test]
    fn unreadable_file_is_left_alone() {
        assert!(render(Some(b"{not json"), &mut []).is_err());
        assert!(render(Some(br#"{"providers":{}}"#), &mut []).is_err());
        assert!(render(Some(b"[]"), &mut []).is_err());
    }

    #[test]
    fn finds_cursor_bundle_in_system_or_user_applications() {
        let root = common::temporary_working_directory("cursorpp-bundle").unwrap();
        let system_apps = root.join("SystemApps");
        let home = root.join("Home");
        std::fs::create_dir_all(&system_apps).unwrap();
        std::fs::create_dir_all(home.join("Applications")).unwrap();

        assert_eq!(find_cursor_bundle(Some(&home), &system_apps), None);

        let user_bundle = home.join("Applications").join("Cursor.app");
        std::fs::create_dir_all(&user_bundle).unwrap();
        assert_eq!(
            find_cursor_bundle(Some(&home), &system_apps),
            Some(user_bundle)
        );

        let system_bundle = system_apps.join("Cursor.app");
        std::fs::create_dir_all(&system_bundle).unwrap();
        assert_eq!(
            find_cursor_bundle(Some(&home), &system_apps),
            Some(system_bundle)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
