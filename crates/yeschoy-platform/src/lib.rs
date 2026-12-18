//! 平台原语：用户主目录、数据目录、钥匙串、日志与排障摘要、界面语言、关闭协调、
//! 登录项、站点地址的硬规则。只和操作系统打交道，不认识任何站点、应用或转发。

// 内存钥匙串之类的替身一旦进了发布构建，读写密钥就会悄悄落到内存里。
#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!("yeschoy-platform 的 test-support 只给测试用，发布构建不能打开");

pub mod events;
pub mod legacy;
pub mod log_digest;
pub mod logging;
pub mod login_item;
pub mod origin_rules;
pub mod platform;
pub mod protocol_cache;
pub mod shutdown_coordinator;
pub mod storage;
pub mod ui_language;
