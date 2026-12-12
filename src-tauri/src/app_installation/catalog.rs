use reqwest::Url;

use crate::tool_registry::ToolId;

#[derive(Clone, Copy, Debug)]
pub(super) struct Source {
    pub tool: &'static str,
    pub url: &'static str,
    pub extension: &'static str,
    pub identity: &'static str,
    pub publisher: &'static str,
    pub architecture: &'static str,
}

pub(super) fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        "linux" => "linux",
        _ => "unknown",
    }
}

pub(super) fn architecture() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        // Detect Apple Silicon even when this assistant runs under Rosetta.
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const std::ffi::c_char,
                old: *mut std::ffi::c_void,
                len: *mut usize,
                new: *mut std::ffi::c_void,
                new_len: usize,
            ) -> i32;
        }
        let mut arm: i32 = 0;
        let mut len = std::mem::size_of_val(&arm);
        // SAFETY: fixed NUL-terminated name and correctly sized output buffer.
        let result = unsafe {
            sysctlbyname(
                c"hw.optional.arm64".as_ptr(),
                (&mut arm as *mut i32).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if result == 0 && arm == 1 {
            return "arm64";
        }
    }
    #[cfg(target_os = "windows")]
    if ["PROCESSOR_ARCHITEW6432", "PROCESSOR_ARCHITECTURE"]
        .iter()
        .any(|key| std::env::var(key).is_ok_and(|value| value.eq_ignore_ascii_case("ARM64")))
    {
        return "arm64";
    }
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => "unknown",
    }
}

pub(super) fn source(tool: &str, os: &str, arch: &str) -> Option<Source> {
    let (url, extension) = match (tool, os, arch) {
        ("codex_desktop", "macos", "arm64") => (
            "https://persistent.oaistatic.com/codex-app-prod/Codex.dmg",
            "dmg",
        ),
        ("claude_desktop", "macos", "arm64" | "x64") => (
            "https://downloads.claude.ai/releases/darwin/universal/RELEASES.json",
            "zip",
        ),
        ("codex_desktop", "windows", "x64") => (
            "https://persistent.oaistatic.com/codex-app-prod/ChatGPT-x64.msix",
            "msix",
        ),
        ("codex_desktop", "windows", "arm64") => (
            "https://persistent.oaistatic.com/codex-app-prod/ChatGPT-arm64.msix",
            "msix",
        ),
        ("claude_desktop", "windows", "x64") => (
            "https://claude.ai/api/desktop/win32/x64/msix/latest/redirect",
            "msix",
        ),
        ("claude_desktop", "windows", "arm64") => (
            "https://claude.ai/api/desktop/win32/arm64/msix/latest/redirect",
            "msix",
        ),
        _ => return None,
    };
    let codex = tool == "codex_desktop";
    let app = if codex {
        ToolId::CodexDesktop
    } else {
        ToolId::ClaudeDesktop
    };
    Some(Source {
        tool: app.slug(),
        url, extension,
        // macOS 上认 bundle id，和桌面应用发现、运行检测用的是注册表里同一个。
        identity: match (codex, os) {
            (_, "macos") => app.macos_bundle_id()?,
            (true, _) => "OpenAI.Codex",
            (false, _) => "Claude",
        },
        publisher: match (codex, os) {
            (true, "macos") => "2DC432GLL2",
            (false, "macos") => "Q6L2SF6YDW",
            (true, _) => "CN=50BDFD77-8903-4850-9FFE-6E8522F64D5B",
            (false, _) => "CN=\"Anthropic, PBC\", O=\"Anthropic, PBC\", L=San Francisco, S=California, C=US, SERIALNUMBER=4860621, OID.2.5.4.15=Private Organization, OID.1.3.6.1.4.1.311.60.2.1.2=Delaware, OID.1.3.6.1.4.1.311.60.2.1.3=US",
        },
        architecture: if arch == "arm64" { "arm64" } else { "x64" },
    })
}

/// 命令行工具：官方发行的是单个可执行文件或一个压缩包，装在客户端自己的目录里。
/// `url` 留空：具体地址每次按官方的最新版本解析（见 `cli::resolve`）。
pub(super) fn cli_source(tool: &str, os: &str, arch: &str) -> Option<Source> {
    let tool = match tool {
        "claude_code" => "claude_code",
        "opencode" => "opencode",
        "pi" => "pi",
        _ => return None,
    };
    let extension = match (tool, os) {
        ("claude_code", "macos" | "linux" | "windows") => "bin",
        ("pi", "windows") => "zip",
        ("opencode", "macos" | "linux" | "windows") | ("pi", "macos" | "linux") => "tgz",
        _ => return None,
    };
    let architecture = match arch {
        "arm64" => "arm64",
        "x64" => "x64",
        _ => return None,
    };
    Some(Source {
        tool,
        url: "",
        extension,
        identity: "",
        publisher: "",
        architecture,
    })
}

pub(super) fn mode(tool: &str, os: &str, arch: &str) -> &'static str {
    if cli_source(tool, os, arch).is_some() {
        return "automatic";
    }
    if source(tool, os, arch).is_some() {
        if os == "windows" {
            "system_assisted"
        } else {
            "automatic"
        }
    } else if matches!(tool, "codex_desktop" | "claude_desktop") {
        "unsupported"
    } else {
        "guided"
    }
}

/// Official download / installer URL for the current machine.
/// Prefer a direct package (or `…/latest/download/…` redirect) over docs.
/// Callers that only need “is this tool known?” may pass `"", ""` for os/arch
/// and still get a hub URL when no platform-specific package exists.
pub(super) fn guide(tool: &str) -> Option<&'static str> {
    guide_for(tool, platform(), architecture())
}

pub(super) fn guide_for(tool: &str, os: &str, arch: &str) -> Option<&'static str> {
    // Platform packages first (stable latest redirects where available).
    match (tool, os, arch) {
        ("pi", "macos", "arm64") => return Some(
            "https://github.com/earendil-works/pi/releases/latest/download/pi-darwin-arm64.tar.gz",
        ),
        ("pi", "macos", "x64") => return Some(
            "https://github.com/earendil-works/pi/releases/latest/download/pi-darwin-x64.tar.gz",
        ),
        ("pi", "linux", "arm64") => return Some(
            "https://github.com/earendil-works/pi/releases/latest/download/pi-linux-arm64.tar.gz",
        ),
        ("pi", "linux", "x64") => {
            return Some(
                "https://github.com/earendil-works/pi/releases/latest/download/pi-linux-x64.tar.gz",
            )
        }
        ("pi", "windows", "arm64") => return Some(
            "https://github.com/earendil-works/pi/releases/latest/download/pi-windows-arm64.zip",
        ),
        ("pi", "windows", "x64") => {
            return Some(
                "https://github.com/earendil-works/pi/releases/latest/download/pi-windows-x64.zip",
            )
        }
        ("dsh_desktop", "macos", "arm64") => {
            return Some("https://download.deepseek.com/desktop/dsh-latest-macos-arm64.dmg")
        }
        ("dsh_desktop", "macos", "x64") => {
            return Some("https://download.deepseek.com/desktop/dsh-latest-macos-x64.dmg")
        }
        ("dsh_desktop", "windows", _) => {
            return Some("https://download.deepseek.com/desktop/dsh-latest-windows-x64.exe")
        }
        ("codex_desktop", "macos", "arm64") => {
            return Some("https://persistent.oaistatic.com/codex-app-prod/Codex.dmg")
        }
        ("codex_desktop", "windows", "x64") => {
            return Some("https://persistent.oaistatic.com/codex-app-prod/ChatGPT-x64.msix")
        }
        ("codex_desktop", "windows", "arm64") => {
            return Some("https://persistent.oaistatic.com/codex-app-prod/ChatGPT-arm64.msix")
        }
        ("claude_desktop", "windows", "x64") => {
            return Some("https://claude.ai/api/desktop/win32/x64/msix/latest/redirect")
        }
        ("claude_desktop", "windows", "arm64") => {
            return Some("https://claude.ai/api/desktop/win32/arm64/msix/latest/redirect")
        }
        _ => {}
    }
    // Download hubs (not documentation). OpenCode’s /download lists every
    // platform package; Claude’s /download is the installer storefront.
    Some(match tool {
        "codex_desktop" => "https://chatgpt.com/codex",
        "claude_desktop" | "claude_code" => "https://claude.com/download",
        "pi" => "https://github.com/earendil-works/pi/releases/latest",
        "opencode" => "https://opencode.ai/download",
        "cline" => "https://docs.cline.bot/getting-started/installing-cline",
        "hermes" => "https://hermes-agent.nousresearch.com/docs/getting-started/installation",
        "openclaw" => "https://docs.openclaw.ai/install",
        "dsh_web" => "https://github.com/deepseek-ai/deepseek-harness",
        "workbuddy" => "https://www.workbuddy.cn/",
        "dsh_desktop" => "https://www.deepseek.com/harness/",
        "zcode" => "https://zcode.z.ai/cn/docs/install",
        _ => return None,
    })
}

pub(super) fn allowed_url(source: Source, url: &Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || url.port_or_known_default() != Some(443)
        || url.path().contains('%')
        || url.path().contains('\\')
    {
        return false;
    }
    match (source.tool, url.host_str()) {
        ("codex_desktop", Some("persistent.oaistatic.com")) => {
            url.path().starts_with("/codex-app-prod/")
                && url.path().ends_with(&format!(".{}", source.extension))
        }
        ("claude_desktop", Some("claude.ai")) => url.as_str() == source.url,
        ("claude_desktop", Some("downloads.claude.ai")) => {
            let prefix = if source.extension == "zip" {
                "/releases/darwin/universal/".to_string()
            } else {
                format!("/releases/win32/{}/", source.architecture)
            };
            url.path().starts_with(&prefix)
                && url.path().ends_with(&format!(".{}", source.extension))
        }
        _ => false,
    }
}

pub(super) fn source_id(source: Source) -> String {
    let app = if source.tool == "codex_desktop" {
        "codex"
    } else {
        "claude"
    };
    let os = if source.extension == "msix" {
        "windows"
    } else {
        "macos"
    };
    let arch = if source.extension == "zip" {
        "universal"
    } else {
        source.architecture
    };
    format!("{app}-{os}-{arch}")
}
