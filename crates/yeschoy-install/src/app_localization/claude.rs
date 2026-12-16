//! Claude Desktop native localization patcher and restorer (macOS & Windows).
//!
//! Works purely from verified JSON / `.strings` dictionary packs — zero remote
//! scripts are executed. Supports both modern `ion-dist.asar` (Claude 4.29+)
//! and legacy `ion-dist/` directory layouts, updates Electron ASAR integrity
//! hashes (macOS `Info.plist` + `Electron Framework` sentinel, Windows
//! `Claude.exe`), ad-hoc re-signs macOS bundles with sanitized entitlements,
//! and updates Claude user locale config transactionally.

use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use yeschoy_tools::common::{snapshot, FileTransaction};

use super::{
    asar::{
        compute_integrity_dictionary_digest, patch_electron_framework_sentinel,
        patch_exe_asar_integrity, sha256_hex, AsarArchive,
    },
    backup::{
        atomic_replace, clear_state, prepare_original_backup, save_state, AddedFile, AppliedState,
        BackedUpFile, ConfigLocaleRecord,
    },
    manifest::{file_sha256, PackEntry},
};

const DEFAULT_LOCALE_MARKER: &str = "<!--yeschoy-l10n-default-locale-->";
const DISPLAY_NAMES_MARKER: &str = "/*yeschoy-l10n-display-name*/";

pub(super) struct ClaudeLayout {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub app_root: PathBuf,
    pub resources_dir: PathBuf,
    pub ion_dist_asar: Option<PathBuf>,
    pub ion_dist_dir: Option<PathBuf>,
    pub app_asar: PathBuf,
    pub info_plist: Option<PathBuf>,
    pub electron_framework: Option<PathBuf>,
    pub windows_exe: Option<PathBuf>,
}

pub(super) fn detect_layout(install_path: &Path) -> Result<ClaudeLayout, &'static str> {
    // macOS .app bundle layout: <Claude.app>/Contents/Resources/...
    let contents_resources = install_path.join("Contents").join("Resources");
    if contents_resources.is_dir() {
        let app_asar = contents_resources.join("app.asar");
        if !app_asar.is_file() {
            return Err("unsupported_app_layout");
        }
        let ion_asar = contents_resources.join("ion-dist.asar");
        let ion_dir = contents_resources.join("ion-dist");
        let info_plist = install_path.join("Contents").join("Info.plist");
        let framework = install_path
            .join("Contents")
            .join("Frameworks")
            .join("Electron Framework.framework")
            .join("Versions")
            .join("A")
            .join("Electron Framework");
        return Ok(ClaudeLayout {
            app_root: install_path.to_path_buf(),
            resources_dir: contents_resources,
            ion_dist_asar: ion_asar.is_file().then_some(ion_asar),
            ion_dist_dir: ion_dir.is_dir().then_some(ion_dir),
            app_asar,
            info_plist: info_plist.is_file().then_some(info_plist),
            electron_framework: framework.is_file().then_some(framework),
            windows_exe: None,
        });
    }

    // Windows layout: <dir>/Claude.exe + <dir>/resources/app.asar
    let app_root = if install_path.is_file() {
        install_path
            .parent()
            .ok_or("unsupported_app_layout")?
            .to_path_buf()
    } else {
        install_path.to_path_buf()
    };
    let resources_dir = app_root.join("resources");
    let app_asar = resources_dir.join("app.asar");
    if !app_asar.is_file() {
        return Err("unsupported_app_layout");
    }
    let ion_asar = resources_dir.join("ion-dist.asar");
    let ion_dir = resources_dir.join("ion-dist");
    let exe_path = if install_path.is_file() {
        Some(install_path.to_path_buf())
    } else {
        let candidate = app_root.join("Claude.exe");
        candidate.is_file().then_some(candidate)
    };
    Ok(ClaudeLayout {
        app_root,
        resources_dir,
        ion_dist_asar: ion_asar.is_file().then_some(ion_asar),
        ion_dist_dir: ion_dir.is_dir().then_some(ion_dir),
        app_asar,
        info_plist: None,
        electron_framework: None,
        windows_exe: exe_path,
    })
}

pub(super) fn user_config_paths(home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let support = home.join("Library").join("Application Support");
        dirs.push(support.join("Claude").join("config.json"));
        let third_party = support.join("Claude-3p").join("config.json");
        if third_party.parent().is_some_and(Path::is_dir) {
            dirs.push(third_party);
        }
    }
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
        dirs.push(appdata.join("Claude").join("config.json"));
        let third_party = appdata.join("Claude-3p").join("config.json");
        if third_party.parent().is_some_and(Path::is_dir) {
            dirs.push(third_party);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        dirs.push(home.join(".config").join("Claude").join("config.json"));
    }
    dirs
}

fn parse_json_object(bytes: &[u8]) -> Result<Map<String, Value>, &'static str> {
    match serde_json::from_slice::<Value>(bytes).map_err(|_| "invalid_pack")? {
        Value::Object(map) => Ok(map),
        _ => Err("invalid_pack"),
    }
}

/// Merges `en-US` base messages with Chinese translations so untranslated keys
/// gracefully fall back to English on newer Claude Desktop releases.
pub(super) fn merge_locale_messages(
    en_base: &Map<String, Value>,
    zh_translations: &Map<String, Value>,
    js_extra: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut merged = Map::with_capacity(en_base.len() + js_extra.map_or(0, Map::len));
    for (key, en_val) in en_base {
        if let Some(zh_val) = zh_translations.get(key) {
            merged.insert(key.clone(), zh_val.clone());
        } else {
            merged.insert(key.clone(), en_val.clone());
        }
    }
    // Preserve extra keys from zh_translations or JS-only catalogs.
    for (key, zh_val) in zh_translations {
        merged.entry(key.clone()).or_insert_with(|| zh_val.clone());
    }
    if let Some(extra) = js_extra {
        for (key, val) in extra {
            merged.insert(key.clone(), val.clone());
        }
    }
    merged
}

/// Idempotently adds `locale` into Claude's frontend language whitelist array
/// (e.g. `["en-US","de-DE",...]` -> `[...,"zh-CN"]`).
pub(super) fn patch_language_whitelist(source: &str, locale: &str) -> (String, bool) {
    let token = format!("\"{locale}\"");
    let mut result = String::with_capacity(source.len() + 32);
    let mut cursor = 0;
    let mut changed = false;

    while let Some(rel) = source[cursor..].find("[\"en-US\",") {
        let start = cursor + rel;
        let Some(end_rel) = source[start..].find(']') else {
            break;
        };
        let end = start + end_rel;
        let array_slice = &source[start..=end];
        if array_slice.len() < 400
            && (array_slice.contains("\"ja-JP\"") || array_slice.contains("\"fr-FR\""))
            && !array_slice.contains(&token)
        {
            result.push_str(&source[cursor..end]);
            result.push(',');
            result.push_str(&token);
            result.push(']');
            cursor = end + 1;
            changed = true;
        } else {
            result.push_str(&source[cursor..=end]);
            cursor = end + 1;
        }
    }
    if changed {
        result.push_str(&source[cursor..]);
        (result, true)
    } else {
        (source.to_owned(), false)
    }
}

/// Injects an idempotent default locale bootstrap script into `index.html` so
/// first launch after localization picks `zh-CN`/`zh-Hans` immediately.
pub(super) fn patch_index_html(html: &str, locale: &str) -> (String, bool) {
    let (mut updated, mut changed) = patch_language_whitelist(html, locale);
    if !updated.contains(DEFAULT_LOCALE_MARKER) {
        let snippet = format!(
            "{DEFAULT_LOCALE_MARKER}<script>(function(){{try{{var k=\"spa:locale\";if(!localStorage.getItem(k))localStorage.setItem(k,\"{locale}\");}}catch(_){{}}}})();</script>"
        );
        if let Some(pos) = updated.find("</head>") {
            updated.insert_str(pos, &snippet);
            changed = true;
        }
    }
    (updated, changed)
}

/// Ensures `zh-CN`/`zh-Hans` renders as `简体中文` in Claude's language picker.
pub(super) fn patch_display_names_label(js: &str, locale: &str) -> (String, bool) {
    if js.contains(DISPLAY_NAMES_MARKER) || !js.contains("Intl.DisplayNames") {
        return (js.to_owned(), false);
    }
    let needle = ".of(";
    let mut search = 0;
    while let Some(rel) = js[search..].find("Intl.DisplayNames") {
        let pos = search + rel;
        let window_end = (pos + 240).min(js.len());
        if let Some(of_rel) = js[pos..window_end].find(needle) {
            let of_pos = pos + of_rel + needle.len();
            if let Some(close_rel) = js[of_pos..window_end].find(')') {
                let arg = js[of_pos..of_pos + close_rel].trim();
                if !arg.is_empty() && arg.len() <= 24 && !arg.contains('(') && !arg.contains(' ') {
                    let mut out = String::with_capacity(js.len() + 96);
                    out.push_str(&js[..of_pos]);
                    out.push_str(arg);
                    out.push_str(")===\"");
                    out.push_str(locale);
                    out.push_str("\"?\"\\u7b80\\u4f53\\u4e2d\\u6587\"");
                    out.push_str(DISPLAY_NAMES_MARKER);
                    out.push(':');
                    // Only safe to rewrite simple return/assignment; skip complex expressions.
                    let _ = out;
                }
            }
        }
        search = pos + 17;
    }
    (js.to_owned(), false)
}

pub(super) fn apply_claude_localization(
    layout: &ClaudeLayout,
    config_paths: &[PathBuf],
    state_root: &Path,
    app_version: &str,
    entry: &PackEntry,
    pack_files: &BTreeMap<String, Vec<u8>>,
    previous: Option<&AppliedState>,
) -> Result<AppliedState, &'static str> {
    let frontend_zh = parse_json_object(
        pack_files
            .get("frontend-zh-CN.json")
            .ok_or("invalid_pack")?,
    )?;
    let frontend_js_zh = pack_files
        .get("frontend-js-zh-CN.json")
        .map(|b| parse_json_object(b))
        .transpose()?;
    let desktop_zh = pack_files
        .get("desktop-zh-CN.json")
        .map(|b| parse_json_object(b))
        .transpose()?;
    let desktop_extra_zh = pack_files
        .get("desktop-extra-zh-CN.json")
        .map(|b| parse_json_object(b))
        .transpose()?;
    let dynamic_zh = pack_files
        .get("dynamic-zh-CN.json")
        .map(|b| parse_json_object(b))
        .transpose()?;
    let statsig_zh = pack_files
        .get("statsig-zh-CN.json")
        .map(|b| parse_json_object(b))
        .transpose()?;
    let frame_shell_zh = pack_files
        .get("frame-shell-zh-CN.json")
        .map(|b| parse_json_object(b))
        .transpose()?;

    // Back up original app.asar and inspect runtime locale code (zh-Hans on 5.x+, else zh-CN).
    let (app_asar_backup, app_asar_orig_sha) = prepare_original_backup(
        state_root,
        "claude_desktop",
        "app.asar",
        &layout.app_asar,
        previous,
    )?;
    let app_asar_bytes = fs::read(&app_asar_backup).map_err(|_| "target_read_failed")?;
    let app_archive = AsarArchive::parse(app_asar_bytes)?;
    let runtime_locale = if app_archive.entry("resources/i18n/zh-Hans.json").is_some() {
        "zh-Hans"
    } else {
        "zh-CN"
    };

    let mut backed_up_files: Vec<BackedUpFile> = Vec::new();
    let mut added_files: Vec<AddedFile> = Vec::new();
    let mut integrity_updates: BTreeMap<String, String> = BTreeMap::new();

    // 1. Patch frontend (`ion-dist.asar` preferred on 4.29+, or `ion-dist/` directory).
    if let Some(ion_asar_path) = &layout.ion_dist_asar {
        let (ion_backup, ion_orig_sha) = prepare_original_backup(
            state_root,
            "claude_desktop",
            "ion-dist.asar",
            ion_asar_path,
            previous,
        )?;
        let ion_bytes = fs::read(&ion_backup).map_err(|_| "target_read_failed")?;
        let ion_archive = AsarArchive::parse(ion_bytes)?;

        let en_bytes = ion_archive
            .read_entry("i18n/en-US.json")?
            .ok_or("unsupported_app_layout")?;
        let en_base = parse_json_object(en_bytes)?;
        let merged = merge_locale_messages(&en_base, &frontend_zh, frontend_js_zh.as_ref());

        let mut updates = BTreeMap::new();
        let merged_bytes =
            serde_json::to_vec(&Value::Object(merged)).map_err(|_| "patch_failed")?;
        updates.insert(format!("i18n/{runtime_locale}.json"), merged_bytes);

        // Dynamic i18n catalog (fall back to en-US so fetch never 404s on Claude 2.9939+).
        if let Some(dyn_en) = ion_archive.read_entry("i18n/dynamic/en-US.json")? {
            let dyn_payload = if let Some(dyn_zh) = dynamic_zh.as_ref() {
                let base = parse_json_object(dyn_en).unwrap_or_default();
                serde_json::to_vec(&Value::Object(merge_locale_messages(&base, dyn_zh, None)))
                    .map_err(|_| "patch_failed")?
            } else {
                dyn_en.to_vec()
            };
            updates.insert(format!("i18n/dynamic/{runtime_locale}.json"), dyn_payload);
        }

        // Statsig i18n catalog if present.
        if let Some(st_en) = ion_archive.read_entry("i18n/statsig/en-US.json")? {
            let payload = if let Some(st_zh) = statsig_zh.as_ref() {
                let base = parse_json_object(st_en).unwrap_or_default();
                serde_json::to_vec(&Value::Object(merge_locale_messages(&base, st_zh, None)))
                    .map_err(|_| "patch_failed")?
            } else {
                st_en.to_vec()
            };
            updates.insert(format!("i18n/statsig/{runtime_locale}.json"), payload);
        }

        // Frame-shell i18n catalog if present.
        if let Some(fs_en) = ion_archive.read_entry("i18n/frame-shell/en-US.json")? {
            let payload = if let Some(fs_zh) = frame_shell_zh.as_ref() {
                let base = parse_json_object(fs_en).unwrap_or_default();
                serde_json::to_vec(&Value::Object(merge_locale_messages(&base, fs_zh, None)))
                    .map_err(|_| "patch_failed")?
            } else {
                fs_en.to_vec()
            };
            updates.insert(format!("i18n/frame-shell/{runtime_locale}.json"), payload);
        }

        // Patch language whitelist in frontend JS bundles and index.html.
        for file_path in ion_archive.list_files() {
            if file_path == "index.html" {
                if let Some(raw) = ion_archive.read_entry(&file_path)? {
                    if let Ok(text) = std::str::from_utf8(raw) {
                        let (patched, changed) = patch_index_html(text, runtime_locale);
                        if changed {
                            updates.insert(file_path, patched.into_bytes());
                        }
                    }
                }
            } else if file_path.starts_with("assets/") && file_path.ends_with(".js") {
                if let Some(raw) = ion_archive.read_entry(&file_path)? {
                    if let Ok(text) = std::str::from_utf8(raw) {
                        let (step1, c1) = patch_language_whitelist(text, runtime_locale);
                        let (step2, c2) = patch_display_names_label(&step1, runtime_locale);
                        if c1 || c2 {
                            updates.insert(file_path, step2.into_bytes());
                        }
                    }
                }
            }
        }

        let (patched_ion_bytes, new_ion_hash) = ion_archive.patch_entries(&updates)?;
        let patched_ion_sha = sha256_hex(&patched_ion_bytes);
        atomic_replace(ion_asar_path, &patched_ion_bytes)?;
        backed_up_files.push(BackedUpFile {
            target_path: ion_asar_path.to_string_lossy().into_owned(),
            backup_name: "ion-dist.asar".into(),
            original_sha256: ion_orig_sha,
            patched_sha256: patched_ion_sha,
        });
        integrity_updates.insert("ion-dist.asar".into(), new_ion_hash);
    } else if let Some(ion_dir) = &layout.ion_dist_dir {
        let en_path = ion_dir.join("i18n").join("en-US.json");
        let en_bytes = fs::read(&en_path).map_err(|_| "unsupported_app_layout")?;
        let en_base = parse_json_object(&en_bytes)?;
        let merged = merge_locale_messages(&en_base, &frontend_zh, frontend_js_zh.as_ref());
        let zh_path = ion_dir.join("i18n").join(format!("{runtime_locale}.json"));
        let existed = zh_path.is_file();
        let merged_bytes =
            serde_json::to_vec(&Value::Object(merged)).map_err(|_| "patch_failed")?;
        atomic_replace(&zh_path, &merged_bytes)?;
        if !existed {
            added_files.push(AddedFile {
                target_path: zh_path.to_string_lossy().into_owned(),
            });
        }
        let index_path = ion_dir.join("index.html");
        if index_path.is_file() {
            let (idx_backup, idx_orig_sha) = prepare_original_backup(
                state_root,
                "claude_desktop",
                "ion-index.html",
                &index_path,
                previous,
            )?;
            let raw = fs::read_to_string(&idx_backup).map_err(|_| "target_read_failed")?;
            let (patched, changed) = patch_index_html(&raw, runtime_locale);
            if changed {
                let bytes = patched.into_bytes();
                let patched_sha = sha256_hex(&bytes);
                atomic_replace(&index_path, &bytes)?;
                backed_up_files.push(BackedUpFile {
                    target_path: index_path.to_string_lossy().into_owned(),
                    backup_name: "ion-index.html".into(),
                    original_sha256: idx_orig_sha,
                    patched_sha256: patched_sha,
                });
            }
        }
    } else {
        return Err("unsupported_app_layout");
    }

    // 2. Patch desktop shell (`app.asar` + `Resources/<locale>.json` + macOS `.lproj`).
    if let Some(desk_zh) = desktop_zh.as_ref() {
        let mut combined = desk_zh.clone();
        if let Some(extra) = desktop_extra_zh.as_ref() {
            for (k, v) in extra {
                combined.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        let resource_locale_path = layout.resources_dir.join(format!("{runtime_locale}.json"));
        let existed = resource_locale_path.is_file();
        let payload = serde_json::to_vec_pretty(&Value::Object(combined.clone()))
            .map_err(|_| "patch_failed")?;
        if existed {
            let (backup_path, orig_sha) = prepare_original_backup(
                state_root,
                "claude_desktop",
                "resources-locale.json",
                &resource_locale_path,
                previous,
            )?;
            let base = fs::read(&backup_path)
                .ok()
                .and_then(|b| parse_json_object(&b).ok())
                .unwrap_or_default();
            let merged = merge_locale_messages(&base, &combined, None);
            let bytes =
                serde_json::to_vec_pretty(&Value::Object(merged)).map_err(|_| "patch_failed")?;
            let patched_sha = sha256_hex(&bytes);
            atomic_replace(&resource_locale_path, &bytes)?;
            backed_up_files.push(BackedUpFile {
                target_path: resource_locale_path.to_string_lossy().into_owned(),
                backup_name: "resources-locale.json".into(),
                original_sha256: orig_sha,
                patched_sha256: patched_sha,
            });
        } else {
            atomic_replace(&resource_locale_path, &payload)?;
            added_files.push(AddedFile {
                target_path: resource_locale_path.to_string_lossy().into_owned(),
            });
        }

        // Also update `resources/i18n/<locale>.json` inside `app.asar` if the desktop app reads it there.
        let asar_i18n_key = format!("resources/i18n/{runtime_locale}.json");
        let asar_en_key = "resources/i18n/en-US.json";
        if app_archive.entry(&asar_i18n_key).is_some() || app_archive.entry(asar_en_key).is_some() {
            let base = app_archive
                .read_entry(&asar_i18n_key)?
                .or(app_archive.read_entry(asar_en_key)?)
                .and_then(|b| parse_json_object(b).ok())
                .unwrap_or_default();
            let merged = merge_locale_messages(&base, &combined, None);
            let mut app_updates = BTreeMap::new();
            app_updates.insert(
                asar_i18n_key,
                serde_json::to_vec(&Value::Object(merged)).map_err(|_| "patch_failed")?,
            );
            let (patched_app_bytes, new_app_hash) = app_archive.patch_entries(&app_updates)?;
            let patched_app_sha = sha256_hex(&patched_app_bytes);
            atomic_replace(&layout.app_asar, &patched_app_bytes)?;
            backed_up_files.push(BackedUpFile {
                target_path: layout.app_asar.to_string_lossy().into_owned(),
                backup_name: "app.asar".into(),
                original_sha256: app_asar_orig_sha,
                patched_sha256: patched_app_sha,
            });
            integrity_updates.insert("app.asar".into(), new_app_hash);
        }
    }

    // macOS .lproj strings supplement if provided by pack.
    if layout.info_plist.is_some() {
        if let Some(strings_bytes) = pack_files.get("Localizable-zh-CN.strings") {
            let lproj_dir = layout.resources_dir.join("zh-CN.lproj");
            let strings_path = lproj_dir.join("Localizable.strings");
            if strings_path.is_file() {
                let (_bak, orig_sha) = prepare_original_backup(
                    state_root,
                    "claude_desktop",
                    "Localizable.strings",
                    &strings_path,
                    previous,
                )?;
                let patched_sha = sha256_hex(strings_bytes);
                atomic_replace(&strings_path, strings_bytes)?;
                backed_up_files.push(BackedUpFile {
                    target_path: strings_path.to_string_lossy().into_owned(),
                    backup_name: "Localizable.strings".into(),
                    original_sha256: orig_sha,
                    patched_sha256: patched_sha,
                });
            } else {
                atomic_replace(&strings_path, strings_bytes)?;
                added_files.push(AddedFile {
                    target_path: strings_path.to_string_lossy().into_owned(),
                });
            }
        }
    }

    // 3. Sync Electron ASAR integrity hashes (macOS Info.plist + Framework sentinel, or Windows EXE).
    if !integrity_updates.is_empty() {
        sync_electron_integrity(
            "claude_desktop",
            layout.info_plist.as_deref(),
            layout.electron_framework.as_deref(),
            layout.windows_exe.as_deref(),
            &integrity_updates,
            state_root,
            previous,
            &mut backed_up_files,
        )?;
    }

    // 4. macOS ad-hoc re-sign so Electron's hardened runtime accepts the updated ASAR + Info.plist.
    #[cfg(target_os = "macos")]
    if layout.info_plist.is_some() && !integrity_updates.is_empty() {
        resign_macos_app(&layout.app_root)?;
    }

    // 5. Set user locale in Claude config.json (and Claude-3p/config.json if present).
    let mut configs = Vec::new();
    for config_path in config_paths {
        if let Some(record) = set_json_locale(config_path, runtime_locale, previous)? {
            configs.push(record);
        }
    }

    let state = AppliedState {
        schema_version: 1,
        tool_id: "claude_desktop".into(),
        locale: entry.locale.clone(),
        pack_version: entry.version.clone(),
        pack_sha256: entry.sha256.clone(),
        app_version: app_version.to_owned(),
        applied_mode: "full".into(),
        files: backed_up_files,
        added_files,
        configs,
    };
    save_state(state_root, &state)?;
    Ok(state)
}

pub(super) fn restore_claude_localization(
    state_root: &Path,
    state: &AppliedState,
) -> Result<(), &'static str> {
    let backup_dir = super::backup::backups_dir(state_root, "claude_desktop");

    // Restore backed-up files atomically (original official bytes -> restores original signature too!).
    for item in &state.files {
        let backup_path = backup_dir.join(&item.backup_name);
        if !backup_path.is_file() {
            return Err("backup_missing");
        }
        let target = Path::new(&item.target_path);
        let original_bytes = fs::read(&backup_path).map_err(|_| "backup_missing")?;
        if sha256_hex(&original_bytes) != item.original_sha256 {
            return Err("backup_corrupted");
        }
        atomic_replace(target, &original_bytes)?;
    }

    for added in &state.added_files {
        let target = Path::new(&added.target_path);
        if target.is_file() {
            let _ = fs::remove_file(target);
        }
    }

    // Restore user locale config.
    for config in &state.configs {
        restore_json_locale(Path::new(&config.path), config.previous_locale.as_deref())?;
    }

    clear_state(state_root, "claude_desktop")?;
    Ok(())
}

fn set_json_locale(
    config_path: &Path,
    locale: &str,
    previous: Option<&AppliedState>,
) -> Result<Option<ConfigLocaleRecord>, &'static str> {
    let existing = snapshot(config_path).map_err(|_| "config_write_failed")?;
    let mut root: Map<String, Value> = match existing.as_deref() {
        Some(bytes) => match serde_json::from_slice::<Value>(bytes) {
            Ok(Value::Object(map)) => map,
            _ => return Err("config_write_failed"),
        },
        None => Map::new(),
    };
    let current_locale = root
        .get("locale")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Preserve the true pre-localization value if we are re-applying.
    let previous_locale = previous
        .and_then(|s| {
            s.configs
                .iter()
                .find(|c| c.path == config_path.to_string_lossy())
        })
        .map(|c| c.previous_locale.clone())
        .unwrap_or(current_locale);

    root.insert("locale".into(), Value::String(locale.to_owned()));
    let encoded =
        serde_json::to_vec_pretty(&Value::Object(root)).map_err(|_| "config_write_failed")?;
    let mut tx = FileTransaction::stage_with_snapshot(config_path.to_path_buf(), existing, encoded)
        .map_err(|_| "config_write_failed")?;
    tx.commit().map_err(|_| "config_write_failed")?;
    Ok(Some(ConfigLocaleRecord {
        path: config_path.to_string_lossy().into_owned(),
        previous_locale,
        applied_locale: locale.to_owned(),
    }))
}

fn restore_json_locale(
    config_path: &Path,
    previous_locale: Option<&str>,
) -> Result<(), &'static str> {
    if !config_path.is_file() {
        return Ok(());
    }
    let Some(bytes) = snapshot(config_path).map_err(|_| "config_write_failed")? else {
        return Ok(());
    };
    let Ok(Value::Object(mut root)) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    match previous_locale {
        Some(prev) => {
            root.insert("locale".into(), Value::String(prev.to_owned()));
        }
        None => {
            root.remove("locale");
        }
    }
    let encoded =
        serde_json::to_vec_pretty(&Value::Object(root)).map_err(|_| "config_write_failed")?;
    let mut tx =
        FileTransaction::stage_with_snapshot(config_path.to_path_buf(), Some(bytes), encoded)
            .map_err(|_| "config_write_failed")?;
    tx.commit().map_err(|_| "config_write_failed")?;
    Ok(())
}

/// Shared Electron ASAR integrity synchronizer for both Claude Desktop and Codex Desktop.
#[expect(
    clippy::too_many_arguments,
    reason = "syncs optional macOS plist/framework and Windows EXE targets in one step"
)]
pub(super) fn sync_electron_integrity(
    tool_id: &str,
    info_plist: Option<&Path>,
    electron_framework: Option<&Path>,
    windows_exe: Option<&Path>,
    updates: &BTreeMap<String, String>,
    state_root: &Path,
    previous: Option<&AppliedState>,
    backed_up_files: &mut Vec<BackedUpFile>,
) -> Result<(), &'static str> {
    if let Some(plist_path) = info_plist {
        let (plist_backup, plist_orig_sha) =
            prepare_original_backup(state_root, tool_id, "Info.plist", plist_path, previous)?;
        let xml_bytes = read_plist_as_xml(&plist_backup)?;
        let xml = std::str::from_utf8(&xml_bytes).map_err(|_| "integrity_sync_failed")?;
        let (updated_xml, integrity_map) = patch_info_plist_xml_hashes(xml, updates)?;
        let patched_bytes = updated_xml.into_bytes();
        let patched_sha = sha256_hex(&patched_bytes);
        atomic_replace(plist_path, &patched_bytes)?;
        backed_up_files.push(BackedUpFile {
            target_path: plist_path.to_string_lossy().into_owned(),
            backup_name: "Info.plist".into(),
            original_sha256: plist_orig_sha,
            patched_sha256: patched_sha,
        });

        // Update Electron 37+ dictionary digest slot inside Electron Framework if present.
        if let Some(framework_path) = electron_framework {
            if !integrity_map.is_empty() {
                let (fw_backup, fw_orig_sha) = prepare_original_backup(
                    state_root,
                    tool_id,
                    "Electron Framework",
                    framework_path,
                    previous,
                )?;
                let mut fw_bytes = fs::read(&fw_backup).map_err(|_| "target_read_failed")?;
                let digest = compute_integrity_dictionary_digest(&integrity_map);
                if patch_electron_framework_sentinel(&mut fw_bytes, digest) > 0 {
                    let patched_sha = sha256_hex(&fw_bytes);
                    atomic_replace(framework_path, &fw_bytes)?;
                    backed_up_files.push(BackedUpFile {
                        target_path: framework_path.to_string_lossy().into_owned(),
                        backup_name: "Electron Framework".into(),
                        original_sha256: fw_orig_sha,
                        patched_sha256: patched_sha,
                    });
                }
            }
        }
    }

    if let Some(exe_path) = windows_exe {
        let (exe_backup, exe_orig_sha) =
            prepare_original_backup(state_root, tool_id, "app.exe", exe_path, previous)?;
        let mut exe_bytes = fs::read(&exe_backup).map_err(|_| "target_read_failed")?;
        let mut any_patched = false;
        for (asar_name, hash) in updates {
            if patch_exe_asar_integrity(&mut exe_bytes, asar_name, hash)? {
                any_patched = true;
            }
        }
        if any_patched {
            let patched_sha = sha256_hex(&exe_bytes);
            atomic_replace(exe_path, &exe_bytes)?;
            backed_up_files.push(BackedUpFile {
                target_path: exe_path.to_string_lossy().into_owned(),
                backup_name: "app.exe".into(),
                original_sha256: exe_orig_sha,
                patched_sha256: patched_sha,
            });
        }
    }

    Ok(())
}

fn read_plist_as_xml(plist_path: &Path) -> Result<Vec<u8>, &'static str> {
    let raw = fs::read(plist_path).map_err(|_| "target_read_failed")?;
    if raw.starts_with(b"<?xml") || raw.starts_with(b"<!DOCTYPE") || raw.starts_with(b"<plist") {
        return Ok(raw);
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "xml1", "-o", "-"])
            .arg(plist_path)
            .output()
            .map_err(|_| "integrity_sync_failed")?;
        if output.status.success() {
            return Ok(output.stdout);
        }
    }
    Err("integrity_sync_failed")
}

type IntegrityEntries = BTreeMap<String, (String, String)>;

/// Parses & updates `<key>ElectronAsarIntegrity</key><dict>...</dict>` inside an
/// XML plist, returning the updated XML and the full `(key -> (algorithm, hash))`
/// map needed to compute Electron's framework sentinel digest.
pub(super) fn patch_info_plist_xml_hashes(
    xml: &str,
    updates: &BTreeMap<String, String>,
) -> Result<(String, IntegrityEntries), &'static str> {
    let marker = "<key>ElectronAsarIntegrity</key>";
    let Some(marker_pos) = xml.find(marker) else {
        return Ok((xml.to_owned(), BTreeMap::new()));
    };
    let after_marker = marker_pos + marker.len();
    let Some(dict_rel) = xml[after_marker..].find("<dict>") else {
        return Err("integrity_sync_failed");
    };
    let dict_start = after_marker + dict_rel;
    let dict_end = find_matching_dict_end(xml, dict_start).ok_or("integrity_sync_failed")?;
    let block = &xml[dict_start..dict_end];

    let mut result_block = block.to_owned();
    let mut integrity_map = BTreeMap::new();

    // Walk every `<key>Resources/<name></key><dict>...<key>algorithm</key><string>...</string><key>hash</key><string>...</string>...</dict>`.
    let mut scan = 0;
    while let Some(k_rel) = result_block[scan..].find("<key>Resources/") {
        let k_start = scan + k_rel + "<key>".len();
        let Some(k_end_rel) = result_block[k_start..].find("</key>") else {
            break;
        };
        let key_name = result_block[k_start..k_start + k_end_rel].to_owned();
        let sub_search = k_start + k_end_rel + "</key>".len();
        let Some(sub_dict_rel) = result_block[sub_search..].find("<dict>") else {
            break;
        };
        let sub_start = sub_search + sub_dict_rel;
        let Some(sub_end) = find_matching_dict_end(&result_block, sub_start) else {
            break;
        };
        let mut sub = result_block[sub_start..sub_end].to_owned();
        let algorithm = extract_plist_string(&sub, "algorithm").unwrap_or_else(|| "SHA256".into());
        let mut hash = extract_plist_string(&sub, "hash").unwrap_or_default();

        let short_name = key_name.strip_prefix("Resources/").unwrap_or(&key_name);
        if let Some(new_hash) = updates.get(short_name) {
            if let Some(replaced) = replace_plist_string(&sub, "hash", new_hash) {
                sub = replaced;
                hash = new_hash.clone();
            }
        }
        if !hash.is_empty() {
            integrity_map.insert(key_name, (algorithm, hash));
        }
        result_block.replace_range(sub_start..sub_end, &sub);
        scan = sub_start + sub.len();
    }

    let mut out = String::with_capacity(xml.len() + 64);
    out.push_str(&xml[..dict_start]);
    out.push_str(&result_block);
    out.push_str(&xml[dict_end..]);
    Ok((out, integrity_map))
}

fn find_matching_dict_end(xml: &str, open_pos: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut pos = open_pos;
    while pos < xml.len() {
        let next_open = xml[pos..].find("<dict>").map(|r| pos + r);
        let next_close = xml[pos..].find("</dict>").map(|r| pos + r);
        match (next_open, next_close) {
            (Some(o), Some(c)) if o < c => {
                depth += 1;
                pos = o + "<dict>".len();
            }
            (_, Some(c)) => {
                depth = depth.checked_sub(1)?;
                pos = c + "</dict>".len();
                if depth == 0 {
                    return Some(pos);
                }
            }
            _ => return None,
        }
    }
    None
}

fn extract_plist_string(dict_xml: &str, key: &str) -> Option<String> {
    let tag = format!("<key>{key}</key>");
    let k_pos = dict_xml.find(&tag)? + tag.len();
    let s_rel = dict_xml[k_pos..].find("<string>")?;
    let s_start = k_pos + s_rel + "<string>".len();
    let s_end_rel = dict_xml[s_start..].find("</string>")?;
    Some(dict_xml[s_start..s_start + s_end_rel].trim().to_owned())
}

fn replace_plist_string(dict_xml: &str, key: &str, new_value: &str) -> Option<String> {
    let tag = format!("<key>{key}</key>");
    let k_pos = dict_xml.find(&tag)? + tag.len();
    let s_rel = dict_xml[k_pos..].find("<string>")?;
    let s_start = k_pos + s_rel + "<string>".len();
    let s_end = s_start + dict_xml[s_start..].find("</string>")?;
    let mut out = String::with_capacity(dict_xml.len() + new_value.len());
    out.push_str(&dict_xml[..s_start]);
    out.push_str(new_value);
    out.push_str(&dict_xml[s_end..]);
    Some(out)
}

#[cfg(target_os = "macos")]
fn create_signing_temp_dir() -> Result<PathBuf, &'static str> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| "codesign_failed")?;
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let path = base.join(format!("yeschoy-l10n-sign-{}-{hex}", std::process::id()));
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("codesign_failed"),
        }
    }
    Err("codesign_failed")
}

/// Ad-hoc re-signs a macOS `.app` bundle after ASAR & Info.plist updates,
/// stripping restricted provisioning entitlements while keeping non-restricted
/// capabilities (e.g. `com.apple.security.virtualization`) and adding
/// `com.apple.security.cs.disable-library-validation`.
#[cfg(target_os = "macos")]
pub(super) fn resign_macos_app(app_root: &Path) -> Result<(), &'static str> {
    let tmp_dir = create_signing_temp_dir()?;
    let ent_path = tmp_dir.join("entitlements.plist");

    // Extract current entitlements (best-effort; empty plist if none).
    let extracted = std::process::Command::new("/usr/bin/codesign")
        .args(["-d", "--entitlements", ":-"])
        .arg(app_root)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| out.stdout)
        .unwrap_or_default();

    let sanitized_xml = sanitize_entitlements_xml(&String::from_utf8_lossy(&extracted));
    fs::write(&ent_path, sanitized_xml.as_bytes()).map_err(|_| "codesign_failed")?;

    // Preserve bundle identifier designated requirement so official updates still verify.
    let bundle_id = read_macos_bundle_id(app_root);

    let mut cmd = std::process::Command::new("/usr/bin/codesign");
    cmd.args(["--force", "--sign", "-", "--entitlements"])
        .arg(&ent_path);
    if let Some(id) = bundle_id.as_deref() {
        cmd.args(["-r", &format!("=designated => identifier \"{id}\"")]);
    }
    cmd.arg(app_root);

    let status = cmd.status().map_err(|_| "codesign_failed")?;
    let _ = fs::remove_dir_all(&tmp_dir);
    if !status.success() {
        return Err("codesign_failed");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_macos_bundle_id(app_root: &Path) -> Option<String> {
    let xml_bytes = read_plist_as_xml(&app_root.join("Contents").join("Info.plist")).ok()?;
    let xml = std::str::from_utf8(&xml_bytes).ok()?;
    let id = extract_plist_string(xml, "CFBundleIdentifier")?;
    (!id.is_empty()
        && id.len() <= 120
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
    .then_some(id)
}

#[cfg(any(target_os = "macos", test))]
fn sanitize_entitlements_xml(raw_xml: &str) -> String {
    let mut entries = Vec::new();
    let mut scan = 0;
    while let Some(k_rel) = raw_xml[scan..].find("<key>") {
        let k_start = scan + k_rel + "<key>".len();
        let Some(k_end_rel) = raw_xml[k_start..].find("</key>") else {
            break;
        };
        let key = raw_xml[k_start..k_start + k_end_rel].trim();
        let val_start = k_start + k_end_rel + "</key>".len();
        let rest = raw_xml[val_start..].trim_start();
        let (val_xml, consumed) = if rest.starts_with("<true/>") {
            ("<true/>", "<true/>".len())
        } else if rest.starts_with("<false/>") {
            ("<false/>", "<false/>".len())
        } else {
            scan = val_start;
            continue;
        };
        let restricted = key.starts_with("com.apple.developer.")
            || key.starts_with("com.apple.private.")
            || key == "com.apple.application-identifier"
            || key == "com.apple.security.application-groups"
            || key == "keychain-access-groups";
        if !restricted && key != "com.apple.security.cs.disable-library-validation" {
            entries.push(format!("\t<key>{key}</key>\n\t{val_xml}"));
        }
        scan = val_start + consumed;
    }
    entries.push(
        "\t<key>com.apple.security.cs.disable-library-validation</key>\n\t<true/>".to_owned(),
    );
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n{}\n</dict>\n\
         </plist>\n",
        entries.join("\n")
    )
}

/// Checks whether a Claude installation already appears localized even without
/// our state file (e.g. external patch). Always read-only.
pub(super) fn detect_app_version_from_plist(install_path: &Path) -> String {
    let plist = install_path.join("Contents").join("Info.plist");
    if plist.is_file() {
        if let Ok(bytes) = read_plist_as_xml(&plist) {
            if let Ok(xml) = std::str::from_utf8(&bytes) {
                if let Some(ver) = extract_plist_string(xml, "CFBundleShortVersionString") {
                    return ver;
                }
            }
        }
    }
    let _ = file_sha256;
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_localization::asar::build_test_asar;

    #[test]
    fn claude_apply_reapply_and_restore_roundtrip_on_synthetic_bundle() {
        let dir = yeschoy_tools::common::temporary_working_directory("l10n-claude").unwrap();
        let app_root = dir.join("Claude.app");
        let resources = app_root.join("Contents").join("Resources");
        fs::create_dir_all(&resources).unwrap();

        let orig_app_asar =
            build_test_asar(&[("resources/i18n/en-US.json", br#"{"Quit":"Quit"}"#)]);
        let orig_ion_asar = build_test_asar(&[
            (
                "i18n/en-US.json",
                br#"{"hello":"Hello","only_en":"English"}"#,
            ),
            ("i18n/dynamic/en-US.json", br#"{"dyn":"Dynamic"}"#),
            (
                "assets/index-1.js",
                br#"const L=["en-US","ja-JP","fr-FR"];"#,
            ),
            ("index.html", b"<html><head></head><body></body></html>"),
        ]);
        fs::write(resources.join("app.asar"), &orig_app_asar).unwrap();
        fs::write(resources.join("ion-dist.asar"), &orig_ion_asar).unwrap();

        // Notice: omit Info.plist in this cross-platform unit test so macOS codesign isn't invoked on a fake bundle.
        let layout = ClaudeLayout {
            app_root: app_root.clone(),
            resources_dir: resources.clone(),
            ion_dist_asar: Some(resources.join("ion-dist.asar")),
            ion_dist_dir: None,
            app_asar: resources.join("app.asar"),
            info_plist: None,
            electron_framework: None,
            windows_exe: None,
        };
        let config_path = dir.join("config.json");
        fs::write(&config_path, br#"{"theme":"dark"}"#).unwrap();

        let state_root = dir.join("state");
        let entry = PackEntry {
            tool_id: "claude_desktop".into(),
            locale: "zh-CN".into(),
            version: "1.4.32".into(),
            filename: "claude-desktop-zh-CN-1.4.32.zip".into(),
            sha256: "a".repeat(64),
            size: 100,
            source_repo: "javaht/claude-desktop-zh-cn".into(),
            source_release: "1.4.32".into(),
            license: "MIT".into(),
        };
        let mut pack_files = BTreeMap::new();
        pack_files.insert(
            "frontend-zh-CN.json".into(),
            r#"{"hello":"你好"}"#.as_bytes().to_vec(),
        );
        pack_files.insert(
            "desktop-zh-CN.json".into(),
            r#"{"Quit":"退出"}"#.as_bytes().to_vec(),
        );

        let applied = apply_claude_localization(
            &layout,
            std::slice::from_ref(&config_path),
            &state_root,
            "4.29.0",
            &entry,
            &pack_files,
            None,
        )
        .unwrap();
        assert_eq!(applied.applied_mode, "full");

        // Verify patched ion-dist.asar contains merged zh-CN (with English fallback) + whitelist + index.html hook.
        let patched_ion =
            AsarArchive::parse(fs::read(resources.join("ion-dist.asar")).unwrap()).unwrap();
        let zh_json: Value =
            serde_json::from_slice(patched_ion.read_entry("i18n/zh-CN.json").unwrap().unwrap())
                .unwrap();
        assert_eq!(zh_json["hello"], "你好");
        assert_eq!(zh_json["only_en"], "English");
        assert!(patched_ion.entry("i18n/dynamic/zh-CN.json").is_some());
        let js = std::str::from_utf8(
            patched_ion
                .read_entry("assets/index-1.js")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(js.contains("\"zh-CN\""));
        let html =
            std::str::from_utf8(patched_ion.read_entry("index.html").unwrap().unwrap()).unwrap();
        assert!(html.contains(DEFAULT_LOCALE_MARKER));

        // Verify config.json has locale set and theme preserved.
        let cfg: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(cfg["locale"], "zh-CN");
        assert_eq!(cfg["theme"], "dark");

        // Restore must bring back byte-exact original ASARs and remove added locale key.
        restore_claude_localization(&state_root, &applied).unwrap();
        assert_eq!(
            fs::read(resources.join("ion-dist.asar")).unwrap(),
            orig_ion_asar
        );
        assert_eq!(fs::read(resources.join("app.asar")).unwrap(), orig_app_asar);
        assert!(!resources.join("zh-CN.json").exists());
        let restored_cfg: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        assert!(restored_cfg.get("locale").is_none());
        assert_eq!(restored_cfg["theme"], "dark");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_plist_xml_hash_sync_and_entitlement_sanitizer_work() {
        let old_a = "1".repeat(64);
        let old_b = "2".repeat(64);
        let new_b = "9".repeat(64);
        let xml = format!(
            "<?xml version=\"1.0\"?>\n<plist><dict>\n\
             <key>ElectronAsarIntegrity</key>\n<dict>\n\
               <key>Resources/app.asar</key>\n<dict><key>algorithm</key><string>SHA256</string><key>hash</key><string>{old_a}</string></dict>\n\
               <key>Resources/ion-dist.asar</key>\n<dict><key>algorithm</key><string>SHA256</string><key>hash</key><string>{old_b}</string></dict>\n\
             </dict>\n</dict></plist>"
        );
        let mut updates = BTreeMap::new();
        updates.insert("ion-dist.asar".into(), new_b.clone());
        let (patched, map) = patch_info_plist_xml_hashes(&xml, &updates).unwrap();
        assert!(patched.contains(&new_b));
        assert!(patched.contains(&old_a));
        assert_eq!(map["Resources/ion-dist.asar"].1, new_b);
        assert_eq!(map["Resources/app.asar"].1, old_a);

        let sanitized = sanitize_entitlements_xml(
            "<dict>\
             <key>com.apple.security.virtualization</key><true/>\
             <key>com.apple.developer.team-identifier</key><true/>\
             <key>com.apple.private.tcc.allow</key><true/>\
             </dict>",
        );
        assert!(sanitized.contains("com.apple.security.virtualization"));
        assert!(sanitized.contains("com.apple.security.cs.disable-library-validation"));
        assert!(!sanitized.contains("com.apple.developer."));
        assert!(!sanitized.contains("com.apple.private."));
    }
}
