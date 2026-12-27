//! 接入编排层：一键接入事务（令牌签发、协议探测、先记日志再写文件、失败闭环回滚）、
//! 连接列表与一键还原、打开已接应用、Claude/Codex 既有状态接管，以及退出还原编排。
//!
//! 进度事件经 `yeschoy_platform::events::EventSink` 注入，不认识 Tauri；窗口事件与
//! 命令注册留在应用壳 `yeschoy-desktop`。

#![allow(clippy::result_unit_err)]

use yeschoy_bridges::claude_bridge;
#[cfg(test)]
use yeschoy_bridges::{local_bridge, opencode_bridge};
use yeschoy_catalog::provider_presets;
use yeschoy_credentials::tool_credentials;
use yeschoy_install::app_installation;
use yeschoy_net as net_route;
use yeschoy_platform::{events, legacy, platform, protocol_cache, shutdown_coordinator};
use yeschoy_recovery::connection_recovery;
use yeschoy_registry as tool_registry;
use yeschoy_station::{
    account_v2, connectivity_core, probe_marks, request_diagnostics, station_probe,
};
use yeschoy_tools::{tool_adapters, tool_discovery};

pub mod claude_login_takeover;
mod codex_history_takeover;
pub mod exit_restore;
pub mod image_mcp_activation;
/// 进程内接入、还原、生图 MCP 写入与启动恢复共用的互斥锁。
pub static ACTIVATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub mod open_connection;
pub mod tool_activation;
