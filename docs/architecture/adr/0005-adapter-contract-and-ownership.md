# ADR-0005：适配器小契约 + 所有权即数据

- 状态：提议
- 日期：2026-12
- 决策人：维护者（待批准）

## 背景

[03](../03-problems-and-tech-debt.md) S3/S4：适配器无 trait、`prepare` 三种签名、12 份相同 `config_error`、7 份 `resume_if_configured`、9 份 `ycg-` 检查；同时 `connection_recovery` 里约 50 条工具专属规则散在 21 处，还原钩子靠嗅探文件内容（不接收工具 ID），适配器常量被复制成字面量（`"野菜API"`）。

## 决策

1. 适配器实现小 trait：必需面 = 1 个关联常量（`ID`）+ 2 个方法（`prepare`、`ownership`）；可选能力独立成小 trait（`Resumable`、`Restorable`、`Refreshable`、`TakesOverLogin`），默认实现共享骨架（[06](../06-target-architecture.md) §6.4）。
2. `Ownership` 用数据声明每个工具拥有哪些文件、哪些键、旧版本残留常量（residue 清单）（[06](../06-target-architecture.md) §6.6）。
3. 工具专属还原规则搬进各适配器的 `restore.rs`；`connection_recovery` 只留通用引擎（加密日志、三方合并、格式编解码）。
4. 纪律：出现第 4 个必需项之前必须新写 ADR；`ToolSpec` 新增字段必须对应一个已存在的重复点。

## 理由

- cc-switch 4.x：所有权声明为数据（`floor.rs`）+ 残留清单（`residue.rs`），是被数据丢失问题逼出来的实践（[04](../04-external-research.md) §4.1）。
- clash-verge-rev #7831：键的归属不声明清楚，用户不知道自己的修改被丢弃了。
- new-api 的 16 方法 `Adaptor` 大量空桩、LiteLLM 基类 36 钩子：胖接口必然退化，必需面越小越好。

## 后果

**正面**：新适配器有唯一模板；还原引擎不再随工具增长；「适配器改了常量、还原侧还认旧值」由 residue 清单和 `prepare ⊆ ownership` 守卫拦住。
**负面**：每个工具多写一份 Ownership 声明（一次性成本）；声明可能说谎——靠 still_ours fixture 三态输入缓解（[06](../06-target-architecture.md) §6.15 第 2 条）。

## 合规验证

`prepare ⊆ ownership` 守卫测试进 CI；[09](../09-acceptance-criteria.md) M8 = 0；每工具一组 still_ours fixture（我们写的 / 用户改过的 / 别人的）。
