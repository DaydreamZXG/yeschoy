# ARCHITECTURE

> English: a short map of the codebase. What the architecture looks like today is in [`docs/architecture/11-architecture-after-refactor.md`](docs/architecture/11-architecture-after-refactor.md); the study, target design and migration plan are in [`docs/architecture/`](docs/architecture/README.md).

这是一份短地图：代码分几块、怎么连起来、哪些规矩不能破。现在的架构细节读 [`docs/architecture/11-architecture-after-refactor.md`](docs/architecture/11-architecture-after-refactor.md)；研究过程、目标架构和迁移路线在 [`docs/architecture/`](docs/architecture/README.md)。

## 一句话

YesChoy 是单 crate 的 Tauri 2 桌面应用。界面（React）负责展示和收集用户确认；读写第三方应用的配置、钥匙串、本地转发都在 Rust 里完成。两边只通过 Tauri 命令（IPC，40 条）和少量事件通信。Rust 的 60 个顶层模块按 13 层排好，引用只许往下走，由 CI 里的脚本守着。

## 运行形态

```
React 界面 src/kaifan ──invoke──▶ Tauri 命令（commands/mod.rs 的 generate_handler!）
                                        │
        ┌───────────────────────────────┼────────────────────────────────┐
        ▼                               ▼                                ▼
 接入事务 tool_activation        还原 connection_recovery        站点账户 account_v2、station_*
        │                               │                                │
        ▼                               ▼                                ▼
 适配器 tool_adapters/*        加密备份 + 三方合并还原           net_route（跟随系统代理，不重发）
        │
        ▼
 本地转发 *_bridge.rs（共用 local_bridge/pipeline.rs）──▶ proxy/（CC Switch 原样拷贝，只有两个桥接文件能引用）
```

同一个可执行文件有三种身份，`main.rs` 在启动 Tauri 之前先判断：

- 桌面应用（不带子命令）。
- 取密钥的命令行：其他应用调用 `"<exe>" credential-helper <tool>`，从钥匙串取站点密钥。
- 卸载清理：`"<exe>" purge-after-exit …`，「彻底卸载」退出之后才动手删数据。

## 代码在哪

| 位置 | 负责什么 |
|---|---|
| `src/kaifan/` | 全部界面。`KaifanApp.tsx` 是唯一根组件，没有路由；叠放规矩在 `overlay.ts` |
| `src/ipc/` | 前端调原生命令的唯一入口（只有 `invoke.ts` 认得 Tauri 的 core 包） |
| `src/configuration/`、`src/account/` 等 | 经 `src/ipc/` 调原生命令，严格解码返回值 |
| `apps/desktop/src-tauri/src/lib.rs` | 启动顺序、插件、命令注册、关闭与退出 |
| `crates/yeschoy-registry/src/lib.rs` | 13 个接入应用的唯一清单：`ToolId` 枚举和 `TOOLS` 表，别处从它派生 |
| `apps/desktop/src-tauri/src/tool_activation.rs`、`tool_activation/` | 「接入一个应用」的事务。入口和命令在前者；分阶段的步骤在 `configure.rs`；令牌、连接列表、型号校验在同目录其余文件 |
| `crates/yeschoy-tools/src/tool_adapters/` | 每个应用一份适配器。`mod.rs` 的 `PreparedAdapter` 是写配置的接缝，`recovery.rs` 的 `ToolRecovery` 是还原的接缝；事务写入在 crate 根的 `common.rs`。同一个 crate 里还有只读的本机应用检测 |
| `apps/desktop/src-tauri/src/connection_recovery.rs`、`connection_recovery/` | 原配置的加密备份、三方合并还原（`merge.rs`）、启动时跟随客户端位置（`follow.rs`）。引擎里没有应用名，应用专属的规则在各适配器里 |
| `crates/yeschoy-bridges/src/local_bridge.rs`、`local_bridge/`、`*_bridge.rs` | 本地转发。Claude、Codex、OpenCode 三类桥共用 `local_bridge/pipeline.rs` 的转发步骤 |
| `crates/yeschoy-bridges/src/proxy/` | 原样拷贝的协议转换，禁止修改 |
| `scripts/ci/check_module_boundaries.py` | Rust 模块的 13 层分层表和引用规则 |
| `contracts/` | 跨语言契约：IPC 命令清单、应用注册表快照、型号查找测试向量、诊断投影的共享 fixture |
| `connect/`、`download/`、`public/` | 站点嵌入脚本和 yeschoy.app 静态站 |
| `deploy/`、`scripts/ci/`、`.github/workflows/` | 构建、发布、CI |

## 不能破的规矩

1. 用户没点确认，不写任何文件。
2. 写第三方配置一律走 `common::FileTransaction`：快照、原子写、逐字节读回，失败就整体回滚。
3. 先写还原日志（`Store::begin`，接入里由 `begin_journal` 调用），再提交配置。还原只撤 YesChoy 写的、用户之后没改过的值。
4. 渲染进程不传路径、PID 或进程名，只传不透明 ID。
5. 密钥尽量只放钥匙串（少数应用只认自己的配置文件时例外）；日志和 IPC 响应里不出现密钥。
6. 发给站点的计费请求不重发。
7. 出错就关闭：没有更新公钥就禁用更新器，不跳过签名校验。
8. Rust 模块只许往下引用。新建模块要在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 里登记。

这些规矩在代码或测试里都有守卫，出处见 [11 重构后的架构现状](docs/architecture/11-architecture-after-refactor.md) 的 11.12。

## 守着结构的测试

| 守卫 | 防什么 |
|---|---|
| `scripts/ci/check_module_boundaries.py`（`run-rust-tests.py` 最先调用） | 新的向上引用、新的模块环、模块没在分层表里登记 |
| `apps/desktop/src-tauri/src/ipc_contract.rs`、`apps/desktop/ui/dev/ipcContract.test.ts` | `commands/mod.rs` 的 `generate_handler!`、前端调用、`apps/desktop/ui/dev/mockIpc.ts` 和 `contracts/ipc-commands.golden.json` 对不上 |
| `apps/desktop/ui/ipc/boundary.test.ts`、`apps/desktop/ui/importDirection.test.ts` | 别处再 import Tauri 的 core 包；领域目录 import 了 `kaifan/` |
| `apps/desktop/src-tauri/src/exit_restore.rs` | 更新重启或安装器关闭时误还原用户设置 |
| `proxy::tests` 里的 sha256 与引用检查 | 改了原样拷贝的代码，或桥接以外的模块引用它 |
| `tool_registry::tests`、`apps/desktop/ui/configuration/toolRegistry.test.ts`、`apps/desktop/ui/workbench/appCatalog.test.ts` | 注册表和 `contracts/tool-registry.golden.json` 对不上；前端的应用名单、顺序、名字和注册表对不上 |
| `connection_recovery.rs` 里的 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` | 某个应用写的配置还原不回去，或还原时误伤用户自己的设置 |
| `apps/desktop/src-tauri/src/local_bridge/tests.rs` | 改了某座桥以后，三座桥的行为分叉 |
| `tool_model_profile` 的向量测试、`apps/desktop/ui/model-profiles/lookupVectors.test.ts` | Rust 和 TS 查型号的结果在 `contracts/model-lookup.vectors.json` 之外出现新的分歧 |
| `apps/desktop/ui/i18n/*.test.ts` | 中英文案的键不一致、代码里写死中文 |
| `scripts/ci/run-rust-tests.py` | 点名测试消失、`#[ignore]` 名单漂移、测试被过滤掉 |

## 往哪看

- 提交改动前：[`CONTRIBUTING.md`](CONTRIBUTING.md)。
- 现在的架构：[`docs/architecture/11-architecture-after-refactor.md`](docs/architecture/11-architecture-after-refactor.md)（11.16 是「改什么去哪里」）。
- 新增一个应用：[`docs/adding-a-tool.md`](docs/adding-a-tool.md)。
- 研究、问题、目标架构：[`docs/architecture/README.md`](docs/architecture/README.md)。迁移进度看 [07 迁移路线图](docs/architecture/07-migration-roadmap.md) 的状态列。
- 架构决策记录：[`docs/architecture/adr/`](docs/architecture/adr/)。
- 开源前的下一轮重组（提案，尚未实施）：[`docs/architecture/12-open-source-restructure.md`](docs/architecture/12-open-source-restructure.md)、[ADR-0008](docs/architecture/adr/0008-workspace-crates-for-open-source.md)。
- 发版：[`deploy/self-update/README.md`](deploy/self-update/README.md)。
