//! 判断一条路径是不是落在 macOS 应用包的内部组件里（`X.app/Contents/MacOS` 之类）。
//! 找 CLI 时，应用包里附带的可执行文件不算用户装的那份。
use std::path::Path;

pub(crate) fn is_app_component(path: &Path) -> bool {
    let parts: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    parts.windows(3).any(|parts| {
        parts[0].to_ascii_lowercase().ends_with(".app")
            && parts[1] == "Contents"
            && matches!(
                parts[2].as_ref(),
                "Resources" | "MacOS" | "Frameworks" | "Helpers"
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bundle_internals_count_as_app_components() {
        for inside in [
            "/Applications/ChatGPT.app/Contents/Resources/codex",
            "/Applications/A.APP/Contents/MacOS/codex",
            "/x/B.app/Contents/Frameworks/y",
            "/x/B.app/Contents/Helpers/y",
        ] {
            assert!(is_app_component(Path::new(inside)), "{inside}");
        }
        for outside in [
            "/project.app/bin/codex",
            "/Applications/ChatGPT.app/Contents/Info.plist",
            "/usr/local/bin/codex",
            "",
        ] {
            assert!(!is_app_component(Path::new(outside)), "{outside}");
        }
    }
}
