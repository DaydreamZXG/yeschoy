//! 下载并安装官方 CLI 或桌面应用（来源白名单、SHA-256 / SHA-512 校验、安全解包与安装移交）。
//!
//! 引导链接和桌面应用身份规格一律问 `yeschoy_tools::tool_adapters`；会话纪元绑定问
//! `yeschoy_station::account_v2`。不认识 Tauri。

#[cfg(target_os = "macos")]
use yeschoy_platform::platform;
use yeschoy_platform::{shutdown_coordinator, storage};
use yeschoy_registry as tool_registry;
use yeschoy_station::account_v2;
use yeschoy_tools::tool_adapters;

pub mod app_installation;
