# ARCHITECTURE

> English: a short map of the codebase. The full study, target design and migration plan are in [`docs/architecture/`](docs/architecture/README.md).

这是一份短地图：代码分几块、怎么连起来、哪些规矩不能破。现状分析、目标架构和迁移路线在 [`docs/architecture/`](docs/architecture/README.md)。

## 一句话

YesChoy 是单 crate 的 Tauri 2 桌面应用。界面（React）负责展示和收集用户确认；读写第三方应用的配置、钥匙串、本地转发都在 Rust 里完成。两边只通过 Tauri 命令（IPC）和少量事件通信。

## 运行形态

```
React 界面 src/kaifan ──invoke──▶ Tauri 命令（lib.rs 的 generate_handler!）
                                        │
        ┌───────────────────────────────┼────────────────────────────────┐
        ▼                               ▼                                ▼
 接入编排 tool_activation       还原 connection_recovery        站点账户 account_v2、station_*
        │                               │                                │
        ▼                               ▼                                ▼
 适配器 tool_adapters/*        加密备份 + 三方合并还原           net_route（跟随系统代理，不重发）
        │
        ▼
 本地转发 *_bridge.rs ──▶ proxy/（CC Switch 原样拷贝，只有两个桥接文件能引用）
```

同一个可执行文件也是 CLI：其他应用调用 `"<exe>" credential-helper <tool>` 取密钥，`main.rs` 在启动 Tauri 之前处理这个子命令。

## 代码在哪

| 位置 | 负责什么 |
|---|---|
| `src/kaifan/` | 全部界面。`KaifanApp.tsx` 是唯一根组件，没有路由 |
| `src/ipc/` | 前端调原生命令的唯一入口（只有 `invoke.ts` 认得 Tauri 的 core 包） |
| `src/configuration/`、`src/account/` 等 | 经 `src/ipc/` 调原生命令，严格解码返回值 |
| `src-tauri/src/lib.rs` | 启动顺序、插件、命令注册、关闭与退出 |
| `src-tauri/src/tool_registry.rs` | 13 个接入应用的唯一清单：`ToolId` 枚举和 `TOOLS` 表，别处从它派生 |
| `src-tauri/src/tool_activation.rs` | 「接入一个应用」的完整事务 |
| `src-tauri/src/tool_adapters/` | 每个应用一份适配器；`common.rs` 是事务写入 |
| `src-tauri/src/connection_recovery.rs` | 原配置的加密备份与还原 |
| `src-tauri/src/*_bridge.rs` | 本地转发 |
| `src-tauri/src/proxy/` | 原样拷贝的协议转换，禁止修改 |
| `contracts/` | 跨语言契约：IPC 命令清单、应用注册表快照、型号查找测试向量、desktop-bootstrap schema 和 fixtures |
| `connect/`、`download/`、`public/` | 站点嵌入脚本和 yeschoy.app 静态站 |
| `deploy/`、`scripts/ci/`、`.github/workflows/` | 构建、发布、CI |

## 不能破的规矩

1. 用户没点确认，不写任何文件。
2. 写第三方配置一律走 `common::FileTransaction`：快照、原子写、逐字节读回，失败就整体回滚。
3. 先写还原日志（`recovery.begin`），再提交配置。还原只撤 YesChoy 写的、用户之后没改过的值。
4. 渲染进程不传路径、PID 或进程名，只传不透明 ID。
5. 密钥尽量只放钥匙串（少数应用只认自己的配置文件时例外）；日志和 IPC 响应里不出现密钥。
6. 发给站点的计费请求不重发。
7. 出错就关闭：没有更新公钥就禁用更新器，不跳过签名校验。

这些规矩在代码或测试里都有守卫，出处见 [01 现状架构](docs/architecture/01-current-architecture.md)。

## 守着结构的测试

| 守卫 | 防什么 |
|---|---|
| `src-tauri/src/ipc_contract.rs`、`src/dev/ipcContract.test.ts` | `generate_handler!`、前端调用、`src/dev/mockIpc.ts` 和 `contracts/ipc-commands.golden.json` 对不上 |
| `src-tauri/src/exit_restore.rs` | 更新重启或安装器关闭时误还原用户设置 |
| `proxy::tests` 里的 sha256 与引用检查 | 改了原样拷贝的代码，或桥接以外的模块引用它 |
| `tool_registry::tests`、`src/configuration/toolRegistry.test.ts`、`src/workbench/appCatalog.test.ts` | 注册表和 `contracts/tool-registry.golden.json` 对不上；前端的应用名单、顺序、名字和注册表对不上 |
| `tool_model_profile` 的向量测试、`src/model-profiles/lookupVectors.test.ts` | Rust 和 TS 查型号的结果在 `contracts/model-lookup.vectors.json` 之外出现新的分歧 |
| `src/i18n/*.test.ts` | 中英文案的键不一致、代码里写死中文 |
| `scripts/ci/run-rust-tests.py` | 点名测试消失、`#[ignore]` 名单漂移、测试被过滤掉 |

## 往哪看

- 提交改动前：[`CONTRIBUTING.md`](CONTRIBUTING.md)。
- 新增一个应用：[`docs/adding-a-tool.md`](docs/adding-a-tool.md)。
- 现状、问题、目标架构：[`docs/architecture/README.md`](docs/architecture/README.md)。迁移进度看 [07 迁移路线图](docs/architecture/07-migration-roadmap.md) 的状态列。
- 架构决策记录：[`docs/architecture/adr/`](docs/architecture/adr/)。
- 发版：[`deploy/self-update/README.md`](deploy/self-update/README.md)。
