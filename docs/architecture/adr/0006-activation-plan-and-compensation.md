# ADR-0006：接入编排改为显式计划与补偿步骤

- 状态：提议
- 日期：2026-12
- 决策人：维护者（待批准）

## 背景

[03](../03-problems-and-tech-debt.md) S2：`configure_desktop_tool_v2` 929 行、63 个 `return`、22 处 `delete_created_tokens`、7 处 `abandon`，回滚逻辑在每个出错分支手写；没有测试直接调用它；顺序正确性靠 `exit_restore.rs` 的源码文本守卫。

## 决策

1. 接入事务 = 纯函数 `build_plan` 产出步骤序列 + 执行器顺序执行、失败时逆序补偿（[06](../06-target-architecture.md) §6.5）。
2. 三条不变量变成计划结构断言（journal 先于 commit；凭据发布与提交之间无取消点；写文件的步骤必带 undo）。
3. IPC 名称与语义不变；`FileTransaction` 继续负责单文件原子性，Plan 负责跨步骤顺序。
4. 迁移按 [07](../07-migration-roadmap.md) P3 三段走，每段特征测试先行；G1–G5 文本守卫最后删（PR-3.4）。

## 理由

- chezmoi：dry-run 与 apply 走同一条路——计划是纯函数意味着可测的「预览」（[04](../04-external-research.md) §4.1）。
- 22 份回滚样板是已知缺陷的温床（漏一个分支 = 泄漏一把站点令牌）。

## 后果

**正面**：回滚集中一处；不变量从「读源码相信」变成「测试断言」；编排可整体测试（含失败路径）。
**负面**：全案风险最高的一步（[08](../08-risks.md) R5），必须靠三段式 + 双守卫窗口期压住；闭包步骤对象让火焰图上的调用栈略深。

## 合规验证

[09](../09-acceptance-criteria.md) M5（< 150 行）、M7（= 1）；计划结构断言测试绿；FakeTokens + Script 假 CLI 的成功/失败两条端到端路径绿。
