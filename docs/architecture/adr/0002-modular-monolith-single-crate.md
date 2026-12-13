# ADR-0002：单 crate 模块化单体，仅把 vendored proxy 拆成独立 crate

- 状态：提议；拟被 [ADR-0008](0008-workspace-crates-for-open-source.md) 取代（开源前改为 workspace 多 crate，见 [12](../12-open-source-restructure.md)）
- 日期：2026-12
- 决策人：维护者（待批准）

## 背景

[02](../02-core-flows-and-dependencies.md) §2.9：60 个顶层模块、184 条生产依赖边、一个 30 模块的依赖环。[05](../05-candidate-architectures.md) 对比了五个候选：原地加固（A）、模块化单体（B）、多 crate 工作区（C）、声明式引擎重写（D）、运行时插件（E）。B 加权得分最高（3.95），且迁移风险可控。

## 决策

1. 采用候选 B：单 crate，顶层按 11 个域目录收拢（[06](../06-target-architecture.md) §6.2），依赖方向由导入扫描测试 + 棘轮守。
2. **唯一**的 crate 拆分是 vendored `proxy/` → `src-tauri/crates/yeschoy-proxy`：它本来就字节不可改（sha256 清单），隔离收益真实。workspace 定义在 `src-tauri/Cargo.toml`，`Cargo.lock` 位置不变。（P2 实施时**推迟**，见文末补记。）
3. 不拆核心 crate（GitButler 式 60+ crate、Yaak 式 core/tauri 分层都不采用）。升级为多 crate 的触发条件写在 [06](../06-target-architecture.md) §6.13，满足任一先写新 ADR。

## 理由

- 7.6 万行、单人 + AI 代理维护，crate 边界的收益（编译器强制）不抵成本（`pub` 面扩大、`run-rust-tests.py` 与守卫重写、跨 crate 小改动繁琐、CI 分钟上涨）。
- matklad《Large Rust Workspaces》：依赖图不宽、没有需要编译器强制的边界时，拆 crate 是负收益（[04](../04-external-research.md) §4.2）。
- 结构问题的大头（注册表、编排、管线）都不需要拆 crate 就能解决。

## 后果

**正面**：迁移每步可独立合并发布；不新增 registry 依赖，`--locked --offline` 保持；CI 冲击最小。
**负面**：模块边界靠测试守，强度低于编译器（[06](../06-target-architecture.md) §6.15 第 4 条已列为已知弱点）；依赖环要先手工拆掉（P2）。

## 合规验证

`check_module_boundaries.py` 违规数为 0（终态白名单矩阵）；[09](../09-acceptance-criteria.md) M4（跨层环 0）达标；`build-local.mjs` dry-run 在 workspace 化后通过。前两条 P2 已达成；第三条随 crate 拆分推迟。

## 补记（P2）

决策第 1 条的「按 11 个域目录收拢」改为**目录暂不落地**：模块归层只记在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 里，检查按层判定依赖方向，文件原地不动。理由：拆环要的是依赖方向，不是目录；搬目录会改动几乎所有文件的路径和 `crate::` 引用、打断 git blame、让在途分支大量冲突。真到 [06](../06-target-architecture.md) §6.13 的拆 crate 条件时再按层搬。分层本身也按实测做了修订（适配器在转发之上等），见 06 §6.2。维护者已确认这一取舍。

## 补记（PR-2.4 推迟）

决策第 2 条（vendored proxy 拆成独立 crate）在 P2 实施时**推迟**，维护者已确认。依据：

- 桥接用到的 12 个上游入口里有 4 个是 `pub(crate)`：`transform_codex_chat` 的 `CodexToolContext`、`build_codex_tool_context_from_request`、`chat_completion_to_response_with_context`，以及 `transform::inject_openai_stream_include_usage`。Codex 转发的整条请求、回复转换都靠前三个。上游文件一个字节都不能改，拆出去就得在新 crate 里另写一层我们自己的门面，把这 4 个转成 `pub`。上游的 `pub fn create_responses_sse_stream_from_chat_with_context` 还拿 `pub(crate)` 类型当参数，要压 `private_interfaces`。
- 拆分想守的两条规矩今天都有测试：`vendored_files_are_unmodified`（sha256）和 `only_the_bridges_reach_into_the_vendored_code`（只许两个桥接文件引用）。后一条拆了也还得靠扫描：编译器只管得到哪个 crate 依赖它，管不到哪个文件。
- 代价是 CI 和脚本一起动：`ci.yml` 的 clippy 加 `--workspace`、fmt 加 `--all`，`run-rust-tests.py` 要处理第二个测试二进制，`Cargo.lock`、`labeler.yml`、T8 安全脚本、`THIRD_PARTY_NOTICES.md` 里的路径都要改。Windows 交叉编译和发布路径本机验证不了。换来的编译隔离很小：整个 crate 的增量 clippy 约 6 秒。

满足任一条件时重新评估：

1. 再同步上游（PR-2.6）时，上游已经把这 4 个入口改成 `pub`，拆分就不用自写门面。
2. [06](../06-target-architecture.md) §6.13 第 2 条（增量编译超过 2 分钟）成立。

在那之前，`src-tauri/src/proxy/` 留在原处，规矩不变：逐字节与上游相同，只许两个桥接文件引用。
