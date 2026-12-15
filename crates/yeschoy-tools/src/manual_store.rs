//! 用户手动指定的安装位置记在哪：数据目录下的 `manual-locations.json`。
//!
//! 只管读写这份记录，不判断位置对不对：CLI 的规矩在 `manual_locations`，桌面应用的
//! 平台认法在 `desktop_app_discovery`，两边用之前各自再查一遍。分出来是为了让两种
//! 检测都能读记录，而不必依赖彼此。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const STORE_VERSION: u32 = 1;
const MAX_STORE_BYTES: u64 = 64 * 1024;
const MAX_PATH_BYTES: usize = 4096;

/// Serialises read-modify-write of the store between concurrent commands.
static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Rejection {
    /// Not the file this tool is started from.
    WrongFile,
    /// The right name, but not the vendor's signed application.
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    NotGenuine,
    /// A private copy inside another application's bundle.
    BundledCopy,
    #[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
    Unsupported,
}

impl Rejection {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::WrongFile => "wrong_file",
            Self::NotGenuine => "not_genuine",
            Self::BundledCopy => "bundled_copy",
            Self::Unsupported => "unsupported_platform",
        }
    }
}

// Read tolerantly; a file from another version is ignored by `version`.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Store {
    version: u32,
    #[serde(default)]
    locations: BTreeMap<String, String>,
}

fn store_path() -> Option<PathBuf> {
    Some(crate::legacy::data_root(&crate::platform::user_home()?).join("manual-locations.json"))
}

fn read_store_at(path: &Path) -> Store {
    let readable = std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_STORE_BYTES);
    if !readable {
        return Store::default();
    }
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Store>(&bytes).ok())
        .filter(|store| store.version == STORE_VERSION)
        .unwrap_or_default()
}

fn write_store_at(path: &Path, store: &Store) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(store)?;
    crate::common::atomic_write_bounded(path, &bytes, MAX_STORE_BYTES)
}

/// The remembered location for `tool_id`, unchecked. Callers validate it.
pub(crate) fn stored(tool_id: &str) -> Option<PathBuf> {
    let path = read_store_at(&store_path()?)
        .locations
        .remove(tool_id)
        .map(PathBuf::from)?;
    path.is_absolute().then_some(path)
}

pub(crate) fn remember(tool_id: &str, location: &Path) -> std::io::Result<()> {
    let path = store_path().ok_or(std::io::ErrorKind::NotFound)?;
    let location = location
        .to_str()
        .filter(|text| text.len() <= MAX_PATH_BYTES)
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let _guard = STORE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut store = read_store_at(&path);
    store.version = STORE_VERSION;
    store
        .locations
        .insert(tool_id.to_owned(), location.to_owned());
    write_store_at(&path, &store)
}

pub(crate) fn forget(tool_id: &str) -> std::io::Result<()> {
    let Some(path) = store_path() else {
        return Ok(());
    };
    let _guard = STORE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut store = read_store_at(&path);
    if store.locations.remove(tool_id).is_none() {
        return Ok(());
    }
    store.version = STORE_VERSION;
    write_store_at(&path, &store)
}

/// The remembered desktop application, unchecked; desktop discovery owns the
/// platform identity rules and applies them before using it.
pub(crate) fn desktop_location(app_id: &str) -> Option<PathBuf> {
    stored(app_id)
}

/// Whether the user has picked a location for `tool_id`, usable or not.
pub(crate) fn is_stored(tool_id: &str) -> bool {
    stored(tool_id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        crate::common::temporary_working_directory(name).unwrap()
    }

    #[test]
    fn the_store_survives_unknown_and_broken_files() {
        let directory = fixture("manual-store");
        let path = directory.join("manual-locations.json");
        assert!(read_store_at(&path).locations.is_empty());

        std::fs::write(&path, b"{not json").unwrap();
        assert!(read_store_at(&path).locations.is_empty());

        std::fs::write(&path, br#"{"version":2,"locations":{"pi":"/x/pi"}}"#).unwrap();
        assert!(read_store_at(&path).locations.is_empty());

        let mut store = Store {
            version: STORE_VERSION,
            ..Store::default()
        };
        store.locations.insert(
            "dsh_desktop".into(),
            "/Volumes/E/DeepSeek Harness.app".into(),
        );
        write_store_at(&path, &store).unwrap();
        assert_eq!(
            read_store_at(&path)
                .locations
                .get("dsh_desktop")
                .map(String::as_str),
            Some("/Volumes/E/DeepSeek Harness.app")
        );
        let _ = std::fs::remove_dir_all(directory);
    }
}
