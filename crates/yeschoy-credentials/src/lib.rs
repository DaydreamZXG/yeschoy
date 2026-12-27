//! 每个接入应用的凭据：分块存进系统钥匙串，外加给其他应用取密钥的 credential-helper
//! 命令行（入口仍在应用壳的 `main.rs`）。只认识注册表和平台层。

#[cfg(test)]
use yeschoy_platform::shutdown_coordinator;
use yeschoy_platform::{legacy, origin_rules, platform};
use yeschoy_registry as tool_registry;

pub mod image_mcp_credentials;
pub mod tool_credentials;
