# ADR-0005：适配器小契约，还原规则就地放进各适配器

- 状态：已接受（改道后落地，P4）
- 日期：2026-12（补记于 P4 落地时）
- 决策人：维护者

## 背景

[03](../03-problems-and-tech-debt.md) S3/S4：适配器无 trait、`prepare` 三种签名、12 份相同 `config_error`、7 份 `resume_if_configured`、9 份 `ycg-` 检查；同时 `connection_recovery` 里约 50 条工具专属规则散在 21 处，还原钩子靠嗅探文件内容（不接收工具 ID），适配器常量被复制成字面量（`"野菜API"`）。

## 决策

初版（见本文末尾的历史记录）要三件事：适配器 trait 带 `ownership` 必需项、`Ownership` 用数据声明所有权和旧版残留、规则搬进各适配器的 `restore.rs`。落地后的决定：

1. **还原引擎问适配器，由一个 trait 回答。** `tool_adapters/recovery.rs` 的 `ToolRecovery`：**没有必需方法**，每个方法都有「这个应用没有这回事」的默认实现，应用只填自己有的（当前 14 个方法，53 处实现，按用途分五组：认文件、还原、旧接入、跟着更新、流程开关）。`rules(tool: ToolId)` 按 `ToolId` 穷尽匹配返回各应用的实现，新增应用漏写，编译器报错。
2. **不做 `Ownership` 数据声明。** 它和 `prepare`、还原时的 `without_ours`/`legacy_clean` 是第三份要同步的清单，而且会说谎（[06](../06-target-architecture.md) §6.15 第 2 条）。「`prepare` 写的 ⊆ 还原认的」改由往返守卫逐应用实测：`every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 让 13 个应用真走 `prepare_catalog → begin → commit → finish → restore_files`，不编辑时逐字节还原，用户在我们之后加的东西保留。守卫看的是真实写出的文件，不会说谎。
3. **规则就地放进各适配器文件**（`claude_code.rs`、`codex_desktop.rs` 等里的 `impl ToolRecovery`），不建 `tools/adapters/<tool>/restore.rs`：不为这件事搬目录，适配器文件里 `prepare` 和还原规则挨着，改一处时看得到另一处。
4. **旧版残留常量归各适配器自己。** `"野菜API"` 这类常量在适配器里有具名常量（`workbuddy::VENDOR`、`cursorpp::VENDOR`、`claude_desktop::PROFILE_NAME`），`legacy_clean` 引用它们；引擎生产代码不再出现任何应用名或 slug。不做集中的 residue 清单：旧值就在认旧值的那个函数旁边，没有第二份可漂移。
5. 纪律保留：新增方法前先想已有哪一处能放下；方法总数和实现数有变动，写进 07 · 7.5 的状态。

## 理由

- cc-switch 4.x：所有权声明为数据（`floor.rs`）+ 残留清单（`residue.rs`），是被数据丢失问题逼出来的实践（[04](../04-external-research.md) §4.1）。我们照样需要「还原只认我们写的」，但这里的写入侧和还原侧都在同一仓库、同一个适配器文件里，不需要再用数据去描述第三份。
- clash-verge-rev #7831：键的归属不声明清楚，用户不知道自己的修改被丢弃了。往返守卫的「用户在我们之后加的东西保留」断言守的就是这个。
- new-api 的 16 方法 `Adaptor` 大量空桩、LiteLLM 基类 36 钩子：胖接口必然退化。`ToolRecovery` 14 个方法里最常用的 `refreshed` 有 10 个应用实现，最少的 `legacy_claims_mode`、`file_set_may_move`、`forget_touch` 各只有 1 个，是已知的单点；换来的是引擎里零个 `match tool`。

## 后果

**正面**：还原引擎（`connection_recovery.rs` 773 行，加 `merge.rs` 355、`follow.rs` 198）不再随工具增长；新增应用在 `rules()` 写一行，其余方法按需填；每个应用的规则读一个文件就看全。
**负面**：14 个方法比初版的「2 个必需 + 3 个可选 trait」多；全是可选的，但读者要知道「默认实现 = 没有这回事」。单实现的钩子（`file_set_may_move` 等）是应用特例的显式登记，不是通用抽象。规则分散在 12 个适配器文件里，没有一处能看全所有应用的还原行为，靠往返守卫兜底。

## 合规验证

[09](../09-acceptance-criteria.md) M8：引擎生产代码里应用名、slug、`tool_adapters::<应用>` 引用为 0（实测见 9.5「P4 之后」）；往返守卫与 `every_tool_tells_its_own_files_from_changed_ones` 进 CI；全量 1021 通过、4 个声明过的忽略（P3 退出时 1017，P4 只增不减）。

## 历史记录：被替换的初版决策

初版（2026-12，状态「提议」）写的是：适配器 trait 必需面 = 1 个关联常量（`ID`）+ 2 个方法（`prepare`、`ownership`），可选能力独立成小 trait（`Resumable`、`Restorable`、`Refreshable`、`TakesOverLogin`）；`Ownership` 用数据声明每个工具拥有哪些文件、哪些键、旧版本残留常量；规则搬进各适配器的 `restore.rs`；合规验证是「`prepare ⊆ ownership` 守卫」。P4 动手前按上面的第 1–4 条改道。直接原因：`Ownership` 声明和 `prepare` 的实际写入是两份清单，声明可以与实际写入不一致而测试仍绿（06 · 6.15 第 2 条自己就提了这个风险）；往返守卫直接测实际写入，没有这个缺口。
