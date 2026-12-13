# YesChoy 架构研究与重构设计

> 状态：**提案（Proposed）**，P0 到 P5 和 P7 已实施并提交到本地 `main`（未推送）；P6 评估后不做（[07 · 7.7](07-migration-roadmap.md)）；P2 里的 proxy crate 拆分推迟（ADR-0002 补记）；P8 是持续治理，不结束。**有一项没完成：D9（Claude 桥 `/v1/models` 要本地令牌）代码已改，但 Claude Desktop 真机验证没做，见 [10 · Q12](10-open-questions.md)。**没完成和本机做不了的事集中列在下面的[「还没完成的事」](#还没完成的事)。进度见 [07](07-migration-roadmap.md) 的状态列。
> 研究基线：`main@cb453d2`，外加作者工作区里当时未提交的改动（`storage.rs`、`data_purge.rs`、`feedback.rs` 等，后来提交为 `581f7fa`）。
> **想知道现在是什么样，直接读 [11 重构后的架构现状](11-architecture-after-refactor.md)。** 开源前的下一轮重组（workspace 多 crate、领域与 Tauri 分离、`ToolAdapter` trait、前端分层、IPC 统一命名）是提案，见 [12](12-open-source-restructure.md) 和 [ADR-0008](adr/0008-workspace-crates-for-open-source.md)。 01 到 05 写的是重构前的基线；保留它们是因为 03、05、09 和 ADR-0002 引用了其中的数字。
> 本目录只有文档和一个只读度量脚本。代码改动在目录之外，逐条列在 07 的各阶段表里。

## 一页结论

**研究时的现状（基线）。** YesChoy 是单 crate 的 Tauri 2 应用。Rust 约 7.6 万行，其中 1.48 万行是原样拷贝的 CC Switch 协议转换代码（`src-tauri/src/proxy/`）。前端非测试代码约 1.9 万行。安全相关的设计质量很高，应原样保留：事务写入、加密备份、三方合并还原、计费请求不重发、出错即关闭。重构之后的规模和结构见 [11 · 11.1](11-architecture-after-refactor.md#111-一页总览)。

**主要的维护成本来自六处：**

1. **工具知识分散。** 新增 ZCode（PR #29）改了 27 个文本文件，Rust 侧有 12 个在适配器之外。（P1 起由注册表和穷尽匹配收掉一部分；剩下要手改的点见 [11 · 11.6](11-architecture-after-refactor.md#116-工具注册表与适配器) 和 [`docs/adding-a-tool.md`](../adding-a-tool.md)。）
2. **接入编排集中在一个函数。** `configure_desktop_tool_v2` 有 929 行，没有任何测试直接调用它。（P3 已解决：拆成准入、认证、备料、落盘、交付几步，测试能在两段之间插入故障，见 [11 · 11.7](11-architecture-after-refactor.md#117-接入事务)。）
3. **模块依赖成环。** 60 个顶层模块里有 30 个处在同一个依赖环中。（P2、P8 已解决：现在最大的环是 5 个模块，分层违规 0、层间环 0，见 [11 · 11.3](11-architecture-after-refactor.md#113-后端分层)。）
4. **还原引擎夹带工具规则。** 通用还原引擎里混着约 50 条工具专属规则。（P4 已解决：规则搬进各适配器的 `impl ToolRecovery`，引擎生产代码里没有应用名。）
5. **三座桥各抄一份请求样板。**（P5 已解决：共享步骤收进 `local_bridge/pipeline.rs`，三桥一致性契约测试守着。）
6. **契约和前端缺少统一入口。** IPC 契约没有共享来源；前端有两个巨型组件，`Join.tsx` 1692 行。（P0、P7 已解决：IPC golden 三件套钉住命令清单；原生命令只经 `src/ipc/` 一个入口；`Join.tsx` 拆到 207 行；`KaifanApp` 里有「必须一起变」规矩的叠放状态进了 `overlay.ts`，其余状态各管各的没合并；`kaifan.css` 按屏拆成 7 份。）

**推荐方案。**

- 采用**单 crate 模块化单体**，配一张**工具注册表**：封闭枚举加常量描述表。
- 适配器用**小 trait**；接入改成**显式的计划和带补偿的步骤**。
- 唯一计划中的 crate 拆分：把 vendored proxy 拆成独立 crate。P2 实测后推迟：上游有 4 个要用的入口是 `pub(crate)`，见 ADR-0002 补记。
- 不做插件系统，不做多 crate 重写，不引入新的状态库或 IPC 代码生成框架。

**迁移路线。** 按 P0 到 P8 推进：P0 修缺陷、加护栏 → P1 注册表 → P2 拆环 → P3 接入编排 → P4 还原规则下沉 → P5 转发管线 → P6 站点边界（可选）→ P7 前端 → P8 持续治理。每一步都能单独合并，用户可感知的行为保持不变。

**需要立即处理（高危）。** 作者提交 `581f7fa` 里的 `storage.rs` 在 Windows 上把旧日志目录指向了 `%LOCALAPPDATA%\YesChoy`。这个目录可能就是应用的安装目录，而启动时会对它执行 `remove_dir_all`。详见 [03 · D1](03-problems-and-tech-debt.md#d1)。

## 文档目录

| 文件 | 内容 | 适合谁先读 |
|---|---|---|
| [11-architecture-after-refactor.md](11-architecture-after-refactor.md) | **重构后的架构现状**：进程与入口、13 层分层、启动与关闭、数据与密钥、注册表与适配器、接入与还原、本地转发、站点与更新、前端、契约与守卫、构建与发布；末尾有已知的不一致和没验证的部分 | **所有人，先读它** |
| [12-open-source-restructure.md](12-open-source-restructure.md) | **提案**：开源前的分层重组。仓库布局、11 个领域 crate 与依赖表、领域去掉 Tauri、`ToolAdapter` trait、前端分层、IPC 改名表、守卫迁移、路线图 R0–R9、风险与验收 | 维护者、实施者 |
| [01-current-architecture.md](01-current-architecture.md) | 重构前的全局架构：运行形态、规模、模块分层、数据存放、构建发布、值得保留的设计（基线） | 想知道为什么这样改的人 |
| [02-core-flows-and-dependencies.md](02-core-flows-and-dependencies.md) | 重构前的核心流程时序、模块依赖图、依赖环和成环的具体边（基线） | 想知道为什么这样改的人 |
| [03-problems-and-tech-debt.md](03-problems-and-tech-debt.md) | 已核实的缺陷与技术债，带证据和优先级 | 维护者 |
| [04-external-research.md](04-external-research.md) | 同类项目和 Rust/Tauri 实践调研，附来源 | 做决策的人 |
| [05-candidate-architectures.md](05-candidate-architectures.md) | 5 个候选架构的对比与反驳 | 做决策的人 |
| [06-target-architecture.md](06-target-architecture.md) | 推荐架构：论证、模块边界、契约、扩展机制、自我批判 | 实施者 |
| [07-migration-roadmap.md](07-migration-roadmap.md) | 优先级与渐进迁移路线，细到 PR | 实施者、AI 代理 |
| [08-risks.md](08-risks.md) | 兼容性、安全、性能、迁移风险及对策 | 评审者 |
| [09-acceptance-criteria.md](09-acceptance-criteria.md) | 可量化的验收指标、基线和测量方法 | 评审者 |
| [10-open-questions.md](10-open-questions.md) | 待决问题和本设计依赖的假设 | 维护者 |
| [adr/](adr/) | 架构决策记录（MADR 格式），状态逐篇见文首 | 所有人 |
| [tools/module_graph.py](tools/module_graph.py) | 只读度量脚本：模块数、依赖边、依赖环、分层违规、每层规模、写死的应用名、文件规模 | 验收时 |

## 证据约定

- 涉及代码的结论都给出 `路径:行号`。行号对应上面的基线；代码变动后行号会漂移，以符号名搜索为准。
- 01 到 05 描述的是基线（P7 对前端的改动在 01 · 1.5 末尾有一段说明）；11 描述重构之后的现状，数字来自 `module_graph.py`、`scripts/ci/check_module_boundaries.py` 和 `git ls-files`，细节都读过源码。两边不一致时以 11 为准，11 和代码不一致时以代码为准。P1 删掉了 `TARGETS`、`CONNECTION_TOOLS`、`ALLOWED_TOOLS`、`executable_for`、`desktop_id_for`、`display_name_for` 等符号，它们现在的对应物见 [06 · 6.3](06-target-architecture.md) 的派生表。
- 「已核实」表示作者读过源码或运行过命令。「报告估计」表示数字来自调研或子代理汇总，没有逐条复核；文中会标出来。
- 模块依赖的数字由 `python3 docs/architecture/tools/module_graph.py` 产生，口径见脚本开头的说明。

## 还没完成的事

下面这些要么本机做不了，要么要维护者拍板。每条都有出处，不要当成已完成。

| 事项 | 为什么没完成 | 出处 |
|---|---|---|
| D9 的 Claude Desktop 真机验证（macOS、Windows 各一次） | 本机没法驱动真实 Claude Desktop 接入后看模型列表；代码和契约测试已落地，静态检索了 4.29.0 的发现逻辑，但不是真机结果 | [10 · Q12](10-open-questions.md)、[08](08-risks.md) R3 |
| 推送后的 CI：Windows 原生编译、M15（CI 时长变化） | 提交都在本地 `main`，没推送；Windows 分支（如 D1 的旧日志目录清理）本机编译不了，D5 的 Linux 分支也没在 Linux 上跑过；P4 的往返守卫只在 unix 上跑 | [09 · 9.5](09-acceptance-criteria.md#p0-measurements) 各阶段的「没验证」 |
| 真实旧版本落盘的 journal 样本 | 公开仓库历史只到 0.5.1，更早的版本取不到；`.sealed` 格式一个字节没动，靠既有的旧格式测试守着 | [07 · PR-4.3](07-migration-roadmap.md)、[08](08-risks.md) R4 |
| 手工 QA 的真机路径（接入、还原、更新）和 Linux 打开浏览器 | 只做了 uxaudit 假数据下的浏览器目检 | [09 · 9.2](09-acceptance-criteria.md) 末条 |
| 接入事务前半段、桌面应用重启、本机转发还原的演练 | 测试接缝覆盖不到，`run` 本身也测不到 | [06 · 6.15](06-target-architecture.md) |
| 还有 6 个已豁免、未被前端调用的 IPC 命令：`scan_tools_read_only`、`scan_desktop_apps_read_only`（等能验证 Windows 的 CI 再删）、`check_line_connectivity_read_only`（要不要做诊断页）、3 个回环 OAuth 命令（站长文档里的可选流程） | 另外 6 个已在 P8 删除；这 6 个删起来要么碰 Windows 专用代码，要么是产品或协议承诺 | [ADR-0004 附录](adr/0004-ipc-contract-fixtures.md) |
| P2 的 proxy crate 拆分、PR-2.6（vendored proxy 再同步） | 前者推迟（维护者确认），后者未开始 | [ADR-0002 补记](adr/0002-modular-monolith-single-crate.md)、[07 · 7.3](07-migration-roadmap.md) |
| 内容签名落地（Q3：真实密钥、下载主机上的 `.minisig`、仓库变量 `YESCHOY_MODEL_CATALOG_PUBKEY`，没用真实 minisign 走过发布）、发布门禁新增的「核对 CI 已绿」那一步（Q9，没在真实的 release.yml 运行里跑过）、CODEOWNERS 与维护者备份（Q8） | 代码和脚本已做，落地和取舍要维护者 | [10](10-open-questions.md) |

**评估后不做**（理由在对应章节，条件变了再议）：P6 站点边界（[07 · 7.7](07-migration-roadmap.md)）、转发运行时持有方式统一（[10 · Q11](10-open-questions.md)）、`Ownership` 数据声明与 `restore.rs`（[ADR-0005 补记](adr/0005-adapter-contract-and-ownership.md)）、journal 多文件单条目（07 · PR-4.3）、`KaifanApp` 的其余 14 个 `useState` 并进 reducer（07 · PR-7.2c）。

## 给后续开发者和 AI 代理

1. 开工前先读 11（现状），再读 06 和 07 里当前阶段的那一节，然后读仓库根目录的 `AGENTS.md`。01、02 是重构前的基线，想知道「为什么这样改」时再读。
2. 只做 07 里列出的、当前阶段的 PR。每个 PR 按 07 末尾的检查清单自检。
3. 完成一个阶段后：更新 07 的状态列；按 09 的方法重新测量，把实测值填进表格；方案有改动的，写一份新的 ADR，或把旧 ADR 标成「已取代」。
4. 遇到和本文冲突的代码事实，以代码为准，并顺手修正本文。
