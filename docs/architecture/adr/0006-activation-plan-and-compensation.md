# ADR-0006：接入编排改为具名阶段函数与统一收回

- 状态：已接受（改道后落地，P3）
- 日期：2026-12（补记于 P3 落地时）
- 决策人：维护者

## 背景

[03](../03-problems-and-tech-debt.md) S2：`configure_desktop_tool_v2` 929 行、67 个 `return`、22 处 `delete_created_tokens`、7 处 `abandon`、11 个取消检查点，回滚逻辑在每个出错分支手写；没有测试直接调用它。当时以为 `exit_restore.rs` 的 G1–G5 在守它的顺序——P3 实测后确认那组守卫守的是**退出接线**（更新器/安装器退出绝不还原用户设置等），并不覆盖接入顺序。

## 决策

1. 接入事务拆成 `tool_activation/configure.rs` 的具名阶段函数：`run → attempt` 一条主线从上往下读就是接入顺序（准入 → `authenticate` → `stage` → `apply` → `deliver`），各步只带原因码，投影在最后出口拼一次。
2. 收回逻辑归一：`Footprint` 边做边记本次接入留下的痕迹；提交前停下走 `Footprint::discard`，提交后失败走 `roll_back`（先还原文件、Codex 历史、凭据、登录态、转发），两者共用 `Footprint::release` 收尾——删本次铸的令牌，**最后**撤日志。`delete_created_tokens` 只剩这一个调用点。
3. 三条不变量由类型和签名保证：`publish` 同步且必须传入 pending 日志的 `Record`（先记日志再写文件）；发布凭据到提交文件之间没有 `await`（无取消点）；提交后还原失败 fail-closed（保留令牌与 pending 日志，`finish_interrupted` 下次先处理）。
4. IPC 名称与语义不变；`FileTransaction` 继续负责单文件原子性，编排负责跨步骤顺序、取消点和收回。
5. **不做**原计划的纯函数 `build_plan` + 闭包执行器（初版决策见本节下方的历史记录）。步骤之间要传的上下文（leases、日志、凭据、安装、取消信号）很杂，执行器方案要为此发明一整套上下文类型，换来的只是「顺序能打印出来」，而顺序在主线函数里同样可读；且真实还原顺序不是逆序（见下），「逆序 undo」的前提就不成立。

## 理由

- chezmoi 的启示（可测试的编排）仍然成立，但实现路径换成了「主线函数 + 可注入的判定/收回函数」：需要 Tauri handle、钥匙串、真网络的部分留在阶段函数里；`mint_tokens`、`surviving_bindings`、`needs_claude_login_consent`、`Footprint::discard/release` 抽出来用 `FakeTokens` 和临时目录 `Store::at` 直接测。
- 22 份回滚样板是已知缺陷的温床（漏一个分支 = 泄漏一把站点令牌）；归一之后收回路径只有一条，测试只打这一条。
- 提交后的还原**不是逆序撤销**，是 fail-closed 的固定顺序：文件（按 `requires_reload` 分 `restore_attempt` / `prepared.rollback`）→ Codex 历史 → 凭据 → 登录态 → 本机转发；任何一步失败就停，令牌与 pending 日志保留。文件必须先于凭据还原（文件里引用着新密钥），登录态放在文件与凭据之后（它们失败时回执仍是 pending，restore 会连登录态一起搬回去）——这些约束都不是「逆序」能表达的。

## 后果

**正面**：收回路径只有一处；不变量从「读源码相信」变成「签名 + 行为测试」；阶段函数各自的失败路径可测（`mint_tokens` 的跳过/全局失败/取消，`discard` 的删令牌与撤日志）。
**负面**：整条命令没法直接驱动。后半段（提交、生效、还原、交付）已用 Cursor++ 加粘贴密钥演练过；前半段（鉴权、铸令牌、探测、应用发现）、桌面应用重启路径和本机转发的还原仍测不到，这几段的接线靠全量测试和评审兜住，是全案残留的最大风险（[06](../06-target-architecture.md) · 6.15）。

## 合规验证

[09](../09-acceptance-criteria.md) M5（包装器 35 行 < 150）、M7（= 1）；新增 5 个行为测试绿（`mint_tokens` 三个、`Footprint::discard/release` 两个）；`python3 scripts/ci/run-rust-tests.py` 1007 通过、4 忽略。

## 历史记录：被替换的初版决策

初版（2026-12，状态「提议」）写的是：纯函数 `build_plan` 产出步骤序列，执行器顺序执行、失败时逆序补偿；三条不变量变成计划结构断言。P3 落地前按本节第 5 条改道。改道的直接原因：`Footprint` 方案用十分之一的机制拿到了同一个目标（收回只有一个实现），且不需要为步骤间上下文发明类型。
