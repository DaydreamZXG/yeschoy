//! 适配器抽象：`ToolAdapter`、`PreparedChange`、`LocalRuntime` 与声明类型。
//!
//! 新增应用时只需在自己的适配器模块实现 `ToolAdapter`，并在 `tool_adapters::adapter`
//! 里加一个分支（编译器保证穷尽）。发现、启动、环境变量探测、后台转发管理、回滚、
//! 安装引导、厂商预设能力匹配都从这里读取声明，不再按字符串散落硬编码。

use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
};

use crate::{
    desktop_app_discovery_core::DesktopSpec, local_bridge::LocalBridgeRuntime,
    tool_credentials::ToolCredential, tool_registry::ToolId,
};

use super::{
    claude_code, claude_desktop, codex_desktop, common, dsh_web, recovery::ToolRecovery,
    terminal_launch::TerminalHandoff, AdapterFailure, ModelTransport,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 拼好、还没落盘的一组配置改动。
pub trait PreparedChange: Send + Sync {
    fn changes(&self) -> &[common::FileChange];

    /// 仅 Codex 使用：本次接入选中的供应商 ID（用于迁移历史记录）。
    fn codex_provider_id(&self) -> Option<&str> {
        None
    }

    fn commit(&mut self) -> Result<(), AdapterFailure>;
    fn rollback(&mut self) -> Result<(), AdapterFailure>;
    fn validate_existing(&self) -> Result<(), AdapterFailure>;
}

/// 拼配置时的统一输入，只在内存里计算，不碰盘。
pub struct PrepareInput<'a> {
    pub home: &'a Path,
    pub credential: &'a ToolCredential,
    pub transport: Option<ModelTransport>,
    pub codex_provider_hint: Option<&'a str>,
}

/// 由应用壳持有、并可在测试里独立构造的四个适配器运行时状态。
/// OpenCode / Cline / Hermes / OpenClaw 走各自桥的 `global()` 单例，不经过这里。
#[derive(Clone, Default)]
pub struct AdapterRuntimes {
    pub claude_code: claude_code::ClaudeCodeRuntimeState,
    pub claude_desktop: claude_desktop::ClaudeDesktopRuntimeState,
    pub codex: codex_desktop::CodexRuntimeState,
    pub dsh: dsh_web::DshRuntimeState,
}

impl AdapterRuntimes {
    pub fn handles(&self) -> RuntimeHandles<'_> {
        RuntimeHandles {
            claude_code: &self.claude_code,
            claude_desktop: &self.claude_desktop,
            codex: &self.codex,
            dsh: &self.dsh,
        }
    }
}

/// 传给接入、打开、回滚、停机的借用句柄集合。
#[derive(Clone, Copy)]
pub struct RuntimeHandles<'a> {
    pub claude_code: &'a claude_code::ClaudeCodeRuntimeState,
    pub claude_desktop: &'a claude_desktop::ClaudeDesktopRuntimeState,
    pub codex: &'a codex_desktop::CodexRuntimeState,
    pub dsh: &'a dsh_web::DshRuntimeState,
}

/// 适配器持有的后台运行进程或本机 HTTP 转发桥。
pub trait LocalRuntime: Sync {
    /// 固定的本机回环端口；不是 HTTP 转发桥（例如 DSH Web 子进程）返回 `None`。
    fn port(&self) -> Option<u16>;

    /// 启动恢复前是否必须等登录 shell 环境变量探测完（例如 `CODEX_HOME`、`HERMES_HOME`）。
    fn needs_shell_environment(&self) -> bool {
        false
    }

    /// 这份凭据实际是否需要保持后台运行。
    fn needed_for(&self, _credential: &ToolCredential) -> bool {
        true
    }

    /// 接入或「打开使用」前启动或原地热更新后台转发；没有常驻桥可预热时返回 `Ok(())`。
    fn start<'a>(
        &'a self,
        credential: &'a ToolCredential,
        handles: RuntimeHandles<'a>,
    ) -> BoxFuture<'a, Result<(), AdapterFailure>>;

    /// 断开或退出时停止后台转发 / 托管进程。
    fn stop<'a>(&'a self, handles: RuntimeHandles<'a>) -> BoxFuture<'a, ()>;

    /// 失败回滚时恢复到接入前的凭据；没有上一次凭据（或正在退出）就停掉。
    fn restore<'a>(
        &'a self,
        previous: Option<&'a ToolCredential>,
        handles: RuntimeHandles<'a>,
    ) -> BoxFuture<'a, Result<(), AdapterFailure>>;

    /// 应用启动时，如果本机设置仍然指向我们，就恢复后台转发。
    fn resume_if_configured<'a>(&'a self, handles: RuntimeHandles<'a>) -> BoxFuture<'a, ()>;
}

/// 复用 `LocalBridgeRuntime` 全局单例的四个桥（OpenCode / Cline / Hermes / OpenClaw）
/// 共用的 `LocalRuntime` 实现。
pub(crate) struct GlobalBridgeRuntime {
    pub(crate) port: u16,
    pub(crate) needs_shell: bool,
    pub(crate) bridge: fn() -> &'static LocalBridgeRuntime,
    pub(crate) resume: fn() -> BoxFuture<'static, ()>,
}

impl LocalRuntime for GlobalBridgeRuntime {
    fn port(&self) -> Option<u16> {
        Some(self.port)
    }

    fn needs_shell_environment(&self) -> bool {
        self.needs_shell
    }

    fn start<'a>(
        &'a self,
        credential: &'a ToolCredential,
        _handles: RuntimeHandles<'a>,
    ) -> BoxFuture<'a, Result<(), AdapterFailure>> {
        let credential = credential.clone();
        let bridge = (self.bridge)();
        Box::pin(async move {
            bridge
                .start(credential)
                .await
                .map(|_| ())
                .map_err(AdapterFailure::from)
        })
    }

    fn stop<'a>(&'a self, _handles: RuntimeHandles<'a>) -> BoxFuture<'a, ()> {
        let bridge = (self.bridge)();
        Box::pin(async move {
            bridge.stop().await;
        })
    }

    fn restore<'a>(
        &'a self,
        previous: Option<&'a ToolCredential>,
        _handles: RuntimeHandles<'a>,
    ) -> BoxFuture<'a, Result<(), AdapterFailure>> {
        let previous = previous.cloned();
        let bridge = (self.bridge)();
        Box::pin(async move {
            // 换不回去（端口被占）不算这次回滚失败：设置与密钥已还原，
            // 只保证桥里不留这次没成的线路。
            let restored = match previous {
                Some(previous) => bridge.start(previous).await.is_ok(),
                None => false,
            };
            if !restored {
                bridge.stop().await;
            }
            Ok(())
        })
    }

    fn resume_if_configured<'a>(&'a self, _handles: RuntimeHandles<'a>) -> BoxFuture<'a, ()> {
        (self.resume)()
    }
}

/// 接好以后怎么把应用交到用户手上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    /// 命令行工具在终端里打开。
    Terminal(TerminalHandoff),
    /// 启动桌面版（`desktop_launch::launch`）。
    DesktopApp,
    /// 桌面版优先；本机装的是命令行版时改在终端里打开（Codex）。
    DesktopOrTerminal(TerminalHandoff),
    /// 启动托管的本地网页进程（DSH Web）。
    DshWeb,
    /// 没在跑才打开；在跑的自己会重读配置。
    OpenUnlessRunning,
    /// 借助 Cursor++ 接入 Cursor：配置落盘后真正拉起本机 Cursor 桌面应用。
    CursorApp,
    /// 活在宿主编辑器里，自己会重读配置；接好就行，不替用户开。
    Nothing,
}

/// 按平台和架构区分的直接安装包地址。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformPackage {
    pub os: &'static str,
    /// `None` 表示该系统任意架构都用这个链接。
    pub arch: Option<&'static str>,
    pub url: &'static str,
}

/// 官方安装引导链接：优先匹配平台直链，找不到则回退到官方下载页 `hub`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallGuide {
    pub packages: &'static [PlatformPackage],
    pub hub: &'static str,
}

impl InstallGuide {
    pub const fn hub(hub: &'static str) -> Self {
        Self { packages: &[], hub }
    }

    pub fn url_for(&self, os: &str, arch: &str) -> &'static str {
        self.packages
            .iter()
            .find(|pkg| pkg.os == os && pkg.arch.is_none_or(|expected| expected == arch))
            .map_or(self.hub, |pkg| pkg.url)
    }
}

/// 每个可接入应用的完整声明与操作入口。
pub trait ToolAdapter: Sync {
    fn id(&self) -> ToolId;

    /// 只在内存里算出按型号名单要写的配置改动，不碰盘。
    fn prepare(&self, input: &PrepareInput<'_>) -> Result<Box<dyn PreparedChange>, AdapterFailure>;

    /// 老版本留下的单型号凭据（没有型号名单）的只读校验入口。
    /// 只有曾经发过单型号格式的应用需要覆写；新应用直接复用 `prepare`。
    fn prepare_legacy(
        &self,
        home: &Path,
        credential: &ToolCredential,
    ) -> Result<Box<dyn PreparedChange>, AdapterFailure> {
        self.prepare(&PrepareInput {
            home,
            credential,
            transport: None,
            codex_provider_hint: None,
        })
    }

    /// 还原规则；`ToolRecovery` 的方法全带默认实现。
    fn recovery(&self) -> &'static dyn ToolRecovery;

    /// 本地转发或托管进程；没有后台运行时的返回 `None`。
    fn runtime(&self) -> Option<&'static dyn LocalRuntime> {
        None
    }

    /// 桌面应用的检测、重载和启动声明；非桌面应用返回 `None`。
    fn desktop(&self) -> Option<&'static DesktopSpec> {
        None
    }

    /// 接好以后怎么交给用户。
    fn handoff(&self) -> Handoff;

    /// 适配器会读的环境变量（自动进入登录 shell 探测与恢复测试跳过表）。
    fn env_vars(&self) -> &'static [&'static str] {
        &[]
    }

    /// 还原记录出现之前的旧接入文件；新应用用默认的空列表。
    fn legacy_paths(&self, _home: &Path) -> Result<Vec<PathBuf>, AdapterFailure> {
        Ok(Vec::new())
    }

    /// 官方下载引导链接；YesChoy 不负责安装的应用（如 Cursor++）返回 `None`。
    fn install_guide(&self) -> Option<&'static InstallGuide> {
        None
    }

    /// 能否为需要固定会话请求头的厂商（如 OpenCode Go）带上该头。
    /// 经本机 HTTP 转发桥的应用默认由桥补上；直连应用只有自己写进配置的才覆写为 `true`（如 Pi）。
    fn supports_session_header(&self) -> bool {
        self.runtime()
            .is_some_and(|runtime| runtime.port().is_some())
    }
}
