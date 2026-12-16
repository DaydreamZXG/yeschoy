//! Cursor++（`@cometix/ccursor`）路线 A 一键安装：调用用户本机已有的 Node.js (>= 18) 与 `npx`。
//!
//! 命令与包名固定写死，不接受任何来自界面的参数；安装前仍由界面要求用户显式勾选风险确认。

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

use super::Result;

const MIN_NODE_MAJOR: u32 = 18;
const NODE_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_PROBE_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_INSTALL_OUTPUT_BYTES: usize = 256 * 1024;
const PACKAGE_SPEC: &str = "@cometix/ccursor@latest";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NodeRuntime {
    pub(super) node: PathBuf,
    pub(super) npx: PathBuf,
}

pub(super) fn owns(tool: &str) -> bool {
    tool == "cursorpp"
}

pub(super) async fn resolve_runtime() -> Result<NodeRuntime> {
    let nodes = yeschoy_tools::tool_discovery::discover_executable_paths("node");
    let npxs = yeschoy_tools::tool_discovery::discover_executable_paths("npx");
    resolve_runtime_from(&nodes, &npxs).await
}

async fn resolve_runtime_from(nodes: &[PathBuf], npxs: &[PathBuf]) -> Result<NodeRuntime> {
    let mut saw_old_node = false;
    for node in nodes {
        let Some(major) = probe_node_major(node).await else {
            continue;
        };
        if major < MIN_NODE_MAJOR {
            saw_old_node = true;
            continue;
        }
        let Some(npx) = sibling_npx(node).or_else(|| npxs.first().cloned()) else {
            return Err("node_required");
        };
        return Ok(NodeRuntime {
            node: node.clone(),
            npx,
        });
    }
    if saw_old_node {
        Err("node_too_old")
    } else {
        Err("node_required")
    }
}

pub(super) async fn run_install(runtime: &NodeRuntime) -> Result<()> {
    let path = yeschoy_tools::tool_discovery::runtime_path_for(&[&runtime.node, &runtime.npx]);
    run_install_with_env(&runtime.npx, path, &[]).await
}

async fn run_install_with_env(
    npx: &Path,
    path_env: Option<OsString>,
    extra_env: &[(&str, &str)],
) -> Result<()> {
    let mut command =
        build_command(npx, &["--yes", PACKAGE_SPEC, "install"]).ok_or("installation_failed")?;
    if let Some(path) = path_env {
        command.env("PATH", path);
    }
    command
        .env("CI", "1")
        .env("npm_config_yes", "true")
        .env("NO_COLOR", "1");
    for &(key, value) in extra_env {
        command.env(key, value);
    }
    let output = run_captured(command, INSTALL_TIMEOUT, MAX_INSTALL_OUTPUT_BYTES).await?;
    if output.success {
        return Ok(());
    }
    Err(classify_failure(&output.stdout, &output.stderr))
}

pub(super) fn ensure_config_dir(home: &Path) -> Result<PathBuf> {
    let dir = home.join(".ccursor");
    if let Ok(meta) = std::fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink() {
            return dir
                .is_dir()
                .then_some(dir)
                .ok_or("installation_unconfirmed");
        }
        return meta
            .is_dir()
            .then_some(dir)
            .ok_or("installation_unconfirmed");
    }
    std::fs::create_dir_all(&dir).map_err(|_| "installation_failed")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

struct CapturedOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

async fn probe_node_major(node: &Path) -> Option<u32> {
    let mut command = build_command(node, &["-v"])?;
    if let Some(path) = yeschoy_tools::tool_discovery::runtime_path_for(&[node]) {
        command.env("PATH", path);
    }
    let output = run_captured(command, NODE_PROBE_TIMEOUT, MAX_PROBE_OUTPUT_BYTES)
        .await
        .ok()?;
    if !output.success {
        return None;
    }
    let raw = if output.stdout.trim().is_empty() {
        &output.stderr
    } else {
        &output.stdout
    };
    parse_node_major(raw)
}

async fn run_captured(
    mut command: Command,
    limit_time: Duration,
    max_bytes: usize,
) -> Result<CapturedOutput> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| "installation_failed")?;
    let stdout = child.stdout.take().ok_or("installation_failed")?;
    let stderr = child.stderr.take().ok_or("installation_failed")?;
    let run = async {
        let (status, out, err) = tokio::join!(
            child.wait(),
            read_bounded_drain(stdout, max_bytes),
            read_bounded_drain(stderr, max_bytes),
        );
        let status = status.map_err(|_| "installation_failed")?;
        Ok(CapturedOutput {
            success: status.success(),
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
        })
    };
    match timeout(limit_time, run).await {
        Ok(result) => result,
        Err(_) => Err("download_timeout"),
    }
}

async fn read_bounded_drain<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> Vec<u8> {
    let mut collected = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if collected.len() < max_bytes {
                    let take = n.min(max_bytes - collected.len());
                    collected.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
    collected
}

#[cfg(not(target_os = "windows"))]
fn build_command(executable: &Path, args: &[&str]) -> Option<Command> {
    let mut command = Command::new(executable);
    command.args(args);
    Some(command)
}

#[cfg(target_os = "windows")]
fn build_command(executable: &Path, args: &[&str]) -> Option<Command> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let extension = executable
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension == "exe" {
        let mut command = Command::new(executable);
        command.args(args);
        command.creation_flags(CREATE_NO_WINDOW);
        return Some(command);
    }

    let rendered = executable.to_str()?;
    let unsafe_char = |c: char| matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '%' | '\r' | '\n');
    if rendered.chars().any(unsafe_char) || args.iter().any(|a| a.chars().any(unsafe_char)) {
        return None;
    }
    let mut line = format!("\"{rendered}\"");
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    let mut command = Command::new("cmd.exe");
    command.args(["/D", "/S", "/C"]);
    command.arg(format!("\"{line}\""));
    command.creation_flags(CREATE_NO_WINDOW);
    Some(command)
}

fn sibling_npx(node: &Path) -> Option<PathBuf> {
    let dir = node.parent()?;
    #[cfg(target_os = "windows")]
    let names = ["npx.cmd", "npx.exe", "npx.bat"];
    #[cfg(not(target_os = "windows"))]
    let names = ["npx"];
    for name in names {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

fn parse_node_major(raw: &str) -> Option<u32> {
    let line = raw.lines().find(|line| !line.trim().is_empty())?.trim();
    let stripped = line.strip_prefix(['v', 'V']).unwrap_or(line);
    let major = stripped.split('.').next()?;
    if major.is_empty() || !major.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    major.parse::<u32>().ok()
}

fn classify_failure(stdout: &str, stderr: &str) -> &'static str {
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    if combined.contains("enospc") || combined.contains("no space left") {
        return "disk_full";
    }
    if combined.contains("cursor")
        && [
            "not found",
            "cannot find",
            "couldn't find",
            "could not find",
            "no cursor",
            "install cursor",
            "not installed",
            "未找到",
            "找不到",
        ]
        .iter()
        .any(|needle| combined.contains(needle))
    {
        return "cursor_not_found";
    }
    if [
        "eacces",
        "eperm",
        "ebusy",
        "etxtbsy",
        "permission denied",
        "access is denied",
        "operation not permitted",
        "resource busy",
        "being used by another process",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
    {
        return "cursor_install_access_denied";
    }
    if [
        "econnrefused",
        "econnreset",
        "enotfound",
        "etimedout",
        "eai_again",
        "err_socket",
        "fetch failed",
        "network",
        "socket hang up",
        "getaddrinfo",
        "registry.npmjs.org",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
    {
        return "network_unavailable";
    }
    "installation_failed"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeschoy-cursorpp-install-{}-{name}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn parse_node_major_accepts_semver_variants() {
        assert_eq!(parse_node_major("v22.12.0\n"), Some(22));
        assert_eq!(parse_node_major("V18.0.0"), Some(18));
        assert_eq!(parse_node_major("20.11.1"), Some(20));
        assert_eq!(parse_node_major("v16.20.2"), Some(16));
        assert_eq!(parse_node_major("not-a-version"), None);
        assert_eq!(parse_node_major(""), None);
    }

    #[test]
    fn classify_failure_distinguishes_common_outcomes() {
        assert_eq!(
            classify_failure("", "Error: Cursor installation not found"),
            "cursor_not_found"
        );
        assert_eq!(
            classify_failure("未找到 Cursor 安装目录", ""),
            "cursor_not_found"
        );
        assert_eq!(
            classify_failure(
                "",
                "EACCES: permission denied, open '/Applications/Cursor.app'"
            ),
            "cursor_install_access_denied"
        );
        assert_eq!(
            classify_failure("", "EBUSY: resource busy or locked"),
            "cursor_install_access_denied"
        );
        assert_eq!(
            classify_failure("", "npm error code ENOTFOUND registry.npmjs.org"),
            "network_unavailable"
        );
        assert_eq!(
            classify_failure("", "ENOSPC: no space left on device"),
            "disk_full"
        );
        assert_eq!(
            classify_failure("", "unexpected crash"),
            "installation_failed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resolve_runtime_picks_node_18_plus_and_rejects_missing_or_old_node() {
        let root = temp_dir("runtime");
        let old_dir = root.join("old");
        let new_dir = root.join("new");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&new_dir).unwrap();

        let old_node = old_dir.join("node");
        let old_npx = old_dir.join("npx");
        write_script(&old_node, "echo v16.20.2");
        write_script(&old_npx, "exit 0");

        let new_node = new_dir.join("node");
        let new_npx = new_dir.join("npx");
        write_script(&new_node, "echo v22.12.0");
        write_script(&new_npx, "exit 0");

        assert_eq!(resolve_runtime_from(&[], &[]).await, Err("node_required"));
        assert_eq!(
            resolve_runtime_from(
                std::slice::from_ref(&old_node),
                std::slice::from_ref(&old_npx)
            )
            .await,
            Err("node_too_old")
        );
        assert_eq!(
            resolve_runtime_from(std::slice::from_ref(&new_node), &[]).await,
            Ok(NodeRuntime {
                node: new_node.clone(),
                npx: new_npx.clone(),
            })
        );
        // 有旧版也有新版时，自动跳过旧版并选中新版同目录的 npx。
        assert_eq!(
            resolve_runtime_from(&[old_node, new_node.clone()], &[old_npx]).await,
            Ok(NodeRuntime {
                node: new_node,
                npx: new_npx,
            })
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_install_invokes_fixed_npx_command_and_maps_outcomes() {
        let root = temp_dir("run");
        let args_log = root.join("args.txt");
        let env_log = root.join("env.txt");
        let fake_npx = root.join("npx");
        write_script(
            &fake_npx,
            &format!(
                "printf '%s\\n' \"$*\" > '{}'\nprintf '%s|%s\\n' \"$CI\" \"$npm_config_yes\" > '{}'\ncase \"$FAKE_MODE\" in\n  ok) exit 0 ;;\n  missing_cursor) echo 'Error: Cursor not found' >&2; exit 1 ;;\n  denied) echo 'EACCES: permission denied' >&2; exit 1 ;;\n  offline) echo 'npm error code ENOTFOUND registry.npmjs.org' >&2; exit 1 ;;\n  *) echo 'boom' >&2; exit 1 ;;\nesac",
                args_log.display(),
                env_log.display()
            ),
        );

        assert_eq!(
            run_install_with_env(&fake_npx, None, &[("FAKE_MODE", "ok")]).await,
            Ok(())
        );
        assert_eq!(
            std::fs::read_to_string(&args_log).unwrap().trim(),
            "--yes @cometix/ccursor@latest install"
        );
        assert_eq!(std::fs::read_to_string(&env_log).unwrap().trim(), "1|true");
        assert_eq!(
            run_install_with_env(&fake_npx, None, &[("FAKE_MODE", "missing_cursor")]).await,
            Err("cursor_not_found")
        );
        assert_eq!(
            run_install_with_env(&fake_npx, None, &[("FAKE_MODE", "denied")]).await,
            Err("cursor_install_access_denied")
        );
        assert_eq!(
            run_install_with_env(&fake_npx, None, &[("FAKE_MODE", "offline")]).await,
            Err("network_unavailable")
        );
        assert_eq!(
            run_install_with_env(&fake_npx, None, &[("FAKE_MODE", "other")]).await,
            Err("installation_failed")
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ensure_config_dir_creates_missing_folder_and_preserves_existing() {
        let root = temp_dir("config-dir");
        let dir = ensure_config_dir(&root).unwrap();
        assert_eq!(dir, root.join(".ccursor"));
        assert!(dir.is_dir());

        let marker = dir.join("providers.json");
        std::fs::write(&marker, b"{}").unwrap();
        assert_eq!(ensure_config_dir(&root).unwrap(), dir);
        assert!(marker.exists());

        let _ = std::fs::remove_dir_all(root);
    }
}
