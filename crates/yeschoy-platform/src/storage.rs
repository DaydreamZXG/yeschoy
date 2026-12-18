//! 客户端自己的文件统一放在数据目录（通常是 `~/.yeschoy`）下面：
//!
//! ```text
//! ~/.yeschoy/
//!   logs/      运行日志
//!   state/     记住的站点、接入探测记录、协议能力缓存、更新恢复标记
//!   cache/     下载安装包的临时目录
//!   connection-recovery/ tools/ … 原本就在这里的
//! ```
//!
//! 以前日志、站点信任表和安装包缓存散在系统给应用分的几个目录里，卸载时
//! 很难找全。现在只剩 WebView 自己的数据目录和系统钥匙串放不进来，
//! 「彻底卸载」（`data_purge`）会单独清掉它们。
//!
//! 旧版本留在系统目录里的这几样东西，启动时搬进来或者删掉（`gather_scattered`）。

use std::path::{Path, PathBuf};

pub(crate) const LOGS: &str = "logs";
pub(crate) const STATE: &str = "state";
pub(crate) const CACHE: &str = "cache";

/// 以前放在系统应用数据目录里、现在搬进 `state/` 的文件。
const MOVED_STATE_FILES: [&str; 3] = [
    "trusted-stations.json",
    "probe-marks.json",
    "update-install-recovery-v1",
];
/// 以前的安装包缓存（在系统缓存目录下）。
const OLD_INSTALLER_CACHE: &str = "installers-v2";

pub fn root() -> Option<PathBuf> {
    crate::platform::user_home().map(|home| crate::legacy::data_root(&home))
}

pub(crate) fn logs_dir() -> Option<PathBuf> {
    root().map(|root| root.join(LOGS))
}

pub fn state_dir() -> Option<PathBuf> {
    root().map(|root| root.join(STATE))
}

pub fn cache_dir() -> Option<PathBuf> {
    root().map(|root| root.join(CACHE))
}

/// 客户端自己装的命令行工具，各占 `tools/<应用>/` 一个子目录。安装往这里放
/// （`app_installation`），应用发现也要来这里找：它们不在 PATH 上。
pub const OWN_CLI_TOOLS: [&str; 3] = ["claude_code", "opencode", "pi"];

pub fn cli_tools_dir() -> Option<PathBuf> {
    root().map(|root| root.join("tools"))
}

pub fn own_cli_directories() -> Vec<PathBuf> {
    cli_tools_dir()
        .map(|dir| OWN_CLI_TOOLS.iter().map(|tool| dir.join(tool)).collect())
        .unwrap_or_default()
}

/// 旧版本写日志的目录。只用来清理，不再往里写。
pub(crate) fn legacy_log_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("Library/Logs/YesChoy"))
    }
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var_os("LOCALAPPDATA")?;
        Some(windows_legacy_log_dir(&PathBuf::from(local)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join(".local/state/YesChoy"))
    }
}

/// Windows 的旧日志在 `%LOCALAPPDATA%\YesChoy\logs`。曾经漏拼最后的
/// `logs`，清理目标直指 `%LOCALAPPDATA%\YesChoy` 本身 —— 那也是 Tauri
/// 按用户安装的默认目录，于是每次启动都在删自己的安装目录（D1）。
#[cfg(any(target_os = "windows", test))]
fn windows_legacy_log_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join("YesChoy").join("logs")
}

/// 启动时把旧版本散在系统目录里的东西收回数据目录。
pub fn gather_scattered(old_app_data: Option<PathBuf>, old_app_cache: Option<PathBuf>) {
    let Some(root) = root() else { return };
    let moved = gather_scattered_at(
        &root,
        old_app_data.as_deref(),
        old_app_cache.as_deref(),
        legacy_log_dir().as_deref(),
    );
    if moved {
        log::info!("storage stage=gathered");
    }
}

/// 返回是否真的动了什么。每一步失败都只是跳过：下次启动再试，不影响使用。
pub(crate) fn gather_scattered_at(
    root: &Path,
    old_app_data: Option<&Path>,
    old_app_cache: Option<&Path>,
    old_logs: Option<&Path>,
) -> bool {
    let mut touched = false;
    if let Some(old) = old_app_data {
        let state = root.join(STATE);
        for name in MOVED_STATE_FILES {
            let from = old.join(name);
            if !is_plain_file(&from) {
                continue;
            }
            let to = state.join(name);
            if to.symlink_metadata().is_err() {
                if std::fs::create_dir_all(&state).is_err() || !move_file(&from, &to) {
                    continue;
                }
            } else {
                // 新位置已经有了：新的为准，旧的只是残留。
                let _ = std::fs::remove_file(&from);
            }
            touched = true;
        }
        // 只在空了的时候删：别的东西（比如系统自己写的）不归我们管。
        let _ = std::fs::remove_dir(old);
    }
    if let Some(old) = old_app_cache {
        let installers = old.join(OLD_INSTALLER_CACHE);
        if is_plain_dir(&installers) && std::fs::remove_dir_all(&installers).is_ok() {
            touched = true;
        }
        let _ = std::fs::remove_dir(old);
    }
    if let Some(old) = old_logs {
        // 日志可以直接丢：新日志已经写在数据目录里了。
        if is_plain_dir(old) && std::fs::remove_dir_all(old).is_ok() {
            touched = true;
        }
    }
    touched
}

fn move_file(from: &Path, to: &Path) -> bool {
    if std::fs::rename(from, to).is_ok() {
        return true;
    }
    // 跨磁盘改名不了：抄过去、读回一致之后再删旧的。
    match (std::fs::read(from), std::fs::copy(from, to)) {
        (Ok(bytes), Ok(_)) if std::fs::read(to).ok().as_deref() == Some(bytes.as_slice()) => {
            let _ = std::fs::remove_file(from);
            true
        }
        _ => {
            let _ = std::fs::remove_file(to);
            false
        }
    }
}

fn is_plain_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_file())
}

fn is_plain_dir(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeschoy-storage-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn old_state_files_move_into_the_data_root_and_the_old_folder_goes_away() {
        let base = scratch("move");
        let root = base.join(".yeschoy");
        let old = base.join("app-data");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("trusted-stations.json"), b"{\"a\":1}").unwrap();
        std::fs::write(old.join("probe-marks.json"), b"{}").unwrap();

        assert!(gather_scattered_at(&root, Some(&old), None, None));
        assert_eq!(
            std::fs::read(root.join("state/trusted-stations.json")).unwrap(),
            b"{\"a\":1}"
        );
        assert!(root.join("state/probe-marks.json").is_file());
        assert!(!old.exists());
        // 再跑一次什么都不用做。
        assert!(!gather_scattered_at(&root, Some(&old), None, None));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_newer_copy_in_the_data_root_wins_over_the_old_one() {
        let base = scratch("newer");
        let root = base.join(".yeschoy");
        let old = base.join("app-data");
        std::fs::create_dir_all(root.join("state")).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(root.join("state/trusted-stations.json"), b"new").unwrap();
        std::fs::write(old.join("trusted-stations.json"), b"old").unwrap();

        gather_scattered_at(&root, Some(&old), None, None);
        assert_eq!(
            std::fs::read(root.join("state/trusted-stations.json")).unwrap(),
            b"new"
        );
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn unrelated_files_in_the_old_folders_are_left_alone() {
        let base = scratch("unrelated");
        let root = base.join(".yeschoy");
        let data = base.join("app-data");
        let cache = base.join("app-cache");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(cache.join("installers-v2/job")).unwrap();
        std::fs::create_dir_all(cache.join("WebKit")).unwrap();
        std::fs::write(data.join("someone-elses.json"), b"x").unwrap();

        gather_scattered_at(&root, Some(&data), Some(&cache), None);
        assert!(data.join("someone-elses.json").is_file());
        assert!(!cache.join("installers-v2").exists());
        assert!(cache.join("WebKit").is_dir());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn windows_legacy_log_dir_points_at_logs_not_the_install_root() {
        // D1：清理目标曾经少拼了 logs，remove_dir_all 每次启动都在删
        // %LOCALAPPDATA%\YesChoy —— 按用户安装时那也是安装目录本身。
        let local = Path::new(r"C:\Users\someone\AppData\Local");
        assert_eq!(
            windows_legacy_log_dir(local),
            local.join("YesChoy").join("logs")
        );
        assert_ne!(windows_legacy_log_dir(local), local.join("YesChoy"));
    }

    #[test]
    fn the_old_log_folder_is_removed() {
        let base = scratch("logs");
        let root = base.join(".yeschoy");
        let logs = base.join("Logs/YesChoy");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("yeschoy.log"), b"line").unwrap();
        assert!(gather_scattered_at(&root, None, None, Some(&logs)));
        assert!(!logs.exists());
        let _ = std::fs::remove_dir_all(base);
    }
}
