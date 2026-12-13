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

## 附录：12 个未调用命令的处置

### PR-0.4：先全部豁免

PR-0.4 把 12 个命令全部登记为 `exempted`，**不删任何命令**：P0 的原则是行为不变，删除命令会连带删模块，也要改 `lib.rs` 的注册表，应当单独成 PR。

### P8：删 6 个，留 6 个

维护者把处置交给实现者按这里的建议办。删除时的验证：`cargo clippy --all-targets -- -D warnings`（用来找出连带变成死代码的东西）、`python3 scripts/ci/run-rust-tests.py` 1019 个通过（删之前 1039，少的 20 个都是被删代码自己的测试）、`check_module_boundaries.py` 违规 0、`pnpm exec vitest run src/dev`。

| 命令 | 处置 | 做了什么 |
|---|---|---|
| `scan_tools_read_only_v2` | **已删** | 连同 `tool_discovery_v2.rs`；`tool_selection_core.rs` 里只有它用的 `Inventory` 等也删了，只剩 `is_app_component`（`manual_locations` 在用） |
| `set_window_appearance` | **已删** | 只删命令，`window_appearance::initialize` 保留；`Palette`、请求结构体一并删（界面只有深色） |
| `read_public_service_catalog` | **已删** | 先确认 `service_catalog_core` 没有别的用处（只有这条命令和自己的测试用），于是 `service_catalog.rs`、`service_catalog_core.rs` 一并删；`contracts/desktop-bootstrap.v1.schema.json` 和两份 fixtures 只剩它们引用，也删了（schema 标题就写着「Future」，真正在用的 bootstrap 解析在 `account_v2/neutral.rs`） |
| `open_config_folder` | **已删** | 连同 `config_reveal.rs` 和只给它用的 `openclaw::config_dir`。它会调系统的 open/explorer/xdg-open，闲置时是白送给页面的能力 |
| `station_trust_state_v1`、`station_trust_forget_v1` | **已删** | `station_trust::list` 删掉；`forget` 只剩测试清理用，改成 `#[cfg(test)]` |
| `scan_desktop_apps_read_only`、`scan_tools_read_only` | **留着，仍豁免** | 原建议是只删入口。实测删入口会让 `classify`、`DesktopAppObservation`、`tool_discovery_core` 的分类与版本探测等一大片代码连带变成死代码（编译器列了 40 多条），而 `desktop_app_discovery_core.rs` 里的 `LocationHint` 等带按平台的 `dead_code` 豁免，`tool_discovery.rs` 的 `version_command` 有 Windows 专用版本。本机只能编译 macOS，Windows、Linux 上会不会冒出新的死代码警告验证不了。等推送后的 CI 能验证 Windows，再单独删 |
| `check_line_connectivity_read_only` | **留着，仍豁免** | 诊断页的原生侧和前端解码器（`src/diagnostics/contract.ts`）都在，两侧共读 `contracts/fixtures/connectivity-native.json`，只差界面入口；命令只查固定主机，没有输入能指向别处。要不要做诊断页是产品决定 |
| `station_connect_*_loopback_*`（3 个） | **留着，仍豁免** | 站点的 bootstrap 声明开启才可用（`loopback_oauth_enabled_for_bootstrap`），站长文档 `docs/station-connect-protocol.md` 把它列为可选备用流程。删它等于改站长文档里的承诺 |

`src-tauri/capabilities/default.json` 的说明原来写着「bundled read-only tool discovery and fixed-host DNS and TCP-443 diagnostics」，与实际权限（只有 `core:default` 加窗口控制）不符，已改成与实际一致。

**怎么改状态**：界面开始调用某个 `exempted` 命令时，把它改成 `active` 并在 `src/dev/mockIpc.ts` 补假实现；删除命令时，同时删 golden 里的条目。两侧测试（`cargo test --lib ipc_contract`、`pnpm exec vitest run src/dev/ipcContract.test.ts`）会指出漏掉的一边。
