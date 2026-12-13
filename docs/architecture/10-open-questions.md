# 10 待决问题与假设

## 10.1 待决问题

| # | 问题 | 为什么重要 | 建议与依据 | 谁来定 |
|---|---|---|---|---|
| Q1 | 未来 1–2 年还会以什么频率新增/修改工具？ | 决定 P3–P5 的投入是否划算；若明确「不再加工具」，[05](05-candidate-architectures.md) 的方案 A（原地加固）就够 | 近 82 个提交新增了 2 个工具、多轮大改（ZCode、Linux ZCode、目录刷新），暂无减速迹象；先按 B 走，P0–P2 无论如何都值得 | 维护者 |
| Q2 | 会不会出现第二类站点，或「纯直连、无站点」版本？ | 决定 P6 做不做；没有第二实现，trait 是纯成本 | 不预做；P5 的窄接口（`upstream_auth`）已经收住桥接对 `account_v2` 的直捅。P6 在 P7 之后评估过，**不做**：没有第二个实现，接入编排碰 `account_v2` 的符号约十来个（清单见 [07 · 7.7](07-migration-roadmap.md)），真要做面积不大。出现第二类站点或纯直连版时再开 | 维护者 |
| Q3 | 远程模型目录的信任模型（D10） | 拿到目录主机控制权的人，能推一份「哈希自洽」的目录，触发改写第三方配置 | ~~起步：改走 `net_route`、拒绝重定向、主机白名单~~（已做，见 03 · D10 处理行）；~~目标：用 minisign 签目录~~ **P8 已做代码**：构建期变量 `YESCHOY_MODEL_CATALOG_PUBKEY`（minisign 公钥）编入后，客户端必须拿到 `<url>.minisig` 并验过才采纳，新增原因码 `signature_unavailable`、`signature_invalid`；没编入公钥就保持只看 sha256（有意：发布端没准备好之前，不能让目录永久失效）；`publish-model-catalog.mjs --sign-key --pubkey` 先签、再验、再把三个文件一起换上。**没做的**：真实签名密钥、下载主机上的 `.minisig`、仓库变量 `YESCHOY_MODEL_CATALOG_PUBKEY`，以及用真实的 `minisign` 命令行把发布走一遍（本机没有 minisign：脚本只用桩测过调用方式，签名格式的兼容靠 `minisign-verify` 自带的真实签名向量）。这几件做完，D10 才算关闭 | 维护者 |
| Q4 | official/partner 渠道代码删不删？`build.rs` 的授权页来源限制放不放开（S13）？ | 影响 OSS 分叉的可构建性与安全边界 | 维持 fail-closed 原则；若放开，限制改成「编译期显式声明 + 文档警示」而不是任意值 | 维护者 |
| Q5 | 要不要意图日志与崩溃后向前完成（cc-switch `mode/operation` 的做法）？ | 当前崩溃语义是「下次启动还原」（安全方向）；向前完成能少打扰用户但复杂 | P3/P4 稳定后再议；出现「崩溃后要求用户手动清理」的真实反馈再上 | 维护者 |
| Q6 | Linux 要不要进 PR CI 原生编译？ | D5 这类 Linux 特有缺陷（浏览器打不开）PR 阶段发现不了；但 CI 分钟紧张 | 折中：nightly/weekly Linux build + 冒烟（代价小，见 [07 · 7.9](07-migration-roadmap.md)） | 维护者 |
| Q7 | 要不要用 ts-rs/schemars 从 Rust 生成 TS 类型？ | 能消掉一部分手写解码器样板 | 暂不（[ADR-0004](adr/0004-ipc-contract-fixtures.md)）；等 golden 对齐跑了两个版本、漂移痛点仍在时再评估 | 维护者 |
| Q8 | 治理：`AGENTS.md` 入库？CODEOWNERS 扩充？维护者备份（bus factor 1，R13）？ | 单人项目的连续性 | `AGENTS.md` 已入库（删 `.gitignore` 一行，本地 main 未推送）；CODEOWNERS 扩充与维护者备份仍建议做 | 维护者 |
| Q9 | 发布门禁（`release.yml` gate）要不要补 clippy 和 Rust 测试？ | 当前 gate 只到 fmt；发布质量靠 PR CI 间接保证 | ~~建议补：两步脚本各一行~~ 这个估计错了：gate 跑在 ubuntu 上，CI 的原生编译只在 Windows 和 macOS，Linux 不在矩阵里（Q6）。在 gate 里补，要装 Tauri 的系统依赖整个重编，还会第一次在 Linux 上跑原生测试。**P8 改成核对、不重跑**：gate 新增一步，用 GitHub API 查要发布的这个提交上 `Native tests (Windows x64)`、`Native tests (macOS Apple Silicon)` 是否都已成功（`scripts/ci/require_green_ci.py`，8 个单测，含一个拿 `ci.yml` 核对检查名的；也拿线上 `DaydreamZXG/yeschoy` 当前 main 的真实检查结果跑过一次，通过）。publish 模式不绿就拦，dry-run 只告警，当预演。**没验证**：没在真实的 `release.yml` 运行里跑过（本机没有 actionlint，也不能推送），第一次 dry-run 要看这一步；刚合入 main 就发布会被拦到 CI 跑完，这是有意的。要不要保留由维护者定，撤销就是删这一步和脚本 | 维护者 |
| Q10 | 型号查找的两处大小写分歧要不要对齐？ | 向量文件原来有两条 `rust`/`ts` 答案不同的条目。`Claude-Sonnet-4-6`：Rust 的 `profile` 对 `claude-` 开头的 id 只认官方写法（`7ecca46` 起），TS 不分大小写，界面会标注能力，写进 Claude 配置的那侧不认。`Gemini-3.7-Flash-HIGH`：TS 拆档位后缀不分大小写，Rust 的 `split_effort_suffix` 区分大小写 | **已处理（P8）**：第一类是有意的（写配置的那侧不猜），保持，并多登记了一条 `Claude-Opus-4-7-HIGH`（拆掉后缀后基础型号仍以 `claude-` 开头，同一个原因）。第二类没有找到故意的证据：源码注释说「渲染层早会拆后缀，Rust 一直没有」，`git log -S` 只到初始提交。Rust 的 `split_effort_suffix` 改成后缀不分大小写（只比 ASCII 后缀，多字节字符在尾部不会 panic），向量里这条改成两侧同一个 `expect`；新增单测，并做过变异检查（把比较改回区分大小写，向量和新单测都变红）。现在向量 16 条，只剩 2 条有意的分歧，都是 Claude 官方写法 | ~~维护者~~ 已做 |
| Q11 | 转发运行时的持有方式要不要统一？今天 Claude Code、Claude Desktop、Codex 三座桥放在 Tauri `State`，OpenCode、Cline、Hermes、OpenClaw 四座各放一个 `OnceLock`（`global()`） | 两种写法并存，新增一座桥时要选一种；但统一要改启动恢复、`start_runtime`/`stop_helper_runtime` 和退出时的 `drain`，正是 `exit_restore.rs` 逐字节守着的路径 | P5 评估后**不做**（07 · 7.6）：没有已知缺陷对应它，用户可感知行为零变化，风险却落在最不该动的地方。出现「两种持有方式造成的 bug」或要新增第八座桥时再议 | 维护者 |
| Q12 | **D9 的真机验证**：真实 Claude Desktop 在 macOS 和 Windows 上接入后，模型列表是否照常出现 | Claude 桥的 `/v1/models` 现在要本地令牌（3847f00）。静态检索 4.29.0 说明它发现模型时会带凭据，但没有真机验证；08 · R3 因此仍开着，D9 不算关闭 | 需要有 Claude Desktop 的人：接入一次，打开模型选择，确认列表有我们铸的路由别名；在 `~/.yeschoy/logs/yeschoy.log` 里搜 `model_discovery_unauthorized`，**没有**这一行才算过。macOS 与 Windows 各一次，结果记进 09 · 9.5 的 D9 行 | 维护者 |
| Q13 | `tests/work_packages/`（Python 验收脚本，不在 CI 里）要不要删？ | 里面的脚本是 0.5.1 快照时代写的：`ru041/test_acceptance.py` 和 `ru083/test_workbuddy.py` 引用的 `src/configuration/ConfigurationPreviewView.test.tsx` 早就不存在，后者还写死了「35 passed」和作者本机 x86_64 macOS 的工具链；P7 又删了它引用的 `src/configuration/preview.test.ts`。留着会误导人以为有一套可跑的验收 | **已处理（P8）**：删掉整个 `tests/work_packages/`（9 个过期脚本加 `ru078` 的渲染器小工具），唯一还有人读的 `connectivity-native.json` 挪到 `contracts/fixtures/`，`src/diagnostics/contract.test.ts` 与 `connectivity.rs` 的测试改读新路径，两侧测试通过。`scripts/governance/runtime/` 的模板和自测里出现的 `tests/work_packages/wp-*` 只是占位路径，自测在临时目录里自建，不依赖仓库里这个目录 | ~~维护者~~ 已做 |

## 10.2 本设计依赖的假设

1. **重构期行为冻结**：除 03 里声明为缺陷修复的行为（D5、D9 等），用户可感知行为不变。
2. **单人 + AI 代理的节奏**：每个 PR ≤ 约 1000 行、单一关注点、可独立评审。
3. **13 个工具的集合在代码内封闭**：不做运行时插件（[06 · 6.16](06-target-architecture.md)）；新增工具是发版行为。
4. **用户数据格式不动**：PR-4.3 评估后没有改 journal 格式（[08](08-risks.md) R4），目前没有例外。
5. **依赖策略不变**：`Cargo.lock` 与本地缓存内已有的 crate，`--locked --offline` 必须一直可构建；proxy crate 是 path 依赖，不新增 registry 依赖。
6. **发布渠道与签名体系现状延续**：社区版 minisign 公钥、Gitee 镜像、cron 刷新下载站。
7. **Tauri 2 / React 18 / 现有工具链不升级**：版本升级是独立工作，不与结构重构混在一个 PR。

## 10.3 假设被打破时怎么办

- 假设 3 被打破（要做插件）：先重读 [05](05-candidate-architectures.md) 候选 E 的反面清单，写新 ADR 推翻 [ADR-0002](adr/0002-modular-monolith-single-crate.md) 的部分结论。
- 假设 4 被打破（要动 `.sealed` 或钥匙串）：必须新增版本迁移路径 + 旧格式读取测试 + 灰度发布计划，且单独立项，不与结构重构混做。
- 假设 5 被打破（要加依赖）：先更新 `AGENTS.md` §4.2 的依赖策略，再评估是否真的没有本地实现可写。
