//! 适配器与本机检测：每个接入的应用一份适配器（写配置、还原规则、起停自己的转发、
//! 交给用户），加上只读的本机应用检测（CLI、桌面应用、用户手动指定的位置、登录 shell
//! 的环境变量）。
//!
//! crate 内自下而上：`common`（文件事务、进程工具）→ `shell_environment`、
//! `manual_store`、各 `*_core` → `tool_discovery`、`desktop_app_discovery`、
//! `manual_locations` → `tool_adapters`。下层不引用上层，模块之间没有环。
//!
//! 不认识站点层，也不认识接入事务：签发令牌、写日志、回滚的编排在 activation 层。

// 项目的做法是用 `Result<_, ()>` 丢掉错误细节（防止信息经错误泄露），跨 crate
// 导出之后 clippy 会要求换成错误类型；这里保持原来的写法。
#![allow(clippy::result_unit_err)]

#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!("yeschoy-tools 的 test-support 只给测试用，发布构建不能打开");

// crate 里其余代码照旧写 `crate::legacy::…`，和搬出来之前一样。
use yeschoy_bridges::{
    claude_bridge, cline_bridge, codex_responses_bridge, hermes_bridge, local_bridge,
    openclaw_bridge, opencode_bridge,
};
use yeschoy_catalog::{provider_presets, tool_model_profile};
use yeschoy_credentials::tool_credentials;
use yeschoy_platform::{legacy, platform, storage, ui_language};
use yeschoy_registry as tool_registry;

pub mod common;
pub mod desktop_app_discovery;
pub mod desktop_app_discovery_core;
pub mod image_mcp_configs;
pub mod manual_locations;
mod manual_store;
mod shell_environment;
pub mod tool_adapters;
pub mod tool_discovery;
mod tool_discovery_core;
mod tool_selection_core;
mod windows_cli_locations;
