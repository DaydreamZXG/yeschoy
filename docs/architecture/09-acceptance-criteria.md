# 09 验收标准

> 指标可复测：每条给出基线（本目录研究时实测）、目标、达成阶段和测量方法。基线的测量日期与代码基线（`main@cb453d2`）一致；每个阶段的实测值记在 [9.5](#p0-measurements)。

## 9.1 指标总表

| # | 指标 | 基线（实测） | 目标 | 阶段 | 测量方法 |
|---|---|---|---|---|---|
| M1 | 新增一个工具，Rust 侧适配器之外必改的文件数 | 12（ZCode，[02 · 2.8](02-core-flows-and-dependencies.md#tool-change-surface)） | ≤ 1（registry） | P1 | 下一个真实工具接入时，对照 02 · 2.8 的 ZCode 清单逐项打勾 |
| M2 | 完整 13 项工具列表的手写副本 | 6 | 0 | P1 | `rg '&str; 13]' src-tauri/src` 无结果；列表全部派生 |
| M3 | 前端工具知识散布点 | ≥ 8 处（activation、appCatalog、joinOutcome、cardInfo、undo、Join、Reveal、mockIpc） | golden 对齐测试 1 处强制，其余只做展示 | P1 | vitest golden 对齐测试绿；`rg` 抽查 |
| M4 | 跨层的依赖环（P2 起按检查脚本的 `LAYERS` 归层，不按目录） | 30 个模块一个大环 | 0（层内环白名单 ≤ 2） | P2 | `python3 scripts/ci/check_module_boundaries.py`（`layer_cycles`、`intra_layer_cycles`）；`module_graph.py` 同样输出 |
| M5 | `configure_desktop_tool_v2` 生产行数 | 929 | < 150 | P3 | `awk '/^pub async fn configure_desktop_tool_v2/,/^}$/' src-tauri/src/tool_activation.rs \| wc -l`（P3 后函数只剩包装器；编排主线另测 `awk '/^async fn attempt\(/,/^}$/' src-tauri/src/tool_activation/configure.rs \| wc -l`） |
| M6 | 最大单文件生产行数 | `tool_activation.rs` 3894 | 单文件 < 1500 | P3/P4 | `module_graph.py` 的 `largest_files` |
| M7 | `delete_created_tokens` 调用点 | 22 | 1（`Footprint::release`） | P3 | `rg -n 'delete_created_tokens' src-tauri/src`：定义 1 行 + 调用点 1 行 |
| M8 | `connection_recovery` 里的工具专属规则 | 约 50 条 / 21 处 | 0（引擎生产代码里没有应用名、slug、`tool_adapters::<应用>` 引用；规则在各适配器文件的 `impl ToolRecovery`，不另建 `restore.rs`，见 ADR-0005） | P4 | 9.4 的 M8 命令：去掉测试模块和注释行后无命中；再加往返守卫逐应用实测 |
| M9 | 转发请求管线样板实现份数 | 3（五个文件里 28 行命中） | 1（桥文件里 0 行命中，实现只在 `local_bridge/pipeline.rs`） | P5 | 9.4 的 M9 命令（去掉测试模块后无命中）+ 三桥一致性契约测试 `local_bridge/tests.rs` |
| M10 | IPC 漂移：未调用命令数 / mockIpc 缺 stub 数 | 12 / 8 | 0 / 0（豁免显式记录在 golden） | P0 | golden 对齐测试（Rust 侧 + 前端扫描 + mockIpc 三件） |
| M11 | 依赖相邻关系或整文件匹配的文本守卫 | G1–G6 全部依赖相邻/整文件 | 0。保留的文本守卫必须锚定单个函数体并登记在 06 · 6.11；sha256 清单、退出路径逐字节清单、契约 fixtures 显式保留 | P3/P4 | 守卫清单对照（06 · 6.11 表格逐项核销） |
| M12 | 测试写真实 HOME 的已知点 | 1（`device_scope`） | 0 | P0 | D4 修复 + 隔离棘轮测试 |
| M13 | [03](03-problems-and-tech-debt.md) 已核实缺陷 | D1–D12 | 全部关闭或显式归属阶段 | 按 03 · 3.3 矩阵 | 逐条 |
| M14 | 已知文档过期项 | > 15（`AGENTS.md` §13） | 0 已知 | P0 起持续 | 季度巡检清单 |
| M15 | CI 时长变化 | 基线记录于 P0 | 每阶段涨幅 ≤ 10% | 全程 | Actions 运行计时对比 |

## 9.2 每阶段退出条件

- **P0**：M10 = 0/0；M12 = 0；D1–D8、D11、D12 关闭；基线列全部有实测值。
- **P1**：M2 = 0；M3 对齐测试绿；M1 的清单类子项（六列表、bundle id、token_code）清零。
- **P2**：M4 达标（跨层环 0）；`--locked --offline` 冒烟通过；M15 达标。
- **P3**：M5、M7、M11 达标；M6 的 activation 部分达标（`tool_activation.rs` 与 `configure.rs` 各 < 1500 生产行，全仓库最大文件归 P4）；`cargo test --lib exit_restore` 全绿。
- **P4**：M8 = 0；M6（recovery < 1000 生产行）达标；旧 journal 格式仍可读（`.sealed` 格式没动，既有的旧格式测试保持绿，没有新建旧版本 fixture：真实旧版本落盘样本取不到，见 07 · PR-4.3）。
- **P5**：M9 达标；三桥一致性契约测试进 CI；D9 代码已改，**关闭还要真实 Claude Desktop 的手工验证记录（macOS + Windows，08 · R3），这一条没有完成，所以 D9 不算关闭**；T8 脚本绿。
- **P7**：`rg '@tauri-apps/api/core' src/kaifan --glob '!*.test.*'` 为 0（实际全前端非测试源码只剩 `src/ipc/invoke.ts`）；`Join.tsx` < 500 行；短类名棘轮生效；`pnpm typecheck` 覆盖 `connect/`、`download/`。
- **每阶段**：挑 3 条用户路径手工 QA（uxaudit 场景 + 至少一条真机路径：接入、还原、更新）。

## 9.3 反指标（防止为指标而指标）

- **M1 配 M2/M7**：必改文件变少不允许靠把工具逻辑塞进注册表达成。
- **M5/M6 配行为测试数**：行数下降必须伴随特征测试数量不降。
- **M11 配不变量清单**：删或改写一个文本守卫，必须先在 06 · 6.11 表格里登记它的行为替身或新锚点，表格本身是核销依据。
- 任何指标达成但对应行为测试缺失的，视为未达成。

## 9.4 复现命令

```bash
# M4 / M6 的模块与规模度量
python3 scripts/ci/check_module_boundaries.py            # 分层违规、层间环、层内环（CI 同款）
python3 docs/architecture/tools/module_graph.py          # 人读
python3 docs/architecture/tools/module_graph.py --json   # 机器读（cycles / layer_cycles / largest_files）

# M7 / M8 / M2 的漂移计数
rg -c 'delete_created_tokens' src-tauri/src
rg -n '"claude_code"|"zcode"' src-tauri/src --glob '!proxy/**' --glob '!tools/**'   # 残留字面量（含测试）
rg -n '&str; 13\]' src-tauri/src
# 只算生产代码的 slug 字面量：看 module_graph.py 输出的 tool_literals；
# 和别的版本比，先 git archive <rev> src-tauri/src 解到临时目录，再加 --src <目录>/src-tauri/src

# M8：还原引擎生产代码里的应用名（去掉测试模块和注释行；退出码 1 = 无命中）
for f in src-tauri/src/connection_recovery.rs src-tauri/src/connection_recovery/*.rs; do awk '/^#\[cfg\(test\)\]$/{getline n; if (n ~ /^mod tests/) exit; print; print n; next} {print}' "$f"; done \
  | rg -n -i 'claude_code|claude_desktop|codex_desktop|opencode|cline|hermes|openclaw|dsh_(web|desktop)|workbuddy|cursorpp|zcode|"pi"|tool_adapters::(claude|codex|cline|cursor|dsh|hermes|openclaw|opencode|pi|workbuddy|zcode)|野菜API' \
  | rg -v '^[0-9]+:\s*//'   # 退出码 1 = 没有命中

# M9：转发样板（五个文件的生产代码；退出码 1 = 没有命中。放到 9c024f3 上有 28 行命中，证明它测得出来）
PAT='MAX_REQUEST_BODY_BYTES|to_bytes\(request|credential\.resolve_model\(|bearer_auth\(|upstream_auth::attach|events\.send\(|fn locally_authorized|fn app_headers|fn with_app_headers|fn session_mark'
strip() { awk '/^#\[cfg\(test\)\]$/{getline n; if (n ~ /^mod tests/) exit; print; print n; next} {print}'; }
for f in claude_bridge claude_chat_bridge codex_responses_bridge opencode_bridge local_bridge; do strip < src-tauri/src/$f.rs; done | rg -n "$PAT"

# IPC 对齐（P0 之后由测试承担，不再手工数）
python3 scripts/ci/run-rust-tests.py                    # 名单与忽略集
cargo test --lib ipc_contract                            # golden 对齐（P0 落地后）
cargo test --lib tool_registry                           # 注册表快照（P1）
pnpm exec vitest run src/configuration/toolRegistry.test.ts src/model-profiles/lookupVectors.test.ts src/workbench   # 前端对齐（P1）

# P7：前端
rg -l '@tauri-apps/api/core' src --glob '!*.test.*'     # 只剩 src/ipc/invoke.ts（P7 前 18 个文件）
wc -l src/kaifan/Join.tsx                                # 207
pnpm exec vitest run src/ipc src/importDirection.test.ts src/kaifan/cssClassNames.test.ts src/kaifan/overlay.test.ts   # P7 的四组守卫
pnpm build:renderer && sha256sum dist/assets/*.css       # 前缀 da61b109…，拆分 CSS 前后相同
```

<a id="p0-measurements"></a>

## 9.5 实测记录

### P0 之后（本机 macOS arm64）

| # | 基线 | P0 后实测 | 怎么测的 |
|---|---|---|---|
| M2 | 6 | 未动，P1 处理 | `rg '&str; 13\]'` 只能命中其中 3 份（`ALLOWED_TOOLS`、`exit_restore::TOOLS`、`CONNECTION_TOOLS`），`TARGETS` 等写法不同。P1 验收改用注册表对齐测试，不再靠这条 `rg` |
| M4 | 30 个模块一个大环 | 不变：61 个模块（多出的是只在测试里编译的 `ipc_contract`）、184 条边、最大环 30 | `module_graph.py` |
| M5 | 929 | 929 | 9.4 的 `awk` |
| M6 | `tool_activation.rs` 3894 | 3896（D4 的 `device_scope_at` 多 2 行） | `module_graph.py` |
| M7 | 22 | 22 | `rg -c` 计 24 行：定义 1 行、`configure_desktop_tool_v2` 内 22 处、`restore_after_failure` 内 1 处。基线的 22 指函数内的调用点 |
| M10 | 12 / 8 | 0 / 0：golden 共 46 条，34 条 active，12 条 exempted 且都写了理由；mockIpc 缺 stub 0（P8 删了 6 个豁免命令后：40 条，34 条 active，6 条 exempted，仍都写了理由） | `cargo test --lib ipc_contract`、`pnpm exec vitest run src/dev/ipcContract.test.ts` |
| M12 | 1 | 0 | D4 修复和 `device_scope_at` 的测试；真实 `~/.yeschoy/device-id` 未被改动 |
| M13 | D1–D12 | D1–D8、D11、D12 已修（D1 于 P3 之后关闭，见 03 · D1 的处理行）；D9 代码已改、待真机验证（P5 之后）；D10 传输层已修（net_route、拒重定向、主机核对、哈希等值），内容签名待 10 决定 | 07 · 7.1 状态列 |
| M14 | > 15 | `AGENTS.md` §13「文档与代码不一致」原有 8 条，其中 4 条文档类已修。剩下 4 条是代码或仓库卫生问题（`download/yeschoyDownload.ts`、两个疑似废弃的脚本、`tests/work_packages/`、未使用的依赖）。P8 删了后两条的对象（`tests/work_packages/` 整个目录、5 个未用的 JS 依赖加 `@tailwindcss/oxide` 构建许可），§13 只剩前两条 | 逐条对照 |
| M15 | 记录于 P0 | 基线：`cb453d2` 的 CI 运行共 4 分 42 秒，其中 Windows 原生 4 分 32 秒、macOS 原生 3 分 01 秒、前端 51 秒。同一天 main 上另两次运行：Windows 5 分 03 秒～7 分 47 秒，macOS 2 分 06 秒～3 分 02 秒。P0 之后的时长要推送后才能测 | `gh run view <id> --json jobs` |

同一次检查里的测试结果：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 994 个测试通过、4 个声明过的忽略；`pnpm typecheck` 通过；`pnpm test:unit` 59 个测试文件、682 个测试通过；`scripts/ci` 13 个、`deploy/yeschoy-app` 10 个 Python 单测通过；T8 安全回归脚本通过。

<a id="p1-measurements"></a>

### P1 之后（本机 macOS arm64）

| # | 基线 | P1 后实测 | 怎么测的 |
|---|---|---|---|
| M1 | 12 | 清单类子项清零：工具清单、3 处 bundle id、`token_code`/`token_label`、可执行文件名、展示名都只在 `tool_registry.rs` 写一次。M1 本身没有测：要等下一个真实工具接入。照现行的 `docs/adding-a-tool.md`，适配器之外仍要改分派（`tool_activation`、`open_connection`）、还原规则（`connection_recovery`）、转发恢复（`lib.rs`），桌面应用还要改检测和 Windows exe 名 | 对照 `docs/adding-a-tool.md` |
| M2 | 6 | 0 | `rg -n '&str; 13\]' src-tauri/src` 无结果；`TARGETS`、`CONNECTION_TOOLS`、`ALLOWED_TOOLS` 已删除，`allowed()`、`exit_restore::TOOLS`、`account_v2` 清理循环改读注册表；`tool_registry::tests::the_golden_snapshot_matches_the_table` 守快照 |
| M3 | ≥ 8 处 | 1 处强制：`src/configuration/toolRegistry.test.ts` 核对 `ACTIVATION_TOOL_IDS` 的顺序、`WORKBENCH_APPS`/`RETIRED_APPS` 和 `acceptsNew`、应用名和 `displayName`，绿。`joinOutcome`、`cardInfo`、`undo`、`Join`、`Reveal`、`mockIpc` 仍手写，只做展示 | `pnpm exec vitest run src/configuration/toolRegistry.test.ts` |
| M4 | 30 个模块一个大环 | 62 个模块、192 条边、最大环 30，另有 `native_shell`/`ui_language` 两模块环。多出的 8 条边都指向 `tool_registry`，它不引用任何模块，不在环里 | `module_graph.py` |
| M6 | `tool_activation.rs` 3894 | 3808 | `module_graph.py` 的 `largest_files` |
| — | slug 字面量（生产代码） | 644 → 428。降得多的：`tool_activation.rs` 195 → 117、`tool_adapters/mod.rs` 53 → 3、`open_connection.rs` 52 → 26、`tool_credentials.rs` 23 → 7、`lib.rs` 16 → 8、`desktop_lifecycle.rs` 11 → 3、`exit_restore.rs` 与 `account_v2.rs` 各 13 → 0；新增 `tool_registry.rs` 19。没动的：`app_installation/catalog.rs` 49、`desktop_app_discovery.rs` 40、`manual_locations.rs` 13、`app_installation/cli.rs` 14 等。`tool_activation.rs` 的 117 里有 13 个在只给测试用的 `token_name` 里 | `module_graph.py` 的 `tool_literals`；基线用 `git archive cb453d2` 的源码加 `--src` 测 |

同一次检查里的测试结果：`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 999 个测试通过、4 个声明过的忽略；`pnpm typecheck` 通过；`pnpm test:unit` 61 个测试文件、702 个测试通过；`pnpm format:check` 只报 `src/installation/installerLocalization.test.ts`，这个文件在 `cb453d2` 上就不合格式，P1 没碰它。P1 没改 Python 脚本和 `connect/`，Python 单测和 T8 脚本没有重跑。Windows 分支本机编译不了，要靠 CI 的 Windows 任务。

<a id="p2-measurements"></a>

### P2 之后（本机 macOS arm64）

| # | 基线 | P2 后实测 | 怎么测的 |
|---|---|---|---|
| M4 | 30 个模块一个大环 | 达标。分层违规 12 → 0（PR-2.5 落地时点名的 12 条），层间环 0。层内环 2 个，都在 `INTRA_LAYER_CYCLES` 点名：station 层 4 个模块，tools 层 5 个模块。63 个模块、215 条边，最大模块环 5 | `check_module_boundaries.py`、`module_graph.py` |
| M6 | `tool_activation.rs` 3894 | 3787 | `module_graph.py` 的 `largest_files` |
| — | slug 字面量（生产代码） | 428 → 425。`validate_settings` 从 `open_connection.rs` 挪进 `tool_adapters/mod.rs`，后者 3 → 29，前者掉出前 15 名。PR-3.3 收分派时再降 | `module_graph.py` 的 `tool_literals` |
| M15 | 记录于 P0 | 没测：提交都在本地，没有推送 | — |

P2 退出条件里的 `--locked --offline` 冒烟：`cargo check --locked --offline --all-targets` 通过。crate 拆分推迟，所以没有 workspace 可测。

同一次检查里的测试结果：`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 1000 个测试通过、4 个声明过的忽略（P2 新增 `only_an_updated_projection_counts_as_installed`）；`scripts/ci` 26 个 Python 单测通过。P2 没改前端、`connect/` 和 deploy 脚本，前端测试、T8 脚本、`deploy/yeschoy-app` 单测没有重跑。Windows 分支（例如 `platform.rs` 里 Windows 版的 `open_system_browser`）本机编译不了，要靠 CI 的 Windows 任务。

<a id="p3-measurements"></a>

### P3 之后（本机 macOS arm64）

| # | 基线 | P3 后实测 | 怎么测的 |
|---|---|---|---|
| M5 | 929 | 达标。`configure_desktop_tool_v2` 剩 35 行包装器；编排主线 `attempt` 58 行；事务文件 `tool_activation/configure.rs` 1493 生产行 | 9.1 的两条 `awk` |
| M6 | `tool_activation.rs` 3894 | activation 部分达标：`tool_activation.rs` 881 生产行（测试约 2100 行）、`configure.rs` 1493。全仓库最大生产文件是 vendored 的 `proxy/providers/transform_codex_chat.rs`（2118），其次是 `account_v2.rs`（3180）与 `connection_recovery.rs`（1753），归 P4 | `module_graph.py` 的 `largest_files` |
| M7 | 22 | 达标。`rg -n` 计 2 行：定义 1 行（`tool_activation/tokens.rs`）+ 唯一调用点（`configure.rs` 的 `Footprint::release`） | `rg -n 'delete_created_tokens' src-tauri/src` |
| M11 | G1–G6 全部依赖相邻/整文件 | 达标（按修订目标）。G6 已删（换成 `handoff` 整表行为测试）；G1–G5 的接线断言改用 `function_body` 括号配对截取单个函数体，不再依赖函数相邻关系；逐字节清单扩到 12 个退出路径文件（含 `tool_activation/configure.rs`）。保留的文本守卫全部登记在 06 · 6.11：proxy sha256 清单、`only_the_bridges_reach_into_the_vendored_code`、`contracts/` fixtures、逐字节清单、锚定单函数的接线断言 | `cargo test --lib exit_restore`、06 · 6.11 对照 |
| M4 | 30 个模块一个大环 | 持平：63 个模块、211 条边、最大环 5，分层违规 0、层间环 0、层内环 2 个（白名单内） | `check_module_boundaries.py`、`module_graph.py` |

同一次检查里的测试结果：`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 1007 个测试通过、4 个声明过的忽略（P3 新增：`mint_tokens` 三个、`Footprint::discard/release` 两个，以及 S2/S3 的 `prepare_catalog` 与 `handoff` 测试）。P3 没改前端、`connect/` 和 deploy 脚本，前端测试、T8 脚本、Python 单测没有重跑。Windows 分支本机编译不了，要靠 CI 的 Windows 任务。

P3 之后补了后半段演练（07 · PR-3.5）：`configure.rs` 加 6 个测试，`python3 scripts/ci/run-rust-tests.py` 1017 个测试通过、4 个声明过的忽略，`fmt --check` 与 `clippy -D warnings` 通过。变异检查：分别跳过 `restore_after_failure` 里的凭据还原、`prepared.rollback()`、`Footprint::release` 里的撤日志，各有 2、1、3 个演练测试变红，改回后全绿。演练用的钥匙串是按线程生效的内存版，只覆盖不跳线程的路径（`spawn_blocking` 里的钥匙串访问会绕过它）。

<a id="p4-measurements"></a>

### P4 之后（本机 macOS arm64）

| # | 基线 | P4 后实测 | 怎么测的 |
|---|---|---|---|
| M8 | 约 50 条 / 21 处 | 达标。引擎生产代码（`connection_recovery.rs`、`merge.rs`、`follow.rs`，去掉测试模块和注释行）里应用名、slug、`tool_adapters::<应用>` 引用 0 处，9.4 的命令退出码 1。同一条命令放到搬迁中途的 `ba703ed` 上有 54 行命中，证明它测得出来。剩下的应用名只有 1 处用户可见文案（手动恢复说明）和 10 处注释。规则在 12 个适配器文件的 `impl ToolRecovery`（14 个方法，53 处实现） | 9.4 的 M8 命令 |
| M6 | `tool_activation.rs` 3894 | recovery 部分达标：`connection_recovery.rs` 生产 1753（P3 之后）→ 773 行，拆出 `connection_recovery/merge.rs` 355、`follow.rs` 198。全仓库生产行最大的几个：vendored `transform_codex_chat.rs` 2118、`account_v2.rs` 3180、`dsh_web.rs` 1714、`tool_activation/configure.rs` 1548、`desktop_app_discovery.rs` 1436。`tool_activation.rs` 881 | `module_graph.py` 的 `largest_files` |
| M4 | 30 个模块一个大环 | 持平：63 个模块、206 条边，分层违规 0、层间环 0、层内环 2 个（白名单内）。适配器与还原引擎之间没有新增边：引擎依赖 `tool_adapters::recovery` 这一个入口 | `check_module_boundaries.py`、`module_graph.py` |
| — | slug 字面量（生产代码） | 428（P1 后）→ 309 | `module_graph.py` 的 `tool_literals` |

覆盖补洞：搬完后给 53 处 `ToolRecovery` 实现逐个埋点（每个实现第一行往临时文件追加一行，不改行为），跑全量，看哪些被任何一条测试走到。第一次 42 / 53：5 个应用的 `legacy_clean`（Cursor++、OpenCode、Pi、ZCode、DSH 网页版）、Pi 与 DSH 网页版的 `outdated_gateway`、DSH 两个的 `may_have_been_moved_away`、DSH 桌面版的 `without_imported_copy`、Claude Desktop 的 `legacy_claims_mode` 没人走到，也就是这些规则搬家前后都没有测试守着。补了 7 条经引擎入口的测试（`pi_/opencode_/dsh_legacy_clean_*`、`zcode_and_cursorpp_legacy_clean_*`、`the_retired_15730_gateway_*`、`a_legacy_claude_desktop_connection_*`、`a_settings_file_dsh_moved_away_*`），再埋点跑一次 53 / 53。这 7 条测试**原样放回搬移前的 `ba703ed`（规则还在引擎里的那一版）上跑，全部通过**：断言写的是旧行为，新代码通过说明搬移没有改动这些规则。埋点用的是一次性脚本，没有进仓库。

同一次检查里的测试结果：`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 1028 个测试通过、4 个声明过的忽略（P3 之后是 1017；P4 新增 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added`、`zcode_restore_takes_ours_out_after_zcode_rewrote_them`、`every_tool_tells_its_own_files_from_changed_ones`、`dsh_and_zcode_refresh_stale_capabilities_through_the_engine` 与上面 7 条）。P4 没改前端、`connect/` 和 deploy 脚本，前端测试、T8 脚本、Python 单测没有重跑。**没验证**：Windows 分支本机编译不了，往返守卫只在 unix 上跑，要靠推送后 CI 的 Windows 任务；`ToolRecovery` 对真实旧版本落盘的 journal 没有样本可测。

<a id="p5-measurements"></a>

### P5 之后（本机 macOS arm64）

| # | 基线 | P5 后实测 | 怎么测的 |
|---|---|---|---|
| M9 | 28 行命中 | 达标。五个文件（`claude_bridge`、`claude_chat_bridge`、`codex_responses_bridge`、`opencode_bridge`、`local_bridge`）生产代码里 0 行命中，退出码 1；同一条命令在重构前的 `9c024f3` 上命中 28 行，其中 `local_bridge.rs` 里有 4 个函数定义。这些实现现在只在 `local_bridge/pipeline.rs`（309 行）；`local_bridge.rs` 从 422 行（测试已搬到 `tests.rs` 之后的 `9c024f3`）降到 268 行，只剩运行时骨架 | 9.4 的 M9 命令 |
| M4 | 30 个模块一个大环 | 持平：64 个模块（比 P4 多的一个是 `upstream_auth`）、层间环 0、分层违规 0、层内环 2。`bridges → station` 只许 `upstream_auth`：把桥改回直调 `account_v2` 会得到 violations=1（变异验证） | `check_module_boundaries.py`；`python3 -B -m unittest scripts.ci.test_check_module_boundaries` |
| D9 | 本机任何进程都能读 Claude 桥的模型清单 | **代码已改，真机未验证。** Claude 桥 `/v1/models` 与 `/v1/messages` 同一道门；契约测试对 Claude 与 OpenCode 各跑：无凭据、错令牌、站点 key、错 `x-api-key` 全部 401 且不泄露型号，Bearer 与 `x-api-key` 两种本地令牌都 200 且响应里没有任何 key；变异（去掉 Claude 的检查）让该测试在 "claude: no credential" 处变红 | `cargo test --lib local_bridge::tests::the_model_list` |

同一次检查里的测试结果：`cargo fmt`、`cargo clippy --locked --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 1038 个测试通过、4 个声明过的忽略（P4 之后是 1028；P5 新增 10 个：三桥契约测试 6 个（模型清单那条只对有该端点的两座桥跑）、`credential_for` 与会话标记的管线测试 2 个、`upstream_auth` 2 个，管线搬家时 `local_bridge` 里原有的测试保留）；T8 安全回归脚本通过。

**管线重构的变异验证**（每次改一处、跑契约测试、还原并确认 `git status` 干净）：`relay` 对所有答复都报验证、`credential_for` 越权时回落到默认 key、`post_upstream` 发错 key，三种都被契约测试抓到；先于重构做的三种（OpenCode 用默认 key、Codex 漏贴站点凭据、Claude 越权回落）也各自让对应测试变红。

**D9 的静态证据（不是真机验证）。** 本机装有 Claude Desktop 4.29.0。检索它的 `app.asar`，模型发现函数 `opn(baseUrl, bearer, authScheme, headers)` 对 `GET ${base}/v1/models?limit=1000` 的做法是：auth scheme 是 `x-api-key` 就发 `x-api-key`，否则发 `Authorization: Bearer <key>`，并带 `anthropic-version`；key 是 profile 里写的 `inferenceGatewayApiKey`，也就是我们写进去的本地令牌，scheme 默认 bearer。所以预期两种写法都过得了新的门。这是读代码的结论：**没有**在真机上接入、重启 Claude Desktop、看模型列表是否照常出现。万一 Desktop 发现模型时不带凭据，桥会记一行 `claude_bridge stage=model_discovery_unauthorized surface=desktop`，从 `~/.yeschoy/logs/yeschoy.log` 就能看出来。

**没验证**：Claude Desktop 真机（macOS、Windows）；Windows 分支本机编译不了，要靠推送后 CI 的 Windows 任务；M15（CI 时长）要推送后才能测。P5 没改前端、`connect/` 和 deploy 脚本，前端测试、Python 单测没有重跑。

<a id="p7-measurements"></a>

### P7 之后（本机 macOS arm64）

| # | 基线 | P7 后实测 | 怎么测的 |
|---|---|---|---|
| M3 | ≥ 8 处 | 维持 1 处强制（`toolRegistry.test.ts` 绿）。`Join` 拆开后，应用专属的分支（`cursorpp`、`workbuddy`）散在 `JoinNotes`、`JoinFooter`、`joinPricing` 里，仍是展示，不在强制范围 | `pnpm exec vitest run src/configuration/toolRegistry.test.ts` |
| — | 直接 import `@tauri-apps/api/core` 的前端文件 | 18 → 1。非测试源码里只剩 `src/ipc/invoke.ts`，`src/kaifan/` 里 0 个；`ipc/boundary.test.ts` 守着，别处再碰、手拼 requestId、再抄 reasonCode 正则或对象谓词都会红 | 9.4 的 P7 第一条 |
| — | `Join.tsx` | 1692 → 207 行；三个 hook 共 930 行，六个子组件最大 311 行 | `wc -l` |
| — | `KaifanApp.tsx` | 775 → 735 行；`useState` 20 → 14，ref、effect 各 12 不变；叠放规矩在 `overlay.ts`（91 行），`overlay.test.ts` 12 条 | `rg -o 'useState[<(]' src/kaifan/KaifanApp.tsx \| wc -l` |
| — | `kaifan.css` | 2899 → 14 行（只剩 `@import`）；`styles/*.css` 7 份共 2900 行；构建产物 `dist/assets/*.css` 与拆前逐字节相同 | `wc -l`、9.4 的 sha256 |
| — | 全局短类名（≤ 3 字符） | 87 个（研究时估 88，postcss 实测 87），清单只减不增 | `cssClassNames.test.ts` |
| — | `account/` → `configuration/` 的 import | 有 → 0；线路 ID 在 `account/lineId.ts`；死代码 `configuration/preview.ts` 已删 | `importDirection.test.ts` |
| — | `pnpm typecheck` 覆盖范围 | 加上 `connect/`、`download/`，修了 9 处类型错误 | `pnpm typecheck` |

同一次检查里的测试结果（P7 全部提交之后）：`pnpm typecheck` 通过；`pnpm test:unit` 66 个测试文件、722 个测试通过（P0 时 59 个、682 个）；`pnpm format:check` 只报 `src/installation/installerLocalization.test.ts`（`cb453d2` 上就不合格式，没碰）；`pnpm build:renderer` 通过；`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 1038 个测试通过、4 个声明过的忽略（和 P5 之后一样，P7 没改 Rust）；`check_module_boundaries.py`：64 个模块、违规 0、层间环 0、层内环 2；`scripts/ci` 26 个 Python 单测通过。每个 P7 提交后各跑过自己那一部分，这是最后一遍全量复验。

**变异验证**（改一处、跑测试、还原并确认 `git status` 干净）：`Join` 的 `choose` 去掉 `claim()`、`restart` 不按 `initialApp` 认领、短类名清单里加一个新类名、`styles/` 里多一个没被 import 的文件、领域文件夹里加一条 `import … kaifan`、`account` 里加一条 `import … configuration`、别处 import 原生 core、手拼 requestId、再抄 reasonCode 正则或对象谓词（`ipc/boundary.test.ts` 的三类）、`download/entry.ts` 里加一个类型错误、`overlay.ts` 里面板不收名片、连接不收接入、接好不清记号，每一种都让对应的守卫变红。

**没验证**：真机上没点过新前端，只在浏览器里用 uxaudit 假数据目检了叠放（账本、公告、设置、名片、接入、连接站点的相互顶掉）和接入流程，页面无报错；手工 QA 的三条真机路径（接入、还原、更新）没做；M15 要推送后才能测。

### P8 之后（本机 macOS arm64）

P8 是持续治理，这一轮做的事和度量变化（每项提交后各跑过自己那一部分，下面是最后一遍全量复验）：

| 指标 | P7 之后 | P8 之后 | 复现 |
|---|---|---|---|
| 注册的 Tauri 命令 | 46（34 个前端在调用） | 40（golden 34 条 active + 6 条 exempted，M10 仍为 0 / 0） | `cargo test --lib ipc_contract`、`pnpm exec vitest run src/dev`（4 个） |
| Rust 顶层模块 | 64 | 60（`tool_discovery_v2`、`service_catalog`、`service_catalog_core`、`config_reveal` 随命令删除）；依赖边 195，边界违规 0、层间环 0、层内环 2 | `python3 scripts/ci/check_module_boundaries.py`、`module_graph.py` |
| 前端依赖 | — | 删 `sonner`、`@tauri-apps/plugin-dialog/log/process/updater` 和 `@tailwindcss/oxide` 的构建许可；`pnpm install --frozen-lockfile`、`build:renderer` 通过 | `pnpm install --frozen-lockfile` |
| Rust 直接依赖 | — | 加 `minisign-verify =0.2.5`（本来就在 `Cargo.lock` 和本地缓存里，lock 只多一行依赖关系） | `cargo test --lib --locked --offline` |
| `tests/work_packages/` | 9 个过期脚本 | 整个目录删除；`connectivity-native.json` 挪到 `contracts/fixtures/` | `ls tests` |
| 型号查找向量 | 15 条，2 条分歧 | 16 条，2 条有意分歧（Claude 官方写法）；Rust 档位后缀不分大小写 | `cargo test --lib tool_model_profile`、`pnpm exec vitest run src/model-profiles/lookupVectors.test.ts` |
| 远程目录信任 | 只靠同一主机上的 `.sha256` | 可选 minisign 签名（Q3），公钥编入才强制 | `cargo test --lib model_catalog`（19 个，新增 10） |
| 发布门禁 | 只到 `cargo fmt --check` | 另核对这个提交上的 `Native tests` 已成功（Q9） | `python3 -B -m unittest discover -s scripts/ci` |

同一次检查里的测试结果：`cargo fmt --check`、`cargo clippy --locked --offline --all-targets -- -D warnings` 通过；`python3 scripts/ci/run-rust-tests.py` 1029 个测试通过、4 个声明过的忽略（P7 之后是 1038；净减少来自随命令一起删掉的单测，Q10 加 1 个、Q3 加 10 个）；`pnpm typecheck` 通过；`pnpm test:unit` 67 个测试文件、731 个测试通过（P7 之后 66 个、722 个）；`pnpm format:check` 仍只报 `src/installation/installerLocalization.test.ts`（基线就不合格式，没碰）；`pnpm build:renderer` 通过；`scripts/ci` 34 个 Python 单测、`deploy/yeschoy-app` 10 个通过。

**变异验证**：Q10 的档位后缀（改回区分大小写）、Q3 的验签（跳过验签、放开老式签名、从不要签名）、发布脚本（跳过自检、保留旧签名）、`require_green_ci.py`（接受任何结论、接受没跑完的、忽略缺失的检查、忽略红的可选腿），每一种都让对应的测试变红，还原后全绿。发布脚本里「忽略 minisign 签名失败」这一种没变红：签不出文件时随后的自检也会失败，两道检查互为后备，行为没有缺口。

**没验证**：
- Q3 没有真实签名密钥，也没用真实的 `minisign` 命令行把发布走一遍（本机没有）；脚本调用方式按官方文档的参数写、用桩测了流程，签名格式的兼容只靠 `minisign-verify` 自带的真实签名向量。
- Q9 新增的门禁步骤没在真实的 `release.yml` 运行里跑过（本机没有 actionlint，也不能推送）；只拿线上 main 当前提交的真实检查结果喂过脚本。
- 删掉的 6 个 IPC 命令和相关的 Windows、Linux 代码没在 Windows、Linux 上编译过，要推送后看 CI（M15 同理）。
