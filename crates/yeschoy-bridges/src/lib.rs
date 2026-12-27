//! 本地转发：每个接入的应用一座桥，把它的请求转给站点。共用的骨架（监听、优雅停机、
//! 换凭据不打断在途请求、转发步骤）在 `local_bridge`；`proxy/` 是从 CC Switch 逐字节
//! 拷贝的协议转换，私有，只有 `codex_responses_bridge` 和 `claude_bridge::chat` 能碰。
//!
//! 不认识站点层：发往站点的请求要贴的设备凭据经 `local_bridge::upstream::UpstreamAuth`
//! 注入。也不认识适配器：起停哪座桥、写什么配置是适配器层的事。

#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!("yeschoy-bridges 的 test-support 只给测试用，发布构建不能打开");

// crate 里其余代码照旧写 `crate::tool_credentials::…`，和搬出来之前一样。
use yeschoy_catalog::{provider_presets, tool_model_profile};
use yeschoy_credentials::tool_credentials;
use yeschoy_net as net_route;
use yeschoy_platform::protocol_cache;

/// 应用的版本号（不是本 crate 的 `0.0.0`），由 build.rs 从应用壳的 Cargo.toml 读出。
pub const CLIENT_VERSION: &str = env!("YESCHOY_CLIENT_VERSION");

pub mod claude_bridge;
pub mod cline_bridge;
pub mod codex_responses_bridge;
pub mod hermes_bridge;
pub mod image_mcp;
pub mod local_bridge;
pub mod openclaw_bridge;
pub mod opencode_bridge;
mod token_estimate;

// 原样拷贝的上游代码和它的数据结构：不导出，别的 crate 用不到。
mod provider;
mod proxy;
