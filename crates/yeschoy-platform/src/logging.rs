//! 极简文件日志：不引入新依赖，只为支持与排障提供时间线。
//!
//! 日志只记录阶段、错误类别与耗时，不记录请求体、密钥、账号或路径内容。

use std::{
    fs::{self, create_dir_all, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;

struct FileLogger {
    file: Mutex<std::fs::File>,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let Ok(mut file) = self.file.lock() else {
            return;
        };
        let _ = writeln!(
            file,
            "{} {:<5} {} {}",
            timestamp(),
            record.level(),
            record.target(),
            record.args()
        );
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock() {
            let _ = file.flush();
        }
    }
}

fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:03}", now.as_secs(), now.subsec_millis())
}

/// 日志和别的运行文件放在一起（数据目录下的 `logs/`），卸载时一起删掉。
pub(crate) fn log_path() -> Option<PathBuf> {
    crate::storage::logs_dir().map(|dir| dir.join("yeschoy.log"))
}

fn safe_log_path(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    for ancestor in parent.ancestors() {
        match fs::symlink_metadata(ancestor) {
            #[cfg(target_os = "macos")]
            Ok(metadata)
                if metadata.file_type().is_symlink()
                    && ((ancestor == Path::new("/var")
                        && fs::read_link(ancestor).ok().as_deref()
                            == Some(Path::new("private/var")))
                        || (ancestor == Path::new("/tmp")
                            && fs::read_link(ancestor).ok().as_deref()
                                == Some(Path::new("private/tmp")))) => {}
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return false;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) => !metadata.file_type().is_symlink() && metadata.is_file(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn open_log_file(path: &Path) -> Option<std::fs::File> {
    if !safe_log_path(path) {
        return None;
    }
    if let Some(parent) = path.parent() {
        create_dir_all(parent).ok()?;
    }
    if !safe_log_path(path) {
        return None;
    }
    // 单文件上限：超过后挪成 `yeschoy.log.1` 再从空文件开始。出问题时要看的往往
    // 正是上一段，直接删掉的话，用户刚撞上的错误可能就跟着没了。
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > MAX_BYTES) {
        let rotated = path.with_extension("log.1");
        let rotated_ok = safe_log_path(&rotated) && fs::rename(path, &rotated).is_ok();
        if !rotated_ok {
            let _ = fs::remove_file(path);
        }
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).ok()?;
    let file_meta = file.metadata().ok()?;
    if !file_meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let path_meta = fs::symlink_metadata(path).ok()?;
        if path_meta.file_type().is_symlink()
            || !path_meta.is_file()
            || file_meta.dev() != path_meta.dev()
            || file_meta.ino() != path_meta.ino()
        {
            return None;
        }
        if file_meta.permissions().mode() & 0o077 != 0 {
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
    }
    Some(file)
}

/// 安装日志器；失败时静默跳过（日志缺失不应影响启动）。`version` 是应用的版本号，
/// 记在第一行。
pub fn init(version: &str) {
    let Some(path) = log_path() else {
        return;
    };
    let Some(file) = open_log_file(&path) else {
        return;
    };
    static LOGGER: std::sync::OnceLock<FileLogger> = std::sync::OnceLock::new();
    let logger = LOGGER.get_or_init(|| FileLogger {
        file: Mutex::new(file),
    });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
        log::info!(
            "yeschoy_desktop stage=start version={} log={}",
            version,
            path.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("yeschoy-log-{label}-{}-{now}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn opens_regular_log_file_and_appends() {
        let base = scratch("regular");
        let path = base.join("logs/yeschoy.log");
        let mut file = open_log_file(&path).expect("log file should open");
        writeln!(file, "hello").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello\n");
        let _ = fs::remove_dir_all(base);
    }

    #[cfg(unix)]
    #[test]
    fn creates_and_narrows_log_file_to_owner_only_and_rejects_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let base = scratch("unix-guards");
        let path = base.join("logs/yeschoy.log");
        assert!(open_log_file(&path).is_some());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(open_log_file(&path).is_some());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let victim = base.join("victim.txt");
        fs::write(&victim, "keep").unwrap();
        let link = base.join("logs/link.log");
        symlink(&victim, &link).unwrap();
        assert!(open_log_file(&link).is_none());

        let linked_dir = base.join("linked-logs");
        symlink(base.join("logs"), &linked_dir).unwrap();
        assert!(open_log_file(&linked_dir.join("yeschoy.log")).is_none());

        let _ = fs::remove_dir_all(base);
    }
}
