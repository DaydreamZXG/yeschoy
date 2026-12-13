//! 注册给界面的 Tauri 命令。命令只做三件事：从 Tauri state 取出领域对象、调领域
//! 函数、把结果原样返回；规则都在领域 crate 里。
//!
//! 命令正在一批批搬到这里（docs/architecture/12-open-source-restructure.md 12.4），
//! 还没搬的仍在各自的模块里。

pub(crate) mod provider;
