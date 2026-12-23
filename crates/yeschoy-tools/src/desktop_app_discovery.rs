use crate::desktop_app_discovery_core::{
    classify, DesktopAppObservation, DesktopAppResult, DesktopLaunchTarget, DesktopSpec,
    LocationHint,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};
#[cfg(target_os = "windows")]
use winreg::enums::{KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
#[cfg(target_os = "windows")]
use winreg::{RegKey, HKCR, HKCU, HKLM};

#[cfg(target_os = "macos")]
const MAX_PLIST_BYTES: u64 = 256 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopAppScanRequest {
    request_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAppScanResponse {
    request_id: String,
    platform: &'static str,
    started_at_epoch_ms: u64,
    completed_at_epoch_ms: u64,
    apps: Vec<DesktopAppProjection>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopAppProjection {
    app_id: &'static str,
    display_name: &'static str,
    status: &'static str,
    version: String,
    candidate_count: usize,
    location_hint: &'static str,
    bundle_identifier: String,
    configuration_status: &'static str,
    reason_code: &'static str,
}

impl From<DesktopAppResult> for DesktopAppProjection {
    fn from(result: DesktopAppResult) -> Self {
        Self {
            app_id: result.app_id,
            display_name: result.display_name,
            status: result.status,
            version: result.version,
            candidate_count: result.candidate_count,
            location_hint: result.location_hint.as_str(),
            bundle_identifier: result.bundle_identifier,
            configuration_status: result.configuration_status,
            reason_code: result.reason_code,
        }
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    path: PathBuf,
    location_hint: LocationHint,
    bundle_identifier: String,
    version: String,
    launch_target: DesktopLaunchTarget,
}

#[derive(Clone, Debug)]
pub struct DesktopActivationCandidate {
    pub path: PathBuf,
    pub(crate) location_hint: &'static str,
    pub version: String,
}

pub(crate) fn activation_candidates_for(spec: &DesktopSpec) -> Vec<DesktopActivationCandidate> {
    #[cfg(target_os = "macos")]
    let candidates = discover_macos_candidates(spec);
    #[cfg(target_os = "windows")]
    let candidates = discover_windows_candidates(spec);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates = discover_linux_candidates(spec).unwrap_or_default();

    candidates
        .into_iter()
        .filter(|candidate| candidate.path.is_absolute() && activation_path_exists(&candidate.path))
        .map(|candidate| DesktopActivationCandidate {
            path: candidate.path,
            location_hint: candidate.location_hint.as_str(),
            version: candidate.version,
        })
        .collect()
}

/// Recheck the exact native-discovered installation when opening. In
/// particular a failed/stale package lookup must not become an EXE fallback.
pub(crate) fn resolve_launch_target_for(
    spec: &DesktopSpec,
    path: &Path,
) -> Option<DesktopLaunchTarget> {
    if !path.is_absolute() {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    #[cfg(target_os = "macos")]
    let candidates = discover_macos_candidates(spec);
    #[cfg(target_os = "windows")]
    let candidates = discover_windows_candidates(spec);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates = discover_linux_candidates(spec).unwrap_or_default();
    select_launch_target(candidates, &canonical)
}

fn select_launch_target(candidates: Vec<Candidate>, path: &Path) -> Option<DesktopLaunchTarget> {
    let mut matches = candidates
        .into_iter()
        .filter(|candidate| candidate.path == path);
    let first = matches.next()?;
    matches.next().is_none().then_some(first.launch_target)
}

#[cfg(target_os = "macos")]
fn activation_path_exists(path: &Path) -> bool {
    path.is_dir() && path.extension().is_some_and(|extension| extension == "app")
}

#[cfg(target_os = "windows")]
fn activation_path_exists(path: &Path) -> bool {
    path.is_file()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn activation_path_exists(path: &Path) -> bool {
    path.is_file()
}

/// Implements the frozen `desktop-app-discovery@v1` query.
pub(crate) fn scan_desktop_apps_for(
    specs: &[&DesktopSpec],
    request: DesktopAppScanRequest,
) -> Result<DesktopAppScanResponse, String> {
    validate_request_id(&request.request_id)?;
    let started_at_epoch_ms = unix_epoch_ms();
    let apps = specs
        .iter()
        .map(|spec| DesktopAppProjection::from(classify(spec.app_spec(), observe_app(spec))))
        .collect();

    Ok(DesktopAppScanResponse {
        request_id: request.request_id,
        platform: platform_name(),
        started_at_epoch_ms,
        completed_at_epoch_ms: unix_epoch_ms().max(started_at_epoch_ms),
        apps,
    })
}

fn observe_app(spec: &DesktopSpec) -> DesktopAppObservation {
    #[cfg(target_os = "macos")]
    {
        let candidates = discover_macos_candidates(spec);
        classify_candidates(candidates)
    }

    #[cfg(target_os = "windows")]
    {
        let candidates = discover_windows_candidates(spec);
        classify_candidates(candidates)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        discover_linux_candidates(spec)
            .map_or(DesktopAppObservation::Unsupported, classify_candidates)
    }
}

fn classify_candidates(candidates: Vec<Candidate>) -> DesktopAppObservation {
    match candidates.as_slice() {
        [] => DesktopAppObservation::NotFound,
        [candidate] => DesktopAppObservation::Found {
            version: candidate.version.clone(),
            location_hint: candidate.location_hint,
            bundle_identifier: candidate.bundle_identifier.clone(),
        },
        many => DesktopAppObservation::Multiple {
            candidate_count: many.len(),
        },
    }
}

/// Check a location the user picked by hand with the identity rules applied
/// to everything discovery finds itself.
pub(crate) fn validate_manual_for(
    spec: &DesktopSpec,
    path: &Path,
) -> Result<PathBuf, crate::manual_store::Rejection> {
    manual_candidate_at(spec, path).map(|candidate| candidate.path)
}

/// The application at the remembered location, if it still checks out. It
/// replaces the scan rather than joining it: the user picked it because the
/// scan found nothing, or the wrong copy.
fn manual_candidate(spec: &DesktopSpec) -> Option<Candidate> {
    let path = crate::manual_store::desktop_location(spec.slug())?;
    manual_candidate_at(spec, &path).ok()
}

#[cfg(target_os = "macos")]
fn manual_candidate_at(
    spec: &DesktopSpec,
    path: &Path,
) -> Result<Candidate, crate::manual_store::Rejection> {
    use crate::manual_store::Rejection;
    if !path.is_absolute() || !activation_path_exists(path) {
        return Err(Rejection::WrongFile);
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| Rejection::WrongFile)?;
    let (bundle_identifier, version) =
        read_macos_bundle_metadata(&canonical).ok_or(Rejection::WrongFile)?;
    if !spec.matches_macos_bundle_id(&bundle_identifier) {
        return Err(Rejection::NotGenuine);
    }
    Ok(Candidate {
        path: canonical.clone(),
        location_hint: LocationHint::Manual,
        bundle_identifier,
        version,
        launch_target: DesktopLaunchTarget::MacBundle(canonical),
    })
}

#[cfg(target_os = "windows")]
fn manual_candidate_at(
    spec: &DesktopSpec,
    path: &Path,
) -> Result<Candidate, crate::manual_store::Rejection> {
    use crate::manual_store::Rejection;
    if !path.is_absolute() || !path.is_file() {
        return Err(Rejection::WrongFile);
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| Rejection::WrongFile)?;
    if !crate::desktop_app_discovery_core::windows_desktop_filename_matches(spec, &canonical) {
        return Err(Rejection::WrongFile);
    }
    if is_windows_packaged_path(&canonical) {
        return windows_packaged_manual_candidate(spec, &canonical).ok_or(Rejection::NotGenuine);
    }
    if !windows_standalone_identity_matches(spec, &canonical) {
        return Err(Rejection::NotGenuine);
    }
    let version = windows_file_version(&canonical).unwrap_or_default();
    Ok(Candidate {
        path: canonical.clone(),
        location_hint: LocationHint::Manual,
        bundle_identifier: String::new(),
        version,
        launch_target: DesktopLaunchTarget::WindowsExecutable(canonical),
    })
}

/// A picked executable inside a Store/MSIX package is genuine when Windows'
/// installed-package APIs map one of the user's packages to exactly it.
#[cfg(target_os = "windows")]
fn windows_packaged_manual_candidate(spec: &DesktopSpec, path: &Path) -> Option<Candidate> {
    let mut counts = PackageScanCounts::default();
    windows_package_full_name_in_path(path)
        .into_iter()
        .flat_map(|full_name| windows_package_candidates_for(spec, &full_name, &mut counts))
        .chain(discover_windows_package_candidates(spec))
        .find(|candidate| candidate.path == path)
        .map(|candidate| Candidate {
            location_hint: LocationHint::Manual,
            ..candidate
        })
}

#[cfg(any(target_os = "windows", test))]
fn windows_package_full_name_in_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let mut parts = text.split(['/', '\\']);
    parts
        .by_ref()
        .find(|part| part.eq_ignore_ascii_case("WindowsApps"))?;
    parts
        .next()
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
}

/// Linux 上只探测在适配器里声明了 `linux` 规格的桌面应用；没有 Linux 版的返回 None。
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn discover_linux_candidates(spec: &DesktopSpec) -> Option<Vec<Candidate>> {
    let linux = spec.linux?;
    if let Some(candidate) = manual_candidate(spec) {
        return Some(vec![candidate]);
    }
    let mut found: Vec<Candidate> = Vec::new();
    for path in linux.fixed_paths {
        let Ok(canonical) = std::fs::canonicalize(path) else {
            continue;
        };
        if canonical.is_file() && !found.iter().any(|c| c.path == canonical) {
            found.push(linux_candidate(canonical, LocationHint::Applications));
        }
    }
    Some(found)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn linux_candidate(path: PathBuf, location_hint: LocationHint) -> Candidate {
    Candidate {
        path: path.clone(),
        location_hint,
        bundle_identifier: String::new(),
        version: String::new(),
        launch_target: DesktopLaunchTarget::LinuxExecutable(path),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn manual_candidate_at(
    spec: &DesktopSpec,
    path: &Path,
) -> Result<Candidate, crate::manual_store::Rejection> {
    use crate::manual_store::Rejection;
    if spec.linux.is_none() {
        return Err(Rejection::Unsupported);
    }
    if !path.is_absolute() || !path.is_file() {
        return Err(Rejection::WrongFile);
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| Rejection::WrongFile)?;
    if !linux_desktop_filename_matches(spec, &canonical) {
        return Err(Rejection::WrongFile);
    }
    // 刚下载的 AppImage 通常没有可执行权限；用户既然选了它来打开，就替他补上。
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&canonical)
            .map_err(|_| Rejection::WrongFile)?
            .permissions();
        if permissions.mode() & 0o100 == 0 {
            permissions.set_mode(permissions.mode() | 0o100);
            std::fs::set_permissions(&canonical, permissions).map_err(|_| Rejection::WrongFile)?;
        }
    }
    Ok(linux_candidate(canonical, LocationHint::Manual))
}

#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
fn linux_desktop_filename_matches(spec: &DesktopSpec, path: &Path) -> bool {
    let Some(linux) = spec.linux else {
        return false;
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    (linux.matches_filename)(&lower)
}

#[cfg(target_os = "macos")]
fn discover_macos_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    if let Some(candidate) = manual_candidate(spec) {
        return vec![candidate];
    }
    let mut roots = vec![(PathBuf::from("/Applications"), LocationHint::Applications)];
    if let Some(home) = env::var_os("HOME") {
        roots.push((
            PathBuf::from(home).join("Applications"),
            LocationHint::UserApplications,
        ));
    }

    let mut accepted = HashMap::new();
    for (root, location_hint) in roots {
        for app_name in spec.macos_app_names {
            let path = root.join(app_name);
            let Some((bundle_identifier, version)) = read_macos_bundle_metadata(&path) else {
                continue;
            };
            if !spec.matches_macos_bundle_id(&bundle_identifier) {
                continue;
            }
            let canonical = std::fs::canonicalize(&path).unwrap_or(path);
            accepted.entry(canonical.clone()).or_insert(Candidate {
                path: canonical.clone(),
                location_hint,
                bundle_identifier,
                version,
                launch_target: DesktopLaunchTarget::MacBundle(canonical),
            });
        }
    }
    let mut candidates: Vec<_> = accepted.into_values().collect();
    candidates.sort_by(|left, right| left.path.cmp(&right.path));
    candidates.truncate(8);
    candidates
}

#[cfg(target_os = "macos")]
fn read_macos_bundle_metadata(app_path: &Path) -> Option<(String, String)> {
    let plist_path = app_path.join("Contents/Info.plist");
    let metadata = plist_path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PLIST_BYTES {
        return None;
    }
    let source = std::fs::read_to_string(plist_path).ok()?;
    let bundle_id = plist_string(&source, "CFBundleIdentifier")?;
    let version = plist_string(&source, "CFBundleShortVersionString").unwrap_or_default();
    Some((bundle_id, version))
}

#[cfg(target_os = "macos")]
fn plist_string(source: &str, key: &str) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let tail = source.split_once(&marker)?.1;
    let value = tail.split_once("<string>")?.1.split_once("</string>")?.0;
    let value = value.trim();
    if value.is_empty() || value.len() > 256 || value.contains(['<', '>', '\n', '\r']) {
        return None;
    }
    Some(value.to_string())
}

#[cfg(target_os = "windows")]
fn discover_windows_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    if let Some(candidate) = manual_candidate(spec) {
        return vec![candidate];
    }
    let started = std::time::Instant::now();
    let mut accepted = HashMap::new();
    let packages = discover_windows_package_candidates(spec);
    let registered = discover_windows_uninstall_candidates(spec);
    let app_paths = discover_windows_app_paths_candidates(spec);
    let shortcuts = discover_windows_shortcut_candidates(spec);
    let running = discover_windows_running_candidates(spec);
    log::info!(
        "desktop_app_discovery app={} stage=sources packages={} registered={} app_paths={} shortcuts={} running={} elapsed_ms={}",
        spec.slug(),
        packages.len(),
        registered.len(),
        app_paths.len(),
        shortcuts.len(),
        running.len(),
        started.elapsed().as_millis()
    );
    for candidate in packages
        .into_iter()
        .chain(registered)
        .chain(app_paths)
        .chain(shortcuts)
        .chain(running)
    {
        accepted.entry(candidate.path.clone()).or_insert(candidate);
    }
    if let Some(root) = env::var_os("LOCALAPPDATA") {
        collect_windows_path_candidates(
            &mut accepted,
            spec,
            PathBuf::from(root),
            LocationHint::LocalAppData,
            spec.windows.local_app_data_paths,
        );
    }
    for variable in ["ProgramFiles", "ProgramW6432"] {
        if let Some(root) = env::var_os(variable) {
            collect_windows_path_candidates(
                &mut accepted,
                spec,
                PathBuf::from(root),
                LocationHint::ProgramFiles,
                spec.windows.program_files_paths,
            );
        }
    }
    let mut candidates: Vec<_> = accepted.into_values().collect();
    candidates.sort_by(|left, right| left.path.cmp(&right.path));
    candidates.truncate(8);
    if !candidates.is_empty() {
        return candidates;
    }

    discover_windows_protocol_candidate(spec)
}

#[cfg(target_os = "windows")]
fn executable_below(root: &Path, spec: &DesktopSpec) -> Option<PathBuf> {
    windows_program_below(root, spec, |path| {
        windows_standalone_identity_matches(spec, path)
    })
}

#[cfg(any(target_os = "windows", test))]
fn windows_program_below(
    root: &Path,
    spec: &DesktopSpec,
    verify: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if !root.is_absolute() {
        return None;
    }
    let canonical_root = std::fs::canonicalize(root).ok()?;
    let resolve = |root: &Path| {
        spec.windows
            .relative_executables
            .iter()
            .map(|relative| {
                relative
                    .split('\\')
                    .fold(root.to_path_buf(), |path, part| path.join(part))
            })
            .filter(|path| path.is_file())
            .filter_map(|path| std::fs::canonicalize(path).ok())
            .find(|path| path.starts_with(&canonical_root) && verify(path))
    };
    if let Some(path) = resolve(&canonical_root) {
        return Some(path);
    }
    // Squirrel installers keep the GUI in app-<version>. Inspect only a
    // bounded, shallow product directory; never execute Update.exe arguments.
    let entries = std::fs::read_dir(&canonical_root)
        .ok()?
        .take(257)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if entries.len() > 256 {
        return None;
    }
    let mut versioned = entries
        .into_iter()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name.to_str()?.strip_prefix("app-")?;
            let parts = version.split('.').collect::<Vec<_>>();
            if !(2..=4).contains(&parts.len())
                || !parts
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            {
                return None;
            }
            let path = std::fs::canonicalize(entry.path()).ok()?;
            (path.is_dir() && path.starts_with(&canonical_root))
                .then(|| (windows_version_key(version), path))
        })
        .collect::<Vec<_>>();
    versioned.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    let mut versions = versioned.into_iter().peekable();
    while let Some((version, directory)) = versions.next() {
        let mut candidates = resolve(&directory).into_iter().collect::<Vec<_>>();
        while versions.peek().is_some_and(|(other, _)| *other == version) {
            if let Some((_, directory)) = versions.next() {
                candidates.extend(resolve(&directory));
            }
        }
        candidates.sort();
        candidates.dedup();
        match candidates.as_slice() {
            [only] => return Some(only.clone()),
            [] => (),
            _ => return None,
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_file_version(path: &Path) -> Option<String> {
    let buffer = windows_version_resource(path)?;
    let bytes = windows_version_value(&buffer, "\\", false)?;
    if bytes.len() < std::mem::size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    let info = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<VS_FIXEDFILEINFO>()) };
    if info.dwSignature != 0xFEEF04BD {
        return None;
    }
    Some(format!(
        "{}.{}.{}.{}",
        info.dwFileVersionMS >> 16,
        info.dwFileVersionMS & 0xffff,
        info.dwFileVersionLS >> 16,
        info.dwFileVersionLS & 0xffff
    ))
}

#[cfg(target_os = "windows")]
fn windows_version_resource(path: &Path) -> Option<Vec<u32>> {
    use std::os::windows::ffi::OsStrExt;

    let wide = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut ignored = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut ignored) };
    if size == 0 || size > 16 * 1024 * 1024 {
        return None;
    }
    let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
    if unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, buffer.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    Some(buffer)
}

#[cfg(target_os = "windows")]
fn windows_version_value<'a>(buffer: &'a [u32], query: &str, is_string: bool) -> Option<&'a [u8]> {
    let query = query
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut value = std::ptr::null_mut();
    let mut value_len = 0u32;
    if unsafe {
        VerQueryValueW(
            buffer.as_ptr().cast(),
            query.as_ptr(),
            &mut value,
            &mut value_len,
        )
    } == 0
        || value.is_null()
        || value_len == 0
    {
        return None;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), std::mem::size_of_val(buffer))
    };
    let start = (value as usize).checked_sub(bytes.as_ptr() as usize)?;
    let length = (value_len as usize).checked_mul(if is_string { 2 } else { 1 })?;
    bytes.get(start..start.checked_add(length)?)
}

#[cfg(target_os = "windows")]
fn windows_version_string(
    buffer: &[u32],
    language: u16,
    code_page: u16,
    field: &str,
) -> Option<String> {
    let query = format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\{field}");
    let bytes = windows_version_value(buffer, &query, true)?;
    if bytes.len() > 1024 || bytes.len() % 2 != 0 {
        return None;
    }
    let wide = bytes
        .chunks_exact(2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
        .take_while(|value| *value != 0)
        .collect::<Vec<_>>();
    String::from_utf16(&wide).ok()
}

#[cfg(target_os = "windows")]
fn windows_standalone_identity_matches(spec: &DesktopSpec, path: &Path) -> bool {
    if is_windows_packaged_path(path) || !windows_gui_executable(path) {
        return false;
    }
    if !windows_authenticode_is_trusted(path) {
        return false;
    }
    let Some(buffer) = windows_version_resource(path) else {
        return false;
    };
    let Some(translations) = windows_version_value(&buffer, "\\VarFileInfo\\Translation", false)
    else {
        return false;
    };
    translations.chunks_exact(4).take(16).any(|pair| {
        let language = u16::from_le_bytes([pair[0], pair[1]]);
        let code_page = u16::from_le_bytes([pair[2], pair[3]]);
        let product =
            windows_version_string(&buffer, language, code_page, "ProductName").unwrap_or_default();
        let company =
            windows_version_string(&buffer, language, code_page, "CompanyName").unwrap_or_default();
        crate::desktop_app_discovery_core::windows_desktop_file_identity_matches(
            spec, path, &product, &company, true,
        )
    })
}

/// WinVerifyTrust hashes the whole file, and an Electron EXE is 150+ MB that
/// security software rescans on every read. One join resolves the same EXE
/// from several sources and again at each step, so a trusted verdict is kept
/// while the file is unchanged. Only trust is kept: a refusal may come from a
/// chain that the offline cache had not fetched yet.
#[cfg(target_os = "windows")]
fn windows_authenticode_is_trusted(path: &Path) -> bool {
    use std::sync::Mutex;
    use std::time::SystemTime;
    type Key = (PathBuf, u64, Option<SystemTime>);
    static TRUSTED: Mutex<Vec<Key>> = Mutex::new(Vec::new());
    const KEEP: usize = 64;

    let key = std::fs::metadata(path)
        .ok()
        .map(|metadata| (path.to_path_buf(), metadata.len(), metadata.modified().ok()));
    if let Some(key) = &key {
        if TRUSTED.lock().is_ok_and(|trusted| trusted.contains(key)) {
            return true;
        }
    }
    let trusted = windows_authenticode_verify(path);
    if let (true, Some(key)) = (trusted, key) {
        if let Ok(mut kept) = TRUSTED.lock() {
            kept.retain(|entry| entry.0 != key.0);
            if kept.len() >= KEEP {
                kept.remove(0);
            }
            kept.push(key);
        }
    }
    trusted
}

#[cfg(target_os = "windows")]
fn windows_authenticode_verify(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::WinTrust::{
        WinVerifyTrustEx, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4,
        WTD_REVOKE_NONE, WTD_STATEACTION_IGNORE, WTD_UICONTEXT_EXECUTE, WTD_UI_NONE,
    };

    let wide = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        ..Default::default()
    };
    let mut trust = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_IGNORE,
        // Keep discovery bounded and offline. Windows' cached trust chain plus
        // the embedded signature still rejects unsigned or untrusted EXEs.
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_DISABLE_MD2_MD4,
        dwUIContext: WTD_UICONTEXT_EXECUTE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    (unsafe { WinVerifyTrustEx(std::ptr::null_mut(), &mut action, &mut trust) }) == 0
}

#[cfg(any(target_os = "windows", test))]
fn is_windows_packaged_path(path: &Path) -> bool {
    path.to_string_lossy()
        .split(['/', '\\'])
        .any(|part| part.eq_ignore_ascii_case("WindowsApps"))
        || path
            .ancestors()
            .skip(1)
            .any(|parent| parent.join("AppxManifest.xml").is_file())
}

#[cfg(any(target_os = "windows", test))]
fn windows_gui_executable(path: &Path) -> bool {
    windows_gui_executable_if_readable(path) == Some(true)
}

/// `None` when the file exists but its contents cannot be read. Store/MSIX
/// packages can mark their executables "Application Protected" (EFS), which
/// denies other processes read access to files the package APIs vouch for.
#[cfg(any(target_os = "windows", test))]
fn windows_gui_executable_if_readable(path: &Path) -> Option<bool> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return if path.is_file() { None } else { Some(false) };
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Some(false);
    }
    let mut header = Vec::new();
    file.take(64 * 1024).read_to_end(&mut header).ok()?;
    Some(crate::desktop_app_discovery_core::is_windows_gui_pe(
        &header,
    ))
}

#[cfg(target_os = "windows")]
fn read_bounded_file(path: &Path, maximum: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > maximum {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(maximum + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= maximum).then_some(bytes)
}

#[cfg(any(target_os = "windows", test))]
fn native_buffer_wide_string(buffer: &[u8], pointer: usize) -> Option<String> {
    let start = pointer.checked_sub(buffer.as_ptr() as usize)?;
    let tail = buffer.get(start..)?;
    if start % 2 != 0 {
        return None;
    }
    let mut wide = Vec::new();
    for bytes in tail.chunks_exact(2).take(32768) {
        let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
        if unit == 0 {
            return String::from_utf16(&wide).ok();
        }
        wide.push(unit);
    }
    None
}

#[cfg(target_os = "windows")]
fn installed_windows_package(full_name: &str) -> Option<(PathBuf, String, Vec<String>)> {
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::{
            ClosePackageInfo, GetPackageApplicationIds, GetPackagePathByFullName,
            OpenPackageInfoByFullName, PackageFamilyNameFromFullName, _PACKAGE_INFO_REFERENCE,
        },
    };
    let full = full_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut reference = std::ptr::null_mut();
    let status = unsafe { OpenPackageInfoByFullName(full.as_ptr(), 0, &mut reference) };
    if status != ERROR_SUCCESS || reference.is_null() {
        log::debug!("desktop_launch stage=package_lookup os_code={status}");
        return None;
    }
    struct PackageInfo(*mut _PACKAGE_INFO_REFERENCE);
    impl Drop for PackageInfo {
        fn drop(&mut self) {
            unsafe {
                ClosePackageInfo(self.0);
            }
        }
    }
    let reference = PackageInfo(reference);
    fn wide_result(mut query: impl FnMut(*mut u32, *mut u16) -> u32) -> Option<String> {
        let mut length = 0;
        if query(&mut length, std::ptr::null_mut()) != ERROR_INSUFFICIENT_BUFFER
            || !(2..=32768).contains(&length)
        {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if query(&mut length, buffer.as_mut_ptr()) != ERROR_SUCCESS
            || length as usize > buffer.len()
        {
            return None;
        }
        let end = buffer.iter().position(|unit| *unit == 0)?;
        String::from_utf16(&buffer[..end]).ok()
    }
    let root = wide_result(|length, buffer| unsafe {
        GetPackagePathByFullName(full.as_ptr(), length, buffer)
    })?;
    let root = std::fs::canonicalize(root)
        .ok()
        .filter(|path| path.is_absolute() && path.is_dir())?;
    let family = wide_result(|length, buffer| unsafe {
        PackageFamilyNameFromFullName(full.as_ptr(), length, buffer)
    })?;
    let mut length = 0u32;
    let mut count = 0u32;
    if unsafe {
        GetPackageApplicationIds(reference.0, &mut length, std::ptr::null_mut(), &mut count)
    } != ERROR_INSUFFICIENT_BUFFER
        || length == 0
        || length > 1024 * 1024
        || count > 64
    {
        return None;
    }
    // The API returns a pointer table followed by UTF-16 strings. Use aligned
    // storage and bounds-check every pointer before decoding its string.
    let mut aligned = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetPackageApplicationIds(
            reference.0,
            &mut length,
            aligned.as_mut_ptr().cast(),
            &mut count,
        )
    } != ERROR_SUCCESS
        || count == 0
        || count > 64
        || length as usize > std::mem::size_of_val(aligned.as_slice())
    {
        return None;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(aligned.as_ptr().cast::<u8>(), length as usize) };
    let table_length = (count as usize).checked_mul(std::mem::size_of::<usize>())?;
    let table = bytes.get(..table_length)?;
    let mut ids = Vec::new();
    for pointer in table.chunks_exact(std::mem::size_of::<usize>()) {
        let pointer = usize::from_ne_bytes(pointer.try_into().ok()?);
        if pointer.checked_sub(bytes.as_ptr() as usize)? < table_length {
            return None;
        }
        ids.push(native_buffer_wide_string(bytes, pointer)?);
    }
    Some((root, family, ids))
}

#[cfg(target_os = "windows")]
fn collect_windows_path_candidates(
    accepted: &mut HashMap<PathBuf, Candidate>,
    spec: &DesktopSpec,
    root: PathBuf,
    location_hint: LocationHint,
    relative_paths: &[&str],
) {
    for relative_path in relative_paths {
        let path = root.join(relative_path);
        if !path.is_absolute() {
            continue;
        }
        let canonical = std::fs::canonicalize(&path)
            .ok()
            .filter(|path| windows_standalone_identity_matches(spec, path))
            .or_else(|| {
                path.parent()
                    .and_then(|parent| executable_below(parent, spec))
            });
        let Some(canonical) = canonical else {
            continue;
        };
        let version = windows_file_version(&canonical).unwrap_or_default();
        accepted.entry(canonical.clone()).or_insert(Candidate {
            path: canonical.clone(),
            location_hint,
            bundle_identifier: String::new(),
            version,
            launch_target: DesktopLaunchTarget::WindowsExecutable(canonical),
        });
    }
}

#[cfg(any(target_os = "windows", test))]
fn compact_windows_name(raw: &str) -> String {
    raw.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .take(256)
        .collect()
}

#[cfg(any(target_os = "windows", test))]
fn windows_package_identity_matches(spec: &DesktopSpec, identity: &str) -> bool {
    crate::desktop_app_discovery_core::windows_package_name_matches(spec, identity)
}

#[cfg(any(target_os = "windows", test))]
fn windows_registered_name_matches(spec: &DesktopSpec, name: &str, publisher: &str) -> bool {
    // NSIS installers built by electron-builder register "<Product> <version>"
    // unless told otherwise; comparing the whole string missed all of them.
    let name = compact_windows_name(crate::windows_cli_locations::without_version_suffix(name));
    let compact_publisher = compact_windows_name(publisher);
    (spec.windows.matches_registered_name)(&name, &compact_publisher, publisher)
}

#[cfg(any(target_os = "windows", test))]
fn parse_windows_package_identity(raw: &str) -> Option<(String, String)> {
    if raw.is_empty() || raw.len() > 512 {
        return None;
    }
    let parts: Vec<_> = raw.split('_').collect();
    let version_index = parts.iter().position(|part| {
        let components: Vec<_> = part.split('.').collect();
        components.len() >= 2
            && components.iter().all(|component| {
                !component.is_empty() && component.bytes().all(|b| b.is_ascii_digit())
            })
    });
    let (identity, version) = match version_index {
        Some(0) => return None,
        Some(index) => (parts[..index].join("_"), parts[index].to_owned()),
        None => (parts.first()?.to_string(), String::new()),
    };
    Some((identity, version))
}

#[cfg(any(target_os = "windows", test))]
fn windows_version_key(raw: &str) -> [u64; 4] {
    let mut key = [0; 4];
    for (index, component) in raw.split('.').take(4).enumerate() {
        key[index] = component.parse().unwrap_or(0);
    }
    key
}

#[cfg(any(target_os = "windows", test))]
fn preferred_windows_package_version(
    package_version: &str,
    executable_version: Option<String>,
) -> String {
    if package_version.is_empty() {
        executable_version.unwrap_or_default()
    } else {
        package_version.to_owned()
    }
}

/// Installed packages are enumerated from two independent sources, because a
/// package that only one of them reports is still installed: the per-user
/// package repository in the registry, and the families that own a folder
/// under `%LOCALAPPDATA%\Packages`, resolved through `GetPackagesByPackageFamily`.
#[cfg(target_os = "windows")]
fn installed_windows_package_full_names(spec: &DesktopSpec) -> std::collections::BTreeSet<String> {
    const REPOSITORY: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
    let mut names = std::collections::BTreeSet::new();
    if let Ok(packages) = HKCU.open_subkey_with_flags(REPOSITORY, KEY_READ) {
        for package_full_name in packages.enum_keys().filter_map(Result::ok).take(4096) {
            let matches = parse_windows_package_identity(&package_full_name)
                .is_some_and(|(identity, _)| windows_package_identity_matches(spec, &identity));
            if matches {
                names.insert(package_full_name);
            }
        }
    }
    if let Some(root) = env::var_os("LOCALAPPDATA") {
        if let Ok(entries) = std::fs::read_dir(PathBuf::from(root).join("Packages")) {
            for entry in entries.filter_map(Result::ok).take(4096) {
                let Some(family) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if windows_package_family_matches(spec, &family) {
                    names.extend(windows_packages_in_family(&family));
                }
            }
        }
    }
    names.extend(
        package_manager_packages()
            .into_iter()
            .filter(|(name, _)| windows_package_identity_matches(spec, name))
            .map(|(_, full_name)| full_name),
    );
    names
}

/// `(name, full name)` of every package installed for the current user, as
/// Windows' package manager reports them: the source `Get-AppxPackage` reads.
/// Kept for a few seconds because one scan asks once per desktop app.
#[cfg(target_os = "windows")]
fn package_manager_packages() -> Vec<(String, String)> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows::{core::HSTRING, Management::Deployment::PackageManager};
    type Packages = Vec<(String, String)>;
    static CACHE: Mutex<Option<(Instant, Packages)>> = Mutex::new(None);
    const FRESH: Duration = Duration::from_secs(5);

    if let Ok(cache) = CACHE.lock() {
        if let Some((taken, packages)) = cache.as_ref() {
            if taken.elapsed() < FRESH {
                return packages.clone();
            }
        }
    }
    let read = || -> windows::core::Result<Packages> {
        let manager = PackageManager::new()?;
        // An empty SID means the current user, which needs no elevation.
        let packages = manager.FindPackagesByUserSecurityId(&HSTRING::new())?;
        let mut found = Vec::new();
        for package in packages.into_iter().take(8192) {
            let Ok(id) = package.Id() else {
                continue;
            };
            if let (Ok(name), Ok(full_name)) = (id.Name(), id.FullName()) {
                found.push((name.to_string_lossy(), full_name.to_string_lossy()));
            }
        }
        Ok(found)
    };
    let packages = read().unwrap_or_else(|error| {
        log::info!(
            "desktop_app_discovery stage=package_manager_failed os_code={}",
            error.code().0
        );
        Vec::new()
    });
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((Instant::now(), packages.clone()));
    }
    packages
}

/// Whichever copy of the app is running right now, wherever it was
/// installed. Packaged processes are resolved through their package so they
/// launch the same way as a scanned package.
#[cfg(target_os = "windows")]
fn discover_windows_running_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE},
        Storage::Packaging::Appx::GetPackageFullName,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    };
    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    fn wide_until_nul(buffer: &[u16]) -> Option<String> {
        let end = buffer.iter().position(|unit| *unit == 0)?;
        String::from_utf16(&buffer[..end]).ok()
    }

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return Vec::new();
    }
    let snapshot = Handle(snapshot);
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut pids = Vec::new();
    if unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0 {
        loop {
            let named = wide_until_nul(&entry.szExeFile).is_some_and(|name| {
                spec.windows
                    .executables
                    .iter()
                    .any(|expected| name.eq_ignore_ascii_case(expected))
            });
            if named && entry.th32ProcessID != 0 && pids.len() < 64 {
                pids.push(entry.th32ProcessID);
            }
            if unsafe { Process32NextW(snapshot.0, &mut entry) } == 0 {
                break;
            }
        }
    }

    let mut packages = std::collections::BTreeSet::new();
    let mut accepted: HashMap<PathBuf, Candidate> = HashMap::new();
    for pid in pids {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            continue;
        }
        let process = Handle(process);
        let mut length = 1024u32;
        let mut full_name = vec![0u16; length as usize];
        if unsafe { GetPackageFullName(process.0, &mut length, full_name.as_mut_ptr()) }
            == ERROR_SUCCESS
        {
            if let Some(full_name) = wide_until_nul(&full_name) {
                packages.insert(full_name);
            }
            continue;
        }
        let mut length = 32_768u32;
        let mut image = vec![0u16; length as usize];
        let queried = unsafe {
            QueryFullProcessImageNameW(
                process.0,
                PROCESS_NAME_WIN32,
                image.as_mut_ptr(),
                &mut length,
            )
        };
        if queried == 0 {
            continue;
        }
        let Some(image) = image
            .get(..length as usize)
            .and_then(|units| String::from_utf16(units).ok())
        else {
            continue;
        };
        if let Some(candidate) = windows_standalone_candidate(spec, Path::new(&image)) {
            accepted.entry(candidate.path.clone()).or_insert(candidate);
        }
    }
    let mut counts = PackageScanCounts::default();
    for full_name in packages {
        for candidate in windows_package_candidates_for(spec, &full_name, &mut counts) {
            accepted.entry(candidate.path.clone()).or_insert(candidate);
        }
    }
    accepted.into_values().collect()
}

/// A standalone (non-packaged) executable that passes the same identity
/// checks as the fixed install locations.
#[cfg(target_os = "windows")]
fn windows_standalone_candidate(spec: &DesktopSpec, path: &Path) -> Option<Candidate> {
    let canonical = std::fs::canonicalize(path).ok()?;
    if !crate::desktop_app_discovery_core::windows_desktop_filename_matches(spec, &canonical)
        || !windows_standalone_identity_matches(spec, &canonical)
    {
        return None;
    }
    let local_app_data =
        env::var_os("LOCALAPPDATA").and_then(|root| std::fs::canonicalize(root).ok());
    let location_hint = if local_app_data.is_some_and(|root| canonical.starts_with(root)) {
        LocationHint::LocalAppData
    } else {
        LocationHint::ProgramFiles
    };
    Some(Candidate {
        version: windows_file_version(&canonical).unwrap_or_default(),
        path: canonical.clone(),
        location_hint,
        bundle_identifier: String::new(),
        launch_target: DesktopLaunchTarget::WindowsExecutable(canonical),
    })
}

/// Start menu and desktop shortcuts point at installs in folders nobody
/// predicted, such as a vendor installer pointed at another drive.
#[cfg(target_os = "windows")]
fn discover_windows_shortcut_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    let mut roots = Vec::new();
    if let Some(root) = env::var_os("APPDATA") {
        roots.push(PathBuf::from(root).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Some(root) = env::var_os("ProgramData") {
        roots.push(PathBuf::from(root).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Some(home) = crate::platform::user_home() {
        roots.push(home.join("Desktop"));
    }
    if let Some(root) = env::var_os("PUBLIC") {
        roots.push(PathBuf::from(root).join("Desktop"));
    }
    let mut shortcuts = Vec::new();
    for root in roots {
        collect_shortcuts_named_for(spec, &root, 3, &mut shortcuts);
    }
    if shortcuts.is_empty() {
        return Vec::new();
    }
    let mut accepted: HashMap<PathBuf, Candidate> = HashMap::new();
    let targets = resolve_windows_shortcuts(&shortcuts);
    for target in targets {
        if let Some(candidate) = windows_standalone_candidate(spec, &target) {
            accepted.entry(candidate.path.clone()).or_insert(candidate);
        }
    }
    accepted.into_values().collect()
}

#[cfg(target_os = "windows")]
fn collect_shortcuts_named_for(
    spec: &DesktopSpec,
    directory: &Path,
    depth: usize,
    found: &mut Vec<PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.filter_map(Result::ok).take(1024) {
        if found.len() >= 16 {
            return;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            collect_shortcuts_named_for(spec, &path, depth - 1, found);
        } else if kind.is_file() && windows_shortcut_named_for(spec, &path) {
            found.push(path);
        }
    }
}

/// Only shortcuts whose name mentions the app are resolved; resolving every
/// shortcut on the machine would cost a COM call each.
#[cfg(any(target_os = "windows", test))]
fn windows_shortcut_named_for(spec: &DesktopSpec, path: &Path) -> bool {
    let is_link = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"));
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    let stem = compact_windows_name(stem);
    is_link
        && spec.windows.executables.iter().any(|executable| {
            let name = executable
                .rsplit_once('.')
                .map_or(*executable, |(name, _)| name);
            stem.contains(&compact_windows_name(name))
        })
}

#[cfg(target_os = "windows")]
fn resolve_windows_shortcuts(shortcuts: &[PathBuf]) -> Vec<PathBuf> {
    use windows::{
        core::{Interface, HSTRING},
        Win32::{
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile,
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STGM_READ,
            },
            UI::Shell::{IShellLinkW, ShellLink},
        },
    };
    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    // A thread already in another apartment still has COM; only balance our own call.
    let _apartment = Apartment(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
    let mut targets = Vec::new();
    for shortcut in shortcuts {
        let resolve = || -> windows::core::Result<Option<PathBuf>> {
            let link: IShellLinkW =
                unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
            let file: IPersistFile = link.cast()?;
            unsafe { file.Load(&HSTRING::from(shortcut.as_os_str()), STGM_READ)? };
            let mut buffer = vec![0u16; 32_768];
            unsafe { link.GetPath(&mut buffer, std::ptr::null_mut(), 0)? };
            let Some(end) = buffer.iter().position(|unit| *unit == 0) else {
                return Ok(None);
            };
            Ok(String::from_utf16(&buffer[..end])
                .ok()
                .filter(|target| !target.is_empty())
                .map(PathBuf::from))
        };
        if let Ok(Some(target)) = resolve() {
            targets.push(target);
        }
    }
    targets
}

#[cfg(any(target_os = "windows", test))]
fn windows_package_family_matches(spec: &DesktopSpec, family: &str) -> bool {
    family.rsplit_once('_').is_some_and(|(name, publisher)| {
        publisher.len() == 13
            && publisher.bytes().all(|byte| byte.is_ascii_alphanumeric())
            && windows_package_identity_matches(spec, name)
    })
}

#[cfg(target_os = "windows")]
fn windows_packages_in_family(family: &str) -> Vec<String> {
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::GetPackagesByPackageFamily,
    };
    let family = family
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut count = 0u32;
    let mut length = 0u32;
    let status = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut length,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_INSUFFICIENT_BUFFER
        || count == 0
        || count > 16
        || !(2..=32768).contains(&length)
    {
        return Vec::new();
    }
    let mut pointers = vec![std::ptr::null_mut::<u16>(); count as usize];
    let mut buffer = vec![0u16; length as usize];
    let status = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            pointers.as_mut_ptr(),
            &mut length,
            buffer.as_mut_ptr(),
        )
    };
    if status != ERROR_SUCCESS || count as usize > pointers.len() || length as usize > buffer.len()
    {
        return Vec::new();
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), length as usize * 2) };
    pointers[..count as usize]
        .iter()
        .filter_map(|pointer| native_buffer_wide_string(bytes, *pointer as usize))
        .collect()
}

#[cfg(target_os = "windows")]
#[derive(Default)]
struct PackageScanCounts {
    matched: usize,
    installed: usize,
    manifest_unreadable: usize,
    mapped: usize,
}

#[cfg(target_os = "windows")]
fn discover_windows_package_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    let mut accepted: HashMap<PathBuf, Candidate> = HashMap::new();
    let mut counts = PackageScanCounts::default();
    for package_full_name in installed_windows_package_full_names(spec) {
        counts.matched += 1;
        for candidate in windows_package_candidates_for(spec, &package_full_name, &mut counts) {
            accepted.entry(candidate.path.clone()).or_insert(candidate);
        }
    }
    log::info!(
        "desktop_app_discovery app={} stage=packages matched={} installed={} manifest_unreadable={} mapped={}",
        spec.slug(),
        counts.matched,
        counts.installed,
        counts.manifest_unreadable,
        counts.mapped
    );
    // A package of this app is installed yet none of its programs mapped:
    // the user sees "not found" for an app they have. Warnings reach the
    // copied diagnostics; the info line above does not.
    if counts.matched > 0 && counts.mapped == 0 {
        log::warn!(
            "desktop_app_discovery app={} stage=package_unmapped matched={} installed={} manifest_unreadable={}",
            spec.slug(),
            counts.matched,
            counts.installed,
            counts.manifest_unreadable
        );
    }
    let mut candidates: Vec<_> = accepted.into_values().collect();
    candidates.sort_by(|left, right| left.path.cmp(&right.path));
    candidates.truncate(8);
    candidates
}

#[cfg(target_os = "windows")]
fn windows_package_candidates_for(
    spec: &DesktopSpec,
    package_full_name: &str,
    counts: &mut PackageScanCounts,
) -> Vec<Candidate> {
    let Some((identity, package_version)) = parse_windows_package_identity(package_full_name)
    else {
        return Vec::new();
    };
    if !windows_package_identity_matches(spec, &identity) {
        return Vec::new();
    }
    // Enumerated names are hints only. Path, family and AUMIDs must come
    // from Windows' current-user installed-package APIs.
    let Some((root, family, application_ids)) = installed_windows_package(package_full_name) else {
        return Vec::new();
    };
    counts.installed += 1;
    let manifest = read_bounded_file(&root.join("AppxManifest.xml"), 1024 * 1024);
    if manifest.is_none() {
        counts.manifest_unreadable += 1;
    }
    let mapped = windows_package_launch_candidates(
        spec,
        package_full_name,
        &root,
        &family,
        &application_ids,
        manifest.as_deref(),
    );
    counts.mapped += mapped.len();
    mapped
        .into_iter()
        .map(|(path, identity)| {
            // Store/MSIX packages are versioned by their package identity.
            // Their launcher executable can carry the bundled Chromium or
            // WebView version instead, which is not the app version users see.
            let version = preferred_windows_package_version(
                &package_version,
                windows_file_version(&path).filter(|value| !value.is_empty()),
            );
            Candidate {
                path,
                location_hint: LocationHint::LocalAppData,
                bundle_identifier: String::new(),
                version,
                launch_target: DesktopLaunchTarget::WindowsPackage(identity),
            }
        })
        .collect()
}

/// Package files can be unreadable to other processes, so the GUI check only
/// rejects an executable it could actually read and found not to be a GUI.
#[cfg(any(target_os = "windows", test))]
fn windows_package_executable_usable(path: &Path) -> bool {
    path.is_file() && windows_gui_executable_if_readable(path) != Some(false)
}

#[cfg(any(target_os = "windows", test))]
fn windows_package_launch_candidates(
    spec: &DesktopSpec,
    full_name: &str,
    root: &Path,
    family: &str,
    application_ids: &[String],
    manifest: Option<&[u8]>,
) -> Vec<(
    PathBuf,
    crate::desktop_app_discovery_core::WindowsPackageApplication,
)> {
    let Ok(root) = std::fs::canonicalize(root) else {
        return Vec::new();
    };
    let applications = manifest.and_then(|manifest| {
        crate::desktop_app_discovery_core::windows_manifest_applications(spec, manifest)
    });
    let Some(applications) = applications else {
        return windows_package_fallback_candidates(
            spec,
            full_name,
            &root,
            family,
            application_ids,
        );
    };
    let mut mapped = Vec::new();
    for (relative_id, executable) in applications {
        let aumid = format!("{family}!{relative_id}");
        if !application_ids.contains(&aumid) {
            continue;
        }
        let Some(identity) =
            crate::desktop_app_discovery_core::WindowsPackageApplication::from_installed_package(
                spec, full_name, family, &aumid,
            )
        else {
            continue;
        };
        let path = executable
            .split(['/', '\\'])
            .fold(root.clone(), |path, part| path.join(part));
        let Ok(path) = std::fs::canonicalize(path) else {
            continue;
        };
        if path.starts_with(&root) && windows_package_executable_usable(&path) {
            mapped.push((path, identity));
        }
    }
    // Selection is by path, so each EXE keeps exactly one application: the
    // first the manifest declares. Claude's package lists `Claude` and then a
    // hidden `ClaudeDirect` entry on the same `app\Claude.exe`; dropping both
    // made an installed Claude look absent.
    let mut unique: Vec<(PathBuf, _)> = Vec::new();
    for (path, identity) in mapped {
        if !unique.iter().any(|(kept, _)| kept == &path) {
            unique.push((path, identity));
        }
    }
    unique
}

/// Without a readable manifest, a package that declares exactly one
/// application still maps unambiguously when exactly one of the spec's known
/// in-package executables exists.
#[cfg(any(target_os = "windows", test))]
fn windows_package_fallback_candidates(
    spec: &DesktopSpec,
    full_name: &str,
    root: &Path,
    family: &str,
    application_ids: &[String],
) -> Vec<(
    PathBuf,
    crate::desktop_app_discovery_core::WindowsPackageApplication,
)> {
    let [aumid] = application_ids else {
        return Vec::new();
    };
    let Ok(root) = std::fs::canonicalize(root) else {
        return Vec::new();
    };
    let Some(identity) =
        crate::desktop_app_discovery_core::WindowsPackageApplication::from_installed_package(
            spec, full_name, family, aumid,
        )
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for relative in spec.windows.relative_executables {
        let path = relative
            .split(['/', '\\'])
            .fold(root.clone(), |path, part| path.join(part));
        let Ok(path) = std::fs::canonicalize(path) else {
            continue;
        };
        if path.starts_with(&root)
            && windows_package_executable_usable(&path)
            && !found.contains(&path)
        {
            found.push(path);
        }
    }
    match found.as_slice() {
        [only] => vec![(only.clone(), identity)],
        _ => Vec::new(),
    }
}

#[cfg(target_os = "windows")]
fn discover_windows_uninstall_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    let mut accepted: HashMap<PathBuf, Candidate> = HashMap::new();
    for (hive_name, hive) in [("hkcu", &HKCU), ("hklm", &HKLM)] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            collect_windows_uninstall_candidates(&mut accepted, spec, hive_name, hive, view);
        }
    }
    let mut candidates: Vec<_> = accepted.into_values().collect();
    candidates.sort_by(|left, right| left.path.cmp(&right.path));
    candidates.truncate(8);
    candidates
}

#[cfg(target_os = "windows")]
fn collect_windows_uninstall_candidates(
    accepted: &mut HashMap<PathBuf, Candidate>,
    spec: &DesktopSpec,
    hive_name: &str,
    hive: &RegKey,
    view: u32,
) {
    const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let Ok(parent) = hive.open_subkey_with_flags(UNINSTALL, KEY_READ | view) else {
        return;
    };
    for subkey_name in parent.enum_keys().filter_map(Result::ok) {
        let Ok(item) = parent.open_subkey_with_flags(&subkey_name, KEY_READ | view) else {
            continue;
        };
        let display_name: String = item.get_value("DisplayName").unwrap_or_default();
        let publisher: String = item.get_value("Publisher").unwrap_or_default();
        if !windows_registered_name_matches(spec, &display_name, &publisher) {
            continue;
        }
        let version: String = item.get_value("DisplayVersion").unwrap_or_default();
        let display_icon: String = item.get_value("DisplayIcon").unwrap_or_default();
        let install_location: String = item.get_value("InstallLocation").unwrap_or_default();
        let icon_path = parse_windows_display_icon(&display_icon)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .and_then(|path| std::fs::canonicalize(&path).ok())
            .filter(|path| windows_standalone_identity_matches(spec, path));
        let install_path = (!install_location.is_empty())
            .then(|| executable_below(Path::new(&install_location), spec))
            .flatten();
        let Some(path) = preferred_windows_program(install_path, icon_path) else {
            continue;
        };
        let candidate = Candidate {
            path: path.clone(),
            location_hint: if hive_name == "hkcu" {
                LocationHint::LocalAppData
            } else {
                LocationHint::ProgramFiles
            },
            bundle_identifier: String::new(),
            version: windows_file_version(&path)
                .filter(|value| !value.is_empty())
                .unwrap_or(version),
            launch_target: DesktopLaunchTarget::WindowsExecutable(path.clone()),
        };
        let replace = accepted
            .get(&path)
            .map(|current| {
                windows_version_key(&candidate.version) > windows_version_key(&current.version)
            })
            .unwrap_or(true);
        if replace {
            accepted.insert(path, candidate);
        }
    }
}

/// `App Paths` maps an executable name to its absolute path wherever it was
/// installed, so it finds a program on D:\ that no fixed folder list covers
/// and whose uninstall entry is named in a way we do not recognise.
#[cfg(target_os = "windows")]
fn discover_windows_app_paths_candidates(spec: &DesktopSpec) -> Vec<Candidate> {
    const APP_PATHS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths";
    let mut accepted: HashMap<PathBuf, Candidate> = HashMap::new();
    for (hive_name, hive) in [("hkcu", &HKCU), ("hklm", &HKLM)] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            for name in spec.windows.app_paths_names {
                let Ok(key) =
                    hive.open_subkey_with_flags(format!("{APP_PATHS}\\{name}"), KEY_READ | view)
                else {
                    continue;
                };
                let raw: String = key.get_value("").unwrap_or_default();
                let path = parse_windows_display_icon(&raw)
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute() && path.is_file())
                    .and_then(|path| std::fs::canonicalize(&path).ok())
                    .filter(|path| windows_standalone_identity_matches(spec, path));
                let Some(path) = path else {
                    continue;
                };
                let version = windows_file_version(&path).unwrap_or_default();
                accepted.entry(path.clone()).or_insert(Candidate {
                    path: path.clone(),
                    location_hint: if hive_name == "hkcu" {
                        LocationHint::LocalAppData
                    } else {
                        LocationHint::ProgramFiles
                    },
                    bundle_identifier: String::new(),
                    version,
                    launch_target: DesktopLaunchTarget::WindowsExecutable(path),
                });
            }
        }
    }
    accepted.into_values().collect()
}

#[cfg(any(target_os = "windows", test))]
fn parse_windows_display_icon(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value.len() > 32_768 || value.chars().any(char::is_control) {
        return None;
    }
    let path = if let Some(rest) = value.strip_prefix('"') {
        let (path, tail) = rest.split_once('"')?;
        if !valid_icon_index(tail) {
            return None;
        }
        path
    } else {
        match value.rsplit_once(',') {
            Some((path, index)) if index.trim().parse::<i32>().is_ok() => path,
            _ => value,
        }
    }
    .trim();
    (!path.is_empty() && !path.contains('"') && path.to_ascii_lowercase().ends_with(".exe"))
        .then(|| path.to_owned())
}

#[cfg(any(target_os = "windows", test))]
fn valid_icon_index(tail: &str) -> bool {
    tail.trim().is_empty()
        || tail
            .trim()
            .strip_prefix(',')
            .is_some_and(|index| index.trim().parse::<i32>().is_ok())
}

#[cfg(any(target_os = "windows", test))]
fn preferred_windows_program(
    install_path: Option<PathBuf>,
    verified_icon: Option<PathBuf>,
) -> Option<PathBuf> {
    install_path.or(verified_icon)
}

#[cfg(any(target_os = "windows", test))]
fn parse_windows_protocol_command(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value.len() > 32_768 || value.chars().any(char::is_control) {
        return None;
    }
    let (path, arguments) = if let Some(rest) = value.strip_prefix('"') {
        rest.split_once('"')?
    } else {
        let end = value.find(char::is_whitespace).unwrap_or(value.len());
        (&value[..end], &value[end..])
    };
    // Generic Open can omit a URI placeholder. Other registered switches may
    // be meaningful (e.g. Update.exe --processStart); never silently drop them.
    if !matches!(arguments.trim(), "" | "%1" | "\"%1\"" | "%L" | "\"%L\"") {
        return None;
    }
    (!path.is_empty() && path.to_ascii_lowercase().ends_with(".exe")).then(|| path.to_owned())
}

#[cfg(target_os = "windows")]
fn discover_windows_protocol_candidate(spec: &DesktopSpec) -> Vec<Candidate> {
    for protocol in spec.windows.protocol_schemes {
        let user_path = format!("Software\\Classes\\{protocol}\\shell\\open\\command");
        let command = HKCU
            .open_subkey_with_flags(&user_path, KEY_READ)
            .ok()
            .and_then(|key| key.get_value::<String, _>("").ok())
            .or_else(|| {
                HKCR.open_subkey_with_flags(format!("{protocol}\\shell\\open\\command"), KEY_READ)
                    .ok()
                    .and_then(|key| key.get_value::<String, _>("").ok())
            });
        let path = command
            .as_deref()
            .and_then(parse_windows_protocol_command)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .and_then(|path| std::fs::canonicalize(&path).ok())
            .filter(|path| windows_standalone_identity_matches(spec, path));
        if let Some(path) = path {
            let version = windows_file_version(&path).unwrap_or_default();
            return vec![Candidate {
                path: path.clone(),
                location_hint: LocationHint::LocalAppData,
                bundle_identifier: String::new(),
                version,
                launch_target: DesktopLaunchTarget::WindowsExecutable(path),
            }];
        }
    }
    Vec::new()
}

fn validate_request_id(request_id: &str) -> Result<(), String> {
    if request_id.is_empty()
        || request_id.len() > 64
        || !request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err("invalid_request".into());
    }
    Ok(())
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

const fn platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_adapters::{activation_candidates, desktop_spec, desktop_specs};

    fn spec(id: &str) -> &'static DesktopSpec {
        desktop_spec(id).unwrap()
    }

    /// End-to-end check against a real WorkBuddy macOS install (CI only).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn e2e_macos_workbuddy_is_discovered() {
        let spec = spec("workbuddy");
        println!("all: {:?}", discover_macos_candidates(spec));
        let activation = activation_candidates("workbuddy");
        println!("activation: {activation:?}");
        assert!(!activation.is_empty(), "WorkBuddy desktop not discovered");
    }

    /// End-to-end check against a real WorkBuddy Windows install (CI only).
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore]
    fn e2e_windows_workbuddy_is_discovered() {
        let spec = spec("workbuddy");
        println!("package: {:?}", discover_windows_package_candidates(spec));
        println!(
            "uninstall: {:?}",
            discover_windows_uninstall_candidates(spec)
        );
        println!(
            "app_paths: {:?}",
            discover_windows_app_paths_candidates(spec)
        );
        println!("all: {:?}", discover_windows_candidates(spec));
        let activation = activation_candidates("workbuddy");
        println!("activation: {activation:?}");
        assert!(!activation.is_empty(), "WorkBuddy desktop not discovered");
    }

    /// End-to-end check against a real DeepSeek Harness macOS install (CI only).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn e2e_macos_dsh_desktop_is_discovered() {
        let spec = spec("dsh_desktop");
        println!("all: {:?}", discover_macos_candidates(spec));
        let activation = activation_candidates("dsh_desktop");
        println!("activation: {activation:?}");
        assert!(
            !activation.is_empty(),
            "DeepSeek Harness desktop not discovered"
        );
    }

    /// End-to-end check against a real DeepSeek Harness install (CI only).
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore]
    fn e2e_windows_dsh_desktop_is_discovered() {
        let spec = spec("dsh_desktop");
        println!("package: {:?}", discover_windows_package_candidates(spec));
        println!(
            "uninstall: {:?}",
            discover_windows_uninstall_candidates(spec)
        );
        println!(
            "app_paths: {:?}",
            discover_windows_app_paths_candidates(spec)
        );
        let all = discover_windows_candidates(spec);
        println!("all: {all:?}");
        let activation = activation_candidates("dsh_desktop");
        println!("activation: {activation:?}");
        assert!(
            !activation.is_empty(),
            "DeepSeek Harness desktop not discovered"
        );
    }

    fn write_pe_fixture(path: &Path, subsystem: u16) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut header = vec![0u8; 256];
        header[..2].copy_from_slice(b"MZ");
        header[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        header[64..68].copy_from_slice(b"PE\0\0");
        header[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        header[156..158].copy_from_slice(&subsystem.to_le_bytes());
        std::fs::write(path, header).unwrap();
    }

    #[test]
    fn request_identity_is_closed() {
        assert!(validate_request_id("desktop-123_ok").is_ok());
        assert!(validate_request_id("").is_err());
        assert!(validate_request_id("bad/path").is_err());
        assert!(validate_request_id(&"a".repeat(65)).is_err());
    }

    #[test]
    fn candidate_projection_is_sanitized() {
        let projection = classify_candidates(vec![Candidate {
            path: PathBuf::from("/private/Users/example/Applications/Claude.app"),
            location_hint: LocationHint::UserApplications,
            bundle_identifier: "com.anthropic.claudefordesktop".into(),
            version: "1.2.3".into(),
            launch_target: DesktopLaunchTarget::MacBundle(PathBuf::from(
                "/private/Users/example/Applications/Claude.app",
            )),
        }]);
        assert!(matches!(
            projection,
            DesktopAppObservation::Found {
                location_hint: LocationHint::UserApplications,
                ..
            }
        ));
    }

    #[test]
    fn windows_package_registration_matches_current_desktop_apps() {
        let (claude, claude_version) =
            parse_windows_package_identity("Claude_1.4.2.0_x64__examplepublisher").unwrap();
        let (chatgpt, chatgpt_version) =
            parse_windows_package_identity("OPENAI.ChatGPT_2026.901.1200.0_x64__examplepublisher")
                .unwrap();
        let (codex_family, family_version) =
            parse_windows_package_identity("OpenAI.Codex_2p2nqsd0c76g0").unwrap();

        assert_eq!(claude, "Claude");
        assert_eq!(claude_version, "1.4.2.0");
        assert_eq!(chatgpt, "OPENAI.ChatGPT");
        assert_eq!(chatgpt_version, "2026.901.1200.0");
        assert_eq!(codex_family, "OpenAI.Codex");
        assert!(family_version.is_empty());
        assert_eq!(
            preferred_windows_package_version("26.901.6511.0", Some("152.0.7977.83".into())),
            "26.901.6511.0"
        );
        assert_eq!(
            preferred_windows_package_version("", Some("1.2.3.4".into())),
            "1.2.3.4"
        );
        let claude_spec = spec("claude_desktop");
        let codex_spec = spec("codex_desktop");
        assert!(windows_package_identity_matches(claude_spec, &claude));
        assert!(windows_package_identity_matches(codex_spec, &chatgpt));
        assert!(windows_package_identity_matches(codex_spec, &codex_family));
        assert!(!windows_package_identity_matches(
            claude_spec,
            "ClaudeTheme"
        ));
        assert!(!windows_package_identity_matches(codex_spec, "OpenAI.API"));
        assert_eq!(windows_version_key("26.825.51511.0"), [26, 825, 51511, 0]);
    }

    #[test]
    fn windows_registered_and_path_fallbacks_cover_supported_installers() {
        let claude = spec("claude_desktop");
        let codex = spec("codex_desktop");
        let workbuddy = spec("workbuddy");
        let dsh = spec("dsh_desktop");
        assert!(windows_registered_name_matches(
            claude,
            "Claude Desktop",
            "Anthropic PBC"
        ));
        assert!(windows_registered_name_matches(
            codex,
            "ChatGPT",
            "OpenAI, L.L.C."
        ));
        assert!(!windows_registered_name_matches(
            codex,
            "ChatGPT Helper",
            "Unknown"
        ));
        assert!(windows_registered_name_matches(
            workbuddy,
            "WorkBuddy",
            "Tencent"
        ));
        assert!(windows_registered_name_matches(workbuddy, "WorkBuddy", ""));
        assert!(windows_registered_name_matches(
            workbuddy,
            "WorkBuddy",
            "腾讯科技（深圳）有限公司"
        ));
        assert!(!windows_registered_name_matches(
            workbuddy,
            "WorkBuddy",
            "Contoso"
        ));
        assert!(!windows_registered_name_matches(
            workbuddy,
            "WorkBuddy Helper",
            "Tencent"
        ));
        // electron-builder's default uninstall name carries the version.
        assert!(windows_registered_name_matches(
            workbuddy,
            "WorkBuddy 2.3.1",
            "Tencent"
        ));
        assert!(windows_registered_name_matches(
            claude,
            "Claude 1.4.0",
            "Anthropic PBC"
        ));
        assert!(!windows_registered_name_matches(
            workbuddy,
            "WorkBuddy Helper 2.3.1",
            "Tencent"
        ));
        assert!(!windows_registered_name_matches(
            workbuddy,
            "WorkBuddy 2.3.1",
            "Contoso"
        ));
        assert!(windows_registered_name_matches(
            dsh,
            "DeepSeek Harness 0.2.0",
            ""
        ));
        assert!(!windows_registered_name_matches(
            dsh,
            "DeepSeek Harness",
            "Contoso"
        ));
        assert!(dsh
            .windows
            .local_app_data_paths
            .contains(&"Programs\\DeepSeek Harness\\DeepSeek Harness.exe"));
        assert!(dsh
            .windows
            .local_app_data_paths
            .contains(&"DeepSeekHarness\\DeepSeekHarness.exe"));
        for desktop in desktop_specs() {
            assert!(desktop.windows.app_paths_names.iter().all(|name| {
                crate::desktop_app_discovery_core::windows_desktop_filename_matches(
                    desktop,
                    Path::new(name),
                )
            }));
        }

        assert!(claude
            .windows
            .local_app_data_paths
            .contains(&"Programs\\Claude Desktop\\Claude.exe"));
        assert!(codex
            .windows
            .local_app_data_paths
            .contains(&"Programs\\Codex\\Codex.exe"));
        assert!(codex
            .windows
            .program_files_paths
            .contains(&"OpenAI\\ChatGPT\\ChatGPT.exe"));
        assert!(windows_registered_name_matches(
            workbuddy,
            "WorkBuddy AI",
            "Tencent Technology (Shenzhen) Company Limited"
        ));
        assert!(windows_registered_name_matches(
            workbuddy,
            "WorkBuddy AI 5.5.2",
            ""
        ));
        assert!(windows_registered_name_matches(
            workbuddy,
            "WorkBuddyAI",
            "Tencent"
        ));
        assert!(!windows_registered_name_matches(
            workbuddy,
            "WorkBuddy AI Helper",
            "Tencent"
        ));
        assert!(!windows_registered_name_matches(
            workbuddy,
            "WorkBuddy AI",
            "Contoso"
        ));
        assert!(workbuddy
            .windows
            .local_app_data_paths
            .contains(&"Programs\\WorkBuddy\\WorkBuddy.exe"));
        assert!(workbuddy
            .windows
            .local_app_data_paths
            .contains(&"Programs\\WorkBuddy AI\\WorkBuddyAI.exe"));
        assert_eq!(
            parse_windows_display_icon("\"C:\\Program Files\\OpenAI\\ChatGPT.exe\",0"),
            Some("C:\\Program Files\\OpenAI\\ChatGPT.exe".into())
        );
        assert_eq!(
            parse_windows_protocol_command("\"C:\\Apps\\Claude.exe\" \"%1\""),
            Some("C:\\Apps\\Claude.exe".into())
        );
    }

    #[test]
    fn install_program_precedes_display_icon_and_meaningful_protocol_arguments_are_rejected() {
        let program = PathBuf::from("C:\\Apps\\Claude.exe");
        let icon = PathBuf::from("C:\\Other\\Claude.exe");
        assert_eq!(
            preferred_windows_program(Some(program.clone()), Some(icon.clone())),
            Some(program)
        );
        assert_eq!(
            preferred_windows_program(None, Some(icon.clone())),
            Some(icon)
        );
        assert_eq!(
            parse_windows_display_icon("C:\\Apps\\Claude.exe,0"),
            Some("C:\\Apps\\Claude.exe".into())
        );
        for icon in [
            "\"C:\\Apps\\Claude.exe\" --run",
            "\"C:\\Apps\\Claude.exe\",bad",
            "C:\\Apps\\Claude.exe\0,0",
        ] {
            assert!(parse_windows_display_icon(icon).is_none());
        }
        for command in [
            "\"C:\\Apps\\Update.exe\" --processStart Claude.exe --process-start-args \"%1\"",
            "\"C:\\Apps\\Claude.exe\" --unsafe",
            "\"C:\\Apps\\Claude.exe\" \"%1\" & calc",
            "C:\\Program Files\\Claude.exe \"%1\"",
            "\"C:\\Apps\\Claude.exe\" \"%1\"\0extra",
        ] {
            assert!(parse_windows_protocol_command(command).is_none());
        }
    }

    #[test]
    fn launch_selection_requires_exact_unique_discovered_path() {
        let path = PathBuf::from("C:\\Apps\\Codex.exe");
        let candidate = Candidate {
            path: path.clone(),
            location_hint: LocationHint::LocalAppData,
            bundle_identifier: String::new(),
            version: String::new(),
            launch_target: DesktopLaunchTarget::WindowsExecutable(path.clone()),
        };
        assert_eq!(
            select_launch_target(vec![candidate.clone()], &path),
            Some(candidate.launch_target.clone())
        );
        assert!(
            select_launch_target(vec![candidate.clone()], Path::new("C:\\Other\\Codex.exe"))
                .is_none()
        );
        assert!(select_launch_target(vec![candidate.clone(), candidate], &path).is_none());
    }

    #[test]
    fn native_package_strings_are_bounds_checked() {
        let bytes = vec![b'A', 0, b'p', 0, b'p', 0, 0, 0];
        let base = bytes.as_ptr() as usize;
        assert_eq!(native_buffer_wide_string(&bytes, base), Some("App".into()));
        assert!(native_buffer_wide_string(&bytes, base - 2).is_none());
        assert!(native_buffer_wide_string(&bytes, base + 1).is_none());
        assert!(native_buffer_wide_string(&bytes, base + bytes.len()).is_none());
        assert!(native_buffer_wide_string(&bytes[..6], base).is_none());
    }

    #[test]
    fn executable_fixture_keeps_package_files_out_of_standalone_fallback() {
        let root = crate::common::temporary_working_directory("desktop-pe-identity").unwrap();
        let executable = root.join("Codex.exe");
        let mut header = vec![0u8; 256];
        header[..2].copy_from_slice(b"MZ");
        header[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        header[64..68].copy_from_slice(b"PE\0\0");
        header[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        header[156..158].copy_from_slice(&2u16.to_le_bytes());
        std::fs::write(&executable, &header).unwrap();
        assert!(windows_gui_executable(&executable));
        assert!(!is_windows_packaged_path(&executable));
        std::fs::write(root.join("AppxManifest.xml"), b"<Package/>").unwrap();
        assert!(is_windows_packaged_path(&executable));
        assert!(is_windows_packaged_path(Path::new(
            "C:\\Program Files\\WindowsApps\\Codex\\Codex.exe"
        )));
        header[156..158].copy_from_slice(&3u16.to_le_bytes());
        std::fs::write(&executable, &header).unwrap();
        assert!(!windows_gui_executable(&executable));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn versioned_standalone_fixture_selects_latest_verified_gui() {
        let codex = spec("codex_desktop");
        let claude = spec("claude_desktop");
        let root = crate::common::temporary_working_directory("desktop-versioned-program").unwrap();
        let older = root.join("app-1.8.0/Codex.exe");
        let latest = root.join("app-1.10.0/Codex.exe");
        let cli = root.join("app-1.20.0/Codex.exe");
        write_pe_fixture(&older, 2);
        write_pe_fixture(&latest, 2);
        write_pe_fixture(&cli, 3);
        write_pe_fixture(&root.join("app-9.0.0/Update.exe"), 2);
        assert_eq!(
            windows_program_below(&root, codex, windows_gui_executable),
            Some(std::fs::canonicalize(&latest).unwrap())
        );
        std::fs::remove_file(&latest).unwrap();
        assert_eq!(
            windows_program_below(&root, codex, windows_gui_executable),
            Some(std::fs::canonicalize(&older).unwrap())
        );
        assert!(windows_program_below(&root, claude, windows_gui_executable).is_none());
        write_pe_fixture(&root.join("app-01.8.0/Codex.exe"), 2);
        assert!(windows_program_below(&root, codex, windows_gui_executable).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_package_fixture_requires_native_application_membership_and_unambiguous_gui() {
        let codex = spec("codex_desktop");
        let root = crate::common::temporary_working_directory("desktop-package-mapping").unwrap();
        let path = root.join("app/Codex.exe");
        write_pe_fixture(&path, 2);
        let full = "OpenAI.Codex_1.2.3.4_x64__2p2nqsd0c76g0";
        let family = "OpenAI.Codex_2p2nqsd0c76g0";
        let ids = vec![format!("{family}!ActualCodex"), format!("{family}!Updater")];
        let manifest = br#"<Package><Applications><Application Id="Updater" Executable="Update.exe"/><Application Id="ActualCodex" Executable="app\Codex.exe"/></Applications></Package>"#;
        let mapped =
            windows_package_launch_candidates(codex, full, &root, family, &ids, Some(manifest));
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].0, std::fs::canonicalize(&path).unwrap());
        assert_eq!(mapped[0].1.app_user_model_id(), ids[0]);
        assert!(
            windows_package_launch_candidates(codex, full, &root, family, &[], Some(manifest))
                .is_empty()
        );
        assert!(windows_package_launch_candidates(
            codex,
            full,
            &root,
            "Other.Codex_2p2nqsd0c76g0",
            &ids,
            Some(manifest)
        )
        .is_empty());
        let shared = br#"<Package><Applications><Application Id="ActualCodex" Executable="app\Codex.exe"/><Application Id="Updater" Executable="app\Codex.exe"/></Applications></Package>"#;
        let mapped =
            windows_package_launch_candidates(codex, full, &root, family, &ids, Some(shared));
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].1.app_user_model_id(), ids[0]);
        write_pe_fixture(&path, 3);
        assert!(windows_package_launch_candidates(
            codex,
            full,
            &root,
            family,
            &ids,
            Some(manifest)
        )
        .is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Claude's MSIX (19.56994.1) declares `Claude` and a hidden `ClaudeDirect`
    /// on the same `app\Claude.exe`, plus helper programs.
    #[test]
    fn store_claude_package_with_two_entries_on_one_exe_maps_to_the_first() {
        let claude = spec("claude_desktop");
        let root = crate::common::temporary_working_directory("desktop-store-claude").unwrap();
        let path = root.join("app/Claude.exe");
        write_pe_fixture(&path, 2);
        let full = "Claude_19.56994.1.0_x64__pzs8sxrjxfjjc";
        let family = "Claude_pzs8sxrjxfjjc";
        let ids: Vec<String> = [
            "Claude",
            "SshAskpass",
            "SshProxy",
            "MakeDataFolder",
            "ClaudeDirect",
        ]
        .iter()
        .map(|id| format!("{family}!{id}"))
        .collect();
        let manifest = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<Package xmlns=\"http://schemas.microsoft.com/appx/manifest/foundation/windows10\"><Applications><Application Id=\"Claude\" Executable=\"app\\Claude.exe\" EntryPoint=\"Windows.FullTrustApplication\"></Application><Application Id=\"SshAskpass\" Executable=\"app\\resources\\claude-ssh-askpass.exe\" EntryPoint=\"Windows.FullTrustApplication\"/><Application Id=\"SshProxy\" Executable=\"app\\resources\\claude-ssh-proxy.exe\" EntryPoint=\"Windows.FullTrustApplication\"/><Application Id=\"MakeDataFolder\" Executable=\"app\\resources\\claude-make-data-folder.exe\"/><Application Id=\"ClaudeDirect\" Executable=\"app\\Claude.exe\"><uap:VisualElements DisplayName=\"Claude\" AppListEntry=\"none\"/></Application></Applications></Package>";
        let mapped = windows_package_launch_candidates(
            claude,
            full,
            &root,
            family,
            &ids,
            Some(manifest.as_bytes()),
        );
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].0, std::fs::canonicalize(&path).unwrap());
        assert_eq!(mapped[0].1.app_user_model_id(), format!("{family}!Claude"));
        std::fs::remove_dir_all(root).unwrap();
    }
    /// The Store build of Codex: package `OpenAI.Codex`, single application
    /// `App`, launcher renamed to `app\ChatGPT.exe`, and executables that other
    /// processes may not read ("Application Protected").
    #[test]
    fn store_codex_package_maps_even_when_its_files_cannot_be_read() {
        let codex = spec("codex_desktop");
        let root = crate::common::temporary_working_directory("desktop-store-codex").unwrap();
        let path = root.join("app/ChatGPT.exe");
        write_pe_fixture(&path, 2);
        write_pe_fixture(&root.join("app/resources/codex.exe"), 3);
        let full = "OpenAI.Codex_26.1007.9446.0_x64__2p2nqsd0c76g0";
        let family = "OpenAI.Codex_2p2nqsd0c76g0";
        let ids = vec![format!("{family}!App")];
        let manifest = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<Package xmlns=\"http://schemas.microsoft.com/appx/manifest/foundation/windows10\"><Applications><Application Id=\"App\" Executable=\"app\\ChatGPT.exe\" EntryPoint=\"Windows.FullTrustApplication\"><uap:VisualElements DisplayName=\"ChatGPT\"/></Application></Applications></Package>";
        let expected = std::fs::canonicalize(&path).unwrap();
        let mapped = |manifest: Option<&[u8]>| {
            windows_package_launch_candidates(codex, full, &root, family, &ids, manifest)
                .into_iter()
                .map(|(path, identity)| (path, identity.app_user_model_id().to_owned()))
                .collect::<Vec<_>>()
        };
        let want = vec![(expected.clone(), ids[0].clone())];
        assert_eq!(mapped(Some(manifest.as_bytes())), want);
        // An unreadable or unparsable manifest falls back to the known layout.
        assert_eq!(mapped(None), want);
        assert_eq!(mapped(Some(b"<Package>")), want);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&path).is_err() {
                assert_eq!(windows_gui_executable_if_readable(&path), None);
                assert!(!windows_gui_executable(&path));
                assert_eq!(mapped(Some(manifest.as_bytes())), want);
                assert_eq!(mapped(None), want);
            }
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        // A readable executable that is not a GUI is still refused.
        write_pe_fixture(&path, 3);
        assert!(mapped(Some(manifest.as_bytes())).is_empty());
        assert!(mapped(None).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manifest_fallback_needs_one_application_and_one_known_executable() {
        let claude = spec("claude_desktop");
        let root = crate::common::temporary_working_directory("desktop-package-fallback").unwrap();
        let full = "Claude_1.46388.4.0_x64__pzs8sxrjxfjjc";
        let family = "Claude_pzs8sxrjxfjjc";
        let one = vec![format!("{family}!Claude")];
        assert!(windows_package_fallback_candidates(claude, full, &root, family, &one).is_empty());
        write_pe_fixture(&root.join("app/Claude.exe"), 2);
        let mapped = windows_package_fallback_candidates(claude, full, &root, family, &one);
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].1.app_user_model_id(), one[0]);
        let two = vec![one[0].clone(), format!("{family}!Helper")];
        assert!(windows_package_fallback_candidates(claude, full, &root, family, &two).is_empty());
        write_pe_fixture(&root.join("Claude.exe"), 2);
        assert!(windows_package_fallback_candidates(claude, full, &root, family, &one).is_empty());
        let other = vec!["Other_pzs8sxrjxfjjc!Claude".to_owned()];
        assert!(
            windows_package_fallback_candidates(claude, full, &root, family, &other).is_empty()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_shortcuts_named_for_the_app_are_resolved() {
        let codex = spec("codex_desktop");
        let claude = spec("claude_desktop");
        for name in [
            "Codex.lnk",
            "ChatGPT.lnk",
            "OpenAI Codex.LNK",
            "ChatGPT (Classic).lnk",
        ] {
            assert!(windows_shortcut_named_for(codex, Path::new(name)), "{name}");
        }
        for name in ["Claude.lnk", "Claude Desktop.lnk", "Anthropic Claude.lnk"] {
            assert!(
                windows_shortcut_named_for(claude, Path::new(name)),
                "{name}"
            );
            assert!(
                !windows_shortcut_named_for(codex, Path::new(name)),
                "{name}"
            );
        }
        for name in ["Codex.exe", "Codex.url", "Notepad.lnk", "Codex"] {
            assert!(
                !windows_shortcut_named_for(codex, Path::new(name)),
                "{name}"
            );
        }
    }

    #[test]
    fn package_folders_and_picked_paths_name_the_right_packages() {
        let codex = spec("codex_desktop");
        let claude = spec("claude_desktop");
        assert!(windows_package_family_matches(
            codex,
            "OpenAI.Codex_2p2nqsd0c76g0"
        ));
        assert!(windows_package_family_matches(
            claude,
            "Claude_pzs8sxrjxfjjc"
        ));
        assert!(!windows_package_family_matches(
            codex,
            "Claude_pzs8sxrjxfjjc"
        ));
        assert!(!windows_package_family_matches(codex, "OpenAI.Codex"));
        assert!(!windows_package_family_matches(codex, "OpenAI.Codex_short"));
        assert!(!windows_package_family_matches(
            codex,
            "OpenAI.CodexHelper_2p2nqsd0c76g0"
        ));
        assert_eq!(
            windows_package_full_name_in_path(Path::new(
                "\\\\?\\C:\\Program Files\\WindowsApps\\OpenAI.Codex_26.1007.9446.0_x64__2p2nqsd0c76g0\\app\\ChatGPT.exe"
            ))
            .as_deref(),
            Some("OpenAI.Codex_26.1007.9446.0_x64__2p2nqsd0c76g0")
        );
        assert_eq!(
            windows_package_full_name_in_path(Path::new("C:\\Apps\\Codex\\Codex.exe")),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_picked_zcode_appimage_is_made_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("yeschoy-zcode-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ZCode-4.1.2-linux-x64.AppImage");
        std::fs::write(&file, b"\x7fELF").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let candidate = super::manual_candidate_at(spec("zcode"), &file).unwrap();
        let mode = std::fs::metadata(&candidate.path)
            .unwrap()
            .permissions()
            .mode();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(mode & 0o100, 0o100);
    }

    #[test]
    fn linux_zcode_accepts_the_deb_binary_and_appimages_only() {
        let zcode = spec("zcode");
        let claude = spec("claude_desktop");
        for name in ["zcode", "ZCode-4.1.2-linux-x64.AppImage", "zcode.appimage"] {
            assert!(linux_desktop_filename_matches(
                zcode,
                Path::new(&format!("/x/{name}"))
            ));
        }
        for name in ["zcode.sh", "Other.AppImage", "ZCode.exe"] {
            assert!(!linux_desktop_filename_matches(
                zcode,
                Path::new(&format!("/x/{name}"))
            ));
        }
        assert!(!linux_desktop_filename_matches(
            claude,
            Path::new("/x/zcode")
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_workbuddy_accepts_cn_oversea_and_legacy_bundle_ids_only() {
        let workbuddy = spec("workbuddy");
        let root = crate::common::temporary_working_directory("workbuddy-macos-bundles").unwrap();
        let write_bundle = |dir_name: &str, bundle_id: &str, version: &str| {
            let app = root.join(dir_name);
            let contents = app.join("Contents");
            std::fs::create_dir_all(&contents).unwrap();
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>{bundle_id}</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>"#
            );
            std::fs::write(contents.join("Info.plist"), plist).unwrap();
            app
        };

        for (dir_name, bundle_id, version) in [
            ("WorkBuddy.app", "com.tencent.workbuddy.mac", "5.5.0"),
            ("WorkBuddy Legacy.app", "com.workbuddy.workbuddy", "5.0.0"),
            ("WorkBuddy AI.app", "com.workbuddy.workbuddy-ai", "5.5.2"),
        ] {
            let app = write_bundle(dir_name, bundle_id, version);
            let candidate = super::manual_candidate_at(workbuddy, &app).unwrap();
            assert_eq!(candidate.bundle_identifier, bundle_id);
            assert_eq!(candidate.version, version);
        }

        let imposter = write_bundle("Fake.app", "com.example.workbuddy", "1.0.0");
        assert_eq!(
            super::manual_candidate_at(workbuddy, &imposter).err(),
            Some(crate::manual_store::Rejection::NotGenuine)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
