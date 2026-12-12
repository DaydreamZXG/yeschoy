# 08 风险与对策

> 风险登记表：编号、内容、影响、缓解、归属阶段。兼容性一节列出**冻结面**——重构全程不允许变化的对外契约。

## 8.1 兼容性：冻结面（不许动）

这些是对已安装用户的承诺，改任何一项都会让旧版本用户的数据不可读、令牌找不回、或第三方应用拿不到密钥。[01 · 1.6](01-current-architecture.md) 是同一份清单的正面描述。

| 冻结项 | 为什么 | 路线图里的保护 |
|---|---|---|
| `.sealed` 日志格式、AES-GCM AAD（工具 ID）、密钥缺失即失败 | 旧版本升级上来必须还能还原 | 不动：PR-4.3 评估后不做新版本号条目（07 · PR-4.3），`.sealed` 格式一个字节没改，旧格式的读取测试继续跑 |
| 钥匙串服务名（`com.yeschoy.desktop.*`）与 2048 字节分块 | 换名等于丢密钥 | 全程不动；P1 只改列表来源，不改存储 |
| 写进第三方配置的 helper 命令行（`"<exe>" credential-helper <tool>`） | 应用随时会来取密钥 | 全程不动；D7 只收窄「谁能取」，不改「怎么取」 |
| 本地转发端口与路径（15728–15735） | 已写进用户的配置文件 | P5 重构管线不改监听面 |
| 站点令牌命名（两字母 `token_code` + 设备作用域） | 靠它找回和吊销旧令牌 | P1 把 `token_code` 收进注册表，值不变 |
| localStorage `kaifan.*` 与 `kaifan-card-picks` | 升级不丢偏好 | P7 不动存储层 |
| i18n 键结构 | 翻译与文案测试依赖 | 新键照旧双语同步 |
| `connect.js` / `download.js` 对外契约、`desktop-bootstrap.v1` schema 与 fixtures（被 `include_str!` 引用） | 站点与桌面相互依赖 | 路径不挪（06 · 6.11 保留项） |
| `latest.json` schemaVersion 2、`update-channels.json` 的端点（T8 断言） | 自更新与安全检查 | 不动 |
| `credential-helper` 退出码（0/64/65/69/70/71） | 调用方按码行事 | 不动 |

## 8.2 风险登记表

| # | 类别 | 风险 | 影响 | 缓解 | 阶段 |
|---|---|---|---|---|---|
| R1 | 安全 | 重构窗口期回归安全不变量（不重发、fail-closed 更新、信任门、safe target、密钥不进日志） | 高：计费重复、静默登录、路径攻击 | 每个不变量一个具名行为测试，先于结构改动进 CI；T8 脚本 P0 修好并保持绿；「只搬不改语义」是硬规则 | P0–P5 |
| R2 | 安全 | `helper_serves` 收窄（D7）可能让历史配置里的 helper 拿不到密钥 | 中：旧接入的应用静默失败 | PR-1.3 先考古（git 历史 + `connection_recovery` 旧格式识别），确认无历史写入才收窄；收窄后真实配置回归 | P1 |
| R3 | 安全 | `/v1/models` 加鉴权（D9）可能挡住 Claude Desktop 的正常流程 | 中：桌面版打不开模型列表 | PR-5.2 先在真实接入的 Claude Desktop（macOS + Windows）手工验证再合并。**实际：代码已合并（3847f00），真机验证没有做，本风险仍开着。** 静态检索 4.29.0 的模型发现函数会带凭据；桥在 401 时记 `claude_bridge stage=model_discovery_unauthorized`，出问题时日志里能直接看到；回退办法是去掉 `claude_bridge.rs` 里 `/v1/models` 分支的那个 `if` | P5 |
| R4 | 兼容 | journal 多文件条目（PR-4.3）写坏版本兼容 | 高：还原失败 | **已规避**：不做。`Record.files` 本来就是每个工具一条覆盖全部文件，没有要合并的东西；还原先定计划再动手、中途失败可幂等重试。格式没动，也就没有兼容面可坏。残留：取不到真实旧版本落盘样本，旧格式读取靠既有的单测 | P4（已关闭） |
| R5 | 迁移 | 接入编排重构引入顺序回归 | 高：半截接入、令牌泄漏 | 已落地（五段提交，每段验证后合；收回路径归一到 `Footprint::release` 并配行为测试；G1–G5 保留去邻接）。**残留**：后半段（`stage_or_discard → settle`）已用 Cursor++ 加粘贴密钥演练，6 个测试；前半段（鉴权、铸令牌、探测、应用发现）、桌面应用重启路径和本机转发的还原仍测不到，靠全量测试与评审 | P3（已落地，残留见 06 · 6.15） |
| R6 | 构建 | workspace 化牵动 CI/发布脚本（clippy 需要 `--workspace`；proxy 测试需要第二个 cargo 调用；lock 文件位置） | 中：CI 红或漏跑 | PR-2.4 一个 PR 内同步改 `ci.yml`、`wsl2-nightly.yml`、`run-rust-tests.py` 及其单测；`build-local.mjs` dry-run 冒烟；lock 留在 `src-tauri/`（06 · 6.12 的刻意选择） | P2（PR-2.4 推迟，暂不适用） |
| R7 | 构建 | `--locked --offline` 被新依赖破坏 | 中：社区构建失败 | 不新增任何 registry 依赖；proxy crate 是 path 依赖 | P2 |
| R8 | 迁移 | 模块搬家破坏被 `include_str!`/`CARGO_MANIFEST_DIR` 引用的路径（`contracts/`、`src/account/fixtures/`） | 中：测试编译失败 | 这些路径不挪（06 · 6.11）；搬家 PR 必须全绿才合并 | P2–P5 |
| R9 | 流程 | 文本守卫删早了（替代测试没跟上） | 高：失去安全不变量保护 | 「先加新的、再删旧的」硬顺序；新旧并存期间双断言 | P3/P4 |
| R10 | 流程 | `run-rust-tests.py` 改按测试名点名后出现重名测试 | 低：CI 误判 | 脚本断言名单内无重名；重名即失败提示改名 | P0 |
| R11 | 迁移 | 作者未提交的工作区改动与重构冲突 | 中：返工 | D1 由作者先修；路线图开工前确认工作区干净；重构 PR 不碰 `storage.rs`/`data_purge.rs`/`feedback.rs` 直到作者提交。作者的改动已提交为 `581f7fa`，D1 仍未修 | 前置 |
| R12 | 性能 | CI 时间与 macOS 分钟数上涨 | 中：预算紧张 | python 守卫在 ubuntu job 跑；每阶段监控 Actions 计时（M15：涨幅 ≤ 10%）；proxy crate 只让缓存 key 变一次 | 全程 |
| R13 | 组织 | 单维护者中断（bus factor 1） | 高：项目停摆 | 本目录 + ADR + 阶段状态列就是交接文档；Q8 的治理问题 | 全程 |
| R14 | 迁移 | 半途而废留下新旧混杂 | 中：比现状更难懂 | 每阶段独立有价值且自洽；阶段 tag 可定位；P2 的目录骨架若停在半路，`check_module_boundaries.py` 的棘轮仍能守住已收的部分 | 全程 |
| R15 | 质量 | 指标作弊（把逻辑塞进注册表/删测试降指标） | 中：假达标 | 09 指标成对出现（成本配安全）；评审清单第 4 条禁止只改 golden 不改断言 | 全程 |

## 8.3 性能与构建的具体判断

- **运行时开销为零**：注册表是 `const`；plan 是每次接入一次的小 `Vec`；管线与现状同构。
- **CI 开销**：导入扫描 + golden 对齐测试在 ubuntu job 增加 < 30 秒；原生 job 的 clippy 因 `--workspace` 多编译一个小 crate，增量缓存后可忽略。
- **发布交叉编译**：`build-local.mjs` 与各脚本传的 `--manifest-path src-tauri/Cargo.toml` 不变；workspace 根在 `src-tauri`，target 目录与 lock 都不动。dry-run 冒烟是 PR-2.4 的验收项。

## 8.4 回滚策略

- 每个 PR 独立 revert；阶段 tag 提供整段回退点。
- golden fixtures 进版本控制，回退即恢复旧断言。
- P3 的三段切分同时是回滚粒度：任意一段 revert 不影响已迁移段的自洽性（特征测试在每段内闭合）。
- 最坏情况：整个路线停在任一阶段，仓库仍优于基线（P0/P1/P2 的收益与后续阶段无耦合）。
