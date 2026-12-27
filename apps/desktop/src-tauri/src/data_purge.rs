//! 「彻底卸载」：把接过的应用都改回原样，删掉客户端在这台电脑上留下的一切，再退出。
//!
//! 运行中删不干净的东西（WebView 的数据目录开着、Windows 上日志文件开着），
//! 交给退出之后的一个小进程去删：同一个可执行文件带 `purge-after-exit` 子命令，
//! 等主进程真的退了再动手。它要的路径全在这里算，不从命令行或界面接收；
//! 还要对上主进程刚写下的一次性口令，免得被别的程序随手调起来清掉数据。
//!
//! 顺序有讲究：
//! 1. 先改回所有应用（和「还原并退出」同一条路）；有一个没改回去就停，什么都不删 ——
//!    加密的原配置备份和它的密钥是用户找回原设置的唯一凭据。
//! 2. 把接管过的 Claude 登录还回去。
//! 3. 删钥匙串里我们的条目（登录、各应用的凭据、备份密钥）。
//! 4. 写口令、退出；退出时拉起清理进程。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;

const SUBCOMMAND: &str = "purge-after-exit";
const MARKER: &str = "purge-pending";
const WAIT_FOR_EXIT_SECS: u64 = 90;
/// 命令行应用的默认工作文件夹，里面可能有用户自己的文件：不空就不删。
const CLI_WORKSPACE: &str = "cli-workspace";

#[derive(Clone)]
struct Pending {
    nonce: String,
    remove_app: bool,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeRequest {
    /// 连 YesChoy 本身一起卸掉（macOS 移到废纸篓，Windows 打开卸载程序）。
    remove_app: bool,
}

pub(crate) async fn app_data_purge(
    app: tauri::AppHandle,
    request: PurgeRequest,
) -> Result<(), String> {
    {
        let _permit = crate::shutdown_coordinator::global()
            .admit_operation()
            .map_err(|_| "assistant_shutting_down")?;
        log::info!("data_purge stage=restore_begin");
        let failed =
            crate::exit_restore::restore_all(crate::tool_activation::restore_connection_for_exit)
                .await;
        if !failed.is_empty() || sealed_backups_remain() {
            log::warn!("data_purge stage=restore_incomplete count={}", failed.len());
            return Err("restore_incomplete".into());
        }
        crate::claude_login_takeover::restore().map_err(|_| "claude_login_restore_failed")?;
        crate::image_mcp_activation::disconnect_all_for_purge()
            .map_err(|_| "image_mcp_restore_failed")?;
        forget_secrets().map_err(|()| "secure_storage_unavailable")?;
        // 登录项指着的是马上要删掉的程序。删不掉不拦卸载：留下的只是一条
        // 登录时什么都拉不起来的登记。
        if let Err(failure) = crate::login_item::disable() {
            log::warn!(
                "data_purge stage=login_item_left reason={}",
                failure.reason_code()
            );
        }
        let root = crate::storage::root().ok_or("data_root_unavailable")?;
        let nonce = new_nonce().ok_or("purge_unavailable")?;
        write_marker(&root, &nonce).map_err(|()| "purge_unavailable")?;
        *PENDING.lock().map_err(|_| "purge_unavailable")? = Some(Pending {
            nonce,
            remove_app: request.remove_app,
        });
        log::info!("data_purge stage=armed");
    }
    // 上面的放行证要先还回去：退出流程会等所有进行中的操作结束。
    crate::begin_purge_shutdown(app);
    Ok(())
}

fn sealed_backups_remain() -> bool {
    let Some(root) = crate::storage::root() else {
        return false;
    };
    std::fs::read_dir(root.join("connection-recovery"))
        .map(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".sealed"))
            })
        })
        .unwrap_or(false)
}

fn forget_secrets() -> Result<(), ()> {
    crate::account_v2::forget_stored_session()?;
    for tool in crate::exit_restore::TOOLS {
        crate::tool_credentials::restore(tool, None).map_err(|_| ())?;
    }
    crate::image_mcp_credentials::clear().map_err(|_| ())?;
    crate::connection_recovery::forget_encryption_key()
}

fn new_nonce() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

const MAX_MARKER_BYTES: u64 = 128;

fn write_marker(root: &Path, nonce: &str) -> Result<(), ()> {
    let marker = root.join(MARKER);
    crate::tool_adapters::common::ensure_safe_target(&marker, MAX_MARKER_BYTES).map_err(|_| ())?;
    std::fs::create_dir_all(root).map_err(|_| ())?;
    crate::tool_adapters::common::ensure_safe_target(&marker, MAX_MARKER_BYTES).map_err(|_| ())?;
    if marker.symlink_metadata().is_ok() {
        std::fs::remove_file(&marker).map_err(|_| ())?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&marker).map_err(|_| ())?;
    file.write_all(nonce.as_bytes()).map_err(|_| ())?;
    file.sync_all().map_err(|_| ())?;
    drop(file);
    crate::tool_adapters::common::restrict_to_owner(&marker).map_err(|_| ())
}

fn read_marker(root: &Path) -> Option<String> {
    crate::tool_adapters::common::snapshot_bounded(&root.join(MARKER), MAX_MARKER_BYTES)
        .ok()
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

/// 主进程退出时调用：要清理的话，拉起清理进程。
pub(crate) fn launch_after_exit() {
    let Some(pending) = PENDING.lock().ok().and_then(|mut guard| guard.take()) else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    command
        .arg(SUBCOMMAND)
        .arg(std::process::id().to_string())
        .arg(&pending.nonce);
    if pending.remove_app {
        command.arg("--remove-app");
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    match command.spawn() {
        Ok(_) => log::info!("data_purge stage=helper_started"),
        Err(_) => log::warn!("data_purge stage=helper_failed"),
    }
}

/// `"<exe>" purge-after-exit <pid> <nonce> [--remove-app]`。不是这个子命令时返回 None。
pub fn purge_helper_exit_code() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(SUBCOMMAND) {
        return None;
    }
    let (Some(pid), Some(nonce)) = (
        args.get(2).and_then(|value| value.parse::<u32>().ok()),
        args.get(3),
    ) else {
        return Some(64);
    };
    let remove_app = args.iter().skip(4).any(|arg| arg == "--remove-app");
    if !wait_for_exit(pid, std::time::Duration::from_secs(WAIT_FOR_EXIT_SECS)) {
        return Some(75);
    }
    let Some(home) = crate::platform::user_home() else {
        return Some(69);
    };
    let root = crate::legacy::data_root(&home);
    let expected = read_marker(&root).unwrap_or_default();
    if expected.is_empty() || expected.trim() != nonce {
        return Some(65);
    }
    for target in purge_targets(&home) {
        remove_target(&target);
    }
    if remove_app {
        if let Ok(exe) = std::env::current_exe() {
            remove_application(&exe, &home);
        }
    }
    Some(0)
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn wait_for_exit(pid: u32, limit: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while process_alive(pid) {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // 进程没了，系统也许还要一会儿才放开它开着的文件。
    std::thread::sleep(std::time::Duration::from_millis(300));
    true
}

#[cfg(windows)]
fn wait_for_exit(pid: u32, limit: std::time::Duration) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => handle,
        // 打不开多半是已经退了。
        Err(_) => return true,
    };
    let millis = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
    let result = unsafe { WaitForSingleObject(handle, millis) };
    let _ = unsafe { CloseHandle(handle) };
    std::thread::sleep(std::time::Duration::from_millis(500));
    result == WAIT_OBJECT_0
}

/// 名字里带这些的才删，任何算出来的路径都要过这一关。
fn named_for_us(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase())
        .is_some_and(|name| name.contains("yeschoy") || name.contains("kaifan"))
}

/// 要删的全部位置。数据目录（新旧两个名字）加上系统按应用标识分的目录。
pub(crate) fn purge_targets(home: &Path) -> Vec<PathBuf> {
    let mut targets = vec![home.join(".yeschoy"), home.join(".kaifan")];
    let ids = [crate::legacy::IDENTIFIER, crate::legacy::OLD_IDENTIFIER];
    #[cfg(target_os = "macos")]
    {
        let library = home.join("Library");
        targets.push(library.join("Logs/YesChoy"));
        for id in ids {
            targets.push(library.join("Application Support").join(id));
            targets.push(library.join("Caches").join(id));
            targets.push(library.join("WebKit").join(id));
            targets.push(library.join("HTTPStorages").join(id));
            targets.push(
                library
                    .join("HTTPStorages")
                    .join(format!("{id}.binarycookies")),
            );
            targets.push(
                library
                    .join("Saved Application State")
                    .join(format!("{id}.savedState")),
            );
            targets.push(library.join("Preferences").join(format!("{id}.plist")));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let roaming = dirs::data_dir();
        let local = dirs::data_local_dir();
        if let Some(local) = &local {
            targets.push(local.join("YesChoy"));
        }
        for id in ids {
            for base in [&roaming, &local].into_iter().flatten() {
                targets.push(base.join(id));
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        targets.push(home.join(".local/state/YesChoy"));
        for id in ids {
            targets.push(home.join(".local/share").join(id));
            targets.push(home.join(".cache").join(id));
            targets.push(home.join(".config").join(id));
        }
    }
    targets.retain(|path| named_for_us(path));
    targets.dedup();
    targets
}

fn remove_target(path: &Path) {
    let Ok(meta) = path.symlink_metadata() else {
        return;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let workspace = path.join(CLI_WORKSPACE);
    let keep_workspace = std::fs::read_dir(&workspace)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false);
    if !keep_workspace {
        let _ = std::fs::remove_dir_all(path);
        return;
    }
    // 工作文件夹里有用户的东西：只删别的，留下它。
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if entry.file_name() == CLI_WORKSPACE {
                continue;
            }
            let child = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    let _ = std::fs::remove_dir_all(&child);
                }
                _ => {
                    let _ = std::fs::remove_file(&child);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn remove_application(exe: &Path, home: &Path) {
    let Some(bundle) = application_bundle(exe) else {
        return;
    };
    let Some(name) = bundle.file_name() else {
        return;
    };
    let trash = home.join(".Trash");
    let mut target = trash.join(name);
    let mut index = 1;
    while target.symlink_metadata().is_ok() {
        target = trash.join(format!("YesChoy {index}.app"));
        index += 1;
    }
    let _ = std::fs::rename(&bundle, &target);
}

/// `…/YesChoy.app/Contents/MacOS/<程序>` 里的 `…/YesChoy.app`。
#[cfg(any(target_os = "macos", test))]
fn application_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

#[cfg(target_os = "windows")]
fn remove_application(exe: &Path, _home: &Path) {
    // NSIS 装的会在程序旁边放 uninstall.exe；交给它走系统的卸载流程。
    let Some(uninstaller) = exe.parent().map(|dir| dir.join("uninstall.exe")) else {
        return;
    };
    if uninstaller.is_file() {
        let _ = std::process::Command::new(uninstaller).spawn();
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn remove_application(_exe: &Path, _home: &Path) {
    // Linux 的 deb/AppImage 由包管理器或用户自己删。
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_is_inside_home_or_named_for_us_and_never_home_itself() {
        let home = Path::new("/Users/someone");
        let targets = purge_targets(home);
        assert!(targets.contains(&home.join(".yeschoy")));
        assert!(targets.contains(&home.join(".kaifan")));
        for target in &targets {
            assert_ne!(target, home);
            assert!(named_for_us(target), "{target:?}");
        }
    }

    #[test]
    fn only_paths_named_for_us_pass_the_guard() {
        assert!(named_for_us(Path::new("/x/.yeschoy")));
        assert!(named_for_us(Path::new("/x/com.kaifan.desktop")));
        assert!(named_for_us(Path::new("/x/YesChoy")));
        assert!(!named_for_us(Path::new("/x/Library")));
        assert!(!named_for_us(Path::new("/")));
    }

    #[test]
    fn the_application_bundle_is_found_only_in_the_standard_layout() {
        assert_eq!(
            application_bundle(Path::new(
                "/Applications/YesChoy.app/Contents/MacOS/yeschoy-desktop"
            )),
            Some(PathBuf::from("/Applications/YesChoy.app"))
        );
        assert_eq!(
            application_bundle(Path::new("/usr/local/bin/yeschoy-desktop")),
            None
        );
    }

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeschoy-purge-{label}-{}-{}",
            std::process::id(),
            crate::probe_marks::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_workspace_with_user_files_survives_everything_else_goes() {
        let base = scratch("workspace");
        let root = base.join(".yeschoy");
        std::fs::create_dir_all(root.join("cli-workspace")).unwrap();
        std::fs::write(root.join("cli-workspace/notes.md"), b"mine").unwrap();
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::write(root.join("logs/yeschoy.log"), b"x").unwrap();
        std::fs::write(root.join("device-id"), b"x").unwrap();
        remove_target(&root);
        assert!(root.join("cli-workspace/notes.md").is_file());
        assert!(!root.join("logs").exists());
        assert!(!root.join("device-id").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn an_empty_workspace_does_not_keep_the_data_root_around() {
        let base = scratch("empty");
        let root = base.join(".yeschoy");
        std::fs::create_dir_all(root.join("cli-workspace")).unwrap();
        std::fs::create_dir_all(root.join("state")).unwrap();
        remove_target(&root);
        assert!(!root.exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn the_request_rejects_unknown_fields() {
        assert!(serde_json::from_str::<PurgeRequest>(r#"{"removeApp":true}"#).is_ok());
        assert!(serde_json::from_str::<PurgeRequest>(r#"{"removeApp":true,"path":"/"}"#).is_err());
    }

    #[test]
    fn marker_roundtrips_with_owner_only_permissions_and_rejects_symlinks() {
        let base = scratch("marker");
        let root = base.join(".yeschoy");
        write_marker(&root, "0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(
            read_marker(&root).as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            let mode = std::fs::metadata(root.join(MARKER))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);

            std::fs::remove_file(root.join(MARKER)).unwrap();
            let victim = base.join("victim");
            std::fs::write(&victim, "keep").unwrap();
            symlink(&victim, root.join(MARKER)).unwrap();
            assert!(write_marker(&root, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err());
            assert!(read_marker(&root).is_none());
            assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        }
        let _ = std::fs::remove_dir_all(base);
    }
}
