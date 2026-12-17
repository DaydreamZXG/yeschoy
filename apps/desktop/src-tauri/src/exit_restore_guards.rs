//! 应用壳侧的退出还原源码守卫。
//!
//! 这些断言要读应用壳自己的 `lib.rs`、`app_update.rs`、`commands/app.rs` 以及跨 crate 的
//! 全部退出链路源文件，因此留在应用壳 crate；领域的退出还原逻辑与单元测试在
//! `yeschoy-activation::exit_restore`。

/// 从 `marker` 开始截取整个函数体：按括号配对找到配平的右括号。
///
/// 守卫要锚定单个函数，不能靠「下一个函数恰好排在它后面」来划界 —— 函数
/// 换个顺序、邻居改个名字，邻接截取就静默截错甚至变绿灯。括号配不上就
/// panic：守卫失效必须巨响。
fn function_body<'a>(source: &'a str, marker: &str) -> &'a str {
    let start = source
        .find(marker)
        .unwrap_or_else(|| panic!("source guard marker not found: {marker}"));
    let rest = &source[start..];
    let open = rest
        .find('{')
        .unwrap_or_else(|| panic!("source guard found no body: {marker}"));
    let mut depth = 0usize;
    for (offset, byte) in rest.bytes().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..=offset];
                }
            }
            _ => {}
        }
    }
    panic!("source guard found unbalanced braces: {marker}");
}

#[test]
fn exit_restore_updater_and_native_windows_entries_remain_distinct() {
    let lib = include_str!("lib.rs");
    let drain = function_body(lib, "pub(crate) async fn drain_desktop_runtimes");
    assert!(!drain.contains("restore_connection"));
    assert!(drain.contains("stop_registered"));
    let updater = include_str!("app_update.rs");
    assert!(updater.contains("drain_desktop_runtimes(app).await"));
    assert!(!updater.contains("begin_user_shutdown"));
    assert!(lib.contains("begin_user_shutdown(window.app_handle().clone(), true)"));
    let quit_command = include_str!("commands/app.rs");
    assert!(quit_command.contains("begin_user_shutdown(app, restore_settings.unwrap_or(false))"));
    let lifecycle =
        include_str!("../../../../crates/yeschoy-tools/src/tool_adapters/desktop_lifecycle.rs");
    let normal = function_body(lifecycle, "pub async fn quit_for_exit_restore");
    assert!(!normal.contains("blocking_force_quit("));
    assert!(normal.contains("blocking_normal_quit"));
}

/// 关窗口（macOS 左上角的红色按钮、⌘W，Windows 的关闭按钮、Alt+F4）进轻量后台：
/// 界面释放，托盘出来，本地转发照常在线。它不是退出，也不问设置怎么办 ——
/// 只有上一次还原失败、用户还欠一个回答时才问。
#[test]
fn closing_the_window_releases_it_to_the_lightweight_background() {
    let lib = include_str!("lib.rs");
    let handler = function_body(lib, ".on_window_event(|window, event|");
    assert!(handler.contains("WindowEvent::CloseRequested"));
    assert!(handler.contains("api.prevent_close();"));
    // 提问只出现在「正在退出」那一支里，而且在进后台之前就 return 了。
    let (before, otherwise) = handler
        .split_once("if shutdown().is_shutting_down()")
        .expect("the close handler distinguishes a shutdown in progress");
    assert!(!before.contains("request_close_choice"));
    let background = otherwise
        .rfind("background_desktop_window(window)")
        .expect("closing the window goes to the lightweight background");
    assert!(otherwise[..background].contains("return;"));
    assert!(!otherwise[background..].contains("request_close_choice"));
    for quits in ["begin_user_shutdown", "app.exit(", "restore_connection"] {
        assert!(!handler.contains(quits), "{quits}");
    }
    // 进后台就是把窗口交给托盘，别的什么都不动。
    let background = function_body(lib, "pub(crate) fn background_desktop_window");
    assert!(background.contains("native_shell::release_to_tray(window)"));
}

#[test]
fn exit_restore_fixture_binary_matches_current_sources() {
    // The isolated verifier may run this already-built test executable.
    // Fail closed if any source participating in the exit path changed
    // since compilation; do not substitute an old green test binary.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (name, compiled) in [
        (
            "../../../../crates/yeschoy-activation/src/exit_restore.rs",
            include_str!("../../../../crates/yeschoy-activation/src/exit_restore.rs"),
        ),
        ("lib.rs", include_str!("lib.rs")),
        ("commands/app.rs", include_str!("commands/app.rs")),
        (
            "../../../../crates/yeschoy-activation/src/tool_activation.rs",
            include_str!("../../../../crates/yeschoy-activation/src/tool_activation.rs"),
        ),
        (
            "../../../../crates/yeschoy-activation/src/tool_activation/configure.rs",
            include_str!("../../../../crates/yeschoy-activation/src/tool_activation/configure.rs"),
        ),
        (
            "../../../../crates/yeschoy-activation/src/tool_activation/connections.rs",
            include_str!(
                "../../../../crates/yeschoy-activation/src/tool_activation/connections.rs"
            ),
        ),
        (
            "../../../../crates/yeschoy-activation/src/tool_activation/models.rs",
            include_str!("../../../../crates/yeschoy-activation/src/tool_activation/models.rs"),
        ),
        (
            "../../../../crates/yeschoy-activation/src/tool_activation/tokens.rs",
            include_str!("../../../../crates/yeschoy-activation/src/tool_activation/tokens.rs"),
        ),
        (
            "../../../../crates/yeschoy-recovery/src/connection_recovery.rs",
            include_str!("../../../../crates/yeschoy-recovery/src/connection_recovery.rs"),
        ),
        (
            "../../../../crates/yeschoy-recovery/src/connection_recovery/merge.rs",
            include_str!("../../../../crates/yeschoy-recovery/src/connection_recovery/merge.rs"),
        ),
        (
            "../../../../crates/yeschoy-recovery/src/connection_recovery/follow.rs",
            include_str!("../../../../crates/yeschoy-recovery/src/connection_recovery/follow.rs"),
        ),
        (
            "../../../../crates/yeschoy-credentials/src/tool_credentials.rs",
            include_str!("../../../../crates/yeschoy-credentials/src/tool_credentials.rs"),
        ),
        (
            "../../../../crates/yeschoy-platform/src/shutdown_coordinator.rs",
            include_str!("../../../../crates/yeschoy-platform/src/shutdown_coordinator.rs"),
        ),
        ("app_update.rs", include_str!("app_update.rs")),
        (
            "../../../../crates/yeschoy-tools/src/tool_adapters/desktop_lifecycle.rs",
            include_str!("../../../../crates/yeschoy-tools/src/tool_adapters/desktop_lifecycle.rs"),
        ),
    ] {
        assert_eq!(
            std::fs::read_to_string(root.join(name)).unwrap(),
            compiled,
            "{name}"
        );
    }
}
