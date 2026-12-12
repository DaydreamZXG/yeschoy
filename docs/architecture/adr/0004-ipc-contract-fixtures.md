# ADR-0004：IPC 契约用 golden 清单钉住，手写解码器保留，不引入代码生成

- 状态：提议
- 日期：2026-12
- 决策人：维护者（待批准）

## 背景

[03](../03-problems-and-tech-debt.md) S8：46 个注册命令、前端调用 34 个、12 个注册但从未调用；`mockIpc` 缺 8 个被调用的命令、多出 4 个死桩；没有契约的共享来源，改一个字段要同步 Rust、TS 解码器、mock、测试四处，无机制提醒。

## 决策

1. `contracts/ipc-commands.golden.json` 是命令清单的唯一事实来源：名称、一行职责、状态（active / exempted-with-reason）。Rust 测试从 `generate_handler!` 断言一致。
2. 前端新增 `src/ipc/` 客户端层：全前端一份 requestId 生成器、一份对象谓词、一份 `reasonCode` 正则；界面组件不再直接 `invoke`。
3. **手写解码器保留**：`schemaVersion`、`requestId` 回显、键数量、`deny_unknown_fields` 对齐、错误码语义是运行时校验，类型生成覆盖不了。
4. 不引入 tauri-specta（rc 版本，与 `=` 锁版本和离线构建策略冲突）；ts-rs 记为可选项（[10](../10-open-questions.md) Q7），等 golden 机制跑了两个版本后再评估。
5. 12 个未调用命令在 P0 逐个处置：删除或豁免并写明理由，处置记录回填本 ADR 附录。

## 后果

**正面**：IPC 漂移（多注册、漏 mock、死桩）全部变成测试失败；`kaifan/` 组件与传输细节解耦。
**负面**：解码器样板仍手写（重复被压到一份但不是零）；golden 更新多一步（PR 检查清单第 4 条禁止只改一边）。

## 合规验证

[09](../09-acceptance-criteria.md) M10 = 0/0；`rg '@tauri-apps/api/core' src/kaifan --glob '!*.test.*'` 为 0（P7 已达成，实际全前端非测试源码只剩 `src/ipc/invoke.ts`）；`src/dev` uxaudit 场景不抛 `unstubbed:*`。

## 附录：12 个未调用命令的处置（PR-0.4）

PR-0.4 先把 12 个命令全部登记为 `exempted`，**不删任何命令**：P0 的原则是行为不变，删除命令会连带删模块，也要改 `lib.rs` 的注册表，应当单独成 PR，由维护者逐条拍板。理由原文在 `contracts/ipc-commands.golden.json` 的 `reason` 字段；下表是建议。

| 命令 | 现状（已核实） | 建议 |
|---|---|---|
| `scan_tools_read_only_v2` | 已被 `scan_activation_targets_v1` 取代；`tool_discovery_v2.rs` 只为它存在 | 删除命令和模块 |
| `set_window_appearance` | 界面只有深色主题；`window_appearance::initialize` 启动时仍在用 | 只删命令，保留 `initialize` |
| `read_public_service_catalog` | 只有 `service_catalog.rs` 自己的测试调用 | 删除候选；先确认 `service_catalog_core` 是否另有用处 |
| `scan_desktop_apps_read_only`、`scan_tools_read_only` | 冻结契约 `desktop-app-discovery@v1`、`tool-discovery-scan@v1` 的入口；检测模块本身仍被多处使用 | 维护者确认冻结契约是否还要对外承诺；不承诺就只删命令入口 |
| `check_line_connectivity_read_only` | `capabilities/default.json` 的说明（RU-005）仍提到这项诊断；`connectivity.rs` 只为它存在 | 维护者决定：接回诊断页，或连同模块删除并改 capabilities 说明 |
| `open_config_folder` | PRD 6.8 高级模式能力，界面没有入口；`config_reveal.rs` 只为它存在 | 同上：接回或删除 |
| `station_connect_*_loopback_*`（3 个） | T7 回环 OAuth + PKCE 备用流程；`station_connect_loopback.rs` 只为它们存在 | 维护者决定是否还需要备用流程；不需要就整体删除 |
| `station_trust_state_v1`、`station_trust_forget_v1` | 没有「管理已信任站点」的界面 | 若近期不做管理界面，删除；`forget` 是会改状态的命令，闲置时更没必要暴露 |

**怎么改状态**：界面开始调用某个 `exempted` 命令时，把它改成 `active` 并在 `src/dev/mockIpc.ts` 补假实现；删除命令时，同时删 golden 里的条目。两侧测试（`cargo test --lib ipc_contract`、`pnpm exec vitest run src/dev/ipcContract.test.ts`）会指出漏掉的一边。
