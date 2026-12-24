//! Exact-installation lifecycle checks for desktop tools that reload settings
//! only after a restart. A user-confirmed Windows handoff first asks the app to
//! close normally, then terminates only residual processes whose executable
//! path still matches the exact discovered installation.

use std::{path::Path, time::Duration};

use super::AdapterFailure;

const EXIT_POLL: Duration = Duration::from_millis(100);
#[cfg(target_os = "windows")]
const NORMAL_QUIT_LIMIT: Duration = Duration::from_secs(4);
#[cfg(not(target_os = "windows"))]
const NORMAL_QUIT_LIMIT: Duration = Duration::from_secs(10);
const FORCED_QUIT_LIMIT: Duration = Duration::from_secs(5);
// Reuse the existing desktop launch deadline, not an unbounded model probe.
const START_LIMIT: Duration = Duration::from_secs(15);

/// A bounded OS observation, not proof that the app left its splash screen,
/// authenticated, or completed a model request. Do not cancel/drop a dispatched
/// launch: finish it before deciding whether it is safe to roll back files.
pub async fn open_and_wait(tool_id: &str, path: &Path) -> Result<(), AdapterFailure> {
    if requires_reload(tool_id) && !reloads_installation(tool_id, path) {
        return Ok(());
    }
    let tool = tool_id.to_owned();
    let target = path.to_owned();
    tokio::task::spawn_blocking(move || super::desktop_launch::launch(&tool, &target))
        .await
        .map_err(|_| AdapterFailure::LaunchError("desktop_launch_start_failed"))??;
    let observe = || async {
        let tool = tool_id.to_owned();
        let target = path.to_owned();
        tokio::task::spawn_blocking(move || platform::startup_observed(&tool, &target))
            .await
            .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?
    };
    #[cfg(target_os = "windows")]
    if tool_id == "codex_desktop" {
        return wait_for_windows_codex(observe, running_at_path(tool_id, path), START_LIMIT).await;
    }
    wait_for_start(observe, START_LIMIT).await
}

// A Windows cold start can outlive the first observation window. Give the
// exact installation one extra window only if it's still running. Never
// redispatch the launch or accept a background process as startup evidence.
#[cfg(any(target_os = "windows", test))]
async fn wait_for_windows_codex<Fut>(
    mut observe: impl FnMut() -> Fut,
    running: impl std::future::Future<Output = Result<bool, AdapterFailure>>,
    limit: Duration,
) -> Result<(), AdapterFailure>
where
    Fut: std::future::Future<Output = Result<bool, AdapterFailure>>,
{
    let result = wait_for_start(&mut observe, limit).await;
    if result != Err(AdapterFailure::LaunchError("desktop_start_unconfirmed")) {
        return result;
    }
    let deadline = tokio::time::Instant::now() + limit;
    if !tokio::time::timeout_at(deadline, running)
        .await
        .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))??
    {
        return result;
    }
    log::info!("desktop_lifecycle tool=codex_desktop stage=waiting_for_window");
    wait_for_start(
        observe,
        deadline.saturating_duration_since(tokio::time::Instant::now()),
    )
    .await
}

async fn wait_for_start<F, Fut>(mut observe: F, limit: Duration) -> Result<(), AdapterFailure>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool, AdapterFailure>>,
{
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if tokio::time::timeout_at(deadline, observe())
            .await
            .map_err(|_| AdapterFailure::LaunchError("desktop_start_unconfirmed"))??
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(AdapterFailure::LaunchError("desktop_start_unconfirmed"));
        }
        tokio::time::sleep(
            EXIT_POLL.min(deadline.saturating_duration_since(tokio::time::Instant::now())),
        )
        .await;
    }
}

pub fn requires_reload(tool_id: &str) -> bool {
    super::desktop_spec(tool_id).is_some_and(|spec| spec.requires_reload)
}

/// 这一条安装要不要「退出、重开」。Codex 记录下装的若是命令行版（它和桌面版
/// 共用 `~/.codex/config.toml`），没有窗口可关，下次在终端里打开就读到新设置。
pub fn reloads_installation(tool_id: &str, path: &Path) -> bool {
    requires_reload(tool_id)
        && !(tool_id == "codex_desktop" && super::codex_desktop::is_cli_installation(path))
}

pub(crate) fn observes_running(tool_id: &str) -> bool {
    // Every desktop app is checked for a running copy. Only `requires_reload`
    // apps are quit and reopened; the rest reload their configuration while
    // running, so a running copy is only ever focused, never restarted.
    crate::tool_registry::ToolId::from_slug(tool_id)
        .is_some_and(crate::tool_registry::ToolId::is_desktop)
}

pub async fn open_unless_running(tool_id: &str, path: &Path) -> Result<(), AdapterFailure> {
    let tool = tool_id.to_owned();
    let target = path.to_owned();
    open_unless_running_after(is_running(tool_id, path).await, || async move {
        tokio::task::spawn_blocking(move || super::desktop_launch::launch(&tool, &target))
            .await
            .map_err(|_| AdapterFailure::LaunchError("desktop_launch_start_failed"))?
    })
    .await
}

async fn open_unless_running_after<Launch, LaunchFuture>(
    running: Result<bool, AdapterFailure>,
    launch: Launch,
) -> Result<(), AdapterFailure>
where
    Launch: FnOnce() -> LaunchFuture,
    LaunchFuture: std::future::Future<Output = Result<(), AdapterFailure>>,
{
    if running? {
        Ok(())
    } else {
        launch().await
    }
}

pub async fn is_running(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
    if !observes_running(tool_id)
        || (requires_reload(tool_id) && !reloads_installation(tool_id, path))
    {
        return Ok(false);
    }
    running_at_path(tool_id, path).await
}

// The caller has already distinguished a desktop installation from the CLI.
// In particular, do not rediscover packages, shortcuts and signatures on every
// exit poll, or reclassify a disappearing Codex installation as a stopped CLI.
async fn running_at_path(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
    let tool_id = tool_id.to_owned();
    let path = path.to_owned();
    // A read-only OS query may outlive its caller, but it cannot later close
    // an app or mutate configuration. Bound it so state checks release the UI.
    tokio::time::timeout(
        START_LIMIT,
        tokio::task::spawn_blocking(move || platform::is_running(&tool_id, &path)),
    )
    .await
    .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?
    .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?
}

async fn blocking_normal_quit(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
    let tool_id = tool_id.to_owned();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || platform::request_normal_quit(&tool_id, &path))
        .await
        .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?
}

async fn blocking_force_quit(tool_id: &str, path: &Path) -> Result<(), AdapterFailure> {
    let tool_id = tool_id.to_owned();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || platform::force_quit(&tool_id, &path))
        .await
        .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?
}

async fn wait_until_stopped(
    tool_id: &str,
    path: &Path,
    limit: Duration,
) -> Result<bool, AdapterFailure> {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if !tokio::time::timeout_at(deadline, running_at_path(tool_id, path))
            .await
            .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))??
        {
            return Ok(true);
        }
        tokio::time::sleep(EXIT_POLL).await;
    }
    Ok(false)
}

/// Exit restoration must not use the reconfiguration force-quit fallback.
/// Unsaved-work dialogs remain authoritative; never reopen on the user's behalf.
pub async fn quit_for_exit_restore(tool_id: &str, path: &Path) -> Result<(), AdapterFailure> {
    if !reloads_installation(tool_id, path) {
        return Ok(());
    }
    blocking_normal_quit(tool_id, path).await?;
    if wait_until_stopped(tool_id, path, NORMAL_QUIT_LIMIT).await? {
        Ok(())
    } else {
        Err(AdapterFailure::LaunchError("graceful_restart_required"))
    }
}

/// Close the exact discovered desktop installation after the user has
/// confirmed that work is saved. `Ok(true)` means a live application was
/// closed; `Ok(false)` means it was already stopped. Windows gets a controlled
/// exact-path fallback for background processes left behind after WM_CLOSE.
pub async fn quit_for_reconfigure(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
    if !reloads_installation(tool_id, path) {
        return Ok(false);
    }
    let requested = blocking_normal_quit(tool_id, path).await?;
    if !requested {
        return Ok(false);
    }
    finish_reconfigure_quit(
        |limit| wait_until_stopped(tool_id, path, limit),
        blocking_force_quit(tool_id, path),
    )
    .await
}

async fn finish_reconfigure_quit<Fut>(
    mut wait: impl FnMut(Duration) -> Fut,
    fallback: impl std::future::Future<Output = Result<(), AdapterFailure>>,
) -> Result<bool, AdapterFailure>
where
    Fut: std::future::Future<Output = Result<bool, AdapterFailure>>,
{
    if wait(NORMAL_QUIT_LIMIT).await? {
        return Ok(true);
    }
    // Nothing left to terminate is not a refusal. Only a fresh observation
    // can confirm that all processes have gone, even after a no-op fallback.
    fallback.await?;
    if wait(FORCED_QUIT_LIMIT).await? {
        return Ok(true);
    }
    Err(AdapterFailure::LaunchError("graceful_restart_required"))
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::{Path, PathBuf};

    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;

    use super::AdapterFailure;

    fn bundle_identifiers(tool_id: &str) -> Option<Vec<&'static str>> {
        let spec = super::super::desktop_spec(tool_id)?;
        Some(spec.macos_bundle_ids().collect())
    }

    fn normalized(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    fn matches_path(app: &NSRunningApplication, expected: &Path) -> bool {
        app.bundleURL()
            .and_then(|url| url.path())
            .map(|path| normalized(Path::new(&path.to_string())) == normalized(expected))
            .unwrap_or(false)
    }

    pub(super) fn is_running(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
        let identifiers = bundle_identifiers(tool_id).ok_or(AdapterFailure::UnsupportedProfile)?;
        for identifier in identifiers {
            let identifier = NSString::from_str(identifier);
            let applications =
                NSRunningApplication::runningApplicationsWithBundleIdentifier(&identifier);
            if applications.iter().any(|app| matches_path(&app, path)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn request_normal_quit(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
        let identifiers = bundle_identifiers(tool_id).ok_or(AdapterFailure::UnsupportedProfile)?;
        let mut matched = false;
        for identifier in identifiers {
            let identifier = NSString::from_str(identifier);
            let applications =
                NSRunningApplication::runningApplicationsWithBundleIdentifier(&identifier);
            for application in applications.iter().filter(|app| matches_path(app, path)) {
                matched = true;
                if !application.terminate() {
                    return Err(AdapterFailure::LaunchError("graceful_restart_required"));
                }
            }
        }
        Ok(matched)
    }

    pub(super) fn startup_observed(tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
        let identifiers = bundle_identifiers(tool_id).ok_or(AdapterFailure::UnsupportedProfile)?;
        for identifier in identifiers {
            let applications = NSRunningApplication::runningApplicationsWithBundleIdentifier(
                &NSString::from_str(identifier),
            );
            if applications.iter().any(|app| {
                matches_path(&app, path) && !app.isTerminated() && app.isFinishedLaunching()
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn force_quit(_tool_id: &str, _path: &Path) -> Result<(), AdapterFailure> {
        Err(AdapterFailure::LaunchError("graceful_restart_required"))
    }
}

// Toolhelp's name is only a cheap negative filter. Ambiguous/short names
// still go through the exact, canonical executable path comparison below.
#[cfg(any(target_os = "windows", test))]
fn windows_image_candidate(image: &[u16], filename: &str) -> bool {
    let Some(end) = image.iter().position(|&unit| unit == 0) else {
        return true;
    };
    let name = String::from_utf16_lossy(&image[..end]);
    name.is_empty() || !name.is_ascii() || name.contains('~') || name.eq_ignore_ascii_case(filename)
}

#[cfg(target_os = "windows")]
mod platform {
    use std::{collections::HashSet, path::Path};

    use windows::{
        core::{BOOL, HRESULT, PWSTR},
        Win32::{
            Foundation::{
                CloseHandle, ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE,
                ERROR_NO_MORE_FILES, HANDLE, HWND, LPARAM, STILL_ACTIVE, WPARAM,
            },
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                    TH32CS_SNAPPROCESS,
                },
                Threading::{
                    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
                    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
                },
            },
            UI::WindowsAndMessaging::{
                EnumWindows, GetWindowThreadProcessId, IsHungAppWindow, IsWindowVisible,
                PostMessageW, WM_CLOSE,
            },
        },
    };

    use super::AdapterFailure;

    struct WindowSearch {
        windows: Vec<HWND>,
        pids: HashSet<u32>,
    }

    struct Snapshot(HANDLE);

    impl Drop for Snapshot {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    struct Process(HANDLE);

    impl Drop for Process {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn normalized(path: &Path) -> String {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    }

    fn process_path_from_handle(process: HANDLE) -> Option<String> {
        let mut buffer = vec![0u16; 32_768];
        let mut length = buffer.len() as u32;
        let queried = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )
        };
        queried.ok()?;
        String::from_utf16(buffer.get(..length as usize)?).ok()
    }

    fn has_exited(process: HANDLE) -> bool {
        let mut code = 0;
        unsafe { GetExitCodeProcess(process, &mut code) }.is_ok() && code != STILL_ACTIVE.0 as u32
    }

    fn process_path(pid: u32) -> Option<String> {
        let process =
            Process(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? });
        process_path_from_handle(process.0)
    }

    unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is a live mutable WindowSearch for the duration of
        // synchronous EnumWindows; the callback never stores the pointer.
        let search = unsafe { &mut *(lparam.0 as *mut WindowSearch) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0 && search.pids.contains(&pid) {
            search.windows.push(hwnd);
        }
        BOOL(1)
    }

    fn matching_processes(path: &Path) -> Result<HashSet<u32>, AdapterFailure> {
        let target = normalized(path);
        let filename = target.rsplit('\\').next().unwrap_or_default();
        let snapshot = Snapshot(
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
                .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?,
        );
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        unsafe { Process32FirstW(snapshot.0, &mut entry) }
            .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?;
        let mut pids = HashSet::new();
        loop {
            let pid = entry.th32ProcessID;
            if pid != 0
                && super::windows_image_candidate(&entry.szExeFile, filename)
                && process_path(pid)
                    .map(|path| normalized(Path::new(&path)) == target)
                    .unwrap_or(false)
            {
                pids.insert(pid);
            }
            if let Err(error) = unsafe { Process32NextW(snapshot.0, &mut entry) } {
                if error.code() != HRESULT::from_win32(ERROR_NO_MORE_FILES.0) {
                    return Err(AdapterFailure::LaunchError("desktop_state_unavailable"));
                }
                break;
            }
        }
        Ok(pids)
    }

    fn matching_windows(pids: HashSet<u32>) -> Result<Vec<HWND>, AdapterFailure> {
        let mut search = WindowSearch {
            windows: Vec::new(),
            pids,
        };
        unsafe {
            EnumWindows(
                Some(collect_window),
                LPARAM((&mut search as *mut WindowSearch) as isize),
            )
        }
        .map_err(|_| AdapterFailure::LaunchError("desktop_state_unavailable"))?;
        Ok(search.windows)
    }

    pub(super) fn is_running(_tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
        Ok(!matching_processes(path)?.is_empty())
    }

    pub(super) fn startup_observed(_tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
        let windows = matching_windows(matching_processes(path)?)?;
        Ok(windows.into_iter().any(|hwnd| unsafe {
            IsWindowVisible(hwnd).as_bool() && !IsHungAppWindow(hwnd).as_bool()
        }))
    }

    pub(super) fn request_normal_quit(_tool_id: &str, path: &Path) -> Result<bool, AdapterFailure> {
        let pids = matching_processes(path)?;
        if pids.is_empty() {
            return Ok(false);
        }
        for hwnd in matching_windows(pids.clone())? {
            // Closing one Electron window can destroy other windows from the
            // snapshot. Never send WM_CLOSE to a recycled, unrelated HWND.
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
            if !pids.contains(&owner) {
                continue;
            }
            if let Err(error) = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }
            {
                if error.code() == HRESULT::from_win32(ERROR_INVALID_WINDOW_HANDLE.0) {
                    continue;
                }
                log::warn!(
                    "desktop_lifecycle stage=post_close os_code={:?}",
                    error.code()
                );
                return Err(AdapterFailure::LaunchError("graceful_restart_required"));
            }
        }
        // A background-only process has no window to receive WM_CLOSE. It is
        // still a live exact installation and is handled by the controlled
        // fallback after the normal grace period.
        Ok(true)
    }

    pub(super) fn force_quit(_tool_id: &str, path: &Path) -> Result<(), AdapterFailure> {
        let target = normalized(path);
        let pids = matching_processes(path)?;
        if pids.is_empty() {
            return Ok(());
        }
        // Consent promises a fallback for background remnants, not killing a
        // still-visible editor or its save dialog after the grace period.
        if matching_windows(pids.clone())?
            .into_iter()
            .any(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
        {
            log::warn!("desktop_lifecycle stage=quit_blocked reason=visible_window");
            return Err(AdapterFailure::LaunchError("graceful_restart_required"));
        }
        for pid in pids {
            // Electron children often exit together with the main process.
            let process = match unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    false,
                    pid,
                )
            } {
                Ok(handle) => Process(handle),
                Err(error) if error.code() == HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) => {
                    continue
                }
                Err(error) => {
                    log::warn!(
                        "desktop_lifecycle stage=open_residual os_code={:?}",
                        error.code()
                    );
                    return Err(AdapterFailure::LaunchError("graceful_restart_required"));
                }
            };
            // Revalidate on the same process handle immediately before the
            // destructive call; a recycled PID or different installation is
            // never terminated.
            match process_path_from_handle(process.0) {
                Some(candidate) if normalized(Path::new(&candidate)) == target => {}
                Some(_) => continue,
                None if has_exited(process.0) => continue,
                None => return Err(AdapterFailure::LaunchError("desktop_state_unavailable")),
            }
            if let Err(error) = unsafe { TerminateProcess(process.0, 0) } {
                // Windows can report access denied for an already exited process.
                // Distinguish that race from a real refusal on the same handle.
                if has_exited(process.0) {
                    continue;
                }
                log::warn!(
                    "desktop_lifecycle stage=quit_residual os_code={:?}",
                    error.code()
                );
                return Err(AdapterFailure::LaunchError("graceful_restart_required"));
            }
        }
        Ok(())
    }

    #[test]
    fn windows_snapshot_requires_the_exact_executable_path() {
        let exe = std::env::current_exe().unwrap();
        let other = exe
            .with_file_name("other-install")
            .join(exe.file_name().unwrap());
        let pid = std::process::id();
        assert!(matching_processes(&exe).unwrap().contains(&pid));
        assert!(!matching_processes(&other).unwrap().contains(&pid));
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use std::path::Path;

    use super::AdapterFailure;

    pub(super) fn is_running(_tool_id: &str, _path: &Path) -> Result<bool, AdapterFailure> {
        Ok(false)
    }

    pub(super) fn startup_observed(_tool_id: &str, _path: &Path) -> Result<bool, AdapterFailure> {
        Err(AdapterFailure::UnsupportedProfile)
    }

    pub(super) fn request_normal_quit(
        _tool_id: &str,
        _path: &Path,
    ) -> Result<bool, AdapterFailure> {
        Ok(false)
    }

    pub(super) fn force_quit(_tool_id: &str, _path: &Path) -> Result<(), AdapterFailure> {
        Err(AdapterFailure::LaunchError("graceful_restart_required"))
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn windows_snapshot_skips_unrelated_images_but_keeps_ambiguous_names() {
        let check = |image: &str| {
            windows_image_candidate(&image.encode_utf16().collect::<Vec<_>>(), "codex.exe")
        };
        assert!(check("Codex.EXE\0padding"));
        assert!(!check("other.exe\0"));
        assert!(check("CODEX~1.EXE\0"));
        assert!(check("truncated"));
        assert!(check("\0"));
    }

    #[tokio::test]
    async fn already_exited_between_grace_period_and_fallback_is_rechecked() {
        let unavailable = AdapterFailure::LaunchError("desktop_state_unavailable");
        for (last_check, expected) in [
            (Ok(true), Ok(true)),
            (
                Ok(false),
                Err(AdapterFailure::LaunchError("graceful_restart_required")),
            ),
            (Err(unavailable), Err(unavailable)),
        ] {
            // The final normal poll saw a live process. By the time Windows
            // took the fallback snapshot there was nothing left to terminate.
            let mut checks = [Ok(false), last_check].into_iter();
            let result =
                finish_reconfigure_quit(|_| std::future::ready(checks.next().unwrap()), async {
                    Ok(())
                })
                .await;
            assert_eq!(result, expected);
            assert_eq!(checks.len(), 0);
        }
    }

    #[tokio::test]
    async fn reconfigure_never_forces_on_unknown_state_or_ignores_a_refusal() {
        let unavailable = AdapterFailure::LaunchError("desktop_state_unavailable");
        let refused = AdapterFailure::LaunchError("graceful_restart_required");
        for first in [Ok(true), Err(unavailable)] {
            assert_eq!(
                finish_reconfigure_quit(|_| std::future::ready(first), async {
                    panic!("do not attempt fallback")
                })
                .await,
                first,
            );
        }
        assert_eq!(
            finish_reconfigure_quit(|_| std::future::ready(Ok(false)), async { Err(refused) })
                .await,
            Err(refused),
        );
    }

    #[tokio::test]
    async fn windows_codex_cold_start_needs_a_window_not_just_a_process() {
        let unconfirmed = Err(AdapterFailure::LaunchError("desktop_start_unconfirmed"));
        let unavailable = Err(AdapterFailure::LaunchError("desktop_state_unavailable"));
        for (running, second_window_check, expected) in [
            (Ok(true), Some(true), Ok(())),
            (Ok(true), Some(false), unconfirmed),
            (Ok(false), None, unconfirmed),
            (
                unavailable,
                None,
                Err(AdapterFailure::LaunchError("desktop_state_unavailable")),
            ),
        ] {
            let mut windows = std::iter::once(false).chain(second_window_check);
            let result = wait_for_windows_codex(
                || std::future::ready(Ok(windows.next().unwrap())),
                std::future::ready(running),
                Duration::ZERO,
            )
            .await;
            assert_eq!(result, expected);
            assert_eq!(windows.next(), None);
        }
    }

    #[tokio::test]
    async fn dispatch_without_startup_evidence_is_not_success() {
        assert!(matches!(
            wait_for_start(|| async { Ok(false) }, Duration::ZERO).await,
            Err(AdapterFailure::LaunchError("desktop_start_unconfirmed"))
        ));
        assert!(wait_for_start(|| async { Ok(true) }, Duration::ZERO)
            .await
            .is_ok());
        assert!(matches!(
            wait_for_start(
                || async { Err(AdapterFailure::LaunchError("desktop_state_unavailable")) },
                Duration::ZERO
            )
            .await,
            Err(AdapterFailure::LaunchError("desktop_state_unavailable"))
        ));
        assert!(matches!(
            wait_for_start(
                std::future::pending::<Result<bool, AdapterFailure>>,
                Duration::from_millis(1),
            )
            .await,
            Err(AdapterFailure::LaunchError("desktop_start_unconfirmed"))
        ));
    }

    #[tokio::test]
    async fn delayed_start_is_observed_without_launching_a_real_application() {
        let mut observations = [false, true].into_iter();
        assert!(wait_for_start(
            || std::future::ready(Ok(observations.next().unwrap_or(false))),
            Duration::from_secs(1)
        )
        .await
        .is_ok());
    }

    #[tokio::test]
    async fn open_unless_running_never_launches_when_state_is_running_or_unavailable() {
        use std::cell::Cell;

        let launched = Cell::new(false);
        let result = open_unless_running_after(
            Err(AdapterFailure::LaunchError("desktop_state_unavailable")),
            || async {
                launched.set(true);
                Ok(())
            },
        )
        .await;
        assert!(matches!(
            result,
            Err(AdapterFailure::LaunchError("desktop_state_unavailable"))
        ));
        assert!(!launched.get());

        open_unless_running_after(Ok(true), || async {
            launched.set(true);
            Ok(())
        })
        .await
        .unwrap();
        assert!(!launched.get());

        open_unless_running_after(Ok(false), || async {
            launched.set(true);
            Ok(())
        })
        .await
        .unwrap();
        assert!(launched.get());
    }

    #[test]
    fn only_desktop_targets_are_eligible_for_reload_control() {
        assert!(requires_reload("claude_desktop"));
        assert!(requires_reload("codex_desktop"));
        for tool in [
            "claude_code",
            "pi",
            "opencode",
            "dsh_web",
            "workbuddy",
            "dsh_desktop",
            "cline",
            "hermes",
            "openclaw",
        ] {
            assert!(!requires_reload(tool), "{tool}");
        }
        let observed: Vec<&str> = crate::tool_registry::SLUGS
            .into_iter()
            .filter(|tool| observes_running(tool))
            .collect();
        assert_eq!(
            observed,
            [
                "claude_desktop",
                "codex_desktop",
                "workbuddy",
                "dsh_desktop",
                "zcode"
            ]
        );
        assert!(!observes_running("future_tool"));
    }
}
