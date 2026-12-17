//! 登录项：让系统在用户登录之后把客户端带起来。
//!
//! 为什么要有：接好的应用里，Claude Code、Codex、OpenCode 这几个的设置指向的是本机
//! 转发（`127.0.0.1:157xx`）。电脑重启之后客户端没开，转发不在，这些应用就连不上，
//! 直到用户想起来打开客户端。
//!
//! 三个系统各有各的登记办法，都只到「当前用户」这一级，不要管理员权限：
//!
//! | 系统 | 登记在哪 |
//! | --- | --- |
//! | macOS | `~/Library/LaunchAgents/<标签>.plist`，launchd 登录时加载 |
//! | Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下的一个值 |
//! | Linux | `$XDG_CONFIG_HOME/autostart/<名字>.desktop` |
//!
//! 登记的命令行是「这个可执行文件 + [`LAUNCH_FLAG`]」。带着这个参数起来的进程不建
//! 窗口，直接待在托盘里（应用壳的 `lib.rs`）：用户要的是转发在线，不是每次开机
//! 弹一个窗口出来。
//!
//! **「开着」的定义**：登记在，而且登记的就是现在这个可执行文件。客户端挪了位置
//! 之后，旧登记指向一个不存在的路径，登录时什么都不会发生 —— 那不算开着，
//! [`follow_executable`] 负责把它改过来。
//!
//! **默认开着**：第一次启动时登记一次（[`enable_by_default`]），做过了就在 `state/`
//! 下留一个记号，之后再也不替用户拨。用户自己拨过开关也留同一个记号 ——
//! 关掉的东西不会在下次启动时又被打开。
//!
//! 不引第三方库：三处都是几行文件读写或注册表读写，自己写能把落点、名字和清理
//! 都攥在手里，「彻底卸载」时才删得干净。

use std::path::{Path, PathBuf};

/// 系统在登录时带起客户端用的参数。
pub const LAUNCH_FLAG: &str = "--launched-at-login";

/// 一串启动参数是不是登录时那一次。第二个实例把参数转给已经在跑的那个时也用它。
pub fn is_login_launch<S: AsRef<str>>(arguments: impl IntoIterator<Item = S>) -> bool {
    arguments
        .into_iter()
        .any(|argument| argument.as_ref() == LAUNCH_FLAG)
}

/// 这次进程是不是系统在登录时带起来的。
pub fn launched_at_login() -> bool {
    is_login_launch(std::env::args().skip(1))
}

/// 开关没拨成。原因码是给界面挑文案用的，不带路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginItemFailure {
    /// 不知道自己的可执行文件在哪，或者它的路径写不进登记里。
    ExecutableUnknown,
    /// 客户端还没放到一个固定的位置（macOS 上直接从下载文件夹或磁盘映像里打开）：
    /// 登记了下次登录也找不到它。
    NotInstalled,
    /// 系统不让写：目录建不了、文件写不进、注册表拒绝。
    WriteFailed,
}

impl LoginItemFailure {
    pub fn reason_code(self) -> &'static str {
        match self {
            Self::ExecutableUnknown => "login_item_executable_unknown",
            Self::NotInstalled => "login_item_not_installed",
            Self::WriteFailed => "login_item_write_failed",
        }
    }
}

/// 现在的登记是什么样。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Registration {
    /// 没登记。
    Absent,
    /// 登记着，但不是现在这个可执行文件（或者是旧写法）。
    Stale,
    /// 登记的就是现在这个可执行文件。
    Current,
}

/// 现在这个可执行文件的路径，写进登记里的那种写法。
fn executable() -> Result<String, LoginItemFailure> {
    // AppImage 每次运行都挂到一个临时目录里，`current_exe` 指的是挂载点里面，
    // 下次登录那个路径已经没了；要登记的是 AppImage 文件本身。
    #[cfg(target_os = "linux")]
    if let Some(image) = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|image| image.is_absolute() && image.is_file())
    {
        return image
            .into_os_string()
            .into_string()
            .map_err(|_| LoginItemFailure::ExecutableUnknown);
    }
    let path = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|_| LoginItemFailure::ExecutableUnknown)?;
    let text = path
        .to_str()
        .filter(|text| !text.is_empty())
        .ok_or(LoginItemFailure::ExecutableUnknown)?;
    if runs_from_a_temporary_copy(text) {
        return Err(LoginItemFailure::NotInstalled);
    }
    Ok(crate::platform::without_long_path_prefix(text)
        .unwrap_or(text)
        .to_owned())
}

/// macOS 把没挪过位置的下载应用放到一个随机的只读目录里运行（App Translocation），
/// 从磁盘映像里直接打开的则在 `/Volumes` 下。这两处下次登录都不在了。
fn runs_from_a_temporary_copy(executable: &str) -> bool {
    cfg!(target_os = "macos")
        && (executable.contains("/AppTranslocation/") || executable.starts_with("/Volumes/"))
}

/// 系统「登录时启动」里现在是不是开着。
pub fn is_enabled() -> bool {
    executable().is_ok_and(|executable| os::registration(&executable) == Registration::Current)
        && !os::switched_off_by_system()
}

/// 打开：登记现在这个可执行文件。已经登记着别的位置的，改成现在的。
pub fn enable() -> Result<(), LoginItemFailure> {
    os::register(&executable()?)?;
    os::clear_system_switch();
    Ok(())
}

/// 关掉：把登记删掉。本来就没有也算成了。
pub fn disable() -> Result<(), LoginItemFailure> {
    os::unregister()
}

/// 客户端改了名或挪了位置：登记还在、指的却是旧位置时，改成现在的位置。
///
/// 只改「指向哪里」，不替用户做决定：没登记的不登记；用户在系统里（Windows 的
/// 任务管理器）把它关掉的，照旧关着。
pub fn follow_executable() {
    let Ok(executable) = executable() else {
        return;
    };
    if os::registration(&executable) == Registration::Stale {
        match os::register(&executable) {
            Ok(()) => log::info!("login_item stage=followed_executable"),
            Err(failure) => log::warn!(
                "login_item stage=follow_failed reason={}",
                failure.reason_code()
            ),
        }
    }
}

/// 「默认开着」已经办过、或者用户自己拨过开关的记号。只看在不在，内容是空的。
const DEFAULT_SETTLED: &str = "login-item-default-settled";

fn default_is_settled(state_directory: &Path) -> bool {
    state_directory
        .join(DEFAULT_SETTLED)
        .symlink_metadata()
        .is_ok()
}

/// 留下记号：从此「默认开着」不再插手。用户每次拨开关都调一次。记不下来回 false。
pub fn settle_default(state_directory: &Path) -> bool {
    default_is_settled(state_directory)
        || std::fs::create_dir_all(state_directory)
            .and_then(|()| std::fs::write(state_directory.join(DEFAULT_SETTLED), b""))
            .is_ok()
}

/// 默认开着：第一次启动时登记一次，以后不再替用户拨。
///
/// 这次登记不了的（客户端还没放到固定的位置、系统没让写）不留记号，下次启动再试。
pub fn enable_by_default(state_directory: &Path) {
    enable_by_default_with(state_directory, enable, disable);
}

fn enable_by_default_with(
    state_directory: &Path,
    enable: impl FnOnce() -> Result<(), LoginItemFailure>,
    disable: impl FnOnce() -> Result<(), LoginItemFailure>,
) {
    if default_is_settled(state_directory) {
        return;
    }
    match enable() {
        Ok(()) if settle_default(state_directory) => {
            log::info!("login_item stage=enabled_by_default");
        }
        // 开了却记不下来：下次启动还会再开一遍，用户这期间关掉的就白关了。
        // 宁可这次不开。
        Ok(()) => {
            let _ = disable();
            log::warn!("login_item stage=default_not_remembered");
        }
        Err(failure) => log::info!(
            "login_item stage=default_deferred reason={}",
            failure.reason_code()
        ),
    }
}

/// 把 `contents` 换进 `path`：先写到旁边再改名，系统不会读到写了一半的登记。
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn replace_file(path: &Path, contents: &str) -> Result<(), LoginItemFailure> {
    let directory = path.parent().ok_or(LoginItemFailure::WriteFailed)?;
    std::fs::create_dir_all(directory).map_err(|_| LoginItemFailure::WriteFailed)?;
    let mut staged = path.as_os_str().to_owned();
    staged.push(".yeschoy-new");
    let staged = PathBuf::from(staged);
    let written = std::fs::write(&staged, contents).and_then(|()| std::fs::rename(&staged, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
        return Err(LoginItemFailure::WriteFailed);
    }
    Ok(())
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn remove_file(path: &Path) -> Result<(), LoginItemFailure> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(LoginItemFailure::WriteFailed),
    }
}

/// 登记是一个文件的两个系统：文件在不在、内容是不是该有的那份。
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn file_registration(path: &Path, expected: &str) -> Registration {
    match std::fs::read_to_string(path) {
        Ok(found) if found == expected => Registration::Current,
        Ok(_) => Registration::Stale,
        // 读不出来但东西在（不是文本、没权限）：也是「登记着，但不是我们要的」。
        Err(_) if path.symlink_metadata().is_ok() => Registration::Stale,
        Err(_) => Registration::Absent,
    }
}

/// macOS：一个 LaunchAgent。launchd 在用户登录时加载 `~/Library/LaunchAgents` 下的
/// 每一份 plist，`RunAtLoad` 让它一加载就启动。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod launch_agent {
    use super::*;

    /// launchd 里这个任务的名字，也是 plist 的文件名。
    pub(super) const LABEL: &str = "com.yeschoy.desktop.login-item";

    pub(super) fn path(home: &Path) -> PathBuf {
        home.join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist"))
    }

    fn xml_text(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// plist 全文。`LimitLoadToSessionType` 把它限制在图形界面的登录会话里：
    /// 用 ssh 登进来不该拉起一个带托盘的应用。
    pub(super) fn plist(executable: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>{LAUNCH_FLAG}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
</dict>
</plist>
"#,
            xml_text(executable)
        )
    }

    pub(super) fn registration_at(home: &Path, executable: &str) -> Registration {
        file_registration(&path(home), &plist(executable))
    }

    pub(super) fn register_at(home: &Path, executable: &str) -> Result<(), LoginItemFailure> {
        replace_file(&path(home), &plist(executable))
    }

    pub(super) fn unregister_at(home: &Path) -> Result<(), LoginItemFailure> {
        remove_file(&path(home))
    }
}

/// Linux：XDG 的自启动目录里放一个 `.desktop`，桌面环境登录时逐个执行。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod autostart_entry {
    use super::*;

    const FILE: &str = "yeschoy.desktop";

    /// `XDG_CONFIG_HOME` 设了且是绝对路径就用它，否则是 `~/.config`（规范原话）。
    pub(super) fn path(home: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
        xdg_config_home
            .filter(|directory| directory.is_absolute())
            .map_or_else(|| home.join(".config"), Path::to_path_buf)
            .join("autostart")
            .join(FILE)
    }

    /// `Exec` 里的一个参数。规范要两层转义：参数放进双引号，引号里的 `"`、`` ` ``、
    /// `$`、`\` 前面加反斜杠；整个值又是「字符串」类型，反斜杠本身还要再写成两个。
    /// `%` 是字段码的前缀，字面量写成 `%%`。
    pub(super) fn exec_argument(argument: &str) -> String {
        let mut quoted = String::with_capacity(argument.len() + 2);
        quoted.push('"');
        for character in argument.chars() {
            match character {
                '"' | '`' | '$' => {
                    quoted.push_str("\\\\");
                    quoted.push(character);
                }
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                other => quoted.push(other),
            }
        }
        quoted.push('"');
        quoted
    }

    pub(super) fn entry(executable: &str) -> String {
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=YesChoy\n\
             Exec={} {LAUNCH_FLAG}\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled=true\n",
            exec_argument(executable)
        )
    }

    pub(super) fn registration_at(
        home: &Path,
        xdg_config_home: Option<&Path>,
        executable: &str,
    ) -> Registration {
        file_registration(&path(home, xdg_config_home), &entry(executable))
    }

    pub(super) fn register_at(
        home: &Path,
        xdg_config_home: Option<&Path>,
        executable: &str,
    ) -> Result<(), LoginItemFailure> {
        replace_file(&path(home, xdg_config_home), &entry(executable))
    }

    pub(super) fn unregister_at(
        home: &Path,
        xdg_config_home: Option<&Path>,
    ) -> Result<(), LoginItemFailure> {
        remove_file(&path(home, xdg_config_home))
    }
}

/// Windows：`Run` 下的一个值。值的名字就是任务管理器「启动应用」里显示的名字。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod run_value {
    use super::*;

    pub(super) const NAME: &str = "YesChoy";

    /// 写进 `Run` 的命令行。路径放进双引号；Windows 的文件名里不会有双引号，
    /// 真出现了就不登记，免得写出一条被拆错的命令。
    pub(super) fn command(executable: &str) -> Result<String, LoginItemFailure> {
        if executable.contains('"') {
            return Err(LoginItemFailure::ExecutableUnknown);
        }
        Ok(format!("\"{executable}\" {LAUNCH_FLAG}"))
    }

    /// 任务管理器把某一项关掉时，在 `StartupApproved\Run` 下留一个同名的二进制值，
    /// 第一个字节是奇数表示关着（实测是 `03`，开着是 `02`）。没有这个值就是开着。
    pub(super) fn approval_means_off(approval: &[u8]) -> bool {
        approval.first().is_some_and(|state| state % 2 == 1)
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    fn home() -> Result<PathBuf, LoginItemFailure> {
        crate::platform::user_home().ok_or(LoginItemFailure::WriteFailed)
    }

    pub(super) fn registration(executable: &str) -> Registration {
        home().map_or(Registration::Absent, |home| {
            launch_agent::registration_at(&home, executable)
        })
    }

    pub(super) fn register(executable: &str) -> Result<(), LoginItemFailure> {
        launch_agent::register_at(&home()?, executable)
    }

    pub(super) fn unregister() -> Result<(), LoginItemFailure> {
        launch_agent::unregister_at(&home()?)
    }

    // 系统设置「登录项」里的开关读不到：读它要私有接口。用户在那里关掉的话，
    // 这边仍然显示开着，登录时不会启动。
    pub(super) fn switched_off_by_system() -> bool {
        false
    }

    pub(super) fn clear_system_switch() {}
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;

    fn home() -> Result<PathBuf, LoginItemFailure> {
        crate::platform::user_home().ok_or(LoginItemFailure::WriteFailed)
    }

    fn xdg_config_home() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
    }

    pub(super) fn registration(executable: &str) -> Registration {
        home().map_or(Registration::Absent, |home| {
            autostart_entry::registration_at(&home, xdg_config_home().as_deref(), executable)
        })
    }

    pub(super) fn register(executable: &str) -> Result<(), LoginItemFailure> {
        autostart_entry::register_at(&home()?, xdg_config_home().as_deref(), executable)
    }

    pub(super) fn unregister() -> Result<(), LoginItemFailure> {
        autostart_entry::unregister_at(&home()?, xdg_config_home().as_deref())
    }

    pub(super) fn switched_off_by_system() -> bool {
        false
    }

    pub(super) fn clear_system_switch() {}
}

#[cfg(target_os = "windows")]
mod os {
    use super::*;
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    fn current_user() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }

    pub(super) fn registration(executable: &str) -> Registration {
        let Ok(found) = current_user()
            .open_subkey(RUN)
            .and_then(|key| key.get_value::<String, _>(run_value::NAME))
        else {
            return Registration::Absent;
        };
        if run_value::command(executable).is_ok_and(|expected| expected == found) {
            Registration::Current
        } else {
            Registration::Stale
        }
    }

    pub(super) fn register(executable: &str) -> Result<(), LoginItemFailure> {
        let command = run_value::command(executable)?;
        current_user()
            .create_subkey(RUN)
            .and_then(|(key, _)| key.set_value(run_value::NAME, &command))
            .map_err(|_| LoginItemFailure::WriteFailed)
    }

    /// 删一个值；本来就没有也算成了。
    fn delete_value(path: &str) -> std::io::Result<()> {
        let key = match current_user().create_subkey(path) {
            Ok((key, _)) => key,
            Err(error) => return Err(error),
        };
        match key.delete_value(run_value::NAME) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub(super) fn unregister() -> Result<(), LoginItemFailure> {
        clear_system_switch();
        delete_value(RUN).map_err(|_| LoginItemFailure::WriteFailed)
    }

    pub(super) fn switched_off_by_system() -> bool {
        current_user()
            .open_subkey(APPROVED)
            .and_then(|key| key.get_raw_value(run_value::NAME))
            .is_ok_and(|approval| run_value::approval_means_off(&approval.bytes))
    }

    /// 用户在我们这边拨开关，就把任务管理器留下的那个标记拿掉：留着的话
    /// `Run` 里明明登记了，登录时系统还是不启动。
    pub(super) fn clear_system_switch() {
        // 这个键不在就说明从没人在任务管理器里动过，不必为了删一个值把它建出来。
        if current_user().open_subkey(APPROVED).is_ok() {
            let _ = delete_value(APPROVED);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod os {
    use super::*;

    pub(super) fn registration(_executable: &str) -> Registration {
        Registration::Absent
    }

    pub(super) fn register(_executable: &str) -> Result<(), LoginItemFailure> {
        Err(LoginItemFailure::WriteFailed)
    }

    pub(super) fn unregister() -> Result<(), LoginItemFailure> {
        Ok(())
    }

    pub(super) fn switched_off_by_system() -> bool {
        false
    }

    pub(super) fn clear_system_switch() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "yeschoy-login-item-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn only_the_exact_flag_marks_a_login_launch() {
        assert!(is_login_launch(["--launched-at-login"]));
        assert!(is_login_launch(["yeschoy://connect", LAUNCH_FLAG]));
        // 平常打开、深链接、取密钥的子命令都不是。
        assert!(!is_login_launch(Vec::<String>::new()));
        assert!(!is_login_launch([
            "yeschoy://connect?x=--launched-at-login"
        ]));
        assert!(!is_login_launch([
            "--launched-at-login=1",
            "credential-helper"
        ]));
    }

    #[test]
    fn reason_codes_are_fixed_words_the_page_can_match() {
        for failure in [
            LoginItemFailure::ExecutableUnknown,
            LoginItemFailure::NotInstalled,
            LoginItemFailure::WriteFailed,
        ] {
            let code = failure.reason_code();
            assert!(code.starts_with("login_item_"), "{code}");
            assert!(
                code.bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                "{code}"
            );
        }
    }

    /// 没挪进「应用程序」的 macOS 应用跑在一个下次登录就没了的位置上。
    #[test]
    fn a_translocated_or_disk_image_copy_is_not_a_place_to_register() {
        let translocated =
            "/private/var/folders/ab/T/AppTranslocation/1F2E/d/YesChoy.app/Contents/MacOS/YesChoy";
        let mounted = "/Volumes/YesChoy/YesChoy.app/Contents/MacOS/YesChoy";
        let installed = "/Applications/YesChoy.app/Contents/MacOS/YesChoy";
        assert_eq!(
            runs_from_a_temporary_copy(translocated),
            cfg!(target_os = "macos")
        );
        assert_eq!(
            runs_from_a_temporary_copy(mounted),
            cfg!(target_os = "macos")
        );
        assert!(!runs_from_a_temporary_copy(installed));
    }

    #[test]
    fn the_launch_agent_starts_this_executable_with_the_flag_at_login() {
        let plist = launch_agent::plist("/Applications/YesChoy.app/Contents/MacOS/YesChoy");
        assert!(plist.contains("<string>com.yeschoy.desktop.login-item</string>"));
        assert!(plist.contains(
            "<array>\n\t\t<string>/Applications/YesChoy.app/Contents/MacOS/YesChoy</string>\n\t\t<string>--launched-at-login</string>\n\t</array>"
        ));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        // 文件名和标签对得上，launchd 才认。
        assert!(launch_agent::path(Path::new("/Users/someone"))
            .ends_with("Library/LaunchAgents/com.yeschoy.desktop.login-item.plist"));
    }

    /// 路径里的 `&`、`<` 原样写进去，plist 就不是合法的 XML，launchd 整份不认。
    #[test]
    fn a_path_with_xml_characters_still_makes_a_well_formed_plist() {
        let plist = launch_agent::plist("/Users/a&b/<apps>/YesChoy");
        assert!(plist.contains("<string>/Users/a&amp;b/&lt;apps&gt;/YesChoy</string>"));
        assert!(!plist.contains("a&b"));
    }

    #[test]
    fn switching_on_writes_the_agent_and_switching_off_removes_only_that() {
        let home = scratch("agent");
        let executable = "/Applications/YesChoy.app/Contents/MacOS/YesChoy";
        // 用户自己别的登录项不归我们管。
        let neighbour = home.join("Library/LaunchAgents/com.example.other.plist");
        std::fs::create_dir_all(neighbour.parent().unwrap()).unwrap();
        std::fs::write(&neighbour, "theirs").unwrap();

        assert_eq!(
            launch_agent::registration_at(&home, executable),
            Registration::Absent
        );
        launch_agent::register_at(&home, executable).unwrap();
        assert_eq!(
            launch_agent::registration_at(&home, executable),
            Registration::Current
        );
        assert_eq!(
            std::fs::read_to_string(launch_agent::path(&home)).unwrap(),
            launch_agent::plist(executable)
        );
        // 没留下写了一半的文件。
        let left: Vec<_> = std::fs::read_dir(home.join("Library/LaunchAgents"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");

        launch_agent::unregister_at(&home).unwrap();
        assert_eq!(
            launch_agent::registration_at(&home, executable),
            Registration::Absent
        );
        assert_eq!(std::fs::read_to_string(&neighbour).unwrap(), "theirs");
        // 本来就没有：再关一次不算失败。
        launch_agent::unregister_at(&home).unwrap();
        let _ = std::fs::remove_dir_all(home);
    }

    /// 客户端挪了位置：登记还在，但指的是旧位置 —— 那不算开着，重新登记后才算。
    #[test]
    fn a_registration_for_another_location_is_stale_until_rewritten() {
        let home = scratch("moved");
        let old = "/Users/someone/Downloads/YesChoy.app/Contents/MacOS/YesChoy";
        let new = "/Applications/YesChoy.app/Contents/MacOS/YesChoy";
        launch_agent::register_at(&home, old).unwrap();
        assert_eq!(
            launch_agent::registration_at(&home, new),
            Registration::Stale
        );
        launch_agent::register_at(&home, new).unwrap();
        assert_eq!(
            launch_agent::registration_at(&home, new),
            Registration::Current
        );
        assert_eq!(
            launch_agent::registration_at(&home, old),
            Registration::Stale
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_autostart_entry_lands_where_the_desktop_looks_for_it() {
        let home = if cfg!(windows) {
            Path::new(r"C:\Users\someone")
        } else {
            Path::new("/home/someone")
        };
        let xdg = if cfg!(windows) {
            Path::new(r"D:\data\config")
        } else {
            Path::new("/data/config")
        };
        assert_eq!(
            autostart_entry::path(home, None),
            home.join(".config")
                .join("autostart")
                .join("yeschoy.desktop")
        );
        assert_eq!(
            autostart_entry::path(home, Some(xdg)),
            xdg.join("autostart").join("yeschoy.desktop")
        );
        // 规范：相对路径的 XDG_CONFIG_HOME 无效，当作没设。
        assert_eq!(
            autostart_entry::path(home, Some(Path::new("relative/config"))),
            home.join(".config")
                .join("autostart")
                .join("yeschoy.desktop")
        );
    }

    #[test]
    fn the_autostart_entry_runs_this_executable_with_the_flag() {
        assert_eq!(
            autostart_entry::entry("/opt/YesChoy/yeschoy"),
            "[Desktop Entry]\nType=Application\nName=YesChoy\n\
             Exec=\"/opt/YesChoy/yeschoy\" --launched-at-login\n\
             Terminal=false\nX-GNOME-Autostart-enabled=true\n"
        );
    }

    /// `Exec` 有自己的转义规矩：带空格的路径要进引号，`$`、`%` 这些原样写会被
    /// 桌面环境当成变量或字段码。
    #[test]
    fn exec_arguments_survive_spaces_and_special_characters() {
        assert_eq!(
            autostart_entry::exec_argument("/home/a b/YesChoy.AppImage"),
            "\"/home/a b/YesChoy.AppImage\""
        );
        assert_eq!(
            autostart_entry::exec_argument(r#"/x/$HOME/50%/a"b/c\d/`e`"#),
            r#""/x/\\$HOME/50%%/a\\"b/c\\\\d/\\`e\\`""#
        );
    }

    #[test]
    fn switching_the_autostart_entry_on_and_off_round_trips() {
        let home = scratch("xdg");
        let executable = "/opt/YesChoy/yeschoy";
        autostart_entry::register_at(&home, None, executable).unwrap();
        assert_eq!(
            autostart_entry::registration_at(&home, None, executable),
            Registration::Current
        );
        assert_eq!(
            autostart_entry::registration_at(&home, None, "/usr/bin/yeschoy"),
            Registration::Stale
        );
        autostart_entry::unregister_at(&home, None).unwrap();
        assert_eq!(
            autostart_entry::registration_at(&home, None, executable),
            Registration::Absent
        );
        autostart_entry::unregister_at(&home, None).unwrap();
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_run_value_quotes_the_path_and_carries_the_flag() {
        assert_eq!(
            run_value::command(r"C:\Program Files\YesChoy\YesChoy.exe"),
            Ok(r#""C:\Program Files\YesChoy\YesChoy.exe" --launched-at-login"#.to_owned())
        );
        // 引号进不了路径；真出现了宁可不登记，也不写一条会被拆错的命令。
        assert_eq!(
            run_value::command(r#"C:\a"b\YesChoy.exe"#),
            Err(LoginItemFailure::ExecutableUnknown)
        );
    }

    /// 记下「开过几次、关过几次」的假系统，给默认开着那几条用。
    #[derive(Default)]
    struct Switches {
        enabled: std::cell::Cell<u8>,
        disabled: std::cell::Cell<u8>,
    }

    impl Switches {
        fn apply_default(&self, state: &Path, outcome: Result<(), LoginItemFailure>) {
            enable_by_default_with(
                state,
                || {
                    self.enabled.set(self.enabled.get() + 1);
                    outcome
                },
                || {
                    self.disabled.set(self.disabled.get() + 1);
                    Ok(())
                },
            );
        }
    }

    /// 默认开着只办一次：第一次启动登记，之后的启动不再碰。
    #[test]
    fn the_default_is_applied_on_the_first_start_and_never_again() {
        let state = scratch("default").join("state");
        let system = Switches::default();

        system.apply_default(&state, Ok(()));
        assert_eq!(system.enabled.get(), 1);
        assert!(default_is_settled(&state));

        system.apply_default(&state, Ok(()));
        system.apply_default(&state, Ok(()));
        assert_eq!(system.enabled.get(), 1, "之后的启动不该再登记");
        assert_eq!(system.disabled.get(), 0);
        let _ = std::fs::remove_dir_all(state.parent().unwrap());
    }

    /// 用户自己关掉的，下次启动不能又被打开 —— 哪怕默认那一次当时没办成。
    #[test]
    fn a_switch_the_user_touched_is_never_overridden_by_the_default() {
        let state = scratch("touched").join("state");
        let system = Switches::default();

        // 第一次启动：客户端还在下载文件夹里，登记不了，不留记号。
        system.apply_default(&state, Err(LoginItemFailure::NotInstalled));
        assert_eq!(system.enabled.get(), 1);
        assert!(!default_is_settled(&state));

        // 用户在设置里拨了一下（开还是关都一样）。
        assert!(settle_default(&state));

        system.apply_default(&state, Ok(()));
        assert_eq!(system.enabled.get(), 1, "用户拨过之后默认不再插手");
        let _ = std::fs::remove_dir_all(state.parent().unwrap());
    }

    /// 这次登记不了就下次再试，直到办成一次。
    #[test]
    fn a_default_that_could_not_be_applied_is_tried_again_next_start() {
        let state = scratch("deferred").join("state");
        let system = Switches::default();

        system.apply_default(&state, Err(LoginItemFailure::WriteFailed));
        system.apply_default(&state, Err(LoginItemFailure::NotInstalled));
        assert!(!default_is_settled(&state));
        system.apply_default(&state, Ok(()));
        assert_eq!(system.enabled.get(), 3);
        assert!(default_is_settled(&state));
        let _ = std::fs::remove_dir_all(state.parent().unwrap());
    }

    /// 开了却留不下记号：撤掉，不留一个下次启动会被再开一遍的状态。
    #[test]
    fn a_default_that_cannot_be_remembered_is_undone() {
        let base = scratch("unwritable");
        // `state` 是个文件，里面建不了记号。
        let state = base.join("state");
        std::fs::write(&state, b"not a directory").unwrap();
        let system = Switches::default();

        system.apply_default(&state, Ok(()));
        assert_eq!(system.enabled.get(), 1);
        assert_eq!(system.disabled.get(), 1);
        assert!(!default_is_settled(&state));
        let _ = std::fs::remove_dir_all(base);
    }

    /// 任务管理器里关掉一项，留下的标记第一个字节是奇数。
    #[test]
    fn the_task_manager_mark_is_read_by_its_first_byte() {
        assert!(run_value::approval_means_off(&[
            3, 0, 0, 0, 0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, 0x01
        ]));
        assert!(!run_value::approval_means_off(&[
            2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ]));
        assert!(!run_value::approval_means_off(&[6, 0, 0, 0]));
        // 空的、读不出来的：当作没关。
        assert!(!run_value::approval_means_off(&[]));
    }
}
