# ADR-0008：开源前改为 Cargo workspace 多 crate，按层落成物理结构

- 状态：已采纳并实施（R0–R9 完成，分支 `refactor/open-source-layout`）
- 日期：2026-12
- 决策人：维护者
- 取代：[ADR-0002](0002-modular-monolith-single-crate.md)（单 crate 模块化单体）
- 详细设计与现状：[12 开源分层重组与架构现状](../12-open-source-restructure.md)

## 背景

ADR-0002 选了单 crate，分层只记在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 表里，文件原地不动。P2 到 P8 之后，逻辑分层已经干净：13 层、分层违规 0、层间环 0，只剩两个层内环（[11 · 11.3](../11-architecture-after-refactor.md#113-后端分层)）。

项目准备开源，原来的取舍有三处不成立了：

1. **ADR-0002 的前提是「单人加 AI 代理维护」。** 开源后要面对外部贡献者。60 个文件平铺在 `src-tauri/src/` 下，新人看目录看不出分层；分层写在一个 Python 脚本里，贡献者要先找到它、读懂它。
2. **边界的强度。** 词法扫描只数 `crate::` 路径，06 §6.15 第 4 条早把它列为已知弱点。外部 PR 越多，靠评审守边界越不可靠，需要编译器来守。
3. **扩展点。** 外部贡献最常见的是「新增一个应用」。现在除了注册表和穷尽匹配，还有约 15 处编译器查不出来的手改点（[`docs/adding-a-tool.md`](../../adding-a-tool.md) 的「编译器不会指出的」一节）。

ADR-0002 担心的成本里，「搬目录打断 `git blame` 和在途分支」在开源前做一次最便宜：本地 `main` 的重构提交还没推送，以后只会更贵。

## 决策

1. **仓库改成 Cargo workspace。** workspace 根在仓库根目录，`Cargo.lock` 移到根目录，锁定的版本一个不改，`--locked --offline` 照常能构建。共用依赖收进 `[workspace.dependencies]`，用 `=` 锁定的写法保持不变。
2. **每个逻辑层一个 crate，`crates/yeschoy-<层>`。** 分层改由各 crate 的 `Cargo.toml` 依赖表达，编译器强制。crate 清单、模块归属和允许的依赖见 [12 · 12.3](../12-open-source-restructure.md)。
3. **领域 crate 不依赖 `tauri`。** Tauri 命令、AppHandle、窗口、菜单、插件全部留在应用壳 `apps/desktop/src-tauri`。领域层要发事件、开网页、拿窗口时，通过 `yeschoy-platform` 定义的小 trait 注入（[12 · 12.4](../12-open-source-restructure.md)）。
4. **`proxy/` 不单独成 crate，原样放进 `yeschoy-bridges`。** 理由沿用 ADR-0002 补记：上游有 4 个要用的入口是 `pub(crate)`，上游文件一个字节都不能改。放进桥 crate 里，`pub(crate)` 照样可见；sha256 校验和「只有两个桥接文件能引用」这两条守卫跟着搬，逻辑不变。
5. **新增应用靠 `ToolAdapter` trait。** `ToolId` 继续是封闭枚举，`TOOLS` 表和 golden 快照保留。每个应用的适配器实现一个 trait，自己声明本地转发、桌面重启、检测规格、需要的环境变量等能力；`adapter(ToolId)` 是唯一的穷尽匹配。目标：现在编译器查不出来的手改点降到 0（[12 · 12.5](../12-open-source-restructure.md)）。
6. **仓库顶层改为 `apps/`、`crates/`、`web/`。** 前端代码移到 `apps/desktop/ui`，按 app、features、domain、platform 分层；站点和嵌入脚本移到 `web/`（[12 · 12.2、12.6](../12-open-source-restructure.md)）。
7. **IPC 命令统一命名为 `<领域>_<对象>_<动作>`，去掉 `_v1`、`_v2`、`_read_only` 后缀。** 前后端同包发布，改名对用户无感；载荷里的 `schemaVersion` 继续承担线上格式的版本（[12 · 12.7](../12-open-source-restructure.md)）。
8. **用户可见的行为和磁盘数据一律不变**：可执行文件名 `yeschoy-desktop`、bundle 标识、`~/.yeschoy`、钥匙串服务名、`.sealed` 格式、固定端口、写进第三方配置的内容、`localStorage` 的 `kaifan.*` 键。

## 理由

- 逻辑分层已经验证过可行（违规 0、层间环 0），拆 crate 只是把已有的依赖方向交给编译器，不是重新设计。剩下的两个层内环各自整体落进一个 crate，不挡拆分。
- matklad《Large Rust Workspaces》反对的是「依赖图不宽、没有需要编译器强制的边界」时拆 crate。开源后，边界需要编译器强制，这正是拆的理由。
- 领域 crate 不依赖 Tauri 有两层收益：边界更清楚（应用壳只是适配层）；领域测试不再需要 Tauri 的编译依赖，测试二进制的链接更轻。
- 封闭枚举加 trait，兼顾两件事：编译器能查出漏掉的应用（枚举穷尽），能力声明集中在适配器文件里（trait）。比运行时插件安全面小得多（[05](../05-candidate-architectures.md) 候选 E 的反驳仍然成立）。

## 后果

**正面**

- 目录即分层，越界引用编译不过；`check_module_boundaries.py` 缩成「crate 依赖图等于允许表」加「proxy 引用扫描」两项检查。
- 新增应用：注册表加一行，写一个适配器文件，可选的界面分支放在 `features/join/tools/<id>`。
- 前端的应用清单从 golden 快照生成，不再两边手抄。

**负面**

- 一次性改动几乎覆盖整个仓库：路径、`crate::` 引用、CI、发布脚本、守卫测试。在途分支会大量冲突。`git mv` 单独成提交，并登记 `.git-blame-ignore-revs`。
- `pub` 面扩大：跨 crate 用到的符号要从 `pub(crate)` 改成 `pub`。约束：每个 crate 只在 `lib.rs` 重新导出对外的符号，内部模块保持私有；测试要跨 crate 用的替身放进 `test-support` feature。
- 测试二进制从一个变成十几个，`run-rust-tests.py`（点名测试、ignore 名单、不许过滤）要改成按 workspace 收集。
- Windows 原生编译、交叉编译和发布流程本机验证不了，只能靠推送后的 CI 和 `release.yml` 的 dry-run。
- CI 时长可能变化（macOS 分钟按 10 倍计费），要在 R2 测出基线。

## 合规验证（R9 实测）

- 11 个领域 crate 的 `cargo tree -p <crate> -e normal` 中均无 `tauri`（0/11），且 `yeschoy-desktop` 正常构建零 `test-support` 泄漏。
- `python3 scripts/ci/check_module_boundaries.py --json`：`crates=11`、`app_modules=11`、`violations=0`、`exceptions=0`、`crate_cycles=1`（仅剩 `yeschoy-station` 4 模块环，`yeschoy-tools` 5 模块环已拆清）；`proxy/` 仅由 `claude_bridge/chat.rs` 与 `codex_responses_bridge.rs` 引用。
- `docs/adding-a-tool.md` 里「编译器不会指出的」手改清单已清空，前端 6 处按应用列表全部由 `pnpm gen:registry` 生成并由 `toolRegistry.test.ts` 守卫。
- 现有守卫全部保留并全绿：`exit_restore_guards.rs`（15 文件）、`every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added`、`adapter_declarations_are_consistent`、`local_bridge` 一致性契约、`proxy` sha256、IPC golden、注册表 golden、前端四层 `importDirection.test.ts`、i18n 与 CSS 守卫。
- 全量测试：Rust 1035 通过 + 4 声明跳过（12 库，28.1s，低于 R0 基线 33.6s）；Vitest 67 文件 738 用例通过；Python `scripts/ci` 37/37、`deploy/yeschoy-app` 10/10 通过。
- 待推送后由 CI/维护者补充：`release.yml` dry-run、Windows 原生 CI 任务、真机 `pnpm dev` 端到端走查。
