//! 主窗口的底色，跟着界面的深浅走。
//!
//! 界面有深色和浅色两种（渲染层 `platform/theme/theme.ts`）。WebView 还没画出来的那一下
//! （刚启动、从轻量后台重建）和拖动窗口边缘时新露出来的那一条，看到的都是窗口自己的底色；
//! 底色和界面不是同一种，就会闪一下。所以渲染层每次涂色都告诉这里一声，这里涂上并记下：
//! 进程里记一份给重建窗口用，`state/` 下落一个小文件给下次启动的第一帧用。
//!
//! 只涂窗口底色，从不改系统外观：「跟随系统」靠渲染层的 matchMedia 盯着真实的系统设置。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::Deserialize;
use tauri::{window::Color, AppHandle, Manager, Runtime, WebviewWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Palette {
    Dark,
    Light,
}

impl Palette {
    fn color(self) -> Color {
        match self {
            Self::Dark => Color(4, 8, 28, 255),
            Self::Light => Color(244, 246, 250, 255),
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Dark => DARK,
            Self::Light => LIGHT,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// 读落盘的那个文件。认不出来就当深色：深色是一直以来的样子。
    fn parse(text: &str) -> Self {
        match text.trim() {
            "light" => Self::Light,
            _ => Self::Dark,
        }
    }
}

const UNKNOWN: u8 = 0;
const DARK: u8 = 1;
const LIGHT: u8 = 2;
static CURRENT: AtomicU8 = AtomicU8::new(UNKNOWN);

const PALETTE_FILE: &str = "window-palette";

fn palette_file() -> Option<PathBuf> {
    crate::storage::state_dir().map(|directory| directory.join(PALETTE_FILE))
}

/// 这次进程里记下的；还没记过（刚启动）就读上次落盘的。
fn remembered() -> Palette {
    match CURRENT.load(Ordering::Relaxed) {
        DARK => Palette::Dark,
        LIGHT => Palette::Light,
        _ => {
            let palette = palette_file()
                .and_then(|path| std::fs::read_to_string(path).ok())
                .map_or(Palette::Dark, |text| Palette::parse(&text));
            CURRENT.store(palette.code(), Ordering::Relaxed);
            palette
        }
    }
}

/// 每次建出主窗口都要调一次：启动时一次，从轻量后台重建时再一次。
pub fn paint<R: Runtime>(webview: &WebviewWindow<R>) -> tauri::Result<()> {
    let window = webview.as_ref().window();
    window.set_background_color(Some(remembered().color()))
}

/// 渲染层换了外观：记下、变了才落盘，再给主窗口涂上。涂上了回 true。
pub(crate) fn app_ui_theme_set<R: Runtime>(app: &AppHandle<R>, palette: Palette) -> bool {
    if remembered() != palette {
        CURRENT.store(palette.code(), Ordering::Relaxed);
        // 落不了盘只影响下次启动的第一帧，不值得让界面知道。
        if let Some(path) = palette_file() {
            let _ = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, palette.name()));
        }
    }
    app.get_webview_window("main").is_some_and(|webview| {
        webview
            .as_ref()
            .window()
            .set_background_color(Some(palette.color()))
            .is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_palettes_deserialize() {
        assert_eq!(
            serde_json::from_str::<Palette>("\"light\"").unwrap(),
            Palette::Light
        );
        assert_eq!(
            serde_json::from_str::<Palette>("\"dark\"").unwrap(),
            Palette::Dark
        );
        assert!(serde_json::from_str::<Palette>("\"system\"").is_err());
        assert!(serde_json::from_str::<Palette>("\"Light\"").is_err());
    }

    #[test]
    fn the_saved_file_reads_back_and_anything_else_is_dark() {
        for palette in [Palette::Dark, Palette::Light] {
            assert_eq!(Palette::parse(palette.name()), palette);
            assert_eq!(Palette::parse(&format!("{}\n", palette.name())), palette);
        }
        assert_eq!(Palette::parse(""), Palette::Dark);
        assert_eq!(Palette::parse("LIGHT"), Palette::Dark);
        assert_eq!(Palette::parse("system"), Palette::Dark);
    }
}
