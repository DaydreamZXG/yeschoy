//! 注册给界面的 Tauri 命令，按领域分文件。命令只做三件事：从 Tauri state 取出领域
//! 对象、调领域函数、把结果原样返回；规则都在领域模块里，领域模块不认识 Tauri。
//!
//! 命令名一律 `<领域>_<对象>_<动作>`，Rust 函数名就是命令名
//! （docs/architecture/12-open-source-restructure.md 12.7）。下面的清单是全部命令，
//! `ipc_contract.rs` 拿它和 `contracts/ipc-commands.golden.json` 逐条对齐。

mod account;
mod activation;
mod app;
mod catalog;
mod connection;
mod diagnostics;
mod discovery;
mod feedback;
mod image_mcp;
mod install;
mod localization;
mod location;
mod provider;
mod station;
mod update;

pub(crate) fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        account::account_announcement_follow,
        account::account_announcements_read,
        account::account_authorization_begin,
        account::account_authorization_cancel,
        account::account_authorization_open,
        account::account_authorization_poll,
        account::account_inspect,
        account::account_key_connect,
        account::account_logout,
        account::account_reward_claim,
        account::account_rewards_read,
        account::account_session_read,
        account::account_wallet_open,
        activation::activation_cancel,
        activation::activation_configure,
        activation::activation_targets_scan,
        app::app_background,
        app::app_clipboard_write,
        app::app_data_purge,
        app::app_exit_prompt_dismiss,
        app::app_exit_state_read,
        app::app_login_launch_read,
        app::app_login_launch_set,
        app::app_quit,
        app::app_ui_language_set,
        app::app_ui_theme_set,
        catalog::catalog_refresh,
        connection::connection_manage,
        connection::connection_open,
        diagnostics::diagnostics_connectivity_check,
        diagnostics::diagnostics_fault_record,
        diagnostics::diagnostics_report_read,
        discovery::discovery_desktop_apps_scan,
        discovery::discovery_tools_scan,
        feedback::feedback_open,
        feedback::feedback_submit,
        image_mcp::image_mcp_configure,
        image_mcp::image_mcp_disconnect,
        image_mcp::image_mcp_status_get,
        install::install_manage,
        localization::localization_manage,
        location::location_clear,
        location::location_pick,
        provider::provider_key_page_open,
        provider::provider_presets_read,
        station::station_connect_page_open,
        station::station_loopback_capabilities_read,
        station::station_loopback_oauth_begin,
        station::station_loopback_oauth_cancel,
        station::station_origin_confirm,
        station::station_origin_trust,
        station::station_probe,
        update::update_manage
    ]
}
