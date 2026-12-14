//! Version-aware backup & applied-state records for desktop localization.
//!
//! Stored under `<data_root>/state/l10n/<tool_id>/`:
//! - `state.json`: records which files/configs were patched, their original &
//!   patched SHA-256 digests, and the app version at patch time.
//! - `backups/<name>`: byte-exact original files, never overwritten when
//!   re-patching an already-localized app of the same version.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

use super::manifest::file_sha256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct BackedUpFile {
    pub target_path: String,
    pub backup_name: String,
    pub original_sha256: String,
    pub patched_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AddedFile {
    pub target_path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ConfigLocaleRecord {
    pub path: String,
    /// `None` means the locale key did not exist before localization.
    pub previous_locale: Option<String>,
    pub applied_locale: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AppliedState {
    pub schema_version: u8,
    pub tool_id: String,
    pub locale: String,
    pub pack_version: String,
    pub pack_sha256: String,
    pub app_version: String,
    /// `"full"` (ASAR/resources + locale config) or `"locale_only"` (config + plugins only).
    pub applied_mode: String,
    pub files: Vec<BackedUpFile>,
    #[serde(default)]
    pub added_files: Vec<AddedFile>,
    #[serde(default)]
    pub configs: Vec<ConfigLocaleRecord>,
}

pub(super) fn tool_state_dir(state_root: &Path, tool_id: &str) -> PathBuf {
    state_root.join("l10n").join(tool_id)
}

pub(super) fn backups_dir(state_root: &Path, tool_id: &str) -> PathBuf {
    tool_state_dir(state_root, tool_id).join("backups")
}

pub(super) fn load_state(state_root: &Path, tool_id: &str) -> Option<AppliedState> {
    let bytes = fs::read(tool_state_dir(state_root, tool_id).join("state.json")).ok()?;
    let state: AppliedState = serde_json::from_slice(&bytes).ok()?;
    (state.schema_version == 1 && state.tool_id == tool_id).then_some(state)
}

pub(super) fn save_state(state_root: &Path, state: &AppliedState) -> Result<(), &'static str> {
    let dir = tool_state_dir(state_root, &state.tool_id);
    fs::create_dir_all(&dir).map_err(|_| "backup_write_failed")?;
    let bytes = serde_json::to_vec_pretty(state).map_err(|_| "backup_write_failed")?;
    let tmp = dir.join("state.json.tmp");
    fs::write(&tmp, &bytes).map_err(|_| "backup_write_failed")?;
    fs::rename(&tmp, dir.join("state.json")).map_err(|_| "backup_write_failed")?;
    Ok(())
}

pub(super) fn clear_state(state_root: &Path, tool_id: &str) -> Result<(), &'static str> {
    let dir = tool_state_dir(state_root, tool_id);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|_| "restore_cleanup_failed")?;
    }
    Ok(())
}

/// Ensures an untouched original copy of `target` exists in `backups/`.
///
/// - If we already have a backup AND `target`'s current SHA-256 matches either
///   the recorded `patched_sha256` or `original_sha256`, we keep the original
///   backup untouched (never overwriting the original with an already-patched file!)
///   and return the path to the original backup bytes as the source to patch from.
/// - If `target`'s current SHA-256 differs from both (e.g. official app auto-update),
///   we refresh the backup from the new official file!
pub(super) fn prepare_original_backup(
    state_root: &Path,
    tool_id: &str,
    backup_name: &str,
    target: &Path,
    previous: Option<&AppliedState>,
) -> Result<(PathBuf, String), &'static str> {
    let backup_dir = backups_dir(state_root, tool_id);
    fs::create_dir_all(&backup_dir).map_err(|_| "backup_write_failed")?;
    let backup_path = backup_dir.join(backup_name);
    let current_sha = file_sha256(target).map_err(|_| "target_read_failed")?;

    if let Some(prev_file) = previous
        .and_then(|s| s.files.iter().find(|f| f.backup_name == backup_name))
        .filter(|_| backup_path.is_file())
    {
        if (current_sha == prev_file.patched_sha256 || current_sha == prev_file.original_sha256)
            && file_sha256(&backup_path).is_ok_and(|h| h == prev_file.original_sha256)
        {
            return Ok((backup_path, prev_file.original_sha256.clone()));
        }
    }

    // Fresh backup from the current untouched official file.
    let tmp = backup_dir.join(format!("{backup_name}.tmp"));
    fs::copy(target, &tmp).map_err(|_| "backup_write_failed")?;
    if file_sha256(&tmp).map_err(|_| "backup_write_failed")? != current_sha {
        let _ = fs::remove_file(&tmp);
        return Err("backup_write_failed");
    }
    fs::rename(&tmp, &backup_path).map_err(|_| {
        let _ = fs::remove_file(&tmp);
        "backup_write_failed"
    })?;
    Ok((backup_path, current_sha))
}

/// Checks whether the recorded patch is still intact on disk, or whether an
/// app update overwrote the patched files (`needs_reapply`).
pub(super) fn patch_still_intact(state: &AppliedState, current_app_version: &str) -> bool {
    if !current_app_version.is_empty()
        && !state.app_version.is_empty()
        && current_app_version != state.app_version
    {
        return false;
    }
    for file in &state.files {
        let path = Path::new(&file.target_path);
        match file_sha256(path) {
            Ok(actual) if actual == file.patched_sha256 => {}
            _ => return false,
        }
    }
    true
}

/// Atomically writes `bytes` into `target` (temp file in same directory + rename).
pub(super) fn atomic_replace(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let parent = target.parent().ok_or("target_write_failed")?;
    fs::create_dir_all(parent).map_err(|_| "target_write_failed")?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{name}.yeschoy-l10n.tmp"));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(map_io_error(err));
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(map_io_error(err));
    }
    Ok(())
}

pub(super) fn map_io_error(error: std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "target_write_failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_localization::asar::sha256_hex;

    #[test]
    fn re_patching_keeps_original_backup_and_official_update_refreshes_it() {
        let dir = yeschoy_tools::common::temporary_working_directory("l10n-backup").unwrap();
        let state_root = dir.join("state");
        let target = dir.join("ion-dist.asar");

        fs::write(&target, b"official-v1").unwrap();
        let (backup_path, orig_sha) = prepare_original_backup(
            &state_root,
            "claude_desktop",
            "ion-dist.asar",
            &target,
            None,
        )
        .unwrap();
        assert_eq!(orig_sha, sha256_hex(b"official-v1"));
        assert_eq!(fs::read(&backup_path).unwrap(), b"official-v1");

        // Simulate applying patch v1.
        fs::write(&target, b"patched-v1").unwrap();
        let state = AppliedState {
            schema_version: 1,
            tool_id: "claude_desktop".into(),
            locale: "zh-CN".into(),
            pack_version: "1.0.0".into(),
            pack_sha256: "a".repeat(64),
            app_version: "4.29.0".into(),
            applied_mode: "full".into(),
            files: vec![BackedUpFile {
                target_path: target.to_string_lossy().into_owned(),
                backup_name: "ion-dist.asar".into(),
                original_sha256: orig_sha.clone(),
                patched_sha256: sha256_hex(b"patched-v1"),
            }],
            added_files: vec![],
            configs: vec![],
        };
        save_state(&state_root, &state).unwrap();
        assert!(patch_still_intact(&state, "4.29.0"));
        assert!(!patch_still_intact(&state, "4.30.0"));

        // Re-patching with a newer language pack must NOT overwrite original backup with patched bytes!
        let (backup_again, sha_again) = prepare_original_backup(
            &state_root,
            "claude_desktop",
            "ion-dist.asar",
            &target,
            Some(&state),
        )
        .unwrap();
        assert_eq!(sha_again, orig_sha);
        assert_eq!(fs::read(&backup_again).unwrap(), b"official-v1");

        // Official app update overwrites target with new official bytes -> backup refreshes!
        fs::write(&target, b"official-v2").unwrap();
        assert!(!patch_still_intact(&state, "4.29.0"));
        let (backup_v2, sha_v2) = prepare_original_backup(
            &state_root,
            "claude_desktop",
            "ion-dist.asar",
            &target,
            Some(&state),
        )
        .unwrap();
        assert_eq!(sha_v2, sha256_hex(b"official-v2"));
        assert_eq!(fs::read(&backup_v2).unwrap(), b"official-v2");

        clear_state(&state_root, "claude_desktop").unwrap();
        assert!(load_state(&state_root, "claude_desktop").is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
