//! Codex Desktop native localization patcher and restorer (macOS & Windows).
//!
//! Uses a safe two-tier architecture:
//! - Tier 1 (Universal, non-destructive — works on macOS, Windows Store MSIX,
//!   and 26.900+ integrity-protected builds): writes `[desktop].localeOverride = "zh-CN"`
//!   in `$CODEX_HOME/config.toml` via `toml_edit` + `FileTransaction` (preserving
//!   YesChoy's `model_provider` / `model` / `model_catalog_json` untouched),
//!   updates `.codex-global-state.json` when present, and localizes built-in
//!   plugin metadata JSONs under `$CODEX_HOME/plugins/`.
//! - Tier 2 (Full native menu & webview supplement on writable non-Store builds):
//!   inserts `native-menu-locales/zh-CN.json` and patches untranslated strings
//!   inside `app.asar`, synchronizes Electron ASAR integrity hashes, and ad-hoc
//!   re-signs macOS `.app` bundles.

use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table};
use yeschoy_tools::common::{snapshot, FileTransaction};

use super::{
    asar::{sha256_hex, AsarArchive},
    backup::{
        atomic_replace, backups_dir, clear_state, prepare_original_backup, save_state,
        AppliedState, BackedUpFile, ConfigLocaleRecord,
    },
    claude::sync_electron_integrity,
    manifest::PackEntry,
};

pub(super) struct CodexLayout {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub app_root: PathBuf,
    pub app_asar: Option<PathBuf>,
    pub info_plist: Option<PathBuf>,
    pub electron_framework: Option<PathBuf>,
    pub windows_exe: Option<PathBuf>,
    /// True for Microsoft Store (`WindowsApps`) or read-only packages where
    /// mutating `app.asar` in-place is disallowed or breaks Store signatures.
    pub protected_bundle: bool,
}

pub(super) fn detect_layout(install_path: &Path) -> CodexLayout {
    let lower = install_path.to_string_lossy().to_ascii_lowercase();
    let is_windows_store = lower.contains("windowsapps");

    // macOS .app bundle
    let contents_resources = install_path.join("Contents").join("Resources");
    if contents_resources.is_dir() {
        let app_asar = contents_resources.join("app.asar");
        let info_plist = install_path.join("Contents").join("Info.plist");
        let framework = install_path
            .join("Contents")
            .join("Frameworks")
            .join("Electron Framework.framework")
            .join("Versions")
            .join("A")
            .join("Electron Framework");
        return CodexLayout {
            app_root: install_path.to_path_buf(),
            app_asar: app_asar.is_file().then_some(app_asar),
            info_plist: info_plist.is_file().then_some(info_plist),
            electron_framework: framework.is_file().then_some(framework),
            windows_exe: None,
            protected_bundle: false,
        };
    }

    // Windows layout (standalone or MSIX)
    let app_root = if install_path.is_file() {
        install_path.parent().unwrap_or(install_path).to_path_buf()
    } else {
        install_path.to_path_buf()
    };
    let app_asar = app_root.join("resources").join("app.asar");
    let exe = if install_path.is_file() {
        Some(install_path.to_path_buf())
    } else {
        let c1 = app_root.join("Codex.exe");
        let c2 = app_root.join("codex.exe");
        if c1.is_file() {
            Some(c1)
        } else if c2.is_file() {
            Some(c2)
        } else {
            None
        }
    };
    CodexLayout {
        app_root,
        app_asar: app_asar.is_file().then_some(app_asar),
        info_plist: None,
        electron_framework: None,
        windows_exe: exe,
        protected_bundle: is_windows_store,
    }
}

fn parse_pair_list(bytes: &[u8]) -> Result<Vec<(String, String)>, &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "invalid_pack")?;
    let arr = value.as_array().ok_or("invalid_pack")?;
    let mut pairs = Vec::with_capacity(arr.len());
    for item in arr {
        let pair = item.as_array().ok_or("invalid_pack")?;
        if pair.len() != 2 {
            return Err("invalid_pack");
        }
        let from = pair[0].as_str().ok_or("invalid_pack")?;
        let to = pair[1].as_str().ok_or("invalid_pack")?;
        if !from.is_empty() && from != to {
            pairs.push((from.to_owned(), to.to_owned()));
        }
    }
    Ok(pairs)
}

fn apply_string_pairs(source: &str, pairs: &[(String, String)]) -> (String, bool) {
    let mut out = source.to_owned();
    let mut changed = false;
    for (from, to) in pairs {
        if out.contains(from.as_str()) {
            out = out.replace(from.as_str(), to.as_str());
            changed = true;
        }
    }
    (out, changed)
}

pub(super) fn apply_codex_localization(
    layout: &CodexLayout,
    codex_home: &Path,
    state_root: &Path,
    app_version: &str,
    entry: &PackEntry,
    pack_files: &BTreeMap<String, Vec<u8>>,
    previous: Option<&AppliedState>,
) -> Result<AppliedState, &'static str> {
    let mut backed_up_files = Vec::new();
    let mut configs = Vec::new();
    let mut applied_mode = "locale_only";

    // Tier 1a: Write `[desktop].localeOverride = "zh-CN"` in `$CODEX_HOME/config.toml`.
    let config_toml = codex_home.join("config.toml");
    let toml_record = set_codex_toml_locale(&config_toml, &entry.locale, previous)?;
    configs.push(toml_record);

    // Tier 1b: Update `$CODEX_HOME/.codex-global-state.json` if it already exists.
    let global_state = codex_home.join(".codex-global-state.json");
    if global_state.is_file() {
        if let Some(rec) = set_codex_global_state_locale(&global_state, &entry.locale, previous)? {
            configs.push(rec);
        }
    }

    // Tier 1c: Localize built-in plugin metadata under `$CODEX_HOME/plugins/` if pack provides translations.
    if let Some(plugins_bytes) = pack_files.get("plugins-zh-CN.json") {
        if let Ok(Value::Object(plugin_map)) = serde_json::from_slice::<Value>(plugins_bytes) {
            patch_codex_plugins(
                codex_home,
                &plugin_map,
                state_root,
                previous,
                &mut backed_up_files,
            );
        }
    }

    // Tier 2: Full ASAR native menu & webview supplement when bundle is writable and not Store-protected.
    if !layout.protected_bundle {
        if let Some(app_asar_path) = &layout.app_asar {
            match patch_codex_asar(
                layout,
                app_asar_path,
                pack_files,
                state_root,
                previous,
                &mut backed_up_files,
            ) {
                Ok(true) => {
                    applied_mode = "full";
                }
                Ok(false) => {}
                Err("permission_denied") => {
                    // Gracefully degrade to Tier 1 (`locale_only`) when app bundle is read-only!
                    log::info!("l10n_codex stage=asar_readonly fallback=locale_only");
                }
                Err(err) => return Err(err),
            }
        }
    }

    let state = AppliedState {
        schema_version: 1,
        tool_id: "codex_desktop".into(),
        locale: entry.locale.clone(),
        pack_version: entry.version.clone(),
        pack_sha256: entry.sha256.clone(),
        app_version: app_version.to_owned(),
        applied_mode: applied_mode.into(),
        files: backed_up_files,
        added_files: vec![],
        configs,
    };
    save_state(state_root, &state)?;
    Ok(state)
}

fn patch_codex_asar(
    layout: &CodexLayout,
    app_asar_path: &Path,
    pack_files: &BTreeMap<String, Vec<u8>>,
    state_root: &Path,
    previous: Option<&AppliedState>,
    backed_up_files: &mut Vec<BackedUpFile>,
) -> Result<bool, &'static str> {
    let native_menu = pack_files.get("native-menu-zh-CN.json");
    let main_pairs = pack_files
        .get("main-bundle-zh-CN.json")
        .map(|b| parse_pair_list(b))
        .transpose()?;
    let webview_pairs = pack_files
        .get("webview-zh-CN.json")
        .map(|b| parse_pair_list(b))
        .transpose()?;

    if native_menu.is_none() && main_pairs.is_none() && webview_pairs.is_none() {
        return Ok(false);
    }

    let (backup_path, orig_sha) = prepare_original_backup(
        state_root,
        "codex_desktop",
        "app.asar",
        app_asar_path,
        previous,
    )?;
    let raw = fs::read(&backup_path).map_err(|_| "target_read_failed")?;
    let archive = AsarArchive::parse(raw)?;
    let mut updates: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    if let Some(menu_bytes) = native_menu {
        // Validate strict JSON object before injecting.
        let _: Map<String, Value> =
            match serde_json::from_slice::<Value>(menu_bytes).map_err(|_| "invalid_pack")? {
                Value::Object(map) => map,
                _ => return Err("invalid_pack"),
            };
        updates.insert("native-menu-locales/zh-CN.json".into(), menu_bytes.clone());
    }

    if main_pairs.is_some() || webview_pairs.is_some() {
        for path in archive.list_files() {
            if let Some(pairs) = main_pairs.as_deref() {
                if (path.starts_with(".vite/build/") || path.starts_with("dist/"))
                    && path.ends_with(".js")
                {
                    if let Some(bytes) = archive.read_entry(&path)? {
                        if let Ok(text) = std::str::from_utf8(bytes) {
                            let (patched, changed) = apply_string_pairs(text, pairs);
                            if changed {
                                updates.insert(path.clone(), patched.into_bytes());
                            }
                        }
                    }
                }
            }
            if let Some(pairs) = webview_pairs.as_deref() {
                if path.starts_with("webview/assets/") && path.ends_with(".js") {
                    if let Some(bytes) = archive.read_entry(&path)? {
                        if let Ok(text) = std::str::from_utf8(bytes) {
                            let (patched, changed) = apply_string_pairs(text, pairs);
                            if changed {
                                updates.insert(path.clone(), patched.into_bytes());
                            }
                        }
                    }
                }
            }
        }
    }

    if updates.is_empty() {
        return Ok(false);
    }

    let (patched_bytes, new_hash) = archive.patch_entries(&updates)?;
    let patched_sha = sha256_hex(&patched_bytes);
    atomic_replace(app_asar_path, &patched_bytes)?;
    backed_up_files.push(BackedUpFile {
        target_path: app_asar_path.to_string_lossy().into_owned(),
        backup_name: "app.asar".into(),
        original_sha256: orig_sha,
        patched_sha256: patched_sha,
    });

    let mut integrity_updates = BTreeMap::new();
    integrity_updates.insert("app.asar".into(), new_hash);
    sync_electron_integrity(
        "codex_desktop",
        layout.info_plist.as_deref(),
        layout.electron_framework.as_deref(),
        layout.windows_exe.as_deref(),
        &integrity_updates,
        state_root,
        previous,
        backed_up_files,
    )?;

    #[cfg(target_os = "macos")]
    if layout.info_plist.is_some() {
        super::claude::resign_macos_app(&layout.app_root)?;
    }

    Ok(true)
}

fn patch_codex_plugins(
    codex_home: &Path,
    plugin_map: &Map<String, Value>,
    state_root: &Path,
    previous: Option<&AppliedState>,
    backed_up_files: &mut Vec<BackedUpFile>,
) {
    let plugins_dir = codex_home.join("plugins");
    if !plugins_dir.is_dir() {
        return;
    }
    for (plugin_name, patch_val) in plugin_map {
        let Some(patch_obj) = patch_val.as_object() else {
            continue;
        };
        if plugin_name.contains("..") || plugin_name.contains('/') || plugin_name.contains('\\') {
            continue;
        }
        let manifest = plugins_dir
            .join(plugin_name)
            .join(".codex-plugin")
            .join("plugin.json");
        if !manifest.is_file() {
            continue;
        }
        let backup_name = format!("plugin-{plugin_name}.json");
        let Ok((backup_path, orig_sha)) = prepare_original_backup(
            state_root,
            "codex_desktop",
            &backup_name,
            &manifest,
            previous,
        ) else {
            continue;
        };
        let Ok(raw) = fs::read(&backup_path) else {
            continue;
        };
        let Ok(Value::Object(mut doc)) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        let mut changed = false;
        if let Some(interface) = doc.get_mut("interface").and_then(Value::as_object_mut) {
            for field in ["displayName", "shortDescription", "longDescription"] {
                if let Some(val) = patch_obj.get(field).and_then(Value::as_str) {
                    interface.insert(field.into(), Value::String(val.to_owned()));
                    changed = true;
                }
            }
        }
        if let Some(desc) = patch_obj.get("description").and_then(Value::as_str) {
            doc.insert("description".into(), Value::String(desc.to_owned()));
            changed = true;
        }
        if !changed {
            continue;
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&Value::Object(doc)) {
            let patched_sha = sha256_hex(&bytes);
            if atomic_replace(&manifest, &bytes).is_ok() {
                backed_up_files.push(BackedUpFile {
                    target_path: manifest.to_string_lossy().into_owned(),
                    backup_name,
                    original_sha256: orig_sha,
                    patched_sha256: patched_sha,
                });
            }
        }
    }
}

pub(super) fn restore_codex_localization(
    state_root: &Path,
    state: &AppliedState,
) -> Result<(), &'static str> {
    let backup_dir = backups_dir(state_root, "codex_desktop");
    for item in &state.files {
        let backup_path = backup_dir.join(&item.backup_name);
        if !backup_path.is_file() {
            return Err("backup_missing");
        }
        let original = fs::read(&backup_path).map_err(|_| "backup_missing")?;
        if sha256_hex(&original) != item.original_sha256 {
            return Err("backup_corrupted");
        }
        atomic_replace(Path::new(&item.target_path), &original)?;
    }

    for config in &state.configs {
        let path = Path::new(&config.path);
        if path.file_name().and_then(|n| n.to_str()) == Some("config.toml") {
            restore_codex_toml_locale(path, config.previous_locale.as_deref())?;
        } else {
            restore_codex_global_state_locale(path, config.previous_locale.as_deref())?;
        }
    }

    clear_state(state_root, "codex_desktop")?;
    Ok(())
}

fn set_codex_toml_locale(
    config_toml: &Path,
    locale: &str,
    previous: Option<&AppliedState>,
) -> Result<ConfigLocaleRecord, &'static str> {
    let existing = snapshot(config_toml).map_err(|_| "config_write_failed")?;
    let source = match &existing {
        Some(bytes) => String::from_utf8(bytes.clone()).map_err(|_| "config_write_failed")?,
        None => String::new(),
    };
    let mut doc = source
        .parse::<DocumentMut>()
        .map_err(|_| "config_write_failed")?;
    let current = doc
        .get("desktop")
        .and_then(Item::as_table_like)
        .and_then(|table| table.get("localeOverride"))
        .and_then(Item::as_str)
        .map(str::to_owned);

    let previous_locale = previous
        .and_then(|s| {
            s.configs
                .iter()
                .find(|c| c.path == config_toml.to_string_lossy())
        })
        .map(|c| c.previous_locale.clone())
        .unwrap_or(current);

    if doc.get("desktop").and_then(Item::as_table_like).is_none() {
        doc["desktop"] = Item::Table(Table::new());
    }
    if let Some(desktop) = doc.get_mut("desktop").and_then(Item::as_table_like_mut) {
        desktop.insert("localeOverride", toml_edit::value(locale));
    }

    let mut tx = FileTransaction::stage_with_snapshot(
        config_toml.to_path_buf(),
        existing,
        doc.to_string().into_bytes(),
    )
    .map_err(|_| "config_write_failed")?;
    tx.commit().map_err(|_| "config_write_failed")?;

    Ok(ConfigLocaleRecord {
        path: config_toml.to_string_lossy().into_owned(),
        previous_locale,
        applied_locale: locale.to_owned(),
    })
}

fn restore_codex_toml_locale(
    config_toml: &Path,
    previous_locale: Option<&str>,
) -> Result<(), &'static str> {
    if !config_toml.is_file() {
        return Ok(());
    }
    let Some(bytes) = snapshot(config_toml).map_err(|_| "config_write_failed")? else {
        return Ok(());
    };
    let Ok(source) = String::from_utf8(bytes.clone()) else {
        return Ok(());
    };
    let Ok(mut doc) = source.parse::<DocumentMut>() else {
        return Ok(());
    };
    if let Some(desktop) = doc.get_mut("desktop").and_then(Item::as_table_like_mut) {
        match previous_locale {
            Some(prev) => {
                desktop.insert("localeOverride", toml_edit::value(prev));
            }
            None => {
                desktop.remove("localeOverride");
            }
        }
    }
    // Remove empty [desktop] table if we created it.
    let empty_desktop = doc
        .get("desktop")
        .and_then(Item::as_table_like)
        .is_some_and(|t| t.is_empty());
    if empty_desktop && previous_locale.is_none() {
        doc.remove("desktop");
    }
    let mut tx = FileTransaction::stage_with_snapshot(
        config_toml.to_path_buf(),
        Some(bytes),
        doc.to_string().into_bytes(),
    )
    .map_err(|_| "config_write_failed")?;
    tx.commit().map_err(|_| "config_write_failed")?;
    Ok(())
}

fn set_codex_global_state_locale(
    path: &Path,
    locale: &str,
    previous: Option<&AppliedState>,
) -> Result<Option<ConfigLocaleRecord>, &'static str> {
    let Some(bytes) = snapshot(path).map_err(|_| "config_write_failed")? else {
        return Ok(None);
    };
    let Ok(Value::Object(mut root)) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    let current = root
        .get("localeOverride")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let previous_locale = previous
        .and_then(|s| s.configs.iter().find(|c| c.path == path.to_string_lossy()))
        .map(|c| c.previous_locale.clone())
        .unwrap_or(current);
    root.insert("localeOverride".into(), Value::String(locale.to_owned()));
    let encoded =
        serde_json::to_vec_pretty(&Value::Object(root)).map_err(|_| "config_write_failed")?;
    let mut tx = FileTransaction::stage_with_snapshot(path.to_path_buf(), Some(bytes), encoded)
        .map_err(|_| "config_write_failed")?;
    tx.commit().map_err(|_| "config_write_failed")?;
    Ok(Some(ConfigLocaleRecord {
        path: path.to_string_lossy().into_owned(),
        previous_locale,
        applied_locale: locale.to_owned(),
    }))
}

fn restore_codex_global_state_locale(
    path: &Path,
    previous_locale: Option<&str>,
) -> Result<(), &'static str> {
    if !path.is_file() {
        return Ok(());
    }
    let Some(bytes) = snapshot(path).map_err(|_| "config_write_failed")? else {
        return Ok(());
    };
    let Ok(Value::Object(mut root)) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    match previous_locale {
        Some(prev) => {
            root.insert("localeOverride".into(), Value::String(prev.to_owned()));
        }
        None => {
            root.remove("localeOverride");
        }
    }
    let encoded =
        serde_json::to_vec_pretty(&Value::Object(root)).map_err(|_| "config_write_failed")?;
    let mut tx = FileTransaction::stage_with_snapshot(path.to_path_buf(), Some(bytes), encoded)
        .map_err(|_| "config_write_failed")?;
    tx.commit().map_err(|_| "config_write_failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_localization::asar::build_test_asar;

    #[test]
    fn codex_localization_preserves_yeschoy_provider_config_and_restores_cleanly() {
        let dir = yeschoy_tools::common::temporary_working_directory("l10n-codex").unwrap();
        let codex_home = dir.join(".codex");
        fs::create_dir_all(&codex_home).unwrap();
        let initial_toml = "\
# user comment
model_provider = \"yeschoy\"
model = \"gpt-5\"

[model_providers.yeschoy]
base_url = \"http://127.0.0.1:15731/codex/v1\"
";
        fs::write(codex_home.join("config.toml"), initial_toml).unwrap();

        let resources = dir.join("Codex.app").join("Contents").join("Resources");
        fs::create_dir_all(&resources).unwrap();
        let orig_asar = build_test_asar(&[("webview/assets/app.js", b"label:\"Settings\"")]);
        fs::write(resources.join("app.asar"), &orig_asar).unwrap();

        let layout = CodexLayout {
            app_root: dir.join("Codex.app"),
            app_asar: Some(resources.join("app.asar")),
            info_plist: None,
            electron_framework: None,
            windows_exe: None,
            protected_bundle: false,
        };
        let entry = PackEntry {
            tool_id: "codex_desktop".into(),
            locale: "zh-CN".into(),
            version: "0.1.2".into(),
            filename: "codex-desktop-zh-CN-0.1.2.zip".into(),
            sha256: "b".repeat(64),
            size: 128,
            source_repo: "xqnode/codex-zh-CN".into(),
            source_release: "0.1.2".into(),
            license: "MIT".into(),
        };
        let mut pack_files = BTreeMap::new();
        pack_files.insert(
            "native-menu-zh-CN.json".into(),
            r#"{"menu.file":"文件"}"#.as_bytes().to_vec(),
        );
        pack_files.insert(
            "webview-zh-CN.json".into(),
            r#"[["label:\"Settings\"","label:\"设置\""]]"#.as_bytes().to_vec(),
        );

        let state_root = dir.join("state");
        let applied = apply_codex_localization(
            &layout,
            &codex_home,
            &state_root,
            "26.311.0",
            &entry,
            &pack_files,
            None,
        )
        .unwrap();
        assert_eq!(applied.applied_mode, "full");

        // config.toml keeps user comment + YesChoy provider AND adds [desktop].localeOverride.
        let updated_toml = fs::read_to_string(codex_home.join("config.toml")).unwrap();
        assert!(updated_toml.contains("# user comment"));
        assert!(updated_toml.contains("model_provider = \"yeschoy\""));
        assert!(updated_toml.contains("localeOverride = \"zh-CN\""));

        // app.asar now has native-menu-locales/zh-CN.json and translated webview label.
        let patched_asar =
            AsarArchive::parse(fs::read(resources.join("app.asar")).unwrap()).unwrap();
        assert!(patched_asar
            .entry("native-menu-locales/zh-CN.json")
            .is_some());
        let js = std::str::from_utf8(
            patched_asar
                .read_entry("webview/assets/app.js")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(js.contains("设置"));

        // Restore brings back exact ASAR and removes [desktop].localeOverride while keeping YesChoy config.
        restore_codex_localization(&state_root, &applied).unwrap();
        assert_eq!(fs::read(resources.join("app.asar")).unwrap(), orig_asar);
        let restored_toml = fs::read_to_string(codex_home.join("config.toml")).unwrap();
        assert!(restored_toml.contains("model_provider = \"yeschoy\""));
        assert!(!restored_toml.contains("localeOverride"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_store_codex_uses_safe_locale_only_mode() {
        let dir = yeschoy_tools::common::temporary_working_directory("l10n-codex-msix").unwrap();
        let codex_home = dir.join(".codex");
        fs::create_dir_all(&codex_home).unwrap();
        let layout = CodexLayout {
            app_root: PathBuf::from(r"C:\Program Files\WindowsApps\OpenAI.Codex_1.0"),
            app_asar: None,
            info_plist: None,
            electron_framework: None,
            windows_exe: None,
            protected_bundle: true,
        };
        let entry = PackEntry {
            tool_id: "codex_desktop".into(),
            locale: "zh-CN".into(),
            version: "0.1.2".into(),
            filename: "codex-desktop-zh-CN-0.1.2.zip".into(),
            sha256: "b".repeat(64),
            size: 128,
            source_repo: "xqnode/codex-zh-CN".into(),
            source_release: "0.1.2".into(),
            license: "MIT".into(),
        };
        let state_root = dir.join("state");
        let applied = apply_codex_localization(
            &layout,
            &codex_home,
            &state_root,
            "26.900.0",
            &entry,
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        assert_eq!(applied.applied_mode, "locale_only");
        assert!(fs::read_to_string(codex_home.join("config.toml"))
            .unwrap()
            .contains("localeOverride = \"zh-CN\""));
        let _ = fs::remove_dir_all(&dir);
    }
}
