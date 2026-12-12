# ADR-0003：工具注册表——封闭枚举 + 常量描述表 + golden 对齐

- 状态：提议
- 日期：2026-12
- 决策人：维护者（待批准）

## 背景

[03](../03-problems-and-tech-debt.md) S1：工具 ID 是 `&str`，完整的 13 项列表在 Rust 里手写了 6 份、前端 2 份，彼此没有一致性测试；新增 ZCode 改 27 个文本文件；字符串匹配允许 `_ =>`，已经造成两个已核实缺陷（D2 未知工具名显示错、D3 `unreachable!` panic 路径）。

## 决策

1. `ToolId` 封闭枚举 + `ToolSpec` 常量描述表 + `TOOLS: [ToolSpec; 13]`，`ToolId::spec()` 关联取规格（[06](../06-target-architecture.md) §6.3）。
2. 现有 6 份列表全部改为从 `TOOLS` 派生或被方法取代；slug（IPC/磁盘字符串）只存在于此表。
3. `contracts/tool-registry.golden.json` 由 Rust 测试导出比对；前端 Vitest 读同一份文件对齐 `ACTIVATION_TOOL_IDS` / `WORKBENCH_APPS`。前端不生成代码，仍手写，漂移由测试强制。
4. 不用 `inventory`/`linkme` 链接期注册（不透明、离线构建更脆弱、丢失穷尽性检查）。

## 理由

- cc-switch 4.x 用封闭枚举 + `const fn spec()` 且规范明令禁止 `_ =>`（[04](../04-external-research.md) §4.1）；它曾因工具配置管理出过数据丢失级问题（#6902、#2871）。
- new-api 的 16 方法接口退化成空桩的教训 → 描述表保持字段克制（见 ADR-0005 同源纪律）。

## 后果

**正面**：新增工具时编译器指出所有待办；D2/D3 这类漏改不可能再发生；Rust/TS 两套清单漂移被测试拦截。
**负面**：注册表可能长成上帝对象——缓解：字段必须对应一个已存在的重复点，第 12 个字段前强制 ADR 复审（[06](../06-target-architecture.md) §6.15 第 1 条）。

## 合规验证

[09](../09-acceptance-criteria.md) M2 = 0；golden 三件套（Rust、前端、mockIpc）测试绿；`rg '"claude_code"'` 类字面量只出现在 registry 与适配器自身。

## 实施记录（P1）

- 决策 1、2、3、4 已落地，文件是 `src-tauri/src/tool_registry.rs`，字段 9 个，和 06 §6.3 设计稿的差异写在那一节。
- M2 = 0：`rg -n '&str; 13\]' src-tauri/src` 无结果，六份列表都已删除或改读注册表。
- golden：Rust 的 `tool_registry::tests::the_golden_snapshot_matches_the_table` 和前端的 `src/configuration/toolRegistry.test.ts` 都是绿的。mockIpc 的应用名单（`targets()`）还是手写，没有对齐到这份 golden，算没做完的一项。
- 字面量那条没有达成：生产代码里的 slug 字面量从 644 降到 428，剩下的在适配器分派、还原规则、安装和检测里。按本 ADR 的字段纪律，这些只在一处使用的事实不进注册表，等 P3/P4 把分派和还原规则搬进各适配器后再复测（[09 · 9.5](../09-acceptance-criteria.md#p1-measurements)）。
