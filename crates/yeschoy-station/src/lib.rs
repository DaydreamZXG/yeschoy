//! 站点层：站点账户与会话、一键连接、站点信任、余额用量、连通诊断，以及站点签发给
//! 本设备的凭据。不认识任何接入的应用、本地转发或还原逻辑，也不认识 Tauri：要发给
//! 界面的进度经 `yeschoy_platform::events::EventSink` 注入。

// 项目的做法是用 `Result<_, ()>` 丢掉错误细节（防止信息经错误泄露），跨 crate
// 导出之后 clippy 会要求换成错误类型；这里保持原来的写法。
#![allow(clippy::result_unit_err)]

// 测试替身一旦进了发布构建，设备凭据就再也读不到钥匙串里存的那份。
#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!("yeschoy-station 的 test-support 只给测试用，发布构建不能打开");

// crate 里其余代码照旧写 `crate::legacy::…`，和搬出来之前一样。
use yeschoy_catalog::provider_presets;
use yeschoy_net as net_route;
use yeschoy_platform::{events, legacy, origin_rules, platform, shutdown_coordinator, ui_language};
use yeschoy_registry as tool_registry;

pub mod account_finance;
pub mod account_v2;
pub mod connectivity;
pub mod connectivity_core;
// Client-first OAuth preparation. Deliberately dormant until the server and
// local-bridge bearer/billing contract are deployed and integration-tested.
pub mod oauth_pkce;
pub mod probe_marks;
pub mod request_diagnostics;
pub mod station_connect;
pub mod station_connect_exchange;
pub mod station_connect_loopback;
pub mod station_probe;
pub mod station_trust;
pub mod upstream_auth;

/// 发给站点的客户端版本：应用的版本号，由 build.rs 从应用壳的 Cargo.toml 读出。
pub const CLIENT_VERSION: &str = env!("YESCHOY_CLIENT_VERSION");
