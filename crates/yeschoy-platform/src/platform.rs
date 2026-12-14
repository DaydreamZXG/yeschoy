//! 跟操作系统打交道的几个小原语：用户主目录、Windows 长路径前缀、用系统浏览器
//! 打开网址、系统版本。
//!
//! 它们以前分别放在适配器、凭据和账户模块里，日志、存储、模型目录这些底层模块
//! 要用就得往上层借，模块之间因此成环（docs/architecture/06 §6.2）。放在最底层，
//! 谁都能用。这里只收和业务无关、只是各平台写法不同的东西。

use std::path::PathBuf;
use std::sync::OnceLock;

/// 当前用户的主目录。会读真实环境：测试里改用接收 `home` 参数的版本，不要调它。
pub fn user_home() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                let mut home = PathBuf::from(drive);
                home.push(path);
                Some(home)
            })
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Windows 上 `canonicalize` 给出的路径带 `\\?\` 前缀。应用是用 cmd.exe 跑取密钥
/// 命令的，cmd.exe 不认这个前缀，报“系统找不到指定的路径”，应用就拿不到密钥。
/// 这里返回去掉前缀后的写法；本来就没有前缀、或者去掉以后不再是同一个位置的
/// （不是盘符开头的），返回 `None`。
pub fn without_long_path_prefix(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(r"\\?\")?;
    let mut letters = rest.chars();
    let on_a_drive = letters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && letters.next() == Some(':')
        && letters.next() == Some('\\');
    on_a_drive.then_some(rest)
}

#[cfg(target_os = "macos")]
// 打不开只有一种结果，调用方各自换成自己的原因码；不值得为此定义错误类型。
#[allow(clippy::result_unit_err)]
pub fn open_system_browser(url: &str) -> Result<(), ()> {
    std::process::Command::new("/usr/bin/open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|_| ())
}

#[cfg(target_os = "windows")]
#[allow(clippy::result_unit_err)]
pub fn open_system_browser(url: &str) -> Result<(), ()> {
    use windows::{
        core::PCWSTR,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };

    let operation = "open\0".encode_utf16().collect::<Vec<_>>();
    let target = url
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // ShellExecuteW delegates the URL to the user's registered HTTPS handler.
    // Unlike rundll32, its return value tells us whether Windows accepted the
    // launch request, and it works for packaged as well as unpackaged builds.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(())
    }
}

/// Linux 等：交给桌面环境打开。只装了 xdg-utils 或只有 GLib 的发行版都要能开，
/// 所以先试 `xdg-open`，再试 `gio open`。URL 作为单个参数传，不经过 shell。
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[allow(clippy::result_unit_err)]
pub fn open_system_browser(url: &str) -> Result<(), ()> {
    for (program, args) in [("xdg-open", vec![url]), ("gio", vec!["open", url])] {
        if std::process::Command::new(program)
            .args(args)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    Err(())
}

/// 系统版本：macOS 的 `15.6`、Windows 的 `10.0.26100.4652`、Linux 的
/// `Ubuntu 24.04.2 LTS`。只给排障用，说清楚用户在什么系统上；读不到是 `None`。
pub fn os_version() -> Option<String> {
    static VERSION: OnceLock<Option<String>> = OnceLock::new();
    VERSION
        .get_or_init(|| os_version_from(std::env::consts::OS, &os_version_source()?))
        .clone()
}

#[cfg(target_os = "macos")]
fn os_version_source() -> Option<String> {
    std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()
}

/// `ver` 是 cmd 的内部命令，输出形如 `Microsoft Windows [Version 10.0.26100.4652]`，
/// 中文系统里 Version 是「版本」，所以下面只认数字。
#[cfg(target_os = "windows")]
fn os_version_source() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "ver"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_version_source() -> Option<String> {
    std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .ok()
}

/// 各平台读到的原文里取出版本号。三种写法都放在这一个入口后面，哪个平台上编译都用得到。
fn os_version_from(os: &str, source: &str) -> Option<String> {
    let version = match os {
        "macos" => {
            let after = &source[source.find("<key>ProductVersion</key>")?..];
            let start = after.find("<string>")? + "<string>".len();
            after[start..].split("</string>").next()?.to_owned()
        }
        "windows" => source
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .find(|part| part.matches('.').count() >= 2)?
            .trim_matches('.')
            .to_owned(),
        _ => {
            let field = |name: &str| {
                source.lines().find_map(|line| {
                    let value = line.strip_prefix(name)?.strip_prefix('=')?;
                    Some(value.trim().trim_matches('"').to_owned())
                })
            };
            field("PRETTY_NAME").or_else(|| {
                Some(format!(
                    "{} {}",
                    field("NAME")?,
                    field("VERSION_ID").unwrap_or_default()
                ))
            })?
        }
    };
    let version: String = version
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(60)
        .collect();
    (!version.is_empty()).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_path_is_one_cmd_can_run() {
        assert_eq!(
            without_long_path_prefix(r"\\?\C:\Users\me\AppData\Local\YesChoy\yeschoy.exe"),
            Some(r"C:\Users\me\AppData\Local\YesChoy\yeschoy.exe"),
        );
        // 已经是普通写法的不动。
        assert_eq!(without_long_path_prefix(r"C:\YesChoy\yeschoy.exe"), None);
        assert_eq!(without_long_path_prefix("/opt/yeschoy/yeschoy"), None);
        // 网络位置去掉前缀就不是原来那个位置了，留着。
        assert_eq!(
            without_long_path_prefix(r"\\?\UNC\server\share\yeschoy.exe"),
            None
        );
    }

    #[test]
    fn os_versions_are_read_from_each_platforms_own_source() {
        let plist = "<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\t<key>ProductVersion</key>\n\t<string>15.6</string>\n</dict>";
        assert_eq!(os_version_from("macos", plist).as_deref(), Some("15.6"));
        assert_eq!(
            os_version_from(
                "windows",
                "\r\nMicrosoft Windows [Version 10.0.26100.4652]\r\n"
            )
            .as_deref(),
            Some("10.0.26100.4652")
        );
        // 中文系统：只认数字，不认「版本」两个字。
        assert_eq!(
            os_version_from(
                "windows",
                "Microsoft Windows [\u{7248}\u{672c} 10.0.22631.4602]"
            )
            .as_deref(),
            Some("10.0.22631.4602")
        );
        let release = "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nPRETTY_NAME=\"Ubuntu 24.04.2 LTS\"\n";
        assert_eq!(
            os_version_from("linux", release).as_deref(),
            Some("Ubuntu 24.04.2 LTS")
        );
        assert_eq!(
            os_version_from("linux", "NAME=Arch\nVERSION_ID=rolling\n").as_deref(),
            Some("Arch rolling")
        );
        for (os, junk) in [("macos", "<dict/>"), ("windows", "ver"), ("linux", "")] {
            assert_eq!(os_version_from(os, junk), None, "{os}");
        }
    }
}
