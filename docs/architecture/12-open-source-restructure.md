# 12 开源分层重组与架构现状

> 状态：**现状文档（已实施，R0–R9 全部完成）**，位于分支 `refactor/open-source-layout`。决策记录是 [ADR-0008](adr/0008-workspace-crates-for-open-source.md)，它取代 [ADR-0002](adr/0002-modular-monolith-single-crate.md)。
> 重组前的单 crate 架构快照见 [11 重构后的架构现状（重组前）](11-architecture-after-refactor.md)（基线 `main@e259630`）。设计目标、实施偏差与 R0–R9 实测验收数字均记录在本章，找代码请搜符号名。
> 约束全部落地：Cargo workspace 11 个领域 crate（零 `tauri` 依赖）+ 应用壳；`ToolAdapter` trait 与 `Box<dyn PreparedChange>`；前端按 `app/features/domain/platform/shared/styles` 分层与 `pnpm gen:registry` 自动生成清单；IPC 命令统一为 `<领域>_<对象>_<动作>`；用户可见行为与磁盘数据、`proxy/` 原样、安全不变量与全部现有守卫均保持不变。

## 12.1 目标与不做的事

**目标**

1. **目录即分层。** 打开仓库就能看出分几层、谁依赖谁；越界引用由编译器拒绝，不靠脚本和评审。
2. **领域与框架分离。** 领域 crate 不依赖 Tauri；应用壳只做适配：注册命令、管理窗口、把领域事件转成 Tauri 事件。
3. **新增应用只碰一处。** 注册表加一行，写一个适配器文件；编译器查不出来的手改点降到 0。
4. **前端同样分层**：app、features、domain、platform，导入方向由测试守。
5. **文档面向外部贡献者**：README、CONTRIBUTING、ARCHITECTURE、`adding-a-tool.md` 跟新结构一致。

**不做**

- 不改用户可见的行为：可执行文件名 `yeschoy-desktop`（用户配置里写的 `credential-helper` 命令路径依赖它）、bundle 标识、`~/.yeschoy`、钥匙串服务名、`.sealed` 格式、端口 15728 到 15735、写进第三方配置的内容、`localStorage` 的 `kaifan.*` 键。
- 不改 `proxy/` 的任何字节，`provider.rs` 字段继续和上游一致。
- 不做运行时插件、动态加载，不引入新的状态库、IPC 代码生成框架或 zod。
- 不新增 crates.io 依赖，`--locked --offline` 保持可用。
- 不顺手修产品缺陷。重组期间发现的问题记下来，单独提 PR。

## 12.2 仓库布局

```text
Cargo.toml                    workspace 根：members、[workspace.dependencies]、[workspace.lints]
Cargo.lock                    从 src-tauri/ 移来，锁定版本不变
package.json  pnpm-lock.yaml  仍是单个前端包（不拆 pnpm workspace，避免 lockfile 大改）
rust-toolchain.toml  .node-version
apps/
  desktop/
    ui/                       React 渲染进程（原 src/，Vite root）
    src-tauri/                应用壳 crate yeschoy-desktop：main.rs、lib.rs、commands/、shell/
                              tauri.conf.json 及 overlay、capabilities/、icons/、windows/、wix/
                              community-updater.pub、update-channels.json、build.rs
crates/
  yeschoy-registry/  yeschoy-platform/  yeschoy-net/  yeschoy-catalog/
  yeschoy-station/   yeschoy-credentials/  yeschoy-bridges/  yeschoy-tools/
  yeschoy-recovery/  yeschoy-install/  yeschoy-activation/
web/
  site/                       yeschoy.app 静态站（原 public/）
  connect/                    站点「一键连接」嵌入脚本源码（构建到 web/site/connect.js）
  download/                   下载嵌入脚本源码（构建到 web/site/download.js）
contracts/                    位置不变；新增 fixtures/account/（原 src/account/fixtures/）
deploy/  scripts/  docs/  tools/station-connect-mock/   位置不变
tests/                        Vitest setup 与 msw（位置不变，路径配置跟着改）
```

几点取舍：

- **workspace 根放在仓库根目录**，不放在 `apps/desktop/src-tauri`。`tools/station-connect-mock` 以后也可以并进来（本章不做）。
- **`target/` 跟着移到仓库根**。CI 的缓存键、`.gitignore`、`build-local.mjs` 里找产物的路径一起改。
- **`src/account/fixtures/` 搬到 `contracts/fixtures/account/`**。它现在由 Rust 测试经 `CARGO_MANIFEST_DIR` 读取，属于跨语言契约，应该和其他 fixture 放在一起。
- **前端不拆成多个 npm 包**。分层靠目录和 `importDirection.test.ts`，和 Rust 那边「编译器强制」相比弱一档，但前端只有约 1.6 万行，多包的成本不值。

## 12.3 Rust crate 与依赖

### crate 清单与模块归属

左列是 [11 · 11.3](11-architecture-after-refactor.md#113-后端分层) 的层。60 个顶层模块全部有去处。

| crate | 原模块 | 说明 |
|---|---|---|
| `yeschoy-registry` | `tool_registry` | 纯数据：`ToolId`、`TOOLS`、`Install` 等。不依赖任何 crate |
| `yeschoy-platform` | `legacy`、`logging`、`platform`、`shutdown_coordinator`、`storage`、`ui_language` | 数据目录、钥匙串、日志、关闭协调；新增注入用的 trait（12.4） |
| `yeschoy-net` | `net_route` | 系统代理、线路切换、不重发 |
| `yeschoy-catalog` | `model_catalog`、`provider_presets`、`tool_model_profile` | 型号目录与预设 |
| `yeschoy-station` | `account_v2`（含 `key_session`）、`account_finance`、`connectivity`（含 `_core`）、`oauth_pkce`、`probe_marks`、`request_diagnostics`、`station_connect`（含 `_exchange`、`_loopback`）、`station_origin`、`station_probe`、`station_trust`、`upstream_auth` | 站点账户、连接、信任、诊断。层内的 4 模块环整体在这个 crate 里 |
| `yeschoy-credentials` | `tool_credentials` | 钥匙串凭据、credential-helper 的逻辑（入口仍在 `main.rs`） |
| `yeschoy-bridges` | `local_bridge`、`claude_bridge`（含 `chat`）、`cline_bridge`、`codex_bridge`、`codex_responses_bridge`、`hermes_bridge`、`openclaw_bridge`、`opencode_bridge`、`token_estimate`、`proxy`、`provider` | 本地转发。`proxy/` 原样作为本 crate 的私有模块；`codex_bridge` 只剩的 `secure_equal` 并进 `local_bridge` |
| `yeschoy-tools` | `tool_adapters`、`desktop_app_discovery`（含 `_core`）、`manual_locations`、`shell_environment`、`tool_discovery`（含 `_core`）、`tool_selection_core`、`windows_cli_locations` | 适配器与本机检测；`ToolAdapter` trait 定义在这里（12.5）。层内的 5 模块环在 R6 拆掉 |
| `yeschoy-recovery` | `connection_recovery` | 加密备份、三方合并、启动跟随 |
| `yeschoy-install` | `app_installation` | 下载安装、SHA-256 校验 |
| `yeschoy-activation` | `tool_activation`（含 `pasted_key`）、`open_connection`、`claude_login_takeover`、`codex_history_takeover`、`exit_restore` 的领域部分 | 接入事务、打开使用、接管、退出还原的编排 |
| 应用壳 `yeschoy-desktop` | `lib.rs`、`main.rs`、`app_update`、`data_purge`、`feedback`、`native_shell`、`update_channel`、`window_appearance`、`linux_renderer`、`ipc_contract`、`exit_restore` 的接线部分 | 外加新的 `commands/`（全部 Tauri 命令）。可执行文件名、lib 名不变 |

三处 `#[path]` 挂载随搬迁消失：文件直接放进所属模块的目录（`account_v2/key_session.rs`、`tool_activation/pasted_key.rs`、`claude_bridge/chat.rs`）。

`window_appearance`、`linux_renderer`、`native_shell` 在 11 里属于 platform 或 app 层，但它们本质上操作 Tauri 窗口和 WebView，所以留在应用壳，不进 `yeschoy-platform`。

### 允许的依赖

和 `check_module_boundaries.py` 现在的 `ALLOWED` 一一对应。表中没列的依赖一律不许加；两条 `EXCEPTIONS` 变成「依赖整个 crate，但只许用一个符号」，由 12.8 的检查守。

| crate | 可以依赖 |
|---|---|
| registry | 无 |
| platform | registry |
| net | registry、platform |
| catalog | registry、platform、net |
| station | registry、platform、net、catalog |
| credentials | registry、platform；station 只许用 `station_origin::connect_origin_is_acceptable` |
| bridges | registry、platform、net、catalog、credentials；station 只许用 `upstream_auth` |
| tools | registry、platform、net、catalog、credentials、bridges |
| recovery | registry、platform、catalog、credentials、bridges、tools |
| install | registry、platform、net、catalog、station、credentials、tools |
| activation | 以上全部 |
| 应用壳 | 以上全部，外加 tauri 和插件 |

**两条例外怎么处理。** credentials 和 bridges 要依赖 station 就得拉进整个 station crate（含 `account_v2`），既拖慢编译，也让「只许用一个符号」变成纯约定。做法：

- `station_origin::connect_origin_is_acceptable` 是纯函数，没有依赖，挪进 `yeschoy-platform`（新模块 `origin_rules`），station 和 credentials 都从那里取。这条例外消失。
- `upstream_auth` 的作用是「给桥的请求贴设备凭据」。在 `yeschoy-bridges` 里定义 `trait UpstreamAuth`，由 station 实现，应用壳启动时注入。这条例外也消失，bridges 不再依赖 station。

改完以后，允许表里不再有例外，crate 依赖就是全部规则。

### pub 面的规矩

- 每个 crate 只在 `lib.rs` 用 `pub use` 导出对外符号，内部模块一律 `mod`（不是 `pub mod`）。跨 crate 用到的符号逐个改成 `pub`，其余保持 `pub(crate)`。
- 测试要跨 crate 用的替身（`legacy::tests::Memory`、`FixtureStore`、`FakeTokens`、`common::test_support::Script`、`temporary_working_directory`）放在各 crate 的 `test-support` feature 后面，只在 `[dev-dependencies]` 里打开。
- `[workspace.lints]` 统一 clippy 级别，各 crate `lints.workspace = true`。

## 12.4 领域 crate 去掉 Tauri

实测：除 `lib.rs` 外有 23 个文件用到 `tauri::` 或 `AppHandle`，`#[tauri::command]` 分布在 17 个文件里（`account_v2.rs` 10 个、`tool_activation.rs` 4 个、`station_connect.rs` 和 `station_connect_loopback.rs` 各 3 个……）。重组后：

**命令全部移到应用壳的 `commands/`**，按领域分文件：

```text
apps/desktop/src-tauri/src/commands/
  mod.rs          generate_handler! 的清单只在这里
  account.rs  station.rs  provider.rs  activation.rs  connection.rs
  install.rs  update.rs  app.rs  location.rs  catalog.rs  diagnostics.rs  feedback.rs
```

每个命令只做三件事：从 Tauri state 取出领域对象，调领域函数，把结果原样返回。请求和响应结构体（`#[serde(rename_all = "camelCase", deny_unknown_fields)]`）留在领域 crate，因为严格解码的契约属于领域，不属于框架。

**领域层需要框架能力时，通过 trait 注入**，trait 定义在 `yeschoy-platform`：

```rust
/// 领域层发给界面的进度事件。应用壳用 AppHandle::emit 实现。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: &'static str, payload: serde_json::Value);
}

/// 用系统浏览器打开网址；网址一律由领域层从内置表或已校验的站点算出。
pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), OpenError>;
}
```

- 事件名常量（`yeschoy://activation-progress` 等）留在发事件的领域 crate 里，前端照旧监听。
- `tauri::async_runtime::spawn` 改成 `tokio::spawn`（Tauri 用的就是 tokio）。
- 9 个 Tauri state（`AccountV2State`、`ActivationOperationState` 等）本体是普通结构体，留在领域 crate；应用壳负责 `manage` 它们。
- 原生文件选择器（`manual_locations` 用）抽象成 `trait FilePicker`。界面仍然只能拿到不透明 ID，安全不变量第 6 条不变。

**退出还原的接线。** `exit_restore` 的源码守卫断言了 `lib.rs` 里的 `begin_user_shutdown(window.app_handle().clone(), true)`，以及 `app_update` 里不调 `begin_user_shutdown`。这些接线本来就属于应用壳。拆法：

- `restore_all`、`drain_desktop_runtimes` 这类编排留在 `yeschoy-activation`。
- 窗口事件、`quit_desktop_assistant` 命令、更新器的接线留在应用壳。
- 守卫测试搬到应用壳，`include_str!` 的 14 个文件改成新路径（跨 crate 用 `concat!(env!("CARGO_MANIFEST_DIR"), "/../../../crates/…")`）。断言的内容一条不改，`exit_restore_fixture_binary_matches_current_sources` 照旧覆盖全部 14 个文件。

## 12.5 新增应用：ToolAdapter trait

### 现在的问题

写配置靠 `PreparedAdapter` 枚举和 `prepare_catalog`，还原靠 `ToolRecovery` 和 `rules`，这两处编译器能查。但下面这些按字符串或列表匹配，漏了不报错（出处是 [`adding-a-tool.md`](../adding-a-tool.md)）：

| 位置 | 管什么 |
|---|---|
| `connections.rs` 的 `needs_background`、`legacy_paths` | 要不要后台转发；还原记录出现之前的旧文件 |
| `tool_activation.rs` 的 `stop_helper_runtime`、`configure.rs` 的 `restore_after_failure` | 停桥；失败回滚时把桥换回旧凭据 |
| `desktop_lifecycle.rs` 的 `requires_reload`、`configure.rs` 的 `DesktopReloadGuard::drop` | 要不要退出再重开 |
| `desktop_app_discovery_core.rs` 的 `DESKTOP_APP_SPECS`、`desktop_app_discovery.rs` 的平台认法、`manual_locations.rs` 的 Windows exe 过滤名 | 桌面应用检测 |
| `app_installation/catalog.rs` | 安装引导链接 |
| `lib.rs` 的 `resume_if_configured` 分组、`register_runtime_stops` | 启动恢复转发、退出停转发 |
| `shell_environment.rs` 的 `WANTED`、`CLEARED_BEFORE_PROBE` | 适配器要读的环境变量 |
| `provider_presets.rs` 的 `only_tools` | 预设对哪些应用可用 |
| 前端 `cardInfo.ts` 的 `DIRECT_APPS`、`modelRoom`，`joinOutcome.ts` 的 `usesTerminal`，`undo.ts` 的 `LIVE` | 界面上的按应用差异 |

### 设计

`ToolId` 仍是封闭枚举，`TOOLS` 表和 golden 快照不变。trait 定义在 `yeschoy-tools`（它要用到 `FileTransaction` 和桥的类型，registry 是纯数据层，放不下）：

```rust
pub trait ToolAdapter: Sync {
    fn id(&self) -> ToolId;

    /// 只在内存里算出要写的变更，不碰盘。
    fn prepare(&self, input: &PrepareInput<'_>) -> Result<Box<dyn PreparedChange>, AdapterError>;

    /// 还原规则；原来的 ToolRecovery 原样保留，方法都有默认实现。
    fn recovery(&self) -> &dyn ToolRecovery;

    /// 本地转发：端口、启动时恢复、停止、换凭据、是否要等登录 shell 环境。没有转发返回 None。
    fn runtime(&self) -> Option<&dyn LocalRuntime> { None }

    /// 桌面应用：检测规格（各平台的 .app、exe、包名）、要不要退出再重开、文件选择器过滤名。
    fn desktop(&self) -> Option<&DesktopSpec> { None }

    /// 接好以后怎么交给用户：终端打开、启动桌面版、没在跑才打开、什么都不做。
    fn handoff(&self) -> Handoff;

    /// 适配器会读的环境变量（自动进入 shell 探测的 WANTED 和 CLEARED_BEFORE_PROBE）。
    fn env_vars(&self) -> &'static [&'static str] { &[] }

    /// 还原记录出现之前的旧接入文件；新应用用默认的空列表。
    fn legacy_paths(&self, home: &Path) -> Vec<PathBuf> { Vec::new() }

    fn install_guide(&self) -> Option<&InstallGuide> { None }
}

/// 全仓库唯一的按应用穷尽匹配：漏了新变体编译不过。
pub fn adapter(id: ToolId) -> &'static dyn ToolAdapter {
    match id {
        ToolId::ClaudeCode => &claude_code::ADAPTER,
        // ……
    }
}
```

原来散落的判断全部改成问适配器：

- `needs_background` 等于 `adapter(id).runtime().is_some()`。
- `stop_helper_runtime`、`restore_after_failure`、`register_runtime_stops`、启动恢复：遍历 `TOOLS`，对有 `runtime()` 的适配器调用；`needs_shell_environment()` 为真的放进等待 `shell_environment::initialize()` 的那一组。
- `requires_reload`、`DesktopReloadGuard`：看 `desktop().requires_reload`。
- `DESKTOP_APP_SPECS`、平台认法、exe 过滤名：从 `desktop()` 收集。
- `WANTED`、`CLEARED_BEFORE_PROBE`：常量部分加上各适配器 `env_vars()` 的并集。
- `PreparedAdapter` 枚举换成 `Box<dyn PreparedChange>`（`changes`、`commit`、`rollback`、`validate_existing` 四个方法），12 个变体的转发样板消失。接入每次只准备少量应用，动态分派的开销可以忽略。

**界面上的按应用差异**挪进注册表，作为数据导出：`TOOLS` 每行新增 `direct`（不经本机转发）、`terminal`（接好后开终端）、`live_reload`（改回去马上生效）、`model_room`（能放几个型号）四个字段。它们写进 `contracts/tool-registry.golden.json`，前端从快照生成（12.6）。`only_tools` 改成预设上的能力要求（例如「需要本机桥补会话标记」），由适配器声明自己满足哪些能力，不再列应用名。

**守卫**：

- 往返守卫 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 改成遍历 `adapter(id)`，逻辑不变。
- 新增 `adapter_declarations_are_consistent`：有 `runtime()` 的端口落在 15728 到 15739，互不重复，也不是旧端口 15722、15730；`desktop()` 的 bundle id 和注册表一致；`helper_served` 的应用必须实现 `recovery().followed`。
- `local_bridge/tests.rs` 的三桥一致性契约测试不变。

**做完以后，新增一个应用要做的事**：

1. `crates/yeschoy-registry`：`ToolId` 加变体，`TOOLS` 加一行，重写 golden。
2. `crates/yeschoy-tools/src/adapters/<id>.rs`：实现 `ToolAdapter`，在 `adapter()` 里加一个分支（编译器会提示）。
3. 需要新转发时，在 `yeschoy-bridges` 用 `local_bridge` 骨架和 `pipeline.rs` 写一座桥，或复用 `opencode_bridge` 的路由。
4. 前端：图标、中英文案；有专属提示时放 `features/join/tools/<id>.tsx`（可选）。
5. README 和官网的应用列表。

## 12.6 前端分层

### 目录

```text
apps/desktop/ui/
  main.tsx  index.html
  app/                      根组件与叠放：KaifanApp → App.tsx、overlay.ts、stageState.ts、Stage、Boot、WindowBar、Drawer、Fx、entry.tsx
  features/                 每屏一个目录，组件、hook、纯逻辑、测试放一起
    connect/  card/  join/  ledger/  news/  settings/  shutdown/  trust/  reveal/  feedback/  other-apps/
    join/tools/             按应用的专属分支（JoinNotes、JoinFooter、joinPricing 里的 if 收进这里）
  domain/                   与界面无关的领域逻辑和严格解码器
    account/  configuration/  installation/  update/  station/  diagnostics/  distribution/  model-profiles/  workbench/  roster/
  platform/                 框架与运行时
    ipc/                    原 src/ipc（invoke.ts 仍是唯一认得 @tauri-apps/api/core 的文件）
    storage/                legacyStorage 与 localStorage 的 try/catch 包装
    query/                  原 lib/query
    i18n/                   原 src/i18n（locales/zh.json、en.json 位置随之变）
    sound/                  原 kaifan/sound.ts
  shared/                   跨 feature 的小组件和工具（useTyped 等）
  styles/                   原 kaifan/styles，index.css 只有按层叠顺序排的 @import
  assets/  dev/
```

- **导入方向**：`app → features → domain → platform`，`shared` 谁都能用但只依赖 `platform`。feature 之间不许互相 import，要共用就上移到 `shared` 或 `domain`。`importDirection.test.ts` 扩成按这张表检查。
- **`kaifan` 这个名字从目录和组件名里退出**（`KaifanApp` 改为 `App`）。保留的只有用户数据：`localStorage` 的 `kaifan.*` 键和 `kaifan-card-picks`，以及迁移代码里的旧名。i18n 的 `kaifan.<屏幕>.*` 键改成 `screens.<屏幕>.*`，中英两份一起改，`i18n.test.ts` 守着。
- **CSS**：类名不改，只搬文件；`cssClassNames.test.ts` 的路径跟着改。
- **应用清单从快照生成**：新增 `pnpm gen:registry`，从 `contracts/tool-registry.golden.json` 生成 `domain/configuration/toolRegistry.generated.ts`（ID、顺序、显示名、`direct`、`terminal`、`live_reload`、`model_room`）。`ACTIVATION_TOOL_IDS`、`WORKBENCH_APPS` 的名字部分、`DIRECT_APPS`、`usesTerminal`、`LIVE`、`modelRoom` 都从它派生。测试检查生成物是最新的，忘了重新生成就红。

### 配置文件跟着改

`vite.config.ts` 的 `root`、`vitest` 的 include 和 exclude、`tsconfig.json` 的 include、`tests/setupTests.ts` 读文案的路径、`tauri.conf.json` 的 `frontendDist` 和 `devUrl`、prettier 的范围（`apps/desktop/ui/**`）、`noInlineChinese.test.ts` 的 4 个豁免路径、有的测试按 `process.cwd()` 读文件的相对路径。

## 12.7 IPC 命令改名

命名规则：`<领域>_<对象>_<动作>`，动作放最后，用 `read`、`open`、`begin`、`cancel`、`poll`、`scan`、`manage` 这类固定动词。去掉 `_v1`、`_v2`、`_read_only`：前后端同包发布，旧前端永远不会对上新后端；线上格式的版本由载荷里的 `schemaVersion` 承担，不放在命令名里。

| 现在 | 改为 | 状态 |
|---|---|---|
| `account_announcement_action_v2` | `account_announcement_follow` | active |
| `account_announcements_read_v2` | `account_announcements_read` | active |
| `account_begin_authorization_v2` | `account_authorization_begin` | active |
| `account_cancel_authorization_v2` | `account_authorization_cancel` | active |
| `account_open_authorization_v2` | `account_authorization_open` | active |
| `account_poll_authorization_v2` | `account_authorization_poll` | active |
| `account_connect_with_key_v1` | `account_key_connect` | active |
| `account_inspect_v2` | `account_inspect` | active |
| `account_logout_v2` | `account_logout` | active |
| `account_open_wallet_v2` | `account_wallet_open` | active |
| `account_session_snapshot_v2` | `account_session_read` | active |
| `configure_desktop_tool_v2` | `activation_configure` | active |
| `cancel_tool_activation_v1` | `activation_cancel` | active |
| `scan_activation_targets_v1` | `activation_targets_scan` | active |
| `manage_tool_connections_v1` | `connection_manage` | active |
| `open_tool_connection_v1` | `connection_open` | active |
| `manual_location_pick` | `location_pick` | active |
| `manual_location_clear` | `location_clear` | active |
| `manage_app_installation_v2` | `install_manage` | active |
| `manage_desktop_update_v1` | `update_manage` | active |
| `refresh_model_catalog_v1` | `catalog_refresh` | active |
| `provider_presets_v1` | `provider_presets_read` | active |
| `provider_open_key_page_v1` | `provider_key_page_open` | active |
| `station_probe_v1` | `station_probe` | active |
| `station_trust_origin_v1` | `station_origin_trust` | active |
| `station_connect_confirm_origin_v1` | `station_origin_confirm` | active |
| `station_connect_open_connect_page_v1` | `station_connect_page_open` | active |
| `station_connect_loopback_capabilities_v1` | `station_loopback_capabilities_read` | exempted |
| `station_connect_begin_loopback_oauth_v1` | `station_loopback_oauth_begin` | exempted |
| `station_connect_cancel_loopback_oauth_v1` | `station_loopback_oauth_cancel` | exempted |
| `check_line_connectivity_read_only` | `diagnostics_connectivity_check` | exempted |
| `scan_desktop_apps_read_only` | `discovery_desktop_apps_scan` | exempted |
| `scan_tools_read_only` | `discovery_tools_scan` | exempted |
| `open_feedback_v1` | `feedback_open` | active |
| `set_ui_language_v1` | `app_ui_language_set` | active |
| `quit_desktop_assistant` | `app_quit` | active |
| `background_desktop_assistant` | `app_background` | active |
| `read_desktop_exit_state` | `app_exit_state_read` | active |
| `dismiss_desktop_exit_prompt` | `app_exit_prompt_dismiss` | active |
| `purge_all_data_v1` | `app_data_purge` | active |

一共 40 条，active 34 条、exempted 6 条，和 `contracts/ipc-commands.golden.json` 现状一致。改名在 R3 和「命令移到 `commands/`」一起做，一次改完：

- Rust 侧函数名和命令名相同，`generate_handler!` 只在 `commands/mod.rs` 出现。
- `contracts/ipc-commands.golden.json`、`ipc_contract.rs`、`src/dev/ipcContract.test.ts`、`mockIpc.ts` 的 `handlers`、各领域 api 文件里的命令名常量一起改。
- requestId 前缀（`nextRequestId(前缀)`）跟着改成新的领域名，便于日志对照。
- **注意**：`exit_restore` 守卫里的函数名（`begin_user_shutdown`、`drain_desktop_runtimes` 等）是内部函数，不是 IPC 命令，不改名。

6 条 exempted 命令要不要删，是 ADR-0004 附录里另一件事，本章只改名不删。

## 12.8 守卫怎么跟着变

原则沿用 ADR-0007：先让新守卫进 CI，再删旧的，不留空窗。

| 现在的守卫 | 重组后 |
|---|---|
| `check_module_boundaries.py`（词法扫描 13 层） | 改成两项：一是用 `cargo metadata` 读 workspace 依赖图，要求它和 12.3 的允许表完全相等，领域 crate 不许出现 `tauri`；二是 proxy 引用扫描（只许 `codex_responses_bridge`、`claude_bridge::chat`）。词法扫描保留到 R7，之后删掉 |
| `proxy::tests::vendored_files_are_unmodified`、`only_the_bridges_reach_into_the_vendored_code` | 随 `proxy/` 进 `yeschoy-bridges`，路径改，逻辑不变 |
| `exit_restore` 源码守卫（14 个文件） | 搬到应用壳，路径改，断言不变（12.4） |
| `run-rust-tests.py`（7 个点名测试、ignore 名单、不许过滤、单线程） | 改成 `cargo test --workspace`，从全部测试二进制收集名字；点名测试按名字找唯一路径（已经是这样），ignore 名单改成带 crate 名的完整路径 |
| IPC golden 三件套 | 换成新命令名，规则不变 |
| 注册表 golden、`toolRegistry.test.ts`、`appCatalog.test.ts` | 快照多 4 个字段；前端改为检查生成物最新 |
| 往返守卫、`local_bridge` 一致性契约、型号查找向量 | 路径改，逻辑不变 |
| `ipc/boundary.test.ts`、`importDirection.test.ts`、i18n 守卫、`cssClassNames.test.ts` | 路径改；导入方向扩成 app、features、domain、platform 四层 |

## 12.9 CI、构建与发布要改的地方

实测有 17 个 CI、发布和构建文件写死了 `src-tauri`（`build-local.mjs` 11 处、`release.yml` 7 处、`yeschoy-windows-internal.yml` 7 处、`deploy/self-update/README.md` 6 处、`ci.yml` 5 处……）。逐个改：

- `ci.yml`：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`run-rust-tests.py`、`cargo build -p yeschoy-desktop --bin yeschoy-desktop`；缓存键和 `target/` 路径。
- `release.yml`、`build-local.mjs`、`community-release.mjs`、`local-signing.mjs`、`notarize-local.mjs`：manifest 路径、产物路径、Tauri 配置路径。
- `verify-updater-key.sh`、`restore-updater-key.sh`：`community-updater.pub` 的新位置。
- 4 个 `*-discovery.yml`、`yeschoy-release-toolchain-test.yml`、`labeler.yml`。
- `scripts/qa/station-connect-t8-security-regression.sh`：`web/site/connect.js`、`update-channels.json` 的新位置。
- `THIRD_PARTY_NOTICES.md`、`proxy/VENDOR.md`：proxy 的新路径。
- `deploy/yeschoy-app/` 的 nginx 配置和 `refresh-release.py`：静态站目录从 `public/` 变成 `web/site/`，服务器上的部署路径要和维护者确认。
- `package.json`：`dev`、`build:renderer`、`build:connect`、`build:download`、`test:unit`、`format` 的路径；新增 `gen:registry`。

## 12.10 迁移路线

每一阶段结束时构建是绿的、行为不变，可以单独合并。`git mv` 和内容修改分成两个提交，搬家提交登记进 `.git-blame-ignore-revs`。

| 阶段 | 状态 | 内容 | 完成的标志 |
|---|---|---|---|
| R0 | 已完成 | ADR-0008 获批；建分支；测基线：clippy 增量时间、`cargo test` 总时长、CI 各 job 时长 | 基线数字写进本章 12.12 |
| R1 | 已完成 | 仓库布局搬迁：`apps/desktop/ui`、`apps/desktop/src-tauri`、`web/`、fixtures 进 `contracts/`；改 17 个 CI 和发布文件、前端配置；仍是单 crate | 全部现有检查绿；`build-local.mjs` dry-run 通过；uxaudit 预览页打开正常 |
| R2 | 已完成 | 建 workspace 骨架，根 `Cargo.toml`、`Cargo.lock` 上移；抽出 registry、platform（含 `origin_rules`）、net、catalog | `cargo tree` 和允许表对得上；`--locked --offline` 构建通过 |
| R3 | 已完成 | 领域层去掉 Tauri：命令移到 `commands/`，事件、开网页、文件选择器改成注入；IPC 统一改名 | 除应用壳外没有文件 import `tauri`；IPC golden 三件套绿；`exit_restore` 守卫绿 |
| R4 | 已完成 | 抽出 station、credentials；`UpstreamAuth` trait 落地，两条分层例外消失 | 允许表里没有例外 |
| R5 | 已完成 | 抽出 bridges（含原样的 `proxy/`），`secure_equal` 并进 `local_bridge` | proxy sha256 守卫绿；`local_bridge` 契约测试绿 |
| R6 | 已完成 | 抽出 tools；`ToolAdapter` trait 落地，`PreparedAdapter` 换成 `Box<dyn PreparedChange>`；12.5 表里的散落判断全部改为问适配器；拆掉 tools 层的 5 模块环 | 往返守卫、`adapter_declarations_are_consistent` 绿；`adding-a-tool.md` 的「编译器不会指出的」一节清空 |
| R7 | 已完成 | 抽出 recovery、install、activation；`run-rust-tests.py` 和边界检查改成 workspace 版，删掉词法扫描 | 改造后的 `run-rust-tests.py` 绿；7 个点名测试都找得到 |
| R8 | 已完成 | 前端按 12.6 重组；注册表多 4 个字段，`gen:registry` 生成清单；`kaifan.*` 文案键改名 | `pnpm typecheck`、`pnpm test:unit`、`pnpm build:renderer` 全绿；`gen:registry --check` 与新分层守卫全绿 |
| R9 | 已完成 | 文档：README、ARCHITECTURE、AGENTS.md、CONTRIBUTING、`adding-a-tool.md`；11 章标成「重组前现状」，本章改成现状文档，完成 O1–O10 全量验收 | 文档里的路径和命令都能跑；O1–O10 实测记录落盘 |

R1 到 R7 是后端主线，必须按顺序；R8 只依赖 R1 和 R6（生成清单要用新字段），可以和 R7 并行。

**每阶段跑的检查**：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -D warnings`、`run-rust-tests.py`（R7 之前用旧版加 `--workspace`）、`exit_restore` 和 `connection_recovery` 测试、`pnpm typecheck`、`pnpm test:unit`、`pnpm build:renderer`、`cargo build -p yeschoy-desktop`。

## 12.11 风险与对策

| 风险 | 对策 |
|---|---|
| Windows 原生编译、交叉编译、发布流程本机验证不了 | 每阶段推送分支跑 CI 的 Windows job；R1、R7 之后各跑一次 `release.yml` dry-run；带 `cfg(windows)` 的文件搬迁时逐个检查 `use` |
| 用户配置里的 `credential-helper` 路径失效 | 可执行文件名、bundle 标识、安装位置都不变；R1 之后真机检查 Claude Code、Pi、Codex 的 helper 调用；`follow_client_location` 的测试照旧跑 |
| 守卫在搬家时静默失效（比如 `include_str!` 指向旧文件、测试被漏收） | 守卫路径错了编译就会失败；`run-rust-tests.py` 不许过滤、点名测试必须存在；每阶段对比测试总数，只能增加不能减少 |
| `pub` 面扩大，内部细节泄露成公共 API | 只在 `lib.rs` 导出；R7 结束时逐 crate 审一遍 `pub` 清单 |
| 编译和 CI 时间变长 | R0 测基线；R2、R7 后复测；超过基线 20% 就合并相邻的小 crate（候选：net 并进 platform、install 并进 tools） |
| 在途分支冲突 | 开源前、推送前做；每个阶段尽快合并，不留长分支 |
| `Box<dyn PreparedChange>` 改变了事务的行为 | 只是把枚举转发换成虚调用，`FileTransaction` 本身不动；往返守卫和接入事务的故障注入测试覆盖 |
| 静态站目录改名影响线上 | `deploy/` 的 nginx 根目录和 cron 路径要维护者在服务器上同步改；R1 的 PR 写明上线步骤 |

## 12.12 验收

| 编号 | 指标 | 目标 | 实测结果（R9） | 测法 |
|---|---|---|---|---|
| O1 | 领域 crate 依赖 tauri 的数量 | 0 | **0**（11/11 领域 crate 均为 0；`test-support` 正常构建零泄漏） | `cargo tree -p <crate> -e normal` |
| O2 | crate 依赖图和允许表的差异 | 0 | **0**（`crates=11 app_modules=11 violations=0`） | `python3 scripts/ci/check_module_boundaries.py --json` |
| O3 | 分层例外条数 | 0（重组前 2） | **0** | 同上 |
| O4 | 层内模块环 | ≤ 1（重组前 2，tools 层的环拆掉） | **1**（仅剩 `yeschoy-station` 4 模块环，`yeschoy-tools` 为 0） | `check_module_boundaries.py --json` 的 `crate_cycles` |
| O5 | 新增应用时编译器查不出的 Rust 手改点 | 0（重组前约 15） | **0**（全部收敛进 `ToolAdapter` + `adapter(ToolId)` + `adapter_declarations_are_consistent`） | `docs/adding-a-tool.md` |
| O6 | 前端手写的按应用列表 | 0（重组前 6：`ACTIVATION_TOOL_IDS`、`appCatalog` 名字、`DIRECT_APPS`、`modelRoom`、`usesTerminal`、`LIVE`） | **0**（全部由 `toolRegistry.generated.ts` 派生，`gen-registry.mjs --check` 守卫） | `toolRegistry.test.ts` 与源码检索 |
| O7 | 现有守卫 | 全部保留并全绿 | **全绿**（12.8 表中全部守卫逐项通过） | `run-rust-tests.py` + `pnpm test:unit` |
| O8 | 测试数 | 不少于基线（Rust 1029+4；Vitest 731） | **Rust 1035+4（12 库）；Vitest 67 文件 738 用例；Python 37 + 10** | `run-rust-tests.py`、`pnpm test:unit`、`unittest` |
| O9 | 用户可见的变化 | 无 | **数据/端口/文件名/兼容键均未改动**（真机 GUI `pnpm dev` 演练与推送后 Windows CI 待实际运行环境核对） | 12.1「不做」清单核对 |
| O10 | 构建时长 | 不超过基线 120% | **全项优于或持平基线**：`run-rust-tests.py` **28.1s**（R0 33.6s，-16%）；touch 应用壳后 `clippy` **1.8s**（R0 5.8s，-69%）；`pnpm test:unit` **14.7s**（R0 14.0s，+5%） | 同机增量实测 |

### R0 实测基线

`main@e259630`（加上本章的文档提交），macOS arm64，Rust 1.95.0，10 核。都是在已经编译过一遍的 `target/` 上测的增量数字。

| 项 | 基线 |
|---|---|
| `python3 scripts/ci/run-rust-tests.py` | 1029 个通过、4 个按名单跳过、0 失败；墙钟 33.6 秒（测试本身 25.0 秒） |
| `cargo clippy --all-targets -D warnings`，touch 一个文件后重跑 | 5.8 秒 |
| `pnpm test:unit` | 67 个文件、731 个用例全部通过；14.0 秒 |

O8、O10 拿这一节做对照。CI 各 job 的时长要等推送后从 Actions 里取。

### R2 实施记录

workspace 根和 `Cargo.lock` 在仓库根，`target/` 也在仓库根。抽出了 4 个 crate：`yeschoy-registry`（`tool_registry`）、`yeschoy-platform`（`legacy`、`logging`、`platform`、`shutdown_coordinator`、`storage`、`ui_language`，加上从 `station_origin` 改名来的 `origin_rules`）、`yeschoy-net`（`net_route`）、`yeschoy-catalog`（`model_catalog`、`provider_presets`、`tool_model_profile`）。`Cargo.lock` 只多了这 4 个本地包，外部依赖的版本一个没变。

和设计不一样、或者设计没写到的地方：

- **应用壳里取同名别名。** `lib.rs` 根上写 `use yeschoy_platform::legacy;`、`use yeschoy_registry as tool_registry;` 这样的别名，应用壳里其余代码照旧写 `crate::legacy::…`，这一步不改调用方。调用方各自搬进 crate 的那一阶段再换成直接引用。
- **crate 内部用 `pub mod`。** 12.3 说「内部模块一律 `mod`，只在 `lib.rs` 用 `pub use` 导出」，但 Rust 不许 `pub use` 一个私有模块，按模块整体导出只能 `pub mod`。跨 crate 用到的条目逐个从 `pub(crate)` 改成 `pub`（按编译器报的错改，没用到的保持 `pub(crate)`）。R7 结束时照原计划逐 crate 审一遍 `pub` 清单。
- **`origin_rules` 提前到 R2。** 它没有依赖，放进 platform 之后 credentials→station 那条例外就删掉了，`check_module_boundaries.py` 里只剩 bridges→`upstream_auth` 一条（R4 删）。
- **`provider_presets` 的两个命令先搬进了 `commands/`。** catalog crate 不能依赖 tauri，所以 `provider_presets_v1`、`provider_open_key_page_v1` 在 R2 就搬到 `apps/desktop/src-tauri/src/commands/provider.rs`，命令名不变（改名在 R3）。领域侧只剩 `PRESETS` 和 `key_page(id)`。
- **测试替身走 feature。** `legacy::memory_keychain` 原来是 `#[cfg(test)]`，应用壳的测试要用它，改成 `test-support` feature，只在应用壳的 `[dev-dependencies]` 里打开；发布构建打开它会 `compile_error!`。`cargo tree -e normal,features` 确认正常构建不带这个 feature。
- **日志版本号由应用壳传入。** `logging::init(env!("CARGO_PKG_VERSION"))`。日志里每行的模块名会从 `yeschoy_desktop_lib::legacy` 变成 `yeschoy_platform::legacy`，这是本阶段唯一能看到的差别，只出现在诊断日志里。
- **crate 依赖检查查「不越界」，不查「完全相等」。** platform 现在用不到 registry，硬要求相等就得加一条没用的依赖。`check_module_boundaries.py` 新增的 `crate_problems` 读 `cargo metadata`：每个 `crates/*` 只许依赖 `ALLOWED` 放行的层，不许依赖 `tauri*`；别名所在的 crate 必须和 `LAYERS` 里登记的层一致。
- **`run-rust-tests.py` 提前改成 workspace 版。** 原计划 R7 改，但 R2 一抽 crate 测试就分散到 5 个二进制，不改就漏测。现在跑 `cargo test --workspace --lib`，收集每个库的测试二进制，名字前加库名，名单仍按函数名点名，每个二进制各自核对「没失败、没过滤、只跳过名单上的」。
- **内置型号目录跨目录引用。** `tool_model_profile` 用 `include_str!` 编入 `apps/desktop/ui/model-profiles/catalog.json`，catalog crate 因此读前端目录里的文件。R8 前端重组时考虑把它挪进 `contracts/`。
- **`[workspace.lints]` 没加。** 原来的 `Cargo.toml` 没有 lints 配置，clippy 级别靠 `-D warnings`，暂不新增。

R2 之后实测（同一台机器，增量）：

| 项 | R2 | 对照 R0 |
|---|---|---|
| `run-rust-tests.py` | 1029 个通过、4 个按名单跳过；5 个测试二进制（应用壳 941+4、catalog 42、platform 34、net 7、registry 5）；墙钟 37.3 秒 | 33.6 秒，+11% |
| touch 应用壳一个文件后 `cargo clippy --workspace --all-targets` | 3.6 秒 | 5.8 秒 |
| touch `yeschoy-platform` 一个文件后同上 | 9.5 秒（下游 crate 都要重查） | — |
| `pnpm test:unit` | 67 个文件、731 个用例 | 不变 |

### R3 实施记录

领域模块不再认识 Tauri：`#[tauri::command]`、`State`、`AppHandle`、`Emitter`、`tauri::async_runtime` 只出现在应用壳的 app 层。40 条命令全部搬进 `apps/desktop/src-tauri/src/commands/`（按领域 13 个文件），`commands/mod.rs` 的 `handler()` 是唯一的 `generate_handler!`，命令按 12.7 改名。

和设计不一样、或者设计没写到的地方：

- **`EventSink` 只有一个对象安全的方法。** `yeschoy-platform::events` 里是 `trait EventSink { fn emit_json(&self, event: &'static str, payload: serde_json::Value) -> Result<(), EmitFailed> }`，泛型的 `emit(sink, event, &payload)` 是自由函数，这样领域代码可以收 `&dyn EventSink`。应用壳的实现是 `tauri_events::TauriEvents`：`broadcast(app)` 发给所有窗口，`to_main(app)` 只发主窗口（原来用 `emit_to("main")` 的几处）。
- **深链接接线单独成文件。** `deep_link.rs::wire(app)` 管 station-trust-sync 监听和 `yeschoy://connect` 网址，`station_connect` 只剩普通函数，收 `EventSink` 和状态引用。
- **回环 OAuth 拆成「开始」和「后台跑」两步。** `station_loopback_oauth_begin` 返回 `(结果, Option<LoopbackFlow>)`，命令层拿到 `LoopbackFlow` 后自己 spawn `LoopbackFlow::run`，领域侧不再 spawn。
- **手动位置的父窗口用 `isize`。** `location_pick(owner_window: isize, …)`：Windows 上是 HWND，其他平台传 0，领域侧不再拿 `WebviewWindow`。
- **有几块仍在应用壳、而且仍用 Tauri。** `app_update`、`data_purge`、`native_shell`、`feedback`、`linux_renderer`、`window_appearance` 本来就是在操作窗口、更新器或进程，归到 app 层，不再假装是领域模块。`linux_renderer`、`window_appearance` 从 platform 层挪到 app 层。
- **框架守卫。** `check_module_boundaries.py` 新增 `framework_outside_app`：app 层以外的生产代码出现 `tauri::`、`use tauri`、`#[tauri::command]` 就失败（`test_only_the_app_layer_may_use_tauri`）。
- **`spawn` 换成 tokio。** `local_bridge`、`tool_activation/connections`、`terminal_launch` 原来用 `tauri::async_runtime::spawn`/`spawn_blocking`，改成 `tokio::spawn`/`tokio::task::spawn_blocking`；Tauri 本身就跑在 tokio 运行时上，行为不变。
- **requestId 前缀跟着改名。** 例如 `connection-manage`、`activation-configure`、`catalog-refresh`、`location`。前缀只出现在日志和回显里，后端不按前缀判断。
- **`exit_restore` 守卫跟着挪。** 退出命令搬到 `commands/app.rs`，它进了 `exit_restore_fixture_binary_matches_current_sources` 的清单，另加一条断言：IPC 退出只在前端明确要求时才还原（`restore_settings.unwrap_or(false)`）。
- **`ipc_contract.rs` 读 `commands/mod.rs`。** 命令清单从 `handler()` 里解析，不再读 `lib.rs`。

R3 之后：`run-rust-tests.py` 1030 个通过（多出的是 `events` 的测试）、4 个按名单跳过；`pnpm test:unit` 731 个用例；模块分层检查 64 个模块、0 违规。

### R4 实施记录

抽出了 `yeschoy-station`（`account_finance`、`account_v2`（含 `app_token`、`neutral`、`key_session`）、`connectivity`、`connectivity_core`、`oauth_pkce`、`probe_marks`、`request_diagnostics`、`station_connect`、`station_connect_exchange`、`station_connect_loopback`、`station_probe`、`station_trust`、`upstream_auth`）和 `yeschoy-credentials`（`tool_credentials`）。`account_key_session.rs` 的 `#[path]` 挂载没了，文件就是 `account_v2/key_session.rs`。分层检查的 `EXCEPTIONS` 清空。

和设计不一样、或者设计没写到的地方：

- **`UpstreamAuth` 的实现在应用壳，不在站点层。** trait 定义在 `local_bridge::upstream`（R5 随桥进 `yeschoy-bridges`）。站点层要实现它就得依赖桥，所以由应用壳的 `station_upstream.rs` 用站点层的 `upstream_auth::{attach, is_reserved}` 实现，`run()` 在建 Tauri 应用之前装进一个 `OnceLock`（`the_device_credential_is_installed_before_any_bridge_can_start` 守着顺序）。没装时请求原样发出、不保留任何头，只有测试会走到。桥的测试改用 `upstream::test_support` 里的假站点；站点那一侧补了 `an_issued_credential_goes_only_to_its_station_and_reserves_its_header`，替代原来桥测试顺带覆盖的真实现。
- **站点层自带 build.rs。** 站点代码发给站点的 `clientVersion` 和 User-Agent 原来用 `CARGO_PKG_VERSION`，搬进 crate 会变成 `0.0.0`。build.rs 从应用壳的 Cargo.toml 读版本（发布门禁只核对那一处，版本仍只写一次），导出 `YESCHOY_CLIENT_VERSION`；`ipc_contract.rs` 的 `the_station_reports_the_apps_own_version` 核对两边相等。授权页来源 `YESCHOY_AUTHORIZATION_PAGE_ORIGIN` 也由它导出，环境变量、默认值、白名单和应用壳的 build.rs 一样。
- **站点层也有 `test-support` feature。** `app_token::read_stored` 原来靠 `cfg(test)` 换成不读钥匙串的替身；应用壳的测试编译站点 crate 时 `cfg(test)` 不成立，所以改成 `any(test, feature = "test-support")`，只在应用壳的 `[dev-dependencies]` 打开，发布构建打开会 `compile_error!`。`cargo tree -e normal,features` 确认正常构建不带它。
- **`ru042_cancelled_setup_restores_real_files_and_secret_before_runtime_shutdown` 不再用 `FileTransaction`。** 凭据 crate 不能依赖适配器层；这个测试要看的是「关闭协调等到文件和密钥都还原完才停转发」，文件那一半改成直接读写一个临时文件。`FileTransaction` 的回滚有它自己的测试。
- **pub 面按编译器报错放开。** 应用壳用到的条目逐个从 `pub(crate)` 改成 `pub`（用脚本读 `cargo check` 的 JSON 改定义处），没用到的保持原样。站点 crate 加了 `#![allow(clippy::result_unit_err)]`：项目用 `Result<_, ()>` 丢掉错误细节，导出之后 clippy 会要求换错误类型，这一步不改写法。
- **应用壳只给用得到的模块取别名。** `oauth_pkce`、`account_finance`、`station_connect_exchange`、`origin_rules` 应用壳不用，就不取。分层检查改成从 `crates/*/src/lib.rs` 的 `pub mod` 认模块（`crate_modules`），并核对每个模块所在的 crate 和 `LAYERS` 里的层一致。站点层内的 4 模块环整体进了 crate，不再逐行扫描，从 `INTRA_LAYER_CYCLES` 删掉。
- **几个依赖提到 workspace。** `axum`、`getrandom`、`semver`、`toml_edit`、`uuid` 改成 `[workspace.dependencies]`，写法和原来完全一样；`Cargo.lock` 只多了两个本地包。

R4 之后：`run-rust-tests.py` 1033 个通过（多的 3 个见上）、4 个按名单跳过，7 个测试二进制（应用壳 810+4、站点 121、catalog 42、platform 35、凭据 13、net 7、registry 5）。

### R5 实施记录

抽出了 `yeschoy-bridges`：`claude_bridge`（`claude_chat_bridge.rs` 的 `#[path]` 挂载没了，文件就是 `claude_bridge/chat.rs`）、`cline_bridge`、`codex_responses_bridge`、`hermes_bridge`、`local_bridge`、`openclaw_bridge`、`opencode_bridge`、`token_estimate`，以及原样拷贝的 `proxy/` 和 `provider.rs`。搬文件是单独的纯 `git mv` 提交，登记在 `.git-blame-ignore-revs`。

和设计不一样、或者设计没写到的地方：

- **`codex_bridge.rs` 删掉了。** 它只剩常数时间比较和一个旧网关地址常量：`secure_equal` 并进 `local_bridge`（各桥门禁和接入代码都从那里取），`LEGACY_GATEWAY_BASE_URL` 挪到用它识别旧配置的 `codex_desktop.rs`。
- **真机 Codex 端到端夹具留在应用壳。** 那几个 `#[ignore]` 测试要同时起桥和写 Codex 配置，跨了两个 crate，挪成应用壳的 `#[cfg(test)] mod codex_e2e`；`ALLOWED_IGNORED` 只认测试名，不用改。
- **`proxy` 和 `provider` 是 bridges 的私有模块。** crate 外引用不到，`only_the_bridges_reach_into_the_vendored_code` 改成扫 crate 内的相对路径，名单是 `claude_bridge/chat.rs` 和 `codex_responses_bridge.rs`。`proxy/` 里的文件一个字节没动，`vendored_files_are_unmodified` 的哈希表不变（`mod.rs`、`VENDOR.md` 是自家文件，只改了路径说明）。
- **分层表少了 proxy 层。** `proxy`、`provider` 并进 bridges 层，crate 边界本身就挡住了别处引用；新加 `test_bridges_may_not_reach_the_station_crate`，桥依赖站点 crate 会失败。
- **bridges 也有 `test-support` feature。** 应用壳测试要用 `serving()` 看桥是否在跑，原来是 `cfg(test)`，改成 `any(test, feature = "test-support")`，发布构建打开会 `compile_error!`。`cargo tree -e features --edges normal` 确认正常构建只开 `default`。
- **依赖提到 workspace。** `async-stream`、`bytes`、`futures`、`thiserror`、`windows-sys` 改成 `[workspace.dependencies]`，写法不变；`Cargo.lock` 只多了一个本地包。`thiserror` 仍只有 vendored 代码在用。

R5 之后：`run-rust-tests.py` 1033 个通过、4 个按名单跳过，8 个测试二进制（应用壳 449+4、bridges 361、站点 121、catalog 42、platform 35、凭据 13、net 7、registry 5）。

### R6 实施记录

分两步提交。第一步抽出 `yeschoy-tools`（`tool_adapters`、`desktop_app_discovery`（含 `_core`）、`manual_locations`、`shell_environment`、`tool_discovery`（含 `_core`）、`tool_selection_core`、`windows_cli_locations`），拆掉 tools 层的 5 模块环；第二步落地 `ToolAdapter`。

和设计不一样、或者设计没写到的地方：

- **模块名还叫 `tool_adapters`，不是 `adapters`。** 退出还原守卫、还原引擎、接入事务都按这个名字引用它，改名只换来一次大面积替换。
- **5 模块环是这样拆的。** 环的来源是大家都借 `tool_adapters::common` 的原子写和临时目录，以及手动位置和两种检测互相调用。`common.rs` 提到 crate 根（`tool_adapters` 里 `pub(crate) use crate::common;` 保留老路径）；里面只有适配器用的型号目录判断（`validate_catalog` 等）挪进 `tool_adapters/catalog_rules.rs`；假 CLI 的 `installation()` 返回适配器类型，改成在 `tool_adapters` 里给它补一个 `impl`。手动位置拆成两半：`manual_store`（那份记录的读写、`Rejection`）在下层，两种检测都读它；`manual_locations`（选择、校验）在上层。crate 内现在自下而上没有环。
- **crate 内部也查模块环。** 词法扫描不再看搬进 `crates/` 的模块，环可能在 crate 里悄悄长回来。`check_module_boundaries.py` 新增 `crate_cycle_problems`：对每个 crate 的 `src/` 跑同一套扫描，环和 `CRATE_CYCLES` 双向核对。站点 crate 里那个 4 模块环（`account_v2`、`station_connect`、`station_connect_exchange`、`station_trust`）R4 之后其实没人查，现在点名登记。扫描也认得 `cfg(all(test, …))` 和 `cfg(any(test, feature = "test-support"))` 是测试代码。
- **一个适配器测试不再借接入层。** `inspection_regression_legacy_readback_does_not_abort_the_worker` 原来经 `tool_activation::inspect_on_worker` 跑，适配器 crate 够不着接入层，改用 `spawn_blocking`：它守的是读回旧配置只报错、不 panic；放锁和超时由 `inspect_on_worker` 自己的测试管。
- **tools 也有 `test-support` feature。** `common::temporary_working_directory`、`common::test_support::Script`、只在 Windows 和测试里编译的 `windows_manifest_applications` 等，应用壳的测试要用，照 R4 的做法放在 feature 后面。
- **Windows 目标的检查。** 本机装了 `x86_64-pc-windows-msvc` 标准库，C 编译器、归档器、`llvm-rc` 换成只生成空文件的替身（`cargo check` 不链接），整个 workspace 跑 `cargo clippy --target x86_64-pc-windows-msvc --all-targets -D warnings`。查出三处 macOS 上看不见的问题：`platform::open_system_browser` 的 Windows 和 Linux 版本还是 `pub(crate)`（R2 起站点 crate 在这两个平台编译不过）；`open_connection` 测试里的一个 import 只有 macOS 的测试用到（R3 起 Windows 的 clippy 会红）；应用壳 Windows 专属代码用到的几个适配器条目没导出。都已改好。Linux 目标要 GTK 和 OpenSSL 的 sysroot，本机没查。
- **两处 QA 和真机检测脚本跟着改。** 4 个 `*-discovery.yml` 跑的真机检测测试搬进了 tools crate，改成 `cargo test -p yeschoy-tools`。`station-connect-t5/t8` 脚本从 R4 起用应用壳的 manifest 过滤站点测试，一个都匹配不到却照样退出 0；改成 `--workspace`，现在确实跑到了站点 crate 的测试。
- **依赖。** `json5`、`quick-xml`、`serde_yaml`、`objc2-app-kit`、`objc2-foundation` 提到 workspace，写法不变；`objc2-foundation` 在 tools 里另要 `NSEnumerator`（应用壳里原来由 tauri 顺带打开）。`Cargo.lock` 只多了一个本地包。
- **第二步落地 `ToolAdapter` 与 `Box<dyn PreparedChange>`。** 新增 `tool_adapters/adapter.rs`，13 个适配器各自声明 `id`、`prepare`、`recovery`、`runtime`、`desktop`、`handoff`、`env_vars`、`legacy_paths`、`install_guide` 和 `supports_session_header`；`adapter(ToolId)` 成为全仓库唯一的按应用穷尽分派。`PreparedAdapter` 枚举消失，接入事务改持 `Box<dyn PreparedChange>`（`Send + Sync`）。
- **散落的按应用硬编码全部改成问适配器。** `needs_background`、`legacy_paths`、`stop_helper_runtime`、`restore_after_failure`、`register_runtime_stops`、启动时恢复本地转发（按 `needs_shell_environment()` 分组）、`requires_reload`、`DesktopReloadGuard`、`DESKTOP_APP_SPECS`、Windows 包名/文件身份/选择器过滤名、`app_installation/catalog` 的官方引导链接、`shell_environment` 的 `WANTED`/`CLEARED_BEFORE_PROBE`、以及 `provider_presets` 的能力要求（`only_tools` 改为 `session_header` 声明，由适配器 `supports_session_header()` 匹配）都不再手写应用名清单。
- **守卫。** `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 照旧全绿；新增 `adapter_declarations_are_consistent` 守住端口范围（15728..=15739、排除 15722/15730、互不重复）、桌面 bundle id、`helper_served` 与 `follower()`、环境变量格式、交付方式和安装链接。R6 之后：`run-rust-tests.py` 1035 个通过、4 个按名单跳过，9 个测试二进制；macOS 与 `x86_64-pc-windows-msvc` 的 `cargo clippy --workspace --all-targets -D warnings` 全部通过。

### R7 实施记录

抽出最后 3 个领域 crate：`yeschoy-recovery`（`connection_recovery`）、`yeschoy-install`（`app_installation`，连同 `windows.ps1`）、`yeschoy-activation`（`tool_activation`（`tool_activation_key.rs` 搬成 `tool_activation/pasted_key.rs`，最后一处 `#[path]` 挂载消失）、`open_connection`、`claude_login_takeover`、`codex_history_takeover`、`exit_restore`）。纯 `git mv` 单独提交并登记进 `.git-blame-ignore-revs`。

和设计不一样、或者设计没写到的地方：

- **退出还原拆分。** 领域状态机、顺序还原与 4 条单元测试进入 `yeschoy-activation::exit_restore`；读取 `lib.rs`、`app_update.rs`、`commands/app.rs` 与跨 crate 全部 15 个退出链路源文件的 2 条源码守卫留在应用壳 `apps/desktop/src-tauri/src/exit_restore_guards.rs`，断言内容不变。
- **`yeschoy-recovery` 新增 `test-support` feature。** `Store::at` 原来是 `#[cfg(test)]`，`yeschoy-activation` 测试要用，照 R4/R5/R6 的做法放到 `test-support` 后面，发布构建打开会 `compile_error!`。`cargo tree -p yeschoy-desktop -e features --edges normal` 确认正常构建零泄漏。
- **边界检查收尾。** `scripts/ci/check_module_boundaries.py` 删掉迁移期的单 crate 13 层词法扫描与 `EXCEPTIONS`/`KNOWN_VIOLATIONS`/`INTRA_LAYER_CYCLES`，保留三项 workspace 级守卫：① `cargo metadata` 校验全部 11 个领域 crate 依赖图不越界、零 `tauri` 依赖，且应用壳 `lib.rs` 只允许 `APP_MODULES`（11 个 app 层模块）；② `crates/yeschoy-bridges/src/` 的 `proxy/` 引用白名单；③ 每个 `crates/*` 内部的模块环双向核对（`CRATE_CYCLES` 只剩 `yeschoy-station` 的 4 模块环）。
- **逐 crate `pub` 面审查。** 收紧 9 个仅 crate 内使用的模块为私有 `mod`：`yeschoy-station`（`account_finance`、`oauth_pkce`、`station_connect_exchange`）、`yeschoy-bridges`（`token_estimate`）、`yeschoy-tools`（`manual_store`、`shell_environment`、`tool_discovery_core`、`tool_selection_core`、`windows_cli_locations`）、`yeschoy-activation`（`codex_history_takeover`）。
- **Windows 目标 clippy。** 查出三处 macOS 上看不见的问题（`yeschoy-recovery` 的 `claude_bridge` 仅 `cfg(unix)` 测试使用、`yeschoy-install` 的 `platform` 仅 macOS 使用、`apps/desktop/src-tauri/src/data_purge.rs` 在 Windows/Linux 仍使用 `dirs`），一并修好。

R7 之后实测（同一台机器，增量）：`run-rust-tests.py` 1035 个通过、4 个按名单跳过，12 个测试二进制，墙钟 34.7 秒（R0 基线 33.6 秒，+3.3%）；全部 11 个领域 crate 对 `tauri` 的正常依赖为 0；`scripts/ci` Python 单测 37/37 通过。

### R8 实施记录

分三步提交：第一步在 `yeschoy-registry` 新增 `direct`、`terminal`、`live_reload`、`model_room` 四个前端派生字段并刷新 `contracts/tool-registry.golden.json`；第二步纯 `git mv` 将前端重组为 `app/features/domain/platform/shared/styles` 六层并将 `catalog.json` 移入 `contracts/model-catalog.json`（登记进 `.git-blame-ignore-revs`）；第三步落地生成脚本、派生改造、组件/文案改名与分层守卫。

和设计不一样、或者设计没写到的地方：

- **`Drawer` 放进 `shared/` 并脱敏领域依赖。** `Drawer` 原先直接读 `ROSTER`/`chibiOf`；抽成纯展示属性（`accent`/`avatar`/`speaker`/`brand`），由 `domain/roster/roster.ts` 提供 `drawerSpeaker()` 拼装，满足「`shared` 谁都能用但只依赖 `platform`」。
- **跨屏/跨层共用的三处小概念上移。** 退出对话框触发信号抽到 `shared/quitSignal.ts`（`WindowBar` 与 `Settings` 不再 import `features/shutdown/Shutdown`）；`isConnected`/`onOtherStation`/`workerOf` 抽到 `domain/configuration/connectionState.ts`（`checkup` 与各 feature 不再反向 import `app/stageState`）；`Joined` 类型抽到 `domain/configuration/joined.ts`（`Reveal` 和 `overlay` 不再依赖 `features/join/Join`）。
- **`OtherApps.tsx` 留在 `features/join/` 内。** 它只被 `JoinApps.tsx` 使用，留在 `features/join/` 内避免制造 feature 间相互 import。
- **6 处按应用手写列表全部改由生成物派生。** 新增 `scripts/gen-registry.mjs`（`pnpm gen:registry`，支持 `--check`）生成 `domain/configuration/toolRegistry.generated.ts`；`ACTIVATION_TOOL_IDS`、`WORKBENCH_APPS`/`RETIRED_APPS`（保留 `TOOL_ICONS` 穷尽映射和 `COMMON_ORDER` 界面排序）、`cardInfo` 的 `DIRECT_APPS`/`modelRoom`、`joinOutcome` 的 `usesTerminal`、`undo` 的 `LIVE` 全部从 `TOOL_REGISTRY`/`TOOL_BY_ID` 派生；`toolRegistry.test.ts` 新增 `--check` 守卫防止生成物过期。
- **`features/join/tools/` 收拢接入屏的按应用分支。** `cursorpp.tsx`（同意勾选、禁止手选路径/引导下载）与 `workbuddy.ts`（目录只加不删）通过 `tools/index.ts` 注册，`JoinNotes`/`JoinFooter`/`joinPricing` 不再手写 `app === "cursorpp"` / `app === "workbuddy"`。
- **`kaifan` 从目录、根组件名与 i18n 命名空间退出。** `KaifanApp` 改名 `App`；`zh.json`/`en.json` 顶层 `kaifan` 改名 `screens`，27 个文件共 482 处文案键同步切换，`i18n.test.ts` 守住不再出现顶层 `kaifan` 键。用户数据兼容键（`localStorage` 的 `kaifan.*`、`kaifan-card-picks`）、CSS 类名和 `data-testid` 保持不动。
- **内置型号目录移入 `contracts/model-catalog.json`。** `yeschoy-catalog` 不再跨目录 `include_str!` 前端源码目录；`verify-model-catalog.mjs`、`publish-model-catalog.mjs` 及对应测试同步指向 `contracts/model-catalog.json`。
- **守卫更新。** `importDirection.test.ts` 扩为检查 `app → features → domain → platform`、`shared → platform`、feature 间禁止互引，以及 `domain/account` 不引 `domain/configuration`；`platform/ipc/boundary.test.ts`、`noInlineChinese.test.ts`、`styles/cssClassNames.test.ts`、`dev/ipcContract.test.ts`、`.github/labeler.yml`、`scripts/qa/station-connect-t5-acceptance.sh` 同步更新路径。

R8 之后实测：`pnpm typecheck` 通过、`pnpm test:unit` 67 个文件 738 个用例全绿（基线 731）、`pnpm format:check` 通过、`pnpm build:renderer` 通过、`pnpm verify:catalog` 通过；`run-rust-tests.py` 1035 个原生测试全绿、`cargo clippy --locked --workspace --all-targets -- -D warnings` 与 `cargo build -p yeschoy-desktop` 全绿。

### R9 实施记录

全面刷新开源贡献与架构文档并完成 O1–O10 全量验收：

- 刷新 `README.md`、`ARCHITECTURE.md`、`CONTRIBUTING.md`、`AGENTS.md`、`docs/adding-a-tool.md`（清空「编译器不会指出的」手改清单，改写为 `ToolRegistry` + `ToolAdapter` + `pnpm gen:registry` 流程）。
- `docs/architecture/11-architecture-after-refactor.md` 标为「重组前单 crate 快照」；本章转为现状文档并补齐 O1–O10 实测数据；`docs/architecture/README.md`、[ADR-0008](adr/0008-workspace-crates-for-open-source.md)、[ADR-0002](adr/0002-modular-monolith-single-crate.md) 同步更新状态。
- 本机可验证的全部验收门禁全绿；推送后需在 CI 上复核 Windows 原生构建/测试、并由维护者在真机运行 `pnpm dev` 走查接入/打开/还原/退出流程及确认线上静态站 `public/ → web/site/` 切换。

## 12.13 待定的问题

1. **crate 粒度。** 本章按 11 个领域 crate 设计，和现有的层一一对应。如果 R2 测出编译时间明显变长，先合并 net 进 platform、install 进 tools。要不要一开始就合并，由维护者定。
2. **6 条 exempted 命令要不要删**，沿用 ADR-0004 附录的处置，不在本章范围。
3. **`tools/station-connect-mock` 要不要并进 workspace。** 它现在是独立 crate，有自己的 lock，并进来会改它的依赖解析。本章默认不并。
4. **服务器上的静态站路径**（`public/` → `web/site/`）：需要维护者在 yeschoy.app 的服务器上同步改 nginx 和 cron。
