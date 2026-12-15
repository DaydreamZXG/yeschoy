//! 加密的原配置备份、三方合并还原与启动时跟随客户端位置和型号目录更新配置。
//!
//! 引擎不认识任何具体应用：应用专属的还原规则一律经 `yeschoy_tools::tool_adapters::recovery`
//! 问适配器。也不认识站点层、接入事务或 Tauri。

#![allow(clippy::result_unit_err)]

#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!("yeschoy-recovery 的 test-support 只给测试用，发布构建不能打开");

#[cfg(all(test, unix))]
use yeschoy_bridges::claude_bridge;
#[cfg(test)]
use yeschoy_bridges::{openclaw_bridge, opencode_bridge};
use yeschoy_catalog::provider_presets;
use yeschoy_credentials::tool_credentials;
use yeschoy_platform::{legacy, platform};
use yeschoy_registry as tool_registry;
use yeschoy_tools::tool_adapters;

pub mod connection_recovery;
