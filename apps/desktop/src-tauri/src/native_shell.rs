//! 系统那一层的外壳：macOS 顶部菜单栏、托盘图标（macOS 是菜单栏图标）、Windows 原生关闭提示的按钮文字，
//! 以及轻量后台里主窗口的释放与重建。文字都跟着界面语言（`ui_language`）走。
//!
//! 界面语言在 `state/` 下落一个小文件：登录时带起来的那一次没有界面，托盘的字
//! 只能照上次记下的语言写。

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime, WebviewWindow, Window};

use crate::ui_language::{self, Language};

const TRAY_ID: &str = "main";
const TRAY_UPDATE: &str = "tray-update";
const TRAY_OPEN: &str = "tray-open";
const TRAY_QUIT: &str = "tray-quit";

/// 后台检查已发现需要强制更新的目标版本；有值时在托盘菜单和悬停提示里高亮。
static MANDATORY_UPDATE: Mutex<Option<String>> = Mutex::new(None);

fn mandatory_update_version() -> Option<String> {
    MANDATORY_UPDATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn tray_tooltip(language: Language, mandatory_version: Option<&str>) -> String {
    match mandatory_version {
        Some(version) => format!(
            "YesChoy — {} v{version}",
            language.pick("必须更新至", "Required update:")
        ),
        None => "YesChoy".to_string(),
    }
}

fn tray_update_label(language: Language, version: &str) -> String {
    format!(
        "● {} v{version}",
        language.pick("必须更新至", "Required update:")
    )
}

fn build_tray_menu<R: Runtime>(
    app: &AppHandle<R>,
    language: Language,
    mandatory_version: Option<&str>,
) -> tauri::Result<Menu<R>> {
    let open = MenuItem::with_id(
        app,
        TRAY_OPEN,
        language.pick("打开 YesChoy", "Open YesChoy"),
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        TRAY_QUIT,
        language.pick("退出…", "Quit…"),
        true,
        None::<&str>,
    )?;
    if let Some(version) = mandatory_version {
        let update = MenuItem::with_id(
            app,
            TRAY_UPDATE,
            tray_update_label(language, version),
            true,
            None::<&str>,
        )?;
        let separator = PredefinedMenuItem::separator(app)?;
        Menu::with_items(app, &[&update, &separator, &open, &quit])
    } else {
        Menu::with_items(app, &[&open, &quit])
    }
}

fn apply_tray_indicator<R: Runtime>(
    app: &AppHandle<R>,
    tray: &TrayIcon<R>,
    mandatory_version: Option<&str>,
) {
    let language = ui_language::current();
    if let Ok(menu) = build_tray_menu(app, language, mandatory_version) {
        let _ = tray.set_menu(Some(menu));
    }
    let _ = tray.set_tooltip(Some(tray_tooltip(language, mandatory_version)));
    #[cfg(target_os = "macos")]
    let _ = tray.set_title(mandatory_version.map(|_| "●"));
}

/// 刷新现有托盘的菜单、悬停提示和（macOS 菜单栏的）更新圆点，不重建托盘也不抢焦点。
pub(crate) fn refresh_tray<R: Runtime>(app: &AppHandle<R>) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let version = mandatory_update_version();
    apply_tray_indicator(app, &tray, version.as_deref());
}

/// 记录当前是否处于待强制更新状态；变化时同步刷新托盘提示，绝不主动把窗口抢到前台。
pub(crate) fn set_mandatory_update<R: Runtime>(app: &AppHandle<R>, version: Option<&str>) {
    let next = version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let changed = {
        let mut slot = MANDATORY_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
        if *slot == next {
            false
        } else {
            *slot = next;
            true
        }
    };
    if changed {
        refresh_tray(app);
    }
}

/// Tauri 自带的 macOS 菜单只有英文（File / Edit / View）。这里照着系统惯例自己搭一份。
/// 编辑菜单必须在：没有它，macOS 上 ⌘C / ⌘V 在输入框里不起作用。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn app_menu<R: Runtime>(app: &AppHandle<R>, language: Language) -> tauri::Result<Menu<R>> {
    let t = |zh: &'static str, en: &'static str| Some(language.pick(zh, en));
    let name = app.package_info().name.clone();
    let about = format!("{} {name}", language.pick("关于", "About"));
    let hide = format!("{} {name}", language.pick("隐藏", "Hide"));
    let quit = format!("{} {name}", language.pick("退出", "Quit"));
    let application = Submenu::with_items(
        app,
        &name,
        true,
        &[
            &PredefinedMenuItem::about(app, Some(&about), None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, t("服务", "Services"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some(&hide))?,
            &PredefinedMenuItem::hide_others(app, t("隐藏其他", "Hide Others"))?,
            &PredefinedMenuItem::show_all(app, t("全部显示", "Show All"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some(&quit))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        language.pick("编辑", "Edit"),
        true,
        &[
            &PredefinedMenuItem::undo(app, t("撤销", "Undo"))?,
            &PredefinedMenuItem::redo(app, t("重做", "Redo"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, t("剪切", "Cut"))?,
            &PredefinedMenuItem::copy(app, t("拷贝", "Copy"))?,
            &PredefinedMenuItem::paste(app, t("粘贴", "Paste"))?,
            &PredefinedMenuItem::select_all(app, t("全选", "Select All"))?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        language.pick("窗口", "Window"),
        true,
        &[
            &PredefinedMenuItem::minimize(app, t("最小化", "Minimize"))?,
            &PredefinedMenuItem::maximize(app, t("缩放", "Zoom"))?,
            &PredefinedMenuItem::fullscreen(app, t("进入全屏幕", "Enter Full Screen"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, t("关闭窗口", "Close Window"))?,
        ],
    )?;
    Menu::with_items(app, &[&application, &edit, &window])
}

/// 启动时和界面换语言时各调一次。
pub(crate) fn refresh_menu<R: Runtime>(app: &AppHandle<R>) {
    #[cfg(target_os = "macos")]
    match app_menu(app, ui_language::current()) {
        Ok(menu) => {
            if let Err(error) = app.set_menu(menu) {
                log::warn!("native_shell stage=set_menu_failed error={error}");
            }
        }
        Err(error) => log::warn!("native_shell stage=build_menu_failed error={error}"),
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

const LANGUAGE_FILE: &str = "ui-language";

fn language_file() -> Option<std::path::PathBuf> {
    crate::storage::state_dir().map(|directory| directory.join(LANGUAGE_FILE))
}

fn language_name(language: Language) -> &'static str {
    language.pick("zh", "en")
}

/// 读落盘的那个文件。认不出来就是 `None`：保持默认，不猜。
fn parse_language(text: &str) -> Option<Language> {
    match text.trim() {
        "zh" => Some(Language::Zh),
        "en" => Some(Language::En),
        _ => None,
    }
}

/// 启动时调一次，在建菜单和托盘之前：界面还没挂上，先用上次记下的语言。
pub(crate) fn adopt_remembered_language() {
    if let Some(language) = language_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| parse_language(&text))
    {
        ui_language::set(language);
    }
}

/// 渲染层启动时和换语言时各调一次。只认得已经完整翻译的两种；别的值反序列化不过，保持现状。
/// 命令放在这里而不是 `ui_language`：换了语言要顺带重建菜单，`ui_language` 只管记住值。
pub(crate) fn app_ui_language_set<R: Runtime>(app: &AppHandle<R>, language: Language) -> bool {
    remember_language(language);
    ui_language::set(language);
    refresh_menu(app);
    refresh_tray(app);
    true
}

/// 和记着的不一样才落盘。落不了盘只影响下次登录时托盘的字，不值得让界面知道。
fn remember_language(language: Language) {
    let Some(path) = language_file() else {
        return;
    };
    let remembered = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| parse_language(&text));
    if remembered != Some(language) {
        let _ = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, language_name(language)));
    }
}

/// 「后台运行」把窗口藏进托盘（macOS 是菜单栏图标）：任务栏里不占位置，托盘里点一下就回来。
pub(crate) fn show_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    // 托盘只建一次，之后只切换显示。这里可能正跑在托盘自己的菜单回调里（退出… → 更多 → 后台），
    // Tauri 那时还攥着菜单回调表的锁；再 build 一个带 on_menu_event 的托盘会去抢同一把锁，界面就卡死。
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        return tray.set_visible(true);
    }
    let language = ui_language::current();
    let mandatory = mandatory_update_version();
    let menu = build_tray_menu(app, language, mandatory.as_deref())?;
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(tray_tooltip(language, mandatory.as_deref()))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_UPDATE | TRAY_OPEN => crate::focus_main_webview(app),
            TRAY_QUIT => crate::ask_how_to_close(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::focus_main_webview(tray.app_handle());
            }
        });
    #[cfg(target_os = "macos")]
    if mandatory.is_some() {
        tray = tray.title("●");
    }
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// 登录时带起来的那一次：不建窗口，只留托盘。托盘建不出来就把窗口建出来 ——
/// 既没有托盘又没有窗口，用户连退出的入口都没有。
pub(crate) fn start_in_tray<R: Runtime>(app: &AppHandle<R>) {
    match show_tray(app) {
        Ok(()) => log::info!("desktop_shell stage=started_in_tray"),
        Err(error) => {
            log::warn!("desktop_shell stage=login_tray_failed error={error}");
            let _ = show_main_window(app);
        }
    }
}

pub(crate) fn hide_tray<R: Runtime>(app: &AppHandle<R>) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_visible(false);
    }
}

/// 轻量后台里把窗口销毁时置位，由紧接着的那次 `ExitRequested` 消费掉（见 `take_window_release`）。
static RELEASING_WINDOW: AtomicBool = AtomicBool::new(false);

/// 销毁最后一个窗口后 Tauri 会请求退出；这次请求是不是轻量后台引起的。读一次就清掉。
pub(crate) fn take_window_release() -> bool {
    RELEASING_WINDOW.swap(false, Ordering::SeqCst)
}

/// 主窗口每次建出来都要做的设置：启动时一次，从轻量后台回来时再一次。
pub(crate) fn prepare_main_window<R: Runtime>(webview: &WebviewWindow<R>) -> tauri::Result<()> {
    crate::window_appearance::paint(webview)?;
    #[cfg(target_os = "linux")]
    crate::linux_renderer::reload_when_renderer_dies(webview);
    Ok(())
}

/// 按 tauri.conf.json 里的那份配置把主窗口重新建出来。
fn rebuild_main_window<R: Runtime>(app: &AppHandle<R>, focus: bool) -> Option<WebviewWindow<R>> {
    RELEASING_WINDOW.store(false, Ordering::SeqCst);
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")?
        .clone();
    let built = tauri::WebviewWindowBuilder::from_config(app, &config)
        .and_then(|builder| builder.focused(focus).build());
    match built {
        Ok(window) => {
            if let Err(error) = prepare_main_window(&window) {
                log::warn!("desktop_shell stage=prepare_window_failed error={error}");
            }
            log::info!("desktop_shell stage=window_rebuilt");
            Some(window)
        }
        Err(error) => {
            log::warn!("desktop_shell stage=window_rebuild_failed error={error}");
            None
        }
    }
}

/// 取主窗口；在轻量后台里被释放了就重建一个。
fn main_window<R: Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    app.get_webview_window("main")
        .or_else(|| rebuild_main_window(app, true))
}

/// 把主窗口拿到最前面（需要时先重建），然后收起托盘。
/// 重建失败时托盘留着：那是用户唯一的回来和退出入口。
pub(crate) fn show_main_window<R: Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    let window = main_window(app)?;
    hide_tray(app);
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    Some(window)
}

/// 收到 `yeschoy://` 深链时把主窗口带回前台；窗口在轻量后台被释放了则先重建再置前。
///
/// Windows/Linux 上拉起深链会走 single-instance 并自动调 `show_main_window`；
/// macOS 上 LaunchServices 直接把 AppleEvent 发给已运行的进程，不经 single-instance，
/// 所以这里显式置前（`set_focus` 会触发 `activateIgnoringOtherApps`），避免授权完成后
/// 客户端留在浏览器背后、用户以为网页一直卡在「正在打开桌面助手…」。
/// 返回真表示这次新建了窗口，界面还在加载，发给它的事件要等它就绪。
pub(crate) fn focus_or_restore_window<R: Runtime>(app: &AppHandle<R>) -> bool {
    if let Some(window) = app.get_webview_window("main") {
        hide_tray(app);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return false;
    }
    let Some(window) = rebuild_main_window(app, true) else {
        return false;
    };
    hide_tray(app);
    let _ = window.show();
    let _ = window.set_focus();
    true
}

/// 窗口收进托盘，界面整个释放，只留进程里的本地转发。
/// 托盘建不出来时退回最小化：没有托盘就没有回来的入口，不能把界面销毁。
pub(crate) fn release_to_tray<R: Runtime>(window: &Window<R>) -> Result<(), String> {
    if let Err(error) = show_tray(window.app_handle()) {
        log::warn!("desktop_shutdown stage=tray_failed error={error}");
        window.minimize().map_err(|_| "window_minimize_failed")?;
        return Ok(());
    }
    // 放到主线程队列里再销毁：这里可能正处在这个窗口自己的事件或 IPC 回调里。
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            RELEASING_WINDOW.store(true, Ordering::SeqCst);
            if target.destroy().is_err() {
                RELEASING_WINDOW.store(false, Ordering::SeqCst);
                log::warn!("desktop_shell stage=window_destroy_failed");
                let _ = target.hide();
            } else {
                log::info!("desktop_shell stage=lightweight_background");
            }
        })
        .map_err(|_| "window_release_failed".to_string())
}
/// 系统提示框的按钮文字跟着系统语言走：英文 Windows 上正文写「是/否」，按钮却是 Yes/No。
/// 在提示框出现的那一刻把三个按钮改成我们自己的字，正文就能照着按钮写。
#[cfg(target_os = "windows")]
pub(crate) mod labeled_message_box {
    use std::cell::RefCell;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, MessageBoxW, SetDlgItemTextW, SetWindowsHookExW, UnhookWindowsHookEx,
        HCBT_ACTIVATE, IDCANCEL, IDNO, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_YESNOCANCEL,
        MESSAGEBOX_RESULT, WH_CBT,
    };

    thread_local! {
        static LABELS: RefCell<Option<[HSTRING; 3]>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn relabel(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HCBT_ACTIVATE as i32 {
            let dialog = HWND(wparam.0 as *mut _);
            if let Some(labels) = LABELS.with(|labels| labels.borrow_mut().take()) {
                for (id, label) in [IDYES, IDNO, IDCANCEL].into_iter().zip(labels.iter()) {
                    // SAFETY: `dialog` is the message box being activated on this thread.
                    let _ = unsafe { SetDlgItemTextW(dialog, id.0, label) };
                }
            }
        }
        // SAFETY: forwarding the hook call unchanged.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// 是 / 否 / 取消 三个按钮依次换成 `labels`。
    pub(crate) fn ask(
        owner: Option<HWND>,
        title: &str,
        body: &str,
        labels: [&str; 3],
    ) -> MESSAGEBOX_RESULT {
        LABELS.with(|slot| *slot.borrow_mut() = Some(labels.map(HSTRING::from)));
        // SAFETY: a thread-local CBT hook, removed right after the modal call returns.
        let hook =
            unsafe { SetWindowsHookExW(WH_CBT, Some(relabel), None, GetCurrentThreadId()) }.ok();
        // SAFETY: plain modal message box owned by our window.
        let result = unsafe {
            MessageBoxW(
                owner,
                &HSTRING::from(body),
                &HSTRING::from(title),
                MB_YESNOCANCEL | MB_ICONQUESTION | MB_SETFOREGROUND,
            )
        };
        if let Some(hook) = hook {
            // SAFETY: `hook` was installed above and is still ours.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
        LABELS.with(|slot| slot.borrow_mut().take());
        result
    }
}

#[cfg(test)]
mod tests {
    /// Windows 不会替我们把窗口留在屏幕里：窗口比可用区域高的话，居中之后顶上那一条
    /// （我们自己画的最小化/关闭按钮和拖动区）和底下一条都在屏幕外面。14 寸 1080p 的
    /// 笔记本默认 150% 缩放，可用高度只有 672 左右，默认的 760 就放不下。
    /// `preventOverflow` 让 Tauri 建窗口时按可用区域缩小；最小高度不能比它还大。
    #[test]
    fn the_main_window_is_kept_inside_the_work_area() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        let window = &config["app"]["windows"][0];
        assert_eq!(window["label"], "main");
        assert_eq!(window["preventOverflow"], true);
        assert!(window["minHeight"].as_f64().expect("minHeight") <= 672.0);
    }

    #[test]
    fn menu_and_tray_builders_type_check() {
        // 真正的菜单要在 macOS、托盘要在 Windows 上看；这里只保证两边的代码都编得过。
        let _ = super::app_menu::<tauri::Wry>;
        let _ = super::show_tray::<tauri::Wry>;
        let _ = super::start_in_tray::<tauri::Wry>;
        let _ = super::refresh_tray::<tauri::Wry>;
        let _ = super::set_mandatory_update::<tauri::Wry>;
    }

    #[test]
    fn tray_mandatory_update_labels_follow_language() {
        use super::{tray_tooltip, tray_update_label, Language};
        assert_eq!(tray_tooltip(Language::Zh, None), "YesChoy");
        assert_eq!(tray_tooltip(Language::En, None), "YesChoy");
        assert_eq!(
            tray_tooltip(Language::Zh, Some("0.6.0")),
            "YesChoy — 必须更新至 v0.6.0"
        );
        assert_eq!(
            tray_tooltip(Language::En, Some("0.6.0")),
            "YesChoy — Required update: v0.6.0"
        );
        assert_eq!(
            tray_update_label(Language::Zh, "0.6.0"),
            "● 必须更新至 v0.6.0"
        );
        assert_eq!(
            tray_update_label(Language::En, "0.6.0"),
            "● Required update: v0.6.0"
        );
    }

    /// 落盘的语言只认我们自己写的两个词：文件被改坏了就当没记过，不猜。
    #[test]
    fn the_remembered_language_reads_back_as_written_and_nothing_else() {
        use super::{language_name, parse_language, Language};
        for language in [Language::Zh, Language::En] {
            assert_eq!(parse_language(language_name(language)), Some(language));
        }
        assert_eq!(parse_language("en\n"), Some(Language::En));
        for other in ["", "fr", "EN", "zh-CN"] {
            assert_eq!(parse_language(other), None, "{other:?}");
        }
    }
}
