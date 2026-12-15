# ARCHITECTURE

> English: a short map of the codebase. The current workspace architecture and acceptance record are in [`docs/architecture/12-open-source-restructure.md`](docs/architecture/12-open-source-restructure.md) ([ADR-0008](docs/architecture/adr/0008-workspace-crates-for-open-source.md)); the pre-restructure single-crate snapshot is in [`docs/architecture/11-architecture-after-refactor.md`](docs/architecture/11-architecture-after-refactor.md); all design studies live in [`docs/architecture/`](docs/architecture/README.md).

这是一份短地图：代码分几块、怎么连起来、哪些规矩不能破。当前的 workspace 架构现状和演进记录读 [`docs/architecture/12-open-source-restructure.md`](docs/architecture/12-open-source-restructure.md)；重组前的单 crate 架构快照见 [`docs/architecture/11-architecture-after-refactor.md`](docs/architecture/11-architecture-after-refactor.md)；研究过程和 ADR 在 [`docs/architecture/`](docs/architecture/README.md)。

## 一句话

YesChoy 是 Cargo workspace 组织的 Tauri 2 桌面应用。后端拆成 **11 个不依赖 `tauri` 的领域 crate**（`crates/yeschoy-*`）加 1 个应用壳（`apps/desktop/src-tauri`，`yeschoy-desktop`），层间依赖由 Cargo 编译器强制、由 CI 脚本核对；前端（`apps/desktop/ui`）按 `app → features → domain → platform` 分层（另加只依赖 `platform` 的 `shared`），界面只负责展示和收集用户确认，两边经 40 条 `<领域>_<对象>_<动作>` IPC 命令和少量事件通信。

## 运行形态

```
React 界面 apps/desktop/ui（app → features → domain → platform/ipc）
        │ invoke（40 条命名命令）
        ▼
Tauri 应用壳 apps/desktop/src-tauri/src/commands/（generate_handler!）
        │
        ├──────────────────────────────┬────────────────────────────────┐
        ▼                              ▼                                ▼
 yeschoy-activation             yeschoy-recovery                 yeschoy-station
 （接入事务、打开、退出编排）     （加密备份 + 三方合并还原）       （账户、站点连接、信任、诊断）
        │                              │                                │
        ▼                              │                                ▼
 yeschoy-tools（ToolAdapter） ◀────────┘                          yeschoy-net
 （13 个应用适配器与本机检测）                                     （跟随系统代理，不重发）
        │
        ▼
 yeschoy-bridges（local_bridge/pipeline.rs）──▶ proxy/（CC Switch 原样拷贝，仅两座桥可引用）
```

同一个可执行文件有三种身份，`apps/desktop/src-tauri/src/main.rs` 在启动 Tauri 之前先判断：

- 桌面应用（不带子命令）。
- 取密钥的命令行：其他应用调用 `"<exe>" credential-helper <tool>`，从钥匙串取站点密钥。
- 卸载清理：`"<exe>" purge-after-exit …`，「彻底卸载」退出之后才动手删数据。

## 代码在哪

| 位置 | 负责什么 |
|---|---|
| `apps/desktop/ui/app/` | 根组件 `App.tsx`、叠放规则 `overlay.ts`、`stageState.ts`、`Stage`/`Boot`/`WindowBar`/`Fx`/`entry.tsx` |
| `apps/desktop/ui/features/` | 按屏划分的功能模块（`connect`、`card`、`join`、`ledger`、`news`、`settings`、`shutdown`、`trust`、`reveal`、`feedback`）；`join/tools/` 收拢按应用的专属 UI 分支；feature 之间不许互引 |
| `apps/desktop/ui/domain/` | 与界面无关的领域逻辑与严格解码器（`account`、`configuration`、`installation`、`update`、`station`、`diagnostics`、`distribution`、`model-profiles`、`workbench`、`roster`）；`configuration/toolRegistry.generated.ts` 由 `pnpm gen:registry` 生成 |
| `apps/desktop/ui/platform/` | 框架与运行时：`ipc/`（`invoke.ts` 是全前端唯一认得 `@tauri-apps/api/core` 的文件）、`storage/`、`query/`、`i18n/`（`locales/{zh,en}.json`）、`sound/` |
| `apps/desktop/ui/shared/`、`styles/` | 领域无关的共用组件（`Drawer`、`useTyped`、`quitSignal`）与按层叠顺序排好 `@import` 的样式（`styles/index.css`） |
| `apps/desktop/src-tauri/` | 应用壳 `yeschoy-desktop`：`main.rs`、`lib.rs`（组合根、启动顺序、状态与关闭接线）、`commands/`（全部 40 条 IPC 命令）、窗口/托盘/自更新/卸载及 `exit_restore_guards.rs` |
| `crates/yeschoy-registry/` | 13 个接入应用的唯一清单：`ToolId` 枚举和 `TOOLS` 表（含前端派生属性），快照在 `contracts/tool-registry.golden.json` |
| `crates/yeschoy-platform/`、`yeschoy-net/`、`yeschoy-catalog/` | 数据目录/钥匙串/日志/关闭协调/`EventSink`/`origin_rules`；系统代理与不重发路由；内置与远程签名型号目录、厂商预设 |
| `crates/yeschoy-station/`、`yeschoy-credentials/` | 站点账户、连接、信任、诊断与上游设备凭据；钥匙串分块凭据与 `credential-helper` |
| `crates/yeschoy-bridges/` | 本地转发（`local_bridge/pipeline.rs` + 各 `*_bridge.rs`）与私有模块 `proxy/`（CC Switch 原样拷贝，禁止修改） |
| `crates/yeschoy-tools/` | `ToolAdapter` trait、`Box<dyn PreparedChange>`、13 个应用适配器（`tool_adapters/`）、`common::FileTransaction` 与只读本机检测 |
| `crates/yeschoy-recovery/`、`yeschoy-install/`、`yeschoy-activation/` | 加密备份/三方合并/启动跟随；SHA-256 校验安装器；接入事务、打开使用、接管与退出还原编排 |
| `scripts/ci/check_module_boundaries.py` | 读 `cargo metadata` 校验 11 个领域 crate 依赖图、零 `tauri` 依赖、应用壳模块清单、`proxy/` 白名单和 crate 内部环 |
| `contracts/` | 跨语言契约：`ipc-commands.golden.json`、`tool-registry.golden.json`、`model-catalog.json`、`model-lookup.vectors.json` 与共享 fixtures |
| `web/` | `web/site/`（yeschoy.app 静态站）、`web/connect/` 与 `web/download/`（嵌入脚本源码） |
| `deploy/`、`scripts/ci/`、`.github/workflows/` | 构建、发布、CI |

## 不能破的规矩

1. 用户没点确认，不写任何文件。
2. 写第三方配置一律走 `yeschoy_tools::common::FileTransaction`：快照、原子写、逐字节读回，失败就整体回滚。
3. 先写还原日志（`yeschoy_recovery::connection_recovery::Store::begin`，接入里由 `begin_journal` 调用），再提交配置。还原只撤 YesChoy 写的、用户之后没改过的值。
4. 渲染进程不传路径、PID 或进程名，只传不透明 ID。
5. 密钥尽量只放钥匙串（少数应用只认自己的配置文件时例外）；日志和 IPC 响应里不出现密钥。
6. 发给站点的计费请求不重发。
7. 出错就关闭：没有更新公钥就禁用更新器，不跳过签名校验。
8. 领域 crate 绝不依赖 `tauri`，依赖只能沿允许表往下走；新增 crate 或应用壳模块要在 `scripts/ci/check_module_boundaries.py` 中登记。前端遵循 `app → features → domain → platform`、`shared → platform`、feature 间不互引。

这些规矩在代码或测试里都有守卫，出处见 [12 开源分层重组与架构现状](docs/architecture/12-open-source-restructure.md) 与 [11 重构后的架构现状（重组前）](docs/architecture/11-architecture-after-refactor.md) 的 11.12。

## 守着结构的测试

| 守卫 | 防什么 |
|---|---|
| `scripts/ci/check_module_boundaries.py`（`run-rust-tests.py` 最先调用） | 11 个领域 crate 越界依赖或引入 `tauri`、应用壳出现未登记模块、crate 内出现新的模块环、白名单外引用 `proxy/` |
| `apps/desktop/src-tauri/src/ipc_contract.rs`、`apps/desktop/ui/dev/ipcContract.test.ts` | `commands/mod.rs` 的 `generate_handler!`、前端调用、`apps/desktop/ui/dev/mockIpc.ts` 和 `contracts/ipc-commands.golden.json` 对不上 |
| `apps/desktop/ui/platform/ipc/boundary.test.ts`、`apps/desktop/ui/importDirection.test.ts` | 别处再 import Tauri 的 core 包；组件绕过具名 IPC 函数；违反前端四层/`shared`/跨 feature 依赖方向 |
| `apps/desktop/src-tauri/src/exit_restore_guards.rs`、`crates/yeschoy-activation/src/exit_restore.rs` | 更新重启或安装器关闭时误还原用户设置，或 15 个退出链路源文件被改破 |
| `crates/yeschoy-bridges/src/proxy/` 的 sha256 与引用检查 | 改了原样拷贝的代码，或两座桥以外的模块引用它 |
| `crates/yeschoy-registry`、`apps/desktop/ui/domain/configuration/toolRegistry.test.ts`、`apps/desktop/ui/domain/workbench/appCatalog.test.ts` | 注册表和 `contracts/tool-registry.golden.json` 对不上；`toolRegistry.generated.ts` 过期未重新运行 `pnpm gen:registry` |
| `crates/yeschoy-tools` 的 `adapter_declarations_are_consistent` | 端口冲突或复用旧端口、桌面 bundle id 与注册表不一致、`helper_served` 缺跟随规则、环境变量非法 |
| `crates/yeschoy-recovery/src/connection_recovery.rs` 的 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` | 某个应用写的配置还原不回去，或还原时误伤用户自己的设置 |
| `crates/yeschoy-bridges/src/local_bridge/tests.rs` | 改了某座桥以后，三座桥的行为分叉 |
| `crates/yeschoy-catalog` 的向量测试、`apps/desktop/ui/domain/model-profiles/lookupVectors.test.ts` | Rust 和 TS 查型号的结果在 `contracts/model-lookup.vectors.json` 之外出现新的分歧 |
| `apps/desktop/ui/platform/i18n/*.test.ts`、`apps/desktop/ui/styles/cssClassNames.test.ts` | 中英文案键不一致、遗留 `kaifan` 顶层键、代码写死中文、新增短 CSS 类名或漏 import 样式文件 |
| `scripts/ci/run-rust-tests.py` | 点名测试消失、`#[ignore]` 名单漂移、测试被过滤掉 |

## 往哪看

- 提交改动前：[`CONTRIBUTING.md`](CONTRIBUTING.md)。
- 当前架构与重组记录：[`docs/architecture/12-open-source-restructure.md`](docs/architecture/12-open-source-restructure.md)、[ADR-0008](docs/architecture/adr/0008-workspace-crates-for-open-source.md)。
- 重组前的单 crate 架构细节（启动顺序、数据文件、安全不变量出处）：[`docs/architecture/11-architecture-after-refactor.md`](docs/architecture/11-architecture-after-refactor.md)。
- 新增一个应用：[`docs/adding-a-tool.md`](docs/adding-a-tool.md)。
- 研究、问题与历史决策记录：[`docs/architecture/README.md`](docs/architecture/README.md)、[`docs/architecture/adr/`](docs/architecture/adr/)。
- 发版：[`deploy/self-update/README.md`](deploy/self-update/README.md)。
