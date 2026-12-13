# 11 重构后的架构现状（重组前单 crate 快照）

> 状态：**重组前现状（历史基线）**。开源分层重组（R0–R9，workspace 多 crate、领域去掉 Tauri、`ToolAdapter` trait、前端分层）已完成，**当前架构现状请直接读 [12 开源分层重组与架构现状](12-open-source-restructure.md)**。
> 本章记录的是单 crate 阶段（本地 `main@22b5324`）的完整细节：启动顺序、数据目录、安全不变量与行为细节大多仍然适用，文件路径按 12 章的 crate/前端对照表映射。
> [01](01-current-architecture.md)、[02](02-core-flows-and-dependencies.md) 写的是第一轮重构前的样子。03、05、09 和 ADR-0002 引用它们的基线数字，所以那两章不覆盖。
> 数字来自当时实测的 `module_graph.py`、`scripts/ci/check_module_boundaries.py` 和 `git ls-files`。行号会漂移，找代码请搜符号名。
> 每条结论都读过源码或跑过命令。没验证的集中写在 [11.15](#1115-没有验证的部分)。

## 11.1 一页总览

**产品。** 用户登录一个中转站（station），或者粘贴密钥直连厂商，再挑一位「AI 同学」（对应一个模型家族）。YesChoy 一键把本机的 13 个 AI 应用接到这个站点：写它们的配置文件，需要时在本机起一个转发。还原时只撤掉自己写的那部分。另有自更新、远程模型目录、网页发起的站点连接（深链）和彻底卸载。

**架构一句话。** 单 crate 的模块化单体。工具注册表是脊柱；60 个 Rust 模块按 13 层排好，引用只许往下走，由 CI 里的脚本守着；接入是分阶段、带补偿的事务，还原由通用引擎加各适配器自己的规则完成；三座本地转发共用一条请求管线；IPC 命令、应用清单和型号查找向量各有一份 golden 文件，两种语言的测试都对着它。

**形态。** 界面在 WebView 里，其余都在 Rust 进程里。两边只通过 Tauri 命令（40 条）和 6 个事件通信。

```text
React 界面 src/
  kaifan/       唯一根组件，没有路由
  ipc/          前端唯一的 invoke 入口
  领域目录       account、configuration 等，各带严格解码器
        │ invoke                       ▲ 事件 yeschoy://…
        ▼                              │
Rust 后端 src-tauri/src/
  lib.rs        启动顺序、插件、9 个 state、命令注册、关闭与退出
   ├─ 接入事务 tool_activation ──▶ 适配器 tool_adapters/（13 个应用）──▶ 第三方应用的配置文件
   ├─ 还原 connection_recovery（加密备份 + 三方合并）
   ├─ 站点 account_v2、station_* ──▶ net_route（跟随系统代理）──▶ 站点
   └─ 本地转发 *_bridge ──▶ proxy/（CC Switch 原样拷贝）──▶ 站点或厂商
第三方应用 ──http://127.0.0.1:15728 到 15735──▶ 本地转发
密钥放钥匙串；备份、日志、状态放 ~/.yeschoy/
```

**规模**（`git ls-files` 实测，文档除外）：

| 部分 | 文件 | 行数 | 说明 |
|---|---|---|---|
| Rust `src-tauri/src` | 115 | 80644 | 度量脚本的口径（不含 `lib.rs`、`main.rs`、`*/tests.rs`）是 77788 行，其中生产代码 48622 行；`proxy/` 目录 14826 行 |
| 前端非测试代码 `src/**/*.ts(x)` | 84 | 15783 | 另有 `.css` 8 个文件 2914 行、`.json` 5 个文件 3117 行（文案、型号目录） |
| 前端测试 `src/**/*.test.ts(x)` | 64 | 12779 | Vitest 一共 67 个测试文件（另有 `connect/` 2 个、`download/` 1 个），731 个用例 |
| 站点嵌入脚本源码 `connect/`、`download/` | 8 | 1195 | 构建产物 `public/*.js` 已提交 |
| Python（全部 `.py`） | 31 | 15371 | 发布、CI、度量脚本和它们的单测 |
| GitHub 配置 `.github/` | 16 | 1484 | 12 个 workflow 和相关文件 |

**重构前后**（`module_graph.py` 分别对 `origin/main@cb453d2` 和现在的 `HEAD` 实测）：

| 指标 | 重构前 | 现在 |
|---|---|---|
| 最大模块依赖环（模块数） | 30 | 5 |
| 分层违规 / 层间环 / 层内环 | 16 / 1 / 4 | 0 / 0 / 2 |
| 生产代码里写死的应用名字面量 | 644 | 304 |
| 注册的 IPC 命令 | 46 | 40 |
| `tool_activation.rs` 生产行 | 3894 | 881（拆成 5 个文件，合计 3929） |
| `connection_recovery.rs` 生产行 | 1747 | 773（3 个文件合计 1326） |
| `Join.tsx` | 1656 | 207 |
| `kaifan.css` | 2827 | 14（只剩 `@import`；样式在 7 份 `styles/*.css`，合计约 2900 行） |
| 前端测试文件 | 56 | 67 |
| Rust 生产代码总量 | 47621 | 48622 |

最后一行要看清：重构没有减少总量，净增了约一千行（新增的分层、契约和守卫代码）。变小的是单个文件，变少的是跨模块的耦合。

## 11.2 进程与入口

同一个可执行文件有三种身份。`main.rs`（12 行）按这个顺序判断：先 `credential_helper_exit_code()`，再 `purge_helper_exit_code()`，最后才 `run()`。不要在前两个之前加任何启动逻辑。

| 身份 | 怎么进来 | 做什么 |
|---|---|---|
| 桌面应用 | 不带子命令 | `lib.rs::run()` 起 Tauri |
| 取密钥的命令行 | `<exe> credential-helper <tool>`、`<exe> gateway-credential-helper claude_code` | 其他应用的配置里写着这条命令，调用时从钥匙串取站点密钥，打印到 stdout。只给注册表里 `helper_served` 的应用（claude_code、codex_desktop、pi）。退出码：0 正常，64 用法错，65 无效，69 缺失，70 钥匙串不可用，71 写 stdout 失败 |
| 卸载清理 | `<exe> purge-after-exit <pid> <nonce> [--remove-app]` | 「彻底卸载」退出之后才动手：等主进程退出（最多 90 秒），对上主进程写下的一次性口令（`purge-pending`），再删数据。要删的路径全在程序内部算，不从命令行或界面接收；只删名字对得上 YesChoy 的目标，绝不删 HOME 本身 |

**窗口与权限。**

- 主窗口 `main`：1120×760，最小 860×640，没有系统标题栏（界面自带 `WindowBar`）。
- 页面的 CSP 只允许连自己和 IPC（`connect-src 'self' ipc: http://ipc.localhost`），对外的网络请求都在 Rust 里发。
- `capabilities/default.json` 只放行 `core:default` 和窗口的最小化、最大化、关闭、拖动。其他能力都走自定义命令。
- `tauri.conf.json` 里 `bundle.active` 是 false：安装包由 `deploy/self-update/` 的脚本打，不靠 Tauri 的 bundler。
- 三个插件：single-instance（最先注册，固定回环端口只许一个进程）、deep-link、updater。
- 系统外壳（`native_shell.rs`）：macOS 自建顶部菜单（要有编辑菜单，否则 ⌘C、⌘V 在输入框里不起作用）；Windows 的托盘图标只在用户选「后台运行」时才建，建一次以后只切换显示；菜单和原生对话框的文字跟界面语言（界面启动和换语言时用 `set_ui_language_v1` 告诉原生侧，记在 `ui_language`）。

**进程内长驻状态。**

| 种类 | 成员 |
|---|---|
| 9 个 Tauri state（`lib.rs` 里 `manage`） | `AccountV2State`、`StationConnectLoopbackState`、`AppInstallationState`、`AppUpdateState`、`ActivationOperationState`、`ClaudeCodeRuntimeState`、`ClaudeDesktopRuntimeState`、`CodexRuntimeState`、`DshRuntimeState` |
| 主要的进程级全局 | `shutdown_coordinator::global()`、`exit_restore::attempt()`、`tool_activation::ACTIVATION_LOCK`（接入、还原、启动恢复互斥）、`ui_language::CURRENT`、`shell_environment::RESOLVED`、`data_purge::PENDING`；opencode、cline、hermes、openclaw 四座桥各自的 `global()`（它们没有 Tauri state，`register_runtime_stops` 和 `start_runtime` 直接用 `global()`） |
| 模块自管的小状态 | `net_route`（系统代理缓存、线路切换表）、`tool_model_profile::ACTIVE`（当前生效的型号目录）、`station_trust`、`probe_marks`、`request_diagnostics`、`account_v2/app_token` 等各有一个 `static`，不对外暴露 |

**事件**：Rust 发给界面的有 5 个，`yeschoy://close-choice`（只在非 Windows 发）、`exit-progress`、`activation-progress`、`update-progress`、`station-connect-progress`；界面发给 Rust 的有 1 个，`yeschoy://station-trust-sync`（界面起来后发，Rust 收到就把冷启动时暂存、还没问过用户的站点重发一遍）。深链 `yeschoy://connect` 不是事件，由 deep-link 插件交给 `station_connect`。

## 11.3 后端分层

60 个顶层模块（`src/<名字>.rs` 或 `src/<名字>/`）分成 13 层。文件没有搬目录，分层只落在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 表里（搬目录会打断 `git blame` 和在途分支）。`lib.rs` 和 `main.rs` 是组合根，不在表里，本来就依赖一切。

| 层 | 模块 | 模块数 | 总行 / 生产行 | 能引用的层 |
|---|---|---|---|---|
| registry | `tool_registry` | 1 | 469 / 348 | 无 |
| platform | `legacy`、`linux_renderer`、`logging`、`platform`、`shutdown_coordinator`、`storage`、`ui_language`、`window_appearance` | 8 | 1899 / 1172 | registry |
| net | `net_route` | 1 | 606 / 424 | registry、platform |
| catalog | `model_catalog`、`provider_presets`、`tool_model_profile` | 3 | 2583 / 1434 | registry、platform、net |
| proxy | `proxy`、`provider` | 2 | 14864 / 7162 | 无 |
| station | `account_v2`、`account_finance`、`connectivity`（含 `_core`）、`oauth_pkce`、`probe_marks`、`request_diagnostics`、`station_connect`（含 `_exchange`、`_loopback`）、`station_origin`、`station_probe`、`station_trust`、`upstream_auth` | 14 | 11529 / 8505 | registry、platform、net、catalog |
| credentials | `tool_credentials` | 1 | 1026 / 560 | registry、platform；另可用 `station_origin::connect_origin_is_acceptable` |
| bridges | `claude_bridge`、`cline_bridge`、`codex_bridge`、`codex_responses_bridge`、`hermes_bridge`、`local_bridge`、`openclaw_bridge`、`opencode_bridge`、`token_estimate` | 9 | 5066 / 2500 | registry、platform、net、catalog、proxy、credentials；另可用 `upstream_auth` |
| tools | `desktop_app_discovery`（含 `_core`）、`manual_locations`、`shell_environment`、`tool_adapters`、`tool_discovery`（含 `_core`）、`tool_selection_core`、`windows_cli_locations` | 9 | 21582 / 14742 | registry、platform、net、catalog、credentials、bridges |
| recovery | `connection_recovery` | 1 | 3921 / 1326 | registry、platform、catalog、credentials、bridges、tools |
| install | `app_installation` | 1 | 3889 / 3719 | registry、platform、net、catalog、station、credentials、tools |
| activation | `claude_login_takeover`、`codex_history_takeover`、`exit_restore`、`open_connection`、`tool_activation` | 5 | 8645 / 5267 | registry、platform、net、catalog、station、credentials、bridges、tools、recovery、install |
| app | `app_update`、`data_purge`、`feedback`、`native_shell`、`update_channel` | 5 | 1610 / 1364 | 其余所有层 |

「总行」含各模块自带的测试，「生产行」去掉 `#[cfg(test)]` 部分。

**规则的执行方式**（`check_module_boundaries.py`，CI 里由 `scripts/ci/run-rust-tests.py` 调用，它自己的单测是 `scripts/ci/test_check_module_boundaries.py`）：

- 同层随便引用；跨层只能引用上表允许的层。`ALLOWED` 本身无环，所以违规清零后层与层之间不可能成环。
- 两条例外写在 `EXCEPTIONS` 里，限定到路径前缀：桥只许碰站点层的 `upstream_auth`；凭据层只许用 `station_origin::connect_origin_is_acceptable`。
- 每个顶层模块都必须登记在 `LAYERS` 里；新模块不登记、登记的模块已不存在，都会失败。
- `KNOWN_VIOLATIONS` 是迁移期的棘轮，现在是空的；新违规直接失败。
- 层内的环只许是 `INTRA_LAYER_CYCLES` 点名的两个，同样双向核对（环消失了也要从名单里删）：tools 层的 `desktop_app_discovery`、`manual_locations`、`shell_environment`、`tool_adapters`、`tool_discovery`；station 层的 `account_v2`、`station_connect`、`station_connect_exchange`、`station_trust`。
- 口径是词法扫描生产代码里的 `crate::` 路径：`#[cfg(test)]`、`tests.rs`、注释和字符串都不算，不做名字解析。

**依赖热点**（`module_graph.py`）：

- 被引用最多的模块：`platform` 18、`net_route` 11、`tool_registry` 11、`legacy` 10、`provider_presets` 9，然后是 `local_bridge`、`tool_credentials`、`station_origin`、`tool_adapters`、`account_v2` 各 8。
- 引用别人最多的模块：`tool_activation` 25、`tool_adapters` 20、`account_v2` 14、`data_purge` 10、`claude_bridge` 9，然后是 `manual_locations`、`app_installation` 各 8。
- 依赖边共 195 条。

**三处 `#[path]`。** 为了不搬目录，三个放在 `src/` 根下的文件被挂成子模块：`account_key_session.rs` 是 `account_v2::key_session`，`tool_activation_key.rs` 是 `tool_activation::pasted_key`，`claude_chat_bridge.rs` 是 `claude_bridge::chat`。度量脚本把它们算进挂载它们的顶层模块。

**最大的文件**（总行 / 生产行；大多数是因为测试在文件底部）：

| 文件 | 行 | 说明 |
|---|---|---|
| `proxy/providers/transform_codex_chat.rs` | 5268 / 2118 | 原样拷贝，不改 |
| `account_v2.rs` | 3952 / 3180 | 站点账户、会话、公告、钱包；最大的非拷贝生产文件 |
| `connection_recovery.rs` | 3368 / 773 | 入口；合并与启动跟随在 `connection_recovery/merge.rs`、`follow.rs` |
| `tool_activation.rs` | 2978 / 881 | 入口和命令；事务步骤在 `tool_activation/configure.rs` 等 |
| `tool_adapters/dsh_web.rs` | 2854 / 1714 | DSH 的两种形态 |
| `desktop_app_discovery.rs` | 1929 / 1436 | 桌面应用检测，按平台分支多 |
| `tool_activation/configure.rs` | 1860 / 1548 | 接入事务本体 |
| `tool_adapters/codex_desktop.rs` | 1760 / 909 | |
| `claude_bridge.rs` | 1725 / 752 | |
| `codex_responses_bridge.rs` | 1623 / 465 | |
| `oauth_pkce.rs` | 1384 / 1067 | 回环 OAuth，目前只被 `station_connect_loopback` 用 |
| `tool_adapters/common.rs` | 1290 / 976 | `FileTransaction` 和公共工具 |

## 11.4 启动与关闭

### 启动顺序

顺序有依赖关系，别随意调整。出处是 `lib.rs::run()`。

| 步骤 | 做什么 | 为什么不能换 |
|---|---|---|
| 1 | 仅 Linux：`linux_renderer::prefer_cpu_painting` | 要在 WebView 创建之前 |
| 2 | `legacy::move_in()`：把 `~/.kaifan` 迁到 `~/.yeschoy` | 必须先于日志：Windows 上日志文件开着会阻止改名；还要拿旧目录里的 `connection-recovery/operation.lock` |
| 3 | `logging::init()` | |
| 4 | `model_catalog::adopt_cached()` | 先装上缓存里的远程型号目录（每次重新校验） |
| 5 | 创建 Claude Code、Claude Desktop、Codex 三个运行时 state | 后台恢复任务要拿它们的副本 |
| 6 | 插件：single-instance 最先，然后 deep-link、updater | 固定回环端口只许一个进程持有。它排在其他插件之前，已有的进程才是唯一的运行时主人，第二次启动只会把已有窗口拉到前台（`lib.rs` 里的注释） |
| 7 | `manage` 9 个 state | |
| 8 | `on_window_event`：`CloseRequested` 一律 `prevent_close` | 关闭走「询问」流程，见下 |
| 9 | `setup`：窗口外观、macOS 菜单（`refresh_menu` 只在 macOS 起作用）、仅 Linux 的 `linux_renderer::reload_when_renderer_dies`（渲染进程崩了就重新载入，一分钟最多三次）、`storage::gather_scattered`、`station_trust::initialize`、`probe_marks::initialize`、深链接线（失败只记 warn）、`register_runtime_stops`（失败则启动失败）、仅 Windows 的安装器关闭监听（失败则启动失败）；然后 `spawn` 后台恢复任务（步骤 10）；仅 Windows 在最后把主窗口拉到前台（`set_focus`，从安装器或资源管理器启动时窗口可能落在发起它的窗口后面） | `probe_marks` 必须在 `gather_scattered` 之后，它的文件可能刚被收拢过来 |
| 10 | 后台恢复任务 | 见下 |
| 11 | `app.run`：`RunEvent::ExitRequested` 被拦下走关闭选择；`RunEvent::Exit` 时 `data_purge::launch_after_exit()` | |

**后台恢复任务**（在 `setup` 里 `spawn`）：先 `admit_operation`，并拿 `ACTIVATION_LOCK`（与接入、还原互斥）。先串行做两件事：`follow_client_location`（客户端换了位置，跟着改配置里的取密钥命令路径）和 `refresh_model_profiles`（按当前型号目录刷新已接入应用的能力项）。然后 `tokio::join!` 两组：

- A 组先等 `shell_environment::initialize()` 完成，再恢复 codex、hermes、openclaw 的转发。它们要读登录 shell 里的 `CODEX_HOME`、`HERMES_HOME`、`OPENCLAW_*`。
- B 组立刻恢复 claude_code、claude_desktop、opencode、cline 的转发。

### 关闭与退出

窗口关闭（`CloseRequested`）一律被拦下，不会直接退出；已经在退出中的，除非上一次还原失败或出了可重试的错，否则忽略。怎么问分两条路：

- 窗口自己的关闭按钮和设置里的「退出客户端」走界面里的对话框（`Shutdown.tsx` 的 `askToQuit`）。
- Alt+F4、任务栏和 Windows 托盘菜单的「退出…」走系统的关闭：Windows 弹原生对话框（WebView2 起不来时它仍然可用），其他平台向界面发 `yeschoy://close-choice`。菜单「退出」同理（`RunEvent::ExitRequested`）。

平常的选择只有三个：**恢复原设置并退出**、**后台运行**、**取消**。没有「直接退出」：不还原就退出的话，靠本机转发的 Codex 和 Claude 桌面版会指向一个没人运行的转发。「保留剩余设置并退出」只在还原失败之后才出现（Windows 原生对话框里叫「直接退出」，那时三个按钮是「重试、直接退出、取消」）。界面用到四条命令：`quit_desktop_assistant`、`read_desktop_exit_state`、`dismiss_desktop_exit_prompt`、`background_desktop_assistant`。进度事件 `yeschoy://exit-progress` 的状态是 `exiting`、`finishing_operation`、`restoring_settings`、`restore_failed`（带上失败的应用清单）、`retryable_error`。

| 触发 | 还原用户的设置吗 | 路径 |
|---|---|---|
| 「恢复原设置并退出」 | **还原** | `quit_desktop_assistant(restore_settings=true)` → `begin_user_shutdown` → 等进行中的操作 → `restore_all`（逐个应用 `restore_connection_for_exit`）→ `drain_desktop_runtimes` → `app.exit(0)`。有失败就 `RestoreFailed`：应用保持运行，可以重试，也可以保留设置后退出 |
| 还原失败后的「保留剩余设置并退出」 | 不还原 | `quit_desktop_assistant(restore_settings=false)` |
| 「后台运行」 | 不退出，什么也不动 | `background_desktop_assistant`：Windows 把窗口藏进托盘（托盘菜单是「打开 YesChoy」和「退出…」，左键点图标把窗口找回来；托盘建不起来就改成最小化）；其他平台直接最小化。本地转发照常运行，连接不断 |
| 安装器要关它（Windows，命名事件 `Local\YesChoyDesktopInstallerShutdown_v1`） | **不还原** | `begin_desktop_shutdown`，即 `begin_user_shutdown(…, false)` |
| 应用内更新 `app_update::install_update` | **从不还原** | 只做 `request_shutdown` 和 `drain_desktop_runtimes` |
| 彻底卸载 `purge_all_data_v1` | 先还原，任何一个失败或有 `.sealed` 残留就停，什么都不删 | `restore_all` → 还回 Claude 登录 → 删钥匙串条目 → 写 `purge-pending` 口令 → `begin_purge_shutdown` → 退出后由 `purge-after-exit` 子进程删 |

`shutdown_coordinator` 有五个状态：Running、Draining、FinishingOperation、StoppingRuntimes、ExitRequested。等进行中的操作超过 `FINISHING_NOTICE_AFTER`（20 秒）就通知界面；并行停各运行时共用 `RUNTIME_STOP_GRACE`（2 秒）的期限。

**守卫。** `exit_restore.rs` 里有两类测试。一类是行为测试。另一类是源码守卫：`drain_desktop_runtimes` 的函数体不含 `restore_connection`、含 `stop_registered`；`app_update.rs` 不含 `begin_user_shutdown`；`lib.rs` 含 `begin_user_shutdown(window.app_handle().clone(), true)`；`quit_for_exit_restore` 不含 `blocking_force_quit(`。另外 `exit_restore_fixture_binary_matches_current_sources` 要求 14 个源文件的磁盘内容和编译进测试的 `include_str!` 一致，防止拿旧的测试二进制充数：`exit_restore.rs`、`lib.rs`、`tool_activation.rs`、`tool_activation/{configure,connections,models,tokens}.rs`、`connection_recovery.rs`、`connection_recovery/{merge,follow}.rs`、`tool_credentials.rs`、`shutdown_coordinator.rs`、`app_update.rs`、`tool_adapters/desktop_lifecycle.rs`。

## 11.5 数据与密钥存放

数据根是 `legacy::data_root(home)`：通常是 `~/.yeschoy`，迁移没完成时可能还是 `~/.kaifan`，不要写死。

| 位置（相对数据根） | 内容 | 谁写 |
|---|---|---|
| `logs/yeschoy.log` | 日志。每行 `<秒.毫秒> LEVEL target message`，只记 Info 及以上；只记阶段、错误类别和耗时，不记请求体、密钥、账户。单文件超过 4 MiB，下次启动删掉重来 | `logging` |
| `state/` | `trusted-stations.json`（站点信任表）、`probe-marks.json`、`update-install-recovery-v1`（更新安装失败的恢复标记） | `station_trust`、`probe_marks`、`app_update` |
| `cache/installers-v2/` | 安装包缓存 | `app_installation` |
| `tools/<claude_code、opencode、pi>/` | YesChoy 自己装的命令行应用 | `app_installation` |
| `connection-recovery/` | `operation.lock`（跨进程锁）、`<tool>.sealed`（加密备份）、`original/<tool>/`（明文应急副本：`manifest.json` 和 `如何手动恢复.txt`） | `connection_recovery` |
| `model-catalog.json` | 远程型号目录的缓存 | `model_catalog` |
| `cli-workspace/` | 命令行应用默认的工作文件夹；彻底卸载时不空就不删 | `terminal_launch`、`data_purge` |
| `keys.lock` | 迁移钥匙串服务名时用的锁（目录已存在才建） | `legacy` |
| `purge-pending` | 彻底卸载的一次性口令 | `data_purge` |

**钥匙串。** 一律经 `legacy::{read_secret, write_secret, delete_secret}`。服务名 `com.yeschoy.desktop.account`、`.tool-credential.v2`、`.connection-recovery.v1`、`.displaced-login.v1`。旧名 `com.kaifan.desktop…` 在读取时迁移（复制、读回校验、再删旧的，数据根里的 `keys.lock` 文件锁住这一段）。只有 `claude_login_takeover.rs` 直接碰 Claude 自己的条目。

**旧位置迁移。** 旧版本把文件散放在系统目录里：`legacy::move_in` 迁整个数据根，`storage::gather_scattered` 把日志、站点信任表、安装包缓存等收回数据根。

**凭据。** `tool_credentials.rs` 把每个应用的凭据分块存进钥匙串（每块 2048 字节，因为 Windows 凭据 blob 上限 2560 字节）。本地令牌格式是 `ycg-` 加 64 位十六进制，共 68 个字符。`Debug` 输出脱敏。

## 11.6 工具注册表与适配器

### 注册表

`tool_registry.rs`（469 行）是 13 个应用的唯一清单：

- `ToolId` 枚举有 13 个变体；变体顺序就是扫描、列表和退出还原的顺序。
- `TOOLS` 是常量表，每行一个 `ToolSpec`：`slug`、`display_name`、`surface`、`install`（`Install::Cli`、`Install::Desktop`、`Install::ConfigFolder`）、`token_code`（旧密钥名里的两字母代码）、`token_label`（新密钥名里的应用名）、`accepts_new`（只有 `dsh_web` 是 false：只能还原，不能新接）、`helper_served`（`credential-helper` 给不给它发密钥）。
- 编译期断言表的行序等于变体序。`SLUGS`、`from_slug`、`tool_for_token_name` 等从表派生。
- 快照 `contracts/tool-registry.golden.json`，用 `YESCHOY_UPDATE_GOLDEN=1 cargo test --lib tool_registry` 重写。前端的 `ACTIVATION_TOOL_IDS` 和 `WORKBENCH_APPS` 仍手写，`toolRegistry.test.ts` 拿快照核对它们。

### 13 个应用怎么给密钥

配置文件位置和本地转发端口见 `AGENTS.md` 第 5 节的表。按密钥形态分：

| 密钥形态 | 应用 | 说明 |
|---|---|---|
| 钥匙串加 helper | claude_code（`apiKeyHelper` 写成 `<exe> gateway-credential-helper claude_code`）、pi（`apiKey` 写成 `!<exe> credential-helper pi`） | 配置里没有密钥；helper 被调用时才读钥匙串 |
| 配置里写限定范围的站点密钥 | codex_desktop（`experimental_bearer_token`，`base_url` 指向本机桥） | 这把密钥是单独为这个应用铸的、限定了模型范围。老版本写的 `credential-helper` 配置仍被识别和服务，所以它的 `helper_served` 还是 true |
| 配置里只写本地令牌 | claude_desktop、opencode、cline、hermes、openclaw | 站点密钥留在钥匙串，由本地转发取 |
| 明文密钥（尽量收窄权限到 0600） | workbuddy、cursorpp、zcode、dsh_desktop（凭据文件） | 应用只认自己的配置文件 |
| 进程环境变量 | dsh_web | 只能还原，不再接受新接入 |

### 适配器的两个接缝

适配器没有一个统一的「适配」trait。写配置和还原各有一个接缝，都靠对 `ToolId` 的穷尽匹配保证新应用不会漏：

- **写配置**：`tool_adapters/mod.rs` 的 `PreparedAdapter` 枚举（12 个变体，`Dsh` 同时承载 `dsh_web` 和 `dsh_desktop`）和 `prepare_catalog(home, tool, credential, transport, hint)`。后者在内存里拼出该写的内容，不碰盘；`PreparedAdapter` 逐变体转发 `changes`、`commit`、`rollback`、`validate_existing`。`validate_settings` 复用同一份 `prepare`，拿内存里的结果和盘上比，接入后的读回、「打开使用」之前、连接列表判断「设置被改过」都用它。
- **还原**：`tool_adapters/recovery.rs` 的 `ToolRecovery` trait 和 `rules(ToolId)`。trait 有 14 个方法，全带默认实现：`still_ours`、`refreshed`、`followed`、`restore_whole`、`forget_touch`、`settle`、`without_imported_copy`、`legacy_claims_mode`、`legacy_clean`、`outdated_gateway`、`keeps_rollback_checkpoint`、`file_set_may_move`、`lock_for_restore`、`may_have_been_moved_away`。每个适配器有一个 `Recovery` 类型，只覆盖自己需要的方法。通用还原引擎（`connection_recovery/`）的生产代码里没有应用名，遇到应用专属的事就问 `rules(tool)`。

**事务写入**（`tool_adapters/common.rs` 的 `FileTransaction`）：`push` 加文件（单个文件不超过 2 MiB）；提交前重新取快照比对，被外部改过就以 `ExternalChange` 中止；原子写（临时文件、0600、fsync、rename）；写后逐字节读回；失败时按倒序 `rollback_written`，并且只在盘上的内容仍是我们写的那份时才回滚。`ensure_safe_target` 在快照、写入和还原时都会调用：只接受绝对路径、不含 `..`、祖先目录不是符号链接（macOS 的 `/var`、`/tmp` 例外）、目标是普通文件。

### 新增一个应用要改哪些地方

清单在 [`docs/adding-a-tool.md`](../adding-a-tool.md)。这里只讲结构：

- **编译器会提醒**（对 `ToolId` 穷尽匹配）：`tool_registry.rs`（枚举和表）、`tool_adapters/mod.rs` 的 `prepare_catalog`、`tool_adapters/recovery.rs` 的 `rules`、`tool_activation.rs` 的 `start_runtime` 和 `handoff`。
- **编译器不会提醒**（按字符串或列表匹配，漏了只会在运行时或某个测试里暴露）：见 [11.14](#1114-已知的不一致) 第 3 条。
- 重构前，新增 ZCode 改了 27 个文本文件，Rust 侧有 12 个在适配器之外（[02 · 2.8](02-core-flows-and-dependencies.md)）。现在编译器能指出的那部分已经转成穷尽匹配，剩下的字符串匹配点是 11.14 里列出的那几处。

## 11.7 接入事务

入口是 `configure_desktop_tool_v2`（`tool_activation.rs`），步骤在 `tool_activation/configure.rs`。同一时间只许一个接入（`ActivationOperationState::begin`），第二个请求立刻返回 `activation_already_running`。只有接入登记在这个状态里；还原和检查只靠 `ACTIVATION_LOCK`。

| 阶段 | 函数 | 做什么 |
|---|---|---|
| 进入 | `Context::enter` | 登记这次接入 |
| 准入 | `attempt` | 核对安装同意和账户 epoch；拿 `ACTIVATION_LOCK`；**取消点**；拿跨进程的 `operation_lock`；`check_application`；`Store::open(false)`，有未完成的 pending 日志就先 `finish_interrupted` |
| 认证 | `authenticate` | 站点登录态；粘贴密钥的路径走 `key_session::access` |
| 校验型号 | `validate_models` | |
| 备料 | `stage` | `mint_tokens`（每个计费分组铸一把限定范围的站点密钥，每铸一把都过一次取消点）；`surviving_bindings`；`probe_transports`；`credential_for_models`（本地令牌沿用上一份，没有就用 `getrandom` 取 32 字节，拼成 `ycg-` 加 64 位十六进制）；`Store::open(true)`；`close_running_app`；`prepare_adapter`（纯内存）；`begin_journal`（先写加密日志，状态 pending）；`take_over_existing` |
| 落盘 | `apply` | `tool_credentials::store`，然后 `prepared.commit()`（合起来叫 `publish`，函数签名要求手里有 pending 日志）；`start_local_adapter`；需要重开的桌面应用在这里重开并等它起来；`finalize_after_start`；`store.finish`。**发布凭据到提交文件之间没有取消点** |
| 交付 | `deliver` | 打开应用（`apply` 里没重开过的）；后台退役旧令牌。打开失败不回滚：设置已经写好，结果是 `launch_failed` |

提交前有 6 处取消点（`check_cancelled`；动账户之前用 `proceed`，它多核对一次账户 epoch）：拿到锁之后、`finish_interrupted` 之后、认证里、每铸一把令牌之后、`surviving_bindings` 之后、`take_over_existing` 之后。`settle` 里的注释写明：发布凭据到提交本机文件之间没有取消点，从这里开始失败都要显式回滚，不能靠 Drop。提交之后只在重开桌面应用前和 `store.finish` 前各查一次取消和账户 epoch，查出来同样走回滚。进度事件 `yeschoy://activation-progress` 的载荷是 `{requestId, toolId, stage, completedSteps, totalSteps}`，`totalSteps` 是 7，`stage` 取 `queued`、`checking_application`、`authenticating`、`checking_models`、`securing_access`、`preparing_settings`、`applying_settings`、`opening_application`、`checking_application_started`、`restoring_settings`、`complete`。

**失败与回滚。** 任何一步失败走 `roll_back`：先退出已经尝试打开的桌面应用，再 `restore_after_failure`，顺序是文件 → Codex 历史 → 凭据 → 登录态 → 运行时（把桥换回上一次的凭据，没有上一次就停掉）。任何一步回滚失败都 fail closed：保留新旧令牌和 pending 日志，等用户之后还原。最后由 `Footprint::release` 撤销本次的痕迹，日志永远最后撤。

**两个「接管」**，都可逆：

- Claude 登录态：Claude Code 接入时，把 `Claude Code-credentials` 复制到 `com.yeschoy.desktop.displaced-login.v1` 再删原条目，免得它抢在 `apiKeyHelper` 之前用 claude.ai 登录。需要用户先同意；实际只在 macOS 生效。`restore()` 时如果 Claude Code 已经有了新的登录态，就丢掉备份。
- Codex 历史：改会话 JSONL 里的 `session_meta` 和 `state_*.sqlite` 的 `threads` 表里的供应商名，让旧会话在新供应商下还看得到。清单 `codex-history-takeover-v1.json` 记阶段 Pending、Active，可以回滚。

**桌面应用的生命周期**（`tool_adapters/desktop_lifecycle.rs`）：只有 claude_desktop 和 codex_desktop 需要退出再重开（`requires_reload`），Codex 如果装的是命令行版就没有窗口可关。`quit_for_reconfigure` 先礼貌退出，macOS 等 10 秒、Windows 等 4 秒后强制，再等 5 秒；`quit_for_exit_restore` 永远不强杀；`open_and_wait` 最多等 15 秒。其他桌面应用（workbuddy、dsh_desktop、zcode）只检测在不在跑，它们自己会重读配置。

**交付方式**由 `handoff()` 对 `ToolId` 穷尽匹配决定：命令行应用在终端里打开（仅 macOS、Windows，工作目录默认 `cli-workspace/`），Codex 按装的是命令行还是桌面版分开，claude_desktop 和 codex_desktop 各有 `launch`，dsh_web 打开已有的运行，workbuddy、dsh_desktop、zcode 没在跑才打开，cursorpp 什么都不做。

## 11.8 还原与加密备份

**存储。** 每个应用一份 AES-256-GCM 加密的基线 `connection-recovery/<tool>.sealed`，密钥放钥匙串。另有一份只有本人可读的明文应急副本 `original/<tool>/`，含 `manifest.json` 和 `如何手动恢复.txt`；副本写失败不致命。

**用户点「还原」。** `manage_tool_connections_v1` 最多等 8 秒拿 `ACTIVATION_LOCK`，超时返回 `connection_operation_busy`。该应用没有记录时，`legacy_recovery` 合成一条「清理 YesChoy 痕迹」的记录（对应还原记录出现之前接入的旧版本）。然后 `restore_files_inner` 先规划再写。对每个文件，`merge::restore_bytes` 按这个顺序判断：

1. 现在的内容等于接入前的样子：不动。
2. 现在的内容等于我们写的样子：整份写回接入前的样子。
3. 文件已经不在了：尊重用户的删除。
4. 应用有自己的整份还法（`restore_whole`，hermes 和 dsh）：交给应用。
5. 其他情况做三方合并（原始值、我们写的值、当前值）：只撤销我们写的、而且用户之后没改过的键。支持 JSON、TOML（保留注释）、YAML 和 JSON5，带 `id` 的数组按 `id` 合并。

**退出时还原**（`restore_connection_for_exit`）：只处理「接入前的样子已知」的记录；不吊销站点上的远端令牌；桌面应用用 `quit_for_exit_restore`，不强杀；用户自己粘贴的密钥永远不吊销。令牌清理没做完时返回 `local_settings_restored_token_cleanup_pending`，记录保持 pending。

**密钥丢失。** `Store::open` 发现钥匙串里读不到加密密钥、而恢复目录里除 `operation.lock` 外还有文件时，直接失败（`Failure::Storage`），**绝不重新生成密钥覆盖已有数据**。只有目录是空的、并且是创建模式才生成新密钥。界面看到的是 `recovery_storage_unavailable` 或 `recovery_failed`；唯一的出路是按 `original/<tool>/如何手动恢复.txt` 把明文副本手动拷回去。测试 `a_lost_keyring_still_leaves_the_originals_on_disk` 守着这条。

**启动时的两个跟随**（11.4 的后台任务里）：`follow_client_location` 只处理 `helper_served` 的三个应用；debug 构建跳过；只在配置里除了命令路径之外和我们写的完全一样时，才用 `FileTransaction` 改路径。`refresh_model_profiles` 对所有应用调 `ToolRecovery::refreshed`，把型号目录里的能力项（能不能看图、思考档位、上下文长度）刷新进已接入的配置。

## 11.9 本地转发

端口固定，同一时间只能有一个 YesChoy 实例。

| 应用 | 端口与路径前缀 | 桥 | 备注 |
|---|---|---|---|
| claude_code | 15728 `/claude-code` | `claude_bridge` | |
| claude_desktop | 15729 `/claude-desktop` | `claude_bridge` | 仅 macOS、Windows |
| codex_desktop（含 Codex 命令行） | 15731 `/codex`（配置里写 `/codex/v1`） | `codex_responses_bridge` | 只服务 `POST /v1/responses` |
| opencode | 15732 `/opencode/v1` | `opencode_bridge` | |
| cline | 15733 `/cline/v1` | `cline_bridge` | 复用 `opencode_bridge` 的路由 |
| hermes | 15734 `/hermes/v1` | `hermes_bridge` | 同上 |
| openclaw | 15735 `/openclaw/v1` | `openclaw_bridge` | 同上 |

15722（旧 Codex 网关）和 15730（旧 pi、dsh_web）只用来识别旧配置，不能复用。

**共用管线**（`local_bridge/pipeline.rs`，Claude、Codex、OpenCode 三类桥共用，`local_bridge/tests.rs` 是三桥一致性契约测试）：

1. 按前缀分发。
2. 门禁 `locally_authorized`：`Authorization: Bearer` 或 `x-api-key`，用 `secure_equal`（`codex_bridge.rs` 里的常数时间比较）。
3. `read_body`：上限 32 MiB，超限返回 413。
4. `credential_for`：请求里的型号在凭据的型号列表里，就用该计费分组的密钥；凭据没有型号列表，用整份凭据；型号不在列表里，本地直接返回 400。
5. `add_session_mark`：只有 `provider_presets::session_header` 有值、而且应用自己没带时才加，值是 `ses_` 加 SHA-256 前 13 个字节的十六进制。
6. `post_upstream`：去掉 17 个应用自带的头（`DROPPED_APP_HEADERS`）、`proxy-*`、`x-forwarded-*` 和保留头，再用 `upstream_auth::attach` 贴上设备凭据和站点密钥。
7. `send_with_fallback`：失败返回 502。
8. `relay`：原样流式回流；2xx 才发一次 `VerificationEvent`。

**三类桥的差别**：

- **Claude 桥**（`claude_bridge.rs`）：`/v1/models`（未授权返回 401 并记 `model_discovery_unauthorized`）、`/v1/messages`、`/v1/messages/count_tokens`（本地估算，不发上游）。Claude Desktop 用头白名单，Claude Code 用头黑名单。`claude_transport=chat_bridge` 时转给 `claude_chat_bridge.rs`（经 `#[path]` 挂成 `chat`）做 Chat 转换。
- **Codex 桥**（`codex_responses_bridge.rs`）：只服务 `POST /v1/responses`，没有 `/v1/models`。门禁 `codex_authorized` 接受本地令牌，也接受配置里那把限定范围的站点密钥（为了不改已有配置）。只有 `codex_transport=chat_bridge` 的型号才做转换；其他一律原字节直通，以保住 `encrypted_content`。默认不转。
- **OpenCode 族**（`opencode_bridge.rs`）：`/v1/chat/completions` 和 `/v1/models`，整个桥的门禁在路由之前，所以 `/v1/models` 也要出示令牌。

**本地令牌**（`ycg-` 加 64 位十六进制，共 68 个字符）：桥启动时只检查凭据里的本地令牌的形状（前缀和总长），不检查十六进制；请求里的令牌和它做常数时间比较。

**不重试。** 站点按次计费，所以：不跟重定向、连接超时 10 秒、读超时 600 秒；`net_route` 的重发只有在请求可以克隆、错误是「连接没建立」、并且系统代理的切换计数变了的时候才发生；连接建立或响应开始之后绝不重发。唯一的例外是 Claude 桥遇到上下文超限时重试一次。

**vendored 的 `proxy/`**。12 个文件逐字节拷贝自 CC Switch，14637 行，`proxy::tests::vendored_files_are_unmodified` 校验它们的 sha256（清单在 `proxy/mod.rs` 和 `proxy/VENDOR.md`）。目录里另有我们自己的 3 个小文件（`proxy/mod.rs`、`proxy/providers/mod.rs`、`proxy/usage/mod.rs`，共 189 行，其中 `usage/mod.rs` 是我们写的子集版），以及 `provider.rs`（38 行，字段必须和上游一致）。只有 `codex_responses_bridge.rs` 和 `claude_chat_bridge.rs` 能引用 `proxy::`，`only_the_bridges_reach_into_the_vendored_code` 守着。要改行为，就在这两个桥接文件里包一层。

## 11.10 站点、账户、网络、模型目录、更新

**线路 ID 有四类**：内置的 `mainland_optimized`、`global_accelerated`；`station_connect:<origin>`（网页连接来的站点）；`station_key:<origin>`（粘贴密钥，由 `account_key_session.rs` 管）。

**账户**（`account_v2.rs`）：会话放在钥匙串（`current-session-v2`）；`authorization_epoch` 在接入时核对，防止账户切换后误用旧授权；`refresh_guard` 串行化刷新。发给站点的转发请求靠设备凭据 `app_token`（钥匙串账户名 `desktop-app-token:<origin>`），桥只能通过 `upstream_auth` 这个窄口子拿到它，不许直接引用 `account_v2`。

**网页发起的站点连接。** 深链 `yeschoy://connect?origin=<站点>&code=<一次性码>`：

1. `handle_connect_url` 只接受 `origin` 和 `code` 两个参数；code 长度 32 到 512 字节；站点地址必须是 HTTPS、不能是 IP 字面量（`station_origin::connect_origin_is_acceptable`）；拒绝名单（`station_origin.rs` 的 `REFUSED_STATION_HOSTS`）目前只有 `open-design.ai`，含它的子域名。
2. 站点已经受信任（内置的 `yeschoy.com`、`ai.yeschoy.io`，或信任表里有）就直接兑换。否则 `station_trust::hold` 暂存 5 分钟，发 `confirm_required` 事件，界面弹确认，用户点「信任并继续」后 `trust` 写进 `trusted-stations.json`（上限 64 个）。
3. 兑换：`POST <origin>/api/desktop/v2/connect-codes/exchange`，20 秒超时、响应不超过 2 MiB、只许 HTTPS、不跟重定向，成功后 `install_station_connect_session`。
4. 冷启动时界面还没起来，确认请求没人接。界面就绪后发 `yeschoy://station-trust-sync`，Rust 收到就用 `pending_origins()` 把暂存的站点逐个重发一遍 `confirm_required`。

网页触发的连接不能静默完成登录：第一次连某个站点，一定要用户在应用里确认。

另有一条回环 OAuth（`oauth_pkce`、`station_connect_loopback`）：只有站点的 bootstrap 声明 `oauth_loopback_pkce_available` 才可用，三条相关命令界面都不调用（在 golden 里标了 `exempted`）。

**网络**（`net_route.rs`）：跟随系统代理（Windows 自己读注册表里的 Internet Settings，因为 hyper-util 读不懂 v2rayN 这类软件写的 `http=…;https=…` 分协议写法；macOS 补读系统的 SOCKS 设置，因为 hyper-util 只看网页代理；其他平台用 `hyper_util` 的 `Matcher::from_system()`；结果缓存 5 秒）；回环地址不走代理；连接失败后切到直连并保持 300 秒。`routes_for`、`route_failed` 供应用更新挑线路。`connectivity`（线路诊断）不经 `net_route`。

**模型目录。** 三层：内置 `tool_model_profile::bundled()`；缓存 `model-catalog.json`（`adopt_cached` 每次启动重新校验，`verifiedAt` 严格大于内置的才装）；远程 `refresh_model_catalog_v1` → `fetch_verified`：响应不超过 2 MiB，主机必须等于编译期写入的主机，要有 `.sha256`，编译时带了公钥（`YESCHOY_MODEL_CATALOG_PUBKEY`）就再验 `.minisig`（只收 Ed25519 预哈希签名），缺签名或验不过都保留当前目录。验过之后写缓存、`install`；已有接入的应用由 `refresh_model_profiles` 把新的能力项写进配置。

**自更新**（`app_update.rs`）：

- 社区版的更新公钥来自构建变量 `YESCHOY_COMMUNITY_UPDATER_PUBKEY`（`build.rs` 编入），**不读** `src-tauri/community-updater.pub` 文件。`tauri.conf.json` 里 updater 的 `pubkey` 和 `endpoints` 是空占位，运行时 `updater_builder()` 覆盖。没有公钥就返回 `updater_not_configured`，整个更新功能禁用，没有跳过验签的路径。Linux 非 AppImage 同样禁用。
- 能不能更新由 `update_channel.rs` 的 `Channel::accepts` 判断：清单的 `schemaVersion` 必须是 2，`variant` 和 `version` 要对上，下载地址必须**精确等于**按渠道和平台算出来的那一个。社区版是 `https://github.com/<repo>/releases/download/v<版本>/yeschoy-<版本>-community-<平台文件>`；官方和合作渠道是更新主机上的 `/updates/releases/<渠道>/<版本>/<文件>`。平台文件是 Windows `windows-x86_64-installer.exe`、Linux `linux-x86_64.AppImage`、macOS `macos-universal.app.tar.gz`。
- 多线路通过 `net_route::routes_for`（检查 12 秒、连接 4 秒），下载上限 30 分钟，进度事件 `yeschoy://update-progress` 每 250 毫秒最多一次。失败写恢复标记并请求重启。
- 更新器用独立的 reqwest 0.12（Cargo 里的别名 `reqwest_updater`，开 `socks`），其余用 0.13。

## 11.11 前端

**入口。** `src/main.tsx` 先加载 `legacyStorage`（把 6 个旧的 localStorage 键迁到 `kaifan.*`），再加载 `kaifan/entry.tsx`；`entry.tsx` 先 `import "../i18n"`，再挂 `UpdateProvider` 和 `KaifanApp`。调换顺序会出现裸露的 i18n 键或漏掉迁移。

**根组件。** `KaifanApp.tsx`（735 行）是唯一根组件，没有路由。`phase` 是 boot 或 home；叠放状态（连接站点、名片、面板、接入、登场）由 `overlay.ts`（91 行）的纯 reducer 管：抽屉只有一格、名片和面板互相顶掉、打开连接站点会收掉接入面板和抽屉、接入成功清掉接入面板。首页状态由 `stageState.ts` 的 `deriveStage` 推导，优先级是 off、checking、out、low、fix、busy、ok。`KaifanApp` 里其余的 `useState` 没有并进 reducer（评估后不做，见 [07 · PR-7.2c](07-migration-roadmap.md)）。

**各屏**（行数含组件本身，不含测试）：

| 屏 | 文件 | 行 |
|---|---|---|
| 首页 | `Stage.tsx` | 741 |
| 开机 | `Boot.tsx` | 184 |
| 连接站点 | `Connect.tsx` | 616 |
| 名片 | `Card.tsx`（加 `cardInfo.ts` 444） | 332 |
| 账本 | `Ledger.tsx` | 290 |
| 公告 | `News.tsx` | 173 |
| 设置 | `Settings.tsx` | 675 |
| 登场 | `Reveal.tsx` | 169 |
| 站点信任确认 | `TrustAsk.tsx` | 101 |
| 关闭选择 | `Shutdown.tsx` | 357 |
| 标题栏 | `WindowBar.tsx` | 151 |
| 右侧滑出的面板外壳（名片、账本、公告共用） | `Drawer.tsx` | 116 |
| 反馈（左下角两个按钮，让原生侧在浏览器里打开预填好的 GitHub issue） | `Feedback.tsx` | 82 |
| 名单外的应用（给出要手填的三样东西，一键复制） | `OtherApps.tsx` | 126 |
| 氛围层（星尘、点击火花，只在有东西要动时才跑） | `Fx.tsx` | 285 |

**接入面板 Join 一族**：`Join.tsx`（207 行）只做编排；子组件 `JoinPick`（277）、`JoinWork`（311）、`JoinApps`、`JoinAlong`、`JoinNotes`（141）、`JoinFooter`（167）；逻辑在三个 hook 文件 `joinScan.ts`（164）、`joinPricing.ts`（368）、`joinActivate.ts`（398），结果解读在 `joinOutcome.ts`（307）。

**领域目录**（不依赖界面）：

| 目录 | 内容 |
|---|---|
| `ipc/` | `invoke.ts`（全前端唯一 import `@tauri-apps/api/core` 的文件）、`requestId.ts`、`contract.ts`（严格解码的谓词）、`desktop.ts`（界面直接用的 9 个具名函数） |
| `account/` | 站点会话（`session.ts`）、账户投影、余额与用量、打开站点连接页；`lineId.ts` 是线路 ID 类型；`fixtures/` 也被 Rust 测试读取 |
| `configuration/` | 接入协议：`activation.ts`（`ACTIVATION_TOOL_IDS`）、`billing.ts`、`connections.tsx`、`launchApi.ts` |
| `installation/`、`update/`、`station/`、`diagnostics/`、`distribution/`、`lib/query/` | 安装应用、自更新、站点探测、诊断投影、发行版标记、共享的 `queryClient` |
| `model-profiles/` | `catalog.json`（1179 行的内置型号目录）、`remoteCatalog.ts` |
| `workbench/` | `appCatalog.ts`（`WORKBENCH_APPS`）、公告 |
| `i18n/` | 中英文案各 889 行，只有 zh 和 en 两种语言 |
| `dev/` | `mockIpc.ts`（792 行）和 `uxaudit.html`：在浏览器里用假 IPC 预览界面 |

**调用原生命令的约定**：请求带 `requestId`；返回值交给手写的严格解码器（校验键数量、`schemaVersion`、`requestId` 回显、枚举，`reasonCode` 必须匹配 `/^[a-z0-9_]{1,80}$/`）；出错只抛固定错误码；不引入 zod。事件和窗口 API（`@tauri-apps/api/event`、`window`）不经 `ipc/`，各模块自己用。

**从 `src/` 外面引用的共享代码。** `account/openStationConnectPage.ts`、`kaifan/station.ts` 引用 `connect/stationConnectPage`，`distribution/desktopDownload.ts` 引用 `download/yeschoyDownload`：站点嵌入脚本和应用共用同一份来源规则。所以 `download/` 的常量不能整个删，尽管 `public/download.js` 本身已经过时（11.14）。

**测试。** Vitest + jsdom + Testing Library，测试文件和源码放在一起。没有端到端测试；每个测试文件自己 `vi.mock("@tauri-apps/api/core")`。`tests/setupTests.ts` 用真实的中英文案初始化 i18next，默认 zh。

## 11.12 契约与守卫

跨语言契约（`contracts/`）：

| 文件 | 内容 | 谁读 |
|---|---|---|
| `ipc-commands.golden.json` | 40 条原生命令；6 条标 `exempted`（界面不调用，写明理由） | Rust `ipc_contract.rs`、前端 `src/dev/ipcContract.test.ts` |
| `tool-registry.golden.json` | 应用注册表快照 | Rust `tool_registry` 测试（重写）、前端 `toolRegistry.test.ts` |
| `model-lookup.vectors.json` | 型号查找测试向量 | Rust `tool_model_profile`、前端 `lookupVectors.test.ts` |
| `fixtures/connectivity-native.json` | 诊断投影的线上写法 | Rust（`include_str!`）、前端 `diagnostics/contract.test.ts` |

6 条 `exempted` 命令：`scan_tools_read_only`、`scan_desktop_apps_read_only`、`check_line_connectivity_read_only`，以及三条回环 OAuth 命令。

**守卫一览**（红了说明有人破坏了对应的规矩）：

| 守卫 | 位置 | 防什么 |
|---|---|---|
| 模块分层 | `scripts/ci/check_module_boundaries.py` | 新的向上引用、新的模块环、模块没登记 |
| IPC 三方对齐 | `ipc_contract.rs`、`src/dev/ipcContract.test.ts` | `generate_handler!`、golden、`mockIpc.ts` 和前端调用对不上 |
| 前端 IPC 入口 | `src/ipc/boundary.test.ts`、`contract.test.ts` | 别处再 import `@tauri-apps/api/core`、手拼 requestId、重抄 reasonCode 正则 |
| 前端目录方向 | `src/importDirection.test.ts` | 领域目录 import 了 `kaifan/`；`account/` import 了 `configuration/` |
| 退出不还原 | `exit_restore.rs` | 更新重启或安装器关闭时误还原用户设置（11.4） |
| vendored 代码 | `proxy::tests` | 改了原样拷贝的文件；桥接以外的模块引用 `proxy::` |
| 应用清单 | `tool_registry` 测试（`identifying_fields_never_repeat`）、`tool_activation.rs` 的 `no_two_apps_share_a_token_code_or_label`、前端 `toolRegistry.test.ts`、`appCatalog.test.ts` | 清单和 golden 对不上、标识重复、前端名单对不上 |
| 还原往返 | `connection_recovery.rs` 的 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added`、`every_tool_tells_its_own_files_from_changed_ones`、`every_catalog_driven_app_refreshes_its_model_capabilities`、`a_lost_keyring_still_leaves_the_originals_on_disk` | 某个应用写的配置还原不回去，或还原时误伤用户自己的设置 |
| 写入与检查一致 | `tool_adapters/mod.rs` 的 `what_activation_writes_is_what_the_open_check_accepts` | 接入写的和「打开使用」认的对不上 |
| 事务失败即关闭 | `tool_adapters/common.rs` 的 `transaction_fails_closed_on_external_change` | 文件被外部改了还硬写 |
| helper 兼容 | `tool_credentials.rs` 的 `helper_commands_in_released_configs_are_still_served` | 老版本写进用户配置的 helper 命令不再被服务 |
| 登录 shell 变量 | `shell_environment.rs` 的 `the_probe_asks_for_the_variable_that_relocates_opencode_settings` | 适配器读了环境变量却没让 shell 探测去取 |
| 三桥一致 | `local_bridge/tests.rs` | 改了某座桥后三座桥行为分叉 |
| 文案 | `src/i18n/i18n.test.ts`、`noInlineChinese.test.ts` | 中英键不一致、代码里写死中文（4 个文件豁免） |
| 样式 | `src/kaifan/cssClassNames.test.ts` | 全局短类名增加、样式文件没在 `kaifan.css` 里 import |
| 测试名单 | `scripts/ci/run-rust-tests.py` | 7 个点名测试消失、`#[ignore]` 名单漂移、测试被过滤成空的绿 |
| CI 和发布脚本 | `scripts/ci/test_*.py`（4 个）、`deploy/yeschoy-app/test_refresh_release.py` | 只在发布门禁里跑，PR 的 CI 不跑 |

## 11.13 构建、CI 与发布

**两个 Rust 版本。** 开发和 CI 用 1.95（`rust-toolchain.toml`），发布构建用 1.94.0（`build-local.mjs`、`release.yml`），`Cargo.toml` 声明 `rust-version = "1.89.0"`。代码必须同时能在 1.95 和 1.94.0 上编译。

**主要依赖**（`Cargo.lock`）：Tauri 2.10.3（`Cargo.toml` 写 2.8.2 起）、axum 0.8.9、reqwest 0.13.2（桥和站点）加 0.12.28（仅更新器）、tokio 1.50.0、keyring 4.2.0、rusqlite 0.32.1（bundled）、toml_edit 0.24、serde_yaml 0.9、json5 0.4。Cargo 直接依赖约 36 个，前端生产依赖 6 个。新增 Rust 依赖只用 `Cargo.lock` 和本地缓存里已有的，保证 `--locked --offline` 能构建。

**构建变量**（`build.rs` 和 `option_env!`）：

| 变量 | 作用 |
|---|---|
| `YESCHOY_DISTRIBUTION` | `community`（默认）、`official`、`partner`。community 编入空的更新渠道；official、partner 才读 `update-channels.json` |
| `YESCHOY_GITHUB_REPO` | 默认 `DaydreamZXG/yeschoy` |
| `YESCHOY_COMMUNITY_UPDATER_PUBKEY` | 社区版更新公钥；空则整个更新功能禁用 |
| `YESCHOY_AUTHORIZATION_PAGE_ORIGIN` | 只许 `https://yeschoy.com`（默认）或 `https://ai.yeschoy.io`，别的值编译失败。官方构建里它还决定走 official 还是 partner 更新渠道 |
| `YESCHOY_MODEL_CATALOG_URL`、`YESCHOY_MODEL_CATALOG_PUBKEY` | `build.rs` 只登记重编触发；`model_catalog.rs` 用 `option_env!` 读 |
| `YESCHOY_APP_MIRROR_HOST`、`YESCHOY_APP_MIRROR_ADDR` | `app_installation/origins.rs` 用 `option_env!` 读；公开构建默认没有镜像 |
| 前端 `VITE_YESCHOY_DISTRIBUTION` | `official` 开启官方包行为，默认 `oss` |

**CI**（`.github/workflows/ci.yml`，push 或 PR 到 `main`、`product/**`）：

- `frontend`（ubuntu-24.04，20 分钟）：`pnpm typecheck` → prettier 只查 `ci.yml` 和 `wsl2-nightly.yml` → `pnpm test:unit` → `pnpm build:renderer`。
- `native`（windows-2025 和 macos-15 arm64，Intel Mac 要手动开 `include_macos_intel`；25 分钟）：`pnpm build:renderer` → `cargo fmt --check` → `cargo clippy --all-targets -D warnings` → `python scripts/ci/run-rust-tests.py`（里面调模块边界检查）→ `cargo build --bin yeschoy-desktop`。
- CI 不在 Linux 上编原生代码，不跑 Python 单测，不跑 `pnpm format:check`。Linux 原生代码在发布时才第一次编译。
- 其他 workflow：`release.yml`；`mirror-gitee.yml`；`labeler.yml`、`stale.yml`；`wsl2-nightly.yml`（名字叫 Nightly，定时已关，实际是手动重跑 CI）；`yeschoy-release-toolchain-test.yml`；`yeschoy-windows-internal.yml`（旧的内部构建）；两对 DSH、WorkBuddy 的真机检测。

**发布**（`release.yml`，手动触发，参数 `version`、`mode`（`dry-run` 或 `publish`）、`notes`）：

```text
gate ──▶ renderer ──▶ windows ┐
                      macos   ├──▶ release
                      linux   ┘
```

- **gate**（ubuntu-24.04）：`publish` 只能从 `main` 跑；4 处版本（`package.json`、`Cargo.toml`、`Cargo.lock` 里的 `yeschoy-desktop`、`tauri.conf.json`）必须一致且严格大于最新 release；`require_green_ci.py` 查这个提交上的 `Native tests` 已经成功（`publish` 不绿就拦，`dry-run` 只告警）；`pnpm typecheck`、`pnpm test:unit`；两组 Python 单测；`cargo fmt --check`。
- **构建**（环境 `yeschoy-signing`，Rust 1.94.0，`deploy/self-update/build-local.mjs`）：Windows 在 Linux 上用 cargo-xwin、zig 和 NSIS 交叉编译，没有 Authenticode 签名；macOS 用 Developer ID 签名，app 和 dmg 都公证；Linux 在 ubuntu-22.04 上打 AppImage 和 deb。
- **release**（`publish` 时需要 `yeschoy-release` 环境的人工批准）：`community-release.mjs` 用 minisign 校验并生成 `latest.json` 和 `SHA256SUMS.txt`；`gh release create`；再镜像到 Gitee（`continue-on-error`，失败不挡 GitHub 发布）。
- 下载站由服务器上的 cron 每 10 分钟跑 `deploy/yeschoy-app/refresh-release.py` 更新。应用内更新读 GitHub 的 `releases/latest/download/latest.json`。

## 11.14 已知的不一致

下面这些是扫描时发现、没有修的事。每条都读过源码确认。「建议」只是方向，要不要做由维护者定。

| # | 位置 | 现象 | 影响 | 建议 |
|---|---|---|---|---|
| 1 | `model_catalog.rs`（`fetch_verified` 之后写缓存那段） | 注释说「先缓存再安装，写失败不能让本次用复现不了的版本」，代码却用 `let _ =` 忽略写失败，然后照样 `install` | 小：缓存没写成时，本次用的目录比下次启动用的新 | 改注释，或者写失败就不装 |
| 2 | `lib.rs` 的 `mod` 声明区 | 「Client-first OAuth preparation… dormant」那段注释紧贴在 `mod exit_restore;` 上方，实际说的是下一行的 `mod oauth_pkce;`（按字母序排列后错位） | 会误导读代码的人 | 把注释挪到 `oauth_pkce` 上 |
| 3 | 按字符串匹配的位置 | 新增应用时漏改，编译器不报错：`tool_activation/connections.rs` 的 `needs_background` 和 `legacy_paths`（后者对未知应用返回 `UnsupportedProfile`）；`tool_activation.rs` 的 `stop_helper_runtime`（`_ => {}`）；`tool_activation/configure.rs` 的 `restore_after_failure`（停运行时那段）和 `DesktopReloadGuard::drop`；`desktop_lifecycle.rs` 的 `requires_reload`；`desktop_app_discovery*.rs`、`manual_locations.rs`、`app_installation/catalog.rs` 里按 slug 的 `match` | 漏了会在运行时才暴露，例如接入记录里的 `requires_background` 错成 `true`、桌面应用扫描不到、回滚时桌面应用不重新打开。`validate_settings` 里按字符串的那一段只给没有型号名单的老凭据用，新应用不必补 | `docs/adding-a-tool.md` 已逐个点名；`observes_running` 有测试遍历注册表兜底，其余没有 |
| 4 | `tool_discovery.rs` | `scan_tools_read_only` 用另一份规格表 `tool_discovery_core::TOOL_SPECS`（5 项，硬编码下标 0 到 4），不从 `TOOLS` 派生 | 这条命令界面不调用（已豁免），影响限于它自己 | 等能验证 Windows 的 CI 后连命令一起删 |
| 5 | `tool_activation/models.rs` | `model_supports_tool(_pricing, _model_id, tool_id)` 前两个参数不再使用，实际只检查 `tool_id` 是已注册的应用 | 名字和参数暗示了不存在的检查 | 去掉多余参数或改名 |
| 6 | `open_connection.rs` | 测试名 `all_six_open_targets_use_only_the_closed_native_request` 里的「six」过期，现在是 13 个应用 | 误导 | 改名 |
| 7 | `codex_bridge.rs`（32 行） | 只剩常数时间比较 `secure_equal` 和旧端口常量 `BASE_URL`（15722，供 `codex_desktop` 识别旧配置），但 `local_bridge`、Codex 桥都依赖它 | 名字让人以为这是 Codex 桥 | 把 `secure_equal` 挪到更中性的地方 |
| 8 | `account_v2.rs` | `persisted_session_line_id` 只是 `account_request_line_id_is_valid` 的别名 | 多一层间接 | 直接用后者 |
| 9 | `oauth_pkce.rs`（整个文件 `#![allow(dead_code)]`）、`station_connect_exchange.rs`（两处）、`tool_adapters/common.rs`（`ConfigFailure::Parse`） | 靠 `allow(dead_code)` 留着暂时没人用的代码；前两处是给服务端还没上线的流程预留的 | 死代码检查在这几处失效 | 随服务端流程上线或下线时清理 |
| 10 | 授权页来源 | 两套机制并存：编译期白名单（`YESCHOY_AUTHORIZATION_PAGE_ORIGIN`）和运行时的 `station_trust` | 要同时懂两套才能判断「这个来源行不行」 | 记录下来即可 |
| 11 | 5 个地方各自构造 `https_only(true)` 的 reqwest 客户端 | `account_v2.rs`、`station_connect_exchange.rs`、`station_probe.rs`、`model_catalog.rs`、`app_installation/download.rs` | 超时、代理、UA 的约定各写各的 | 暂不合并：它们的超时和代理需求本来就不同 |
| 12 | `public/download.js`（由 `download/` 构建） | 仍带 ergou 的 official、partner 旧地址，不支持 Linux | 线上站点不用它，没有实际影响 | `download/yeschoyDownload.ts` 的常量还被 `src/distribution/desktopDownload.ts` 引用，不能整个删 |
| 13 | CI | 不跑 Python 单测（只在发布门禁里跑）、不跑 `pnpm format:check`、Linux 原生代码在发布时才第一次编译 | 这几类问题要到发布时才暴露 | 见 [09 · 9.5](09-acceptance-criteria.md#p0-measurements) 各阶段「没验证」 |

## 11.15 没有验证的部分

- **本机只有 macOS arm64。** Windows 和 Linux 的分支没编译、没运行过：Windows 原生关闭对话框、安装器关闭事件、注册表读代理、`purge-after-exit` 在 Windows 上的路径、Linux 的 AppImage 更新。推送后要看 Windows 的 CI。
- **`build.rs` 里的 Windows 分支。** `#[cfg(target_os = "windows")]` 判断的是运行构建脚本的主机，不是编译目标。发布流程在 Linux 上交叉编译 Windows 时这一段不会执行；它只管测试二进制的 manifest，对发布包有没有影响没核实。
- **真机。** 没有用真实的第三方应用跑过接入、还原和更新；Claude Desktop 的 `/v1/models` 门禁（D9）也没做真机验证，见 [10 · Q12](10-open-questions.md)。
- **`connectivity` 在代理环境下。** 它不经 `net_route`，在用系统代理的机器上，前几层探测的结论可能和真实转发的路径不同。这是读代码的推断，没有在代理环境里试过。
- **本章的核对范围。** 本章的细节来自对源码的分块通读。启动顺序、`ToolRecovery` 的 14 个方法、接入事务的取消点和「落盘后无取消点」、Codex 桥的路由与门禁、本地令牌的校验、`model_catalog` 写缓存、5 处 `https_only` 客户端、`connectivity` 不走 `net_route`、CI 和发布的 job、分层表与度量，我都回到源码或命令输出逐条核对过。其余的具体数字（超时、上限、重试次数）按读到的源码写，没有逐个复核。
- **推送前的状态。** 所有提交都在本地，CI 还没有跑过这批提交。

## 11.16 改什么去哪里

| 我要… | 先看 | 守卫 |
|---|---|---|
| 新增一个应用 | [`docs/adding-a-tool.md`](../adding-a-tool.md)、11.6 | `tool_registry` 测试、`toolRegistry.test.ts`、`every_tool_restores_…` |
| 改接入的步骤或回滚 | `tool_activation/configure.rs` | `cargo test --lib exit_restore`、`cargo test --lib connection_recovery` |
| 改某个应用写什么配置 | `tool_adapters/<应用>.rs` 的 `prepare_catalog` | 同文件的往返测试 |
| 改还原规则 | 适配器里的 `impl ToolRecovery`；通用合并在 `connection_recovery/merge.rs` | `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` |
| 改本地转发的共用行为 | `local_bridge/pipeline.rs` | `local_bridge/tests.rs` |
| 动协议转换 | 不要改 `proxy/`，在 `codex_responses_bridge.rs` 或 `claude_chat_bridge.rs` 里包一层 | `proxy::tests` |
| 新增 IPC 命令 | `lib.rs` 的 `generate_handler!`、`contracts/ipc-commands.golden.json`、`src/dev/mockIpc.ts`、前端 `src/ipc/` 或领域的 api 文件 | `ipc_contract.rs`、`ipcContract.test.ts` |
| 加一屏或改叠放规矩 | `src/kaifan/`、`overlay.ts` | `overlay.test.ts` |
| 改文案 | `src/i18n/locales/zh.json` 和 `en.json` | `i18n.test.ts`、`noInlineChinese.test.ts` |
| 改样式 | `src/kaifan/styles/*.css`（新文件要在 `kaifan.css` 里 import） | `cssClassNames.test.ts` |
| 改站点连接（深链） | `station_connect.rs`、`station_trust.rs`、`station_connect_exchange.rs`；网页侧 `connect/` | `pnpm build:connect` 并提交 `public/connect.js` |
| 改内置型号目录 | `src/model-profiles/catalog.json` | `pnpm verify:catalog` |
| 改远程型号目录的下载或验签 | `model_catalog.rs`；发布脚本 `scripts/ops/publish-model-catalog.mjs` | `cargo test --lib model_catalog` |
| 改关闭或退出 | `lib.rs`、`shutdown_coordinator.rs`、`exit_restore.rs` | `cargo test --lib exit_restore` |
| 改更新或发布 | `app_update.rs`、`build.rs`、`.github/workflows/release.yml`、`deploy/self-update/` | `python3 -B -m unittest discover -s scripts/ci` |
| 新建 Rust 模块 | 在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 里登记 | `python3 scripts/ci/check_module_boundaries.py` |
| 看依赖现状 | `python3 docs/architecture/tools/module_graph.py`（加 `--json` 有机器可读的输出，含每层的规模） | |
