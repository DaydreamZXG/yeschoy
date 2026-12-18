//! Pure projection rules for the desktop-application-first discovery surface.

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
use std::path::Path;
use std::path::PathBuf;

use crate::tool_registry::{Install, ToolId};

/// Windows 桌面应用的发现与身份核验规则，全部由各桌面适配器声明。
#[derive(Clone, Copy)]
pub struct WindowsDesktopSpec {
    pub executables: &'static [&'static str],
    pub picker_filter: &'static str,
    pub app_paths_names: &'static [&'static str],
    pub relative_executables: &'static [&'static str],
    pub local_app_data_paths: &'static [&'static str],
    pub program_files_paths: &'static [&'static str],
    pub protocol_schemes: &'static [&'static str],
    pub package_names: &'static [&'static str],
    pub matches_file_identity: fn(product: &str, company: &str, raw_company: &str) -> bool,
    pub matches_registered_name:
        fn(name: &str, compact_publisher: &str, raw_publisher: &str) -> bool,
}

/// Linux 桌面应用的发现与手动选文件规则；没有 Linux 桌面版的应用填 `None`。
#[derive(Clone, Copy)]
pub struct LinuxDesktopSpec {
    pub fixed_paths: &'static [&'static str],
    pub matches_filename: fn(lower: &str) -> bool,
}

/// 桌面应用的完整检测、生命周期与启动声明。
/// 名称与 macOS bundle id 来自注册表，这里不重复抄写。
#[derive(Clone, Copy)]
pub struct DesktopSpec {
    pub tool: ToolId,
    /// 是否参与已冻结的 `desktop-app-discovery@v1` 主列表。
    pub primary_v1: bool,
    /// 写完配置后是否必须先退出再重开才能生效；其余应用自己热重载。
    pub requires_reload: bool,
    /// 启动桌面可执行文件时是否附加回环 `NO_PROXY` 例外（目前仅 Codex 需要）。
    pub loopback_no_proxy: bool,
    pub macos_app_names: &'static [&'static str],
    /// 同一个工具除注册表主 bundle id 之外还认得的 macOS bundle id（例如海外版或迁移前的旧 id）。
    pub macos_extra_bundle_ids: &'static [&'static str],
    pub windows: WindowsDesktopSpec,
    pub linux: Option<LinuxDesktopSpec>,
}

impl DesktopSpec {
    pub const fn slug(&self) -> &'static str {
        self.tool.spec().slug
    }

    pub const fn macos_bundle_id(&self) -> &'static str {
        match self.tool.spec().install {
            Install::Desktop { macos_bundle_id } => macos_bundle_id,
            _ => panic!("only desktop apps take part in desktop discovery"),
        }
    }

    pub fn macos_bundle_ids(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.macos_bundle_id()).chain(self.macos_extra_bundle_ids.iter().copied())
    }

    pub fn matches_macos_bundle_id(&self, bundle_id: &str) -> bool {
        self.macos_bundle_ids()
            .any(|expected| expected == bundle_id)
    }

    pub const fn app_spec(&self) -> DesktopAppSpec {
        let spec = self.tool.spec();
        DesktopAppSpec {
            id: spec.slug,
            display_name: spec.display_name,
            expected_bundle_id: self.macos_bundle_id(),
        }
    }
}

impl std::fmt::Debug for DesktopSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopSpec")
            .field("tool", &self.tool)
            .field("primary_v1", &self.primary_v1)
            .field("requires_reload", &self.requires_reload)
            .field("loopback_no_proxy", &self.loopback_no_proxy)
            .finish()
    }
}

impl PartialEq for DesktopSpec {
    fn eq(&self, other: &Self) -> bool {
        self.tool == other.tool
    }
}

impl Eq for DesktopSpec {}

/// Native-only launch information. It is never accepted from or sent to IPC.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum DesktopLaunchTarget {
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    MacBundle(PathBuf),
    WindowsExecutable(PathBuf),
    WindowsPackage(WindowsPackageApplication),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    LinuxExecutable(PathBuf),
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub struct WindowsPackageApplication {
    package_full_name: String,
    app_user_model_id: String,
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
impl WindowsPackageApplication {
    /// All three strings must originate from the installed-package APIs. This
    /// check only establishes their syntax and relationship, not installation.
    pub fn from_installed_package(
        spec: &DesktopSpec,
        full_name: &str,
        family_name: &str,
        application_id: &str,
    ) -> Option<Self> {
        let parts = full_name.split('_').collect::<Vec<_>>();
        if parts.len() != 5
            || !windows_package_name_matches(spec, parts[0])
            || !valid_identity_component(parts[0], 50, false)
            || !valid_package_version(parts[1])
            || !matches!(parts[2], "x86" | "x64" | "arm" | "arm64" | "neutral")
            || (!parts[3].is_empty() && !valid_identity_component(parts[3], 30, false))
            || parts[4].len() != 13
            || !parts[4].bytes().all(|byte| byte.is_ascii_alphanumeric())
            || family_name != format!("{}_{}", parts[0], parts[4])
            || application_id.len() >= 130
        {
            return None;
        }
        let (application_family, relative_id) = application_id.split_once('!')?;
        if application_family != family_name || !valid_relative_application_id(relative_id) {
            return None;
        }
        Some(Self {
            package_full_name: full_name.to_owned(),
            app_user_model_id: application_id.to_owned(),
        })
    }

    pub fn app_user_model_id(&self) -> &str {
        &self.app_user_model_id
    }
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
fn valid_identity_component(value: &str, maximum: usize, application: bool) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'.' || (!application && byte == b'-')
        })
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && !value.ends_with('.')
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
fn valid_relative_application_id(value: &str) -> bool {
    valid_identity_component(value, 64, true)
        && value.split('.').all(|field| {
            field
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
                && !matches!(
                    field.to_ascii_uppercase().as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )
        })
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
fn valid_package_version(value: &str) -> bool {
    let parts = value.split('.').collect::<Vec<_>>();
    parts.len() == 4
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u16>().is_ok()
        })
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
pub(crate) fn windows_package_name_matches(spec: &DesktopSpec, name: &str) -> bool {
    spec.windows
        .package_names
        .iter()
        .any(|expected| expected.eq_ignore_ascii_case(name))
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
pub(crate) fn windows_desktop_filename_matches(spec: &DesktopSpec, path: &Path) -> bool {
    // Split both separators so the same fixtures run on macOS and Windows.
    let path = path.to_string_lossy();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    spec.windows
        .executables
        .iter()
        .any(|expected| name.eq_ignore_ascii_case(expected))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_desktop_file_identity_matches(
    spec: &DesktopSpec,
    path: &Path,
    product_name: &str,
    company_name: &str,
    gui_executable: bool,
) -> bool {
    let normalized = |value: &str| {
        value
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .map(|character| character.to_ascii_lowercase())
            .collect::<String>()
    };
    let product = normalized(product_name);
    let company = normalized(company_name);
    let identity_matches = (spec.windows.matches_file_identity)(&product, &company, company_name);
    gui_executable && windows_desktop_filename_matches(spec, path) && identity_matches
}

/// PE subsystem distinguishes a desktop GUI from a same-named bundled CLI.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_windows_gui_pe(header: &[u8]) -> bool {
    let Some(offset) = header
        .get(0x3c..0x40)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map(u32::from_le_bytes)
        .map(|value| value as usize)
    else {
        return false;
    };
    let Some(optional) = offset.checked_add(24) else {
        return false;
    };
    header.starts_with(b"MZ")
        && header.get(offset..offset.saturating_add(4)) == Some(b"PE\0\0")
        && matches!(
            header.get(optional..optional.saturating_add(2)),
            Some([0x0b, 0x01] | [0x0b, 0x02])
        )
        && header.get(optional.saturating_add(68)..optional.saturating_add(70)) == Some(&[2, 0])
}

/// Parse the installed manifest as data. DTDs, external entities, ambiguous
/// paths and executable wrappers are never interpreted as launch instructions.
#[cfg(any(target_os = "windows", test, feature = "test-support"))]
pub fn windows_manifest_applications(
    spec: &DesktopSpec,
    source: &[u8],
) -> Option<Vec<(String, String)>> {
    use quick_xml::{events::Event, Reader, XmlVersion};
    if source.len() > 1024 * 1024 {
        return None;
    }
    let source = std::str::from_utf8(source).ok()?;
    let mut reader = Reader::from_str(source);
    let mut elements = Vec::<String>::new();
    let mut applications = Vec::new();
    loop {
        let event = reader.read_event().ok()?;
        match event {
            Event::DocType(_) => return None,
            Event::Start(ref element) | Event::Empty(ref element) => {
                let name = element.local_name();
                if name.as_ref() == "Application"
                    && elements.as_slice() == ["Package", "Applications"]
                {
                    let mut id = None;
                    let mut executable = None;
                    for attribute in element.attributes() {
                        let attribute = attribute.ok()?;
                        match attribute.key.as_ref() {
                            "Id" => {
                                id = Some(
                                    attribute
                                        .normalized_value(XmlVersion::Implicit1_0)
                                        .ok()?
                                        .into_owned(),
                                )
                            }
                            "Executable" => {
                                executable = Some(
                                    attribute
                                        .normalized_value(XmlVersion::Implicit1_0)
                                        .ok()?
                                        .into_owned(),
                                )
                            }
                            _ => (),
                        }
                    }
                    if let (Some(id), Some(executable)) = (id, executable) {
                        if valid_relative_application_id(&id)
                            && valid_windows_relative_executable(&executable)
                            && windows_desktop_filename_matches(spec, Path::new(&executable))
                        {
                            applications.push((id, executable));
                            if applications.len() > 64 {
                                return None;
                            }
                        }
                    }
                }
                if matches!(event, Event::Start(_)) {
                    elements.push(name.as_ref().to_owned());
                    if elements.len() > 64 {
                        return None;
                    }
                }
            }
            Event::End(_) => {
                elements.pop()?;
            }
            Event::Eof => return elements.is_empty().then_some(applications),
            _ => (),
        }
    }
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
fn valid_windows_relative_executable(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32768
        && !value.chars().any(|character| {
            character.is_control() || matches!(character, ':' | '"' | '<' | '>' | '|' | '*' | '?')
        })
        && value.split(['/', '\\']).all(|part| {
            !part.is_empty() && !matches!(part, "." | "..") && !part.ends_with(['.', ' '])
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopAppSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub expected_bundle_id: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum LocationHint {
    None,
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux", test)),
        allow(dead_code)
    )]
    Applications,
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    UserApplications,
    LocalAppData,
    ProgramFiles,
    /// A location the user picked by hand (`manual_locations`).
    Manual,
    Multiple,
    Unsupported,
}

impl LocationHint {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Applications => "applications",
            Self::UserApplications => "user_applications",
            Self::LocalAppData => "local_app_data",
            Self::ProgramFiles => "program_files",
            Self::Manual => "manual",
            Self::Multiple => "multiple",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DesktopAppObservation {
    NotFound,
    Found {
        version: String,
        location_hint: LocationHint,
        bundle_identifier: String,
    },
    Multiple {
        candidate_count: usize,
    },
    #[allow(dead_code)] // Constructed on platforms other than Windows/macOS.
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopAppResult {
    pub app_id: &'static str,
    pub display_name: &'static str,
    pub status: &'static str,
    pub version: String,
    pub candidate_count: usize,
    pub location_hint: LocationHint,
    pub bundle_identifier: String,
    pub configuration_status: &'static str,
    pub reason_code: &'static str,
}

pub fn classify(spec: DesktopAppSpec, observation: DesktopAppObservation) -> DesktopAppResult {
    match observation {
        DesktopAppObservation::NotFound => DesktopAppResult {
            app_id: spec.id,
            display_name: spec.display_name,
            status: "not_found",
            version: String::new(),
            candidate_count: 0,
            location_hint: LocationHint::None,
            bundle_identifier: String::new(),
            configuration_status: "not_applicable",
            reason_code: "desktop_app_not_found",
        },
        DesktopAppObservation::Found {
            version,
            location_hint,
            bundle_identifier,
        } => DesktopAppResult {
            app_id: spec.id,
            display_name: spec.display_name,
            status: "detected_unverified",
            version: sanitize_version(&version),
            candidate_count: 1,
            location_hint,
            bundle_identifier,
            configuration_status: "documented_unverified",
            reason_code: "desktop_app_detected_adapter_unverified",
        },
        DesktopAppObservation::Multiple { candidate_count } => DesktopAppResult {
            app_id: spec.id,
            display_name: spec.display_name,
            status: "multiple_installations",
            version: String::new(),
            candidate_count: candidate_count.min(8),
            location_hint: LocationHint::Multiple,
            bundle_identifier: String::new(),
            configuration_status: "documented_unverified",
            reason_code: "multiple_desktop_apps_found",
        },
        DesktopAppObservation::Unsupported => DesktopAppResult {
            app_id: spec.id,
            display_name: spec.display_name,
            status: "unsupported_platform",
            version: String::new(),
            candidate_count: 0,
            location_hint: LocationHint::Unsupported,
            bundle_identifier: String::new(),
            configuration_status: "not_applicable",
            reason_code: "desktop_platform_not_supported",
        },
    }
}

pub fn sanitize_version(raw: &str) -> String {
    raw.chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '+')
        })
        .take(128)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_adapters::{desktop_spec, desktop_specs, primary_desktop_specs};

    fn spec(id: &str) -> &'static DesktopSpec {
        desktop_spec(id).unwrap()
    }

    #[test]
    fn installed_package_identity_rejects_wrong_family_and_command_payloads() {
        let codex = spec("codex_desktop");
        let full = "OpenAI.Codex_1.2.3.4_x64__2p2nqsd0c76g0";
        let family = "OpenAI.Codex_2p2nqsd0c76g0";
        assert!(WindowsPackageApplication::from_installed_package(
            codex,
            full,
            family,
            "OpenAI.Codex_2p2nqsd0c76g0!CodexDesktop"
        )
        .is_some());
        for application in [
            "OpenAI.Codex_otherpublishe!CodexDesktop",
            "OpenAI.Codex_2p2nqsd0c76g0!App & calc",
            "OpenAI.Codex_2p2nqsd0c76g0!App\0evil",
            "OpenAI.Codex_2p2nqsd0c76g0!../App",
            "OpenAI.Codex_2p2nqsd0c76g0!App!other",
            "OpenAI.Codex_2p2nqsd0c76g0!",
        ] {
            assert!(WindowsPackageApplication::from_installed_package(
                codex,
                full,
                family,
                application
            )
            .is_none());
        }
        for full in [
            "OpenAI.Codex",
            "OpenAI.Codex_1.2_x64__2p2nqsd0c76g0",
            "OpenAI.Codex_1.2.70000.4_x64__2p2nqsd0c76g0",
            "OpenAI.Codex;calc_1.2.3.4_x64__2p2nqsd0c76g0",
        ] {
            assert!(WindowsPackageApplication::from_installed_package(
                codex,
                full,
                family,
                "OpenAI.Codex_2p2nqsd0c76g0!CodexDesktop"
            )
            .is_none());
        }
        assert!(!windows_package_name_matches(codex, "OpenAI;Codex"));
    }

    fn pe_fixture(subsystem: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; 256];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        bytes[156..158].copy_from_slice(&subsystem.to_le_bytes());
        bytes
    }

    #[test]
    fn codex_gui_is_not_a_cli_runtime_and_unrelated_executables_are_rejected() {
        let codex = spec("codex_desktop");
        let gui = pe_fixture(2);
        let cli = pe_fixture(3);
        assert!(is_windows_gui_pe(&gui));
        assert!(!is_windows_gui_pe(&cli));
        assert!(!is_windows_gui_pe(b"#!/bin/sh\n"));
        let mut malformed = gui.clone();
        malformed[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!is_windows_gui_pe(&malformed));
        assert!(windows_desktop_file_identity_matches(
            codex,
            Path::new("C:\\Apps\\Codex.exe"),
            "Codex",
            "OpenAI, L.L.C.",
            is_windows_gui_pe(&gui)
        ));
        assert!(!windows_desktop_file_identity_matches(
            codex,
            Path::new("C:\\Apps\\codex.exe"),
            "Codex",
            "OpenAI",
            is_windows_gui_pe(&cli)
        ));
        for (path, product, company) in [
            ("C:\\Apps\\Update.exe", "Codex", "OpenAI"),
            ("C:\\Apps\\Codex.exe", "Calculator", "OpenAI"),
            ("C:\\Apps\\Codex.exe", "Codex", "Unrelated OpenAI Helper"),
        ] {
            assert!(!windows_desktop_file_identity_matches(
                codex,
                Path::new(path),
                product,
                company,
                true
            ));
        }
    }

    #[test]
    fn package_manifest_keeps_real_application_mapping_and_rejects_unsafe_paths() {
        let codex = spec("codex_desktop");
        let manifest = br#"<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"><Applications>
          <Application Id="Updater" Executable="Update.exe"/>
          <Application Id="ActualCodex" Executable="app\Codex.exe"/>
        </Applications></Package>"#;
        assert_eq!(
            windows_manifest_applications(codex, manifest),
            Some(vec![("ActualCodex".into(), "app\\Codex.exe".into())])
        );
        for path in [
            "..\\Codex.exe",
            "C:\\Codex.exe",
            "\\\\server\\Codex.exe",
            "app\\.\\Codex.exe",
            "app\\..\\Codex.exe",
            "app\\Codex.exe --run",
        ] {
            let manifest = format!("<Package><Applications><Application Id=\"App\" Executable=\"{path}\"/></Applications></Package>");
            assert_eq!(
                windows_manifest_applications(codex, manifest.as_bytes()),
                Some(vec![])
            );
        }
        assert!(windows_manifest_applications(
            codex,
            b"<!DOCTYPE Package [<!ENTITY external SYSTEM 'file:///secret'>]><Package/>"
        )
        .is_none());
        assert!(windows_manifest_applications(codex, b"<Package><Applications>").is_none());
    }

    #[test]
    fn catalog_is_desktop_only_and_stable() {
        let primary = primary_desktop_specs();
        let all = desktop_specs();
        assert_eq!(
            primary.iter().map(|s| s.slug()).collect::<Vec<_>>(),
            ["claude_desktop", "codex_desktop"]
        );
        assert_eq!(all[2].slug(), "workbuddy");
        assert_eq!(all[2].macos_bundle_id(), "com.tencent.workbuddy.mac");
        assert_eq!(all[3].slug(), "dsh_desktop");
        assert_eq!(all[3].macos_bundle_id(), "com.deepseek.dsh");
        assert_eq!(
            primary
                .iter()
                .map(|s| s.macos_bundle_id())
                .collect::<Vec<_>>(),
            ["com.anthropic.claudefordesktop", "com.openai.codex"]
        );
    }

    #[test]
    fn detection_never_claims_configuration() {
        let result = classify(
            spec("claude_desktop").app_spec(),
            DesktopAppObservation::Found {
                version: "1.2.3<script>".into(),
                location_hint: LocationHint::Applications,
                bundle_identifier: "com.anthropic.claudefordesktop".into(),
            },
        );
        assert_eq!(result.status, "detected_unverified");
        assert_eq!(result.configuration_status, "documented_unverified");
        assert_eq!(result.version, "1.2.3script");
    }

    #[test]
    fn conflicts_and_unsupported_fail_closed() {
        let codex = spec("codex_desktop").app_spec();
        let conflict = classify(
            codex,
            DesktopAppObservation::Multiple {
                candidate_count: 99,
            },
        );
        assert_eq!(conflict.status, "multiple_installations");
        assert_eq!(conflict.candidate_count, 8);
        assert!(conflict.bundle_identifier.is_empty());

        let unsupported = classify(codex, DesktopAppObservation::Unsupported);
        assert_eq!(unsupported.status, "unsupported_platform");
        assert_eq!(unsupported.configuration_status, "not_applicable");
    }

    #[test]
    fn workbuddy_windows_identity_is_exact_and_gui_only() {
        let workbuddy = spec("workbuddy");
        assert!(windows_package_name_matches(workbuddy, "Tencent.WorkBuddy"));
        assert!(windows_package_name_matches(workbuddy, "WorkBuddy"));
        assert!(windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddy.exe"),
            "WorkBuddy",
            "Tencent Technology",
            true
        ));
        assert!(windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddy.exe"),
            "WorkBuddy",
            "腾讯科技（深圳）有限公司",
            true
        ));
        assert!(!windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddy.exe"),
            "WorkBuddy Helper",
            "Tencent Technology",
            true
        ));
        assert!(!windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddy.exe"),
            "WorkBuddy",
            "",
            true
        ));
        assert!(!windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddy.exe"),
            "WorkBuddy",
            "Contoso",
            true
        ));
        // 海外版 WorkBuddy AI 与迁移前的旧 macOS bundle id
        assert!(workbuddy.matches_macos_bundle_id("com.tencent.workbuddy.mac"));
        assert!(workbuddy.matches_macos_bundle_id("com.workbuddy.workbuddy-ai"));
        assert!(workbuddy.matches_macos_bundle_id("com.workbuddy.workbuddy"));
        assert!(!workbuddy.matches_macos_bundle_id("com.example.workbuddy"));
        assert!(windows_package_name_matches(
            workbuddy,
            "WorkBuddy.WorkBuddyAI"
        ));
        assert!(windows_package_name_matches(workbuddy, "WorkBuddyAI"));
        assert!(windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddyAI.exe"),
            "WorkBuddy AI",
            "Tencent Technology (Shenzhen) Company Limited",
            true
        ));
        assert!(windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddy AI.exe"),
            "WorkBuddy AI",
            "腾讯科技（深圳）有限公司",
            true
        ));
        assert!(!windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddyAI.exe"),
            "WorkBuddy AI Helper",
            "Tencent Technology (Shenzhen) Company Limited",
            true
        ));
        assert!(!windows_desktop_file_identity_matches(
            workbuddy,
            Path::new("C:\\Apps\\WorkBuddyAI.exe"),
            "WorkBuddy AI",
            "Contoso",
            true
        ));
    }

    #[test]
    fn deepseek_harness_windows_identity_is_exact_and_gui_only() {
        let dsh = spec("dsh_desktop");
        let exe = Path::new("D:\\Apps\\DeepSeek Harness\\DeepSeek Harness.exe");
        for company in [
            "",
            "DeepSeek",
            "GitHub, Inc.",
            "杭州深度求索人工智能基础技术研究有限公司",
        ] {
            assert!(windows_desktop_file_identity_matches(
                dsh,
                exe,
                "DeepSeek Harness",
                company,
                true
            ));
        }
        assert!(!windows_desktop_file_identity_matches(
            dsh,
            exe,
            "DeepSeek Harness",
            "Contoso",
            true
        ));
        assert!(!windows_desktop_file_identity_matches(
            dsh,
            exe,
            "DeepSeek Harness",
            "",
            false
        ));
        assert!(!windows_desktop_file_identity_matches(
            dsh,
            Path::new("D:\\Apps\\dsh.exe"),
            "DeepSeek Harness",
            "",
            true
        ));
        assert!(windows_desktop_file_identity_matches(
            dsh,
            Path::new("D:\\Apps\\DeepSeekHarness\\DeepSeekHarness.exe"),
            "DeepSeek Harness",
            "",
            true
        ));
        assert!(windows_package_name_matches(dsh, "DeepSeek.Harness"));
    }
}
