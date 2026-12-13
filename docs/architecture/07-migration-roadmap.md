# 07 迁移路线图

> 状态列记录每个 PR 的进度。完成一个 PR 后更新状态；完成一个阶段后按 [09](09-acceptance-criteria.md) 重新测量并填实测值。作者的功能改动提交为 `581f7fa`，P0、P1 的改动是紧随其后的一个提交；两者都只在本地 `main`，尚未推送。

## 7.0 原则与前置

- **每个 PR 独立可合并、可发布、可 revert**。行为不变（除明确声明的修复，如 D5/D9）。
- **守卫先行**：先加新测试（红→绿），再动结构；删旧守卫永远在替代品进 CI 之后。
- **前置条件**：[03 · D1](03-problems-and-tech-debt.md#d1)（Windows 删除安装目录）由作者本人修复后再开工；那段代码在作者的提交 `581f7fa` 里，路线图不碰。
- 每阶段结束打 tag（`arch-p<N>-done`），中途停下不劣于现状。

## 7.1 P0 缺陷与护栏（约 2 人周）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-0.1 | 修 D2（对话框名单取自 `TARGETS`）、D3（`unreachable!` → 稳定错误码）、D8（Unix rename 后 fsync 父目录） | 未知工具名不再显示「DSH web」；`open_connection.rs:402` 无 panic 路径；fsync 有单测（临时目录上调用成功） | 已完成。Windows 分支本机无法编译，靠 CI 的 Windows 任务验证 |
| PR-0.2 | 修 D4（`device_scope_at(root)`，测试不再碰 HOME）、D5（Linux `xdg-open`）、D6（`OPENCODE_CONFIG` 进 `WANTED` 与 `CLEARED_BEFORE_PROBE`） | 隔离棘轮测试；Linux 手工 QA 打开浏览器；shell 环境测试覆盖新变量 | 已完成。D5 依次试 `xdg-open`、`gio open`；Linux 真机 QA 未做 |
| PR-0.3 | 修 D12（labeler 路径、actionlint glob、T8 脚本的 VENDOR.md 断言）、D11（TS 来源校验补拒绝主机，对齐 Rust） | 三个脚本/检查通过；共享测试向量正式化留给 P2 | 已完成。T8 通过；actionlint 无告警（本机没有 shellcheck，shell 片段未检查） |
| PR-0.4 | IPC 盘点：`contracts/ipc-commands.golden.json` + Rust 侧 `generate_handler!` 对齐测试 + 前端调用扫描测试 + mockIpc 对齐（补 8 个缺失、处置 4 个死桩）；12 个未调用命令逐个删或豁免 | golden 对齐测试全绿（09 M10 从 12/8 到 0/0） | 已完成。12 个命令全部先豁免；P8 按 [ADR-0004](adr/0004-ipc-contract-fixtures.md) 附录处置：删 6 个，留 6 个（理由在附录和 golden 的 `reason`） |
| PR-0.5 | `run-rust-tests.py` 改按唯一测试名点名（断言无重名），`ALLOWED_IGNORED` 语义不变 | `scripts/ci` 单测通过；搬家演练：临时挪一个模块全绿 | 已完成。`scripts/ci` 13 个单测通过；搬家演练 993 个测试全绿 |
| PR-0.6 | 根目录 `ARCHITECTURE.md`（短，指向本目录）；按 `AGENTS.md` §13 清单修过期文档；`.gitignore` 去掉 `AGENTS.md`（若 [10](10-open-questions.md) 的 Q8 同意） | 文档巡检清单清零（09 M14 起步） | 已完成。修了 README、CONTRIBUTING、PR 模板、`docs/adding-a-tool.md`、`deploy/self-update/README.md`、`docs/OPEN_SOURCE.md`；`.gitignore` 未改，等 Q8 |
| PR-0.7 | 修 D7（`helper_serves` 收窄为把 helper 命令写进配置的三个应用：`claude_code`、`pi`、`codex_desktop`） | 新测试遍历 13 个工具；把规则改回旧写法时测试变红 | 已完成 |

**阶段退出**：D1–D8、D11、D12 关闭；M10/M12 达标；09 基线表全部填上实测值。

**当前进度**：D1–D8、D11、D12 全部关闭（D1 于 P3 之后修复：Windows 旧日志目录拼到 `…\YesChoy\logs`，配单元测试）；M10、M12 达标；实测值见 [09 · 9.5](09-acceptance-criteria.md#p0-measurements)。

## 7.2 P1 工具注册表（约 1.5 人周）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-1.1 | `ToolId` + `ToolSpec` + `TOOLS`；6 份列表改派生（03 · S1 的清单逐个消灭）；D2/D3 改成穷尽匹配 | `rg '"claude_code"'` 类字面量只剩 registry 与适配器自身；编译器接管穷尽性 | 已完成。新文件 `src-tauri/src/tool_registry.rs`；`TARGETS`、`CONNECTION_TOOLS`、`ALLOWED_TOOLS` 删除，`allowed()`、`exit_restore::TOOLS`、`account_v2` 的清理循环改读注册表；D3 那处改成对 `ToolId` 的穷尽匹配。字面量这条只做到一部分：生产代码里的 slug 字面量从 644 降到 428，剩下的是适配器分派、还原规则、安装和检测里的按工具分支，归 P3/P4，分布见 [09 · 9.5](09-acceptance-criteria.md#p1-measurements) |
| PR-1.2 | golden 导出（`contracts/tool-registry.golden.json`）+ 前端 `ACTIVATION_TOOL_IDS`/`WORKBENCH_APPS` 对齐测试 + 型号查找测试向量两侧统一 | golden 三件套进 CI；M2 = 0 | 已完成。Rust 快照测试加 `src/configuration/toolRegistry.test.ts`（顺序、可新接与退役名单、展示名）。型号查找改为两侧都跑 `contracts/model-lookup.vectors.json`：当时 15 条向量，其中 2 条是已知分歧，记为 [Q10](10-open-questions.md)；P8 把其中一条对齐了（Rust 的档位后缀改为不分大小写），现 16 条，2 条有意分歧都是 Claude 官方写法 |
| PR-1.3 | D7 考古（旧版本是否往 7 个工具的配置写过 helper 命令；查 git 历史与 `connection_recovery` 的旧格式识别）→ 收窄 `helper_serves` 为 `helper_served` 标志 | 考古结论写进 PR 描述；收窄后有真实配置回归测试 | 已完成。考古：公开历史最早是 0.5.1 快照 `b8d9283`，其中往配置里写 helper 命令的只有 claude_code、pi、codex_desktop，和 PR-0.7 的结论一致；更早的版本仍无法核对（[08](08-risks.md) R2 的剩余风险不变）。`helper_serves` 改读 `helper_served`；新测试拿已发布版本写出的真实配置逐条解析 helper 参数；客户端挪位置后的跟随改写也改为只处理 `helper_served` 的应用 |

**阶段退出**：M1/M2/M3 达标（M1 用下一个真实工具实测，本阶段先测「清单类改动面」）。

**当前进度**：M2 = 0；M3 的对齐测试是绿的；M1 的清单类子项（六份列表、bundle id、token_code）已清零，实测见 [09 · 9.5](09-acceptance-criteria.md#p1-measurements)。M1 本身要等下一个真实工具接入时才能测。

有意没有收进注册表、留给后续阶段的：

- 适配器分派：`prepare_adapter`、`start_local_adapter`、`needs_background`、`legacy_paths` 等，归 P3 的 PR-3.3。
- `connection_recovery` 里的工具规则，归 P4。
- 桌面应用检测（`desktop_app_discovery*`）、安装来源（`app_installation/catalog.rs`）、Windows 上的 exe 名（`manual_locations.rs`）里的按工具分支。这些事实各自只在一处使用，按 [ADR-0003](adr/0003-tool-registry-closed-enum.md) 的字段纪律不进注册表。
- `tool_discovery_core` 的旧词汇。它服务的命令（`scan_tools_read_only`）在 IPC golden 里仍是豁免状态，删它要等能验证 Windows 的 CI（见 ADR-0004 附录）；`config_reveal` 已随命令在 P8 删除。
- 03 · D6 说的「注册表声明环境变量」没做，理由见 [03 · D6](03-problems-and-tech-debt.md#d6)。
- 前端 `joinOutcome`、`cardInfo`、`undo`、`Join`、`Reveal`、`mockIpc` 里的应用知识只做展示，仍手写。

## 7.3 P2 拆环 + proxy crate（约 2 人周）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-2.1 | 挪错位函数：`user_home` → platform、`open_system_browser` → platform、`shared_http_client` → net、`connect_origin_is_acceptable` → 独立纯逻辑模块、`tool_for_token_name` → registry、`activation_line_id_is_valid` → 纯逻辑模块 | 每挪一个，环缩小；`module_graph.py` 输出贴进 PR | 已完成。违规 12 → 2（剩下的归 PR-2.2、PR-2.3），最大模块环 31 → 14，`station_probe`、`windows_cli_locations` 退出层内环。挪到哪见 06 · 6.2 的表；`activation_line_id_is_valid` 进了 `account_v2`（和线路 id 编解码在一起），`shared_http_client` 没挪（调用方全在 station 层，挪了也拆不掉那条边）。顺带收掉了另外 4 条违规：`CodexTransport`、`AdapterFailure`、`ModelBinding`、自装命令行工具的目录 |
| PR-2.2 | 反转 `model_catalog → connection_recovery`：目录刷新的编排进 activation 用例，recovery 只暴露 `apply_model_profiles` | 调用方向单一；刷新行为回归测试 | 已完成，和 PR-2.3 同一次提交。编排放进了组合根 `lib.rs`（启动时的同一步本来就在那里），不是 activation；`refresh_model_profiles` 没改名。回归测试 `only_an_updated_projection_counts_as_installed` 守「只有换上新目录才改写已接应用」。顺带拆了 `model_catalog ↔ tool_model_profile`：缓存目录改在启动时由 `model_catalog::adopt_cached()` 换上 |
| PR-2.3 | `open_connection` 并入 activation；`native_shell`（→app）与 `ui_language`（→platform）分层，消掉 2 模块环 | 2 模块环消失 | 已完成。`set_ui_language_v1` 挪进 `native_shell`；`open_connection` 没合并，只把 `validate_settings` 挪进 `tool_adapters`，环就没了。PR-2.1 到 PR-2.3 合计：违规 12 → 0，层间环 0，层内环 4 → 2，最大模块环 31 → 5。详见 06 · 6.2 |
| PR-2.4 | `src-tauri` workspace + `crates/yeschoy-proxy`；sha256 清单随迁；`ci.yml`/`wsl2-nightly.yml` clippy/build 改 `--workspace`；`run-rust-tests.py` 加第二个 cargo 调用；`build-local.mjs` dry-run 冒烟 | `--locked --offline` 可构建；发布脚本路径未变；CI 分钟不显著上涨 | 推迟（维护者确认）。上游把桥接要用的 4 个入口标成了 `pub(crate)`，拆出去要在新 crate 里自写门面；要守的两条规矩已有测试；CI 和发布路径的改动本机验证不了。依据和重新评估的时机见 ADR-0002 补记 |
| PR-2.5 | `check_module_boundaries.py` 导入扫描 + 棘轮（违规数不增；终态矩阵进 6.2） | 脚本单测；矩阵文件与脚本绑定 | 已完成，最先做（守卫先行）。分层表、例外、棘轮名单都在脚本里，`run-rust-tests.py` 最先调用；13 个单测。落地时的状态：12 条违规点名、4 个层内环点名。分层按实测修订过，见 06 · 6.2。`module_graph.py` 改用同一套解析，旧版漏算了 `app_installation/mod.rs` 和嵌套 `use` 分组 |
| PR-2.6 | （可选，单独排期）vendored proxy 从上游 `06082e18` 再同步到当前版 | 桥接 golden fixtures 前后对比有差异说明 | 未开始 |

**阶段退出**：M4 达标（跨目录环 0；目录内环 ≤ 2 且白名单化）；基线 30 → 复测。

**P2 实际退出状态**：M4 达标，层间环 0，层内环 2 个且都已点名，最大模块环 31 → 5（按 PR-2.5 的解析口径）。`cargo check --locked --offline --all-targets` 通过。M15 要推送后才能测。实测见 09 · 9.5。

## 7.4 P3 接入编排（约 2.5 人周）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-3.1 | 文件拆分（S1）：`tool_activation/{tokens,models,connections}.rs` 纯搬移。原计划的 `activation/plan.rs` + 执行器**改道不做**（ADR-0006 补记）：编排改为具名阶段函数 | 搬移前后全量测试同结果 | 已完成（c302d10） |
| PR-3.2 | 编排重构（S4）：事务本体进 `tool_activation/configure.rs`，`run → attempt` 主线 + 具名阶段（authenticate/stage/apply/deliver）；收回归一 `Footprint`（`discard`/`roll_back` 共用 `release`）；`publish` 同步且必须传入 pending Record；补 `mint_tokens` 循环（FakeTokens）与 `Footprint::discard/release`（临时目录 `Store::at`）测试 | `delete_created_tokens` 调用点收敛到 1；新增 5 个测试绿；全量 1007 通过 | 已完成（0192187）。后半段演练见下方「P3 之后」，前半段仍测不到，残留风险见 06 · 6.15 |
| PR-3.3 | `prepare` 分派统一进 `tool_adapters::prepare_catalog`（S2）；打开已接应用统一进 `open_configured_adapter`，`Runtimes`/`start_runtime`/`handoff` 收口（S3） | 分派只此一处 | 已完成（2e6e8e6、84bb28b） |
| PR-3.4 | G6 换成 `handoff` 整表行为测试后删除（S3）；G1–G5 实测确认守的是退出接线，**保留但去邻接**：改 `function_body` 括号配对截取单函数体，逐字节清单补 `configure.rs` 等共 12 个退出路径文件（S5） | `exit_restore.rs` 的接线断言不再依赖函数相邻关系；M11 按修订目标达标（09 · 9.1） | 已完成（84bb28b、S5） |
| PR-3.5 | P3 之后补：后半段演练。`attempt` 后半段拆成 `stage_or_discard` / `settle`；加三个测试接缝（`Context.app` 可空、`home_override`、`legacy::memory_keychain`）；`configure.rs` 加 6 个演练测试（Cursor++ + 粘贴密钥） | 全量 1017 通过、4 个声明过的忽略；跳过凭据还原、文件还原、撤日志三种变异各让对应测试变红 | 已完成。前半段与桌面应用重启、本机转发的还原仍测不到，见 06 · 6.15 |

**P3 实际退出状态**：M5 达标（包装器 35 行，编排主线 `attempt` 58 行）、M6 的 activation 部分达标（`tool_activation.rs` 881 生产行、`configure.rs` 1493 行；全仓库最大文件归 P4）、M7 达标（调用点 = 1）、M11 按修订目标达标；`cargo test --lib exit_restore` 全绿，全量 1007 通过、4 个声明过的忽略。实测见 09 · 9.5。

## 7.5 P4 还原下沉（约 2 人周）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-4.0 | 护栏先行：往返守卫 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added`（13 个应用真走 `prepare_catalog → begin → commit → finish → restore_files`，不编辑时逐字节还原，用户在我们之后加的东西保留）；变异检查发现 ZCode 的收尾钩子（`settle_restored`）只有函数单测、没有从还原入口进去的测试，补 `zcode_restore_takes_ours_out_after_zcode_rewrote_them` | 全量 1019 通过、4 个声明过的忽略；去掉 ZCode 钩子调用，新测试变红 | 已完成 |
| PR-4.1 | 引擎向适配器要的东西收成 `tool_adapters/recovery.rs` 的 `ToolRecovery`（每个方法都有默认实现，应用只填自己有的）+ 按 `ToolId` 穷尽匹配的 `rules()`。**`Ownership` 数据声明改道不做**：它和 `prepare`、`without_ours`/`legacy_clean` 是第三份要同步的清单，而且会说谎（06 · 6.15 第 2 条）；「`prepare` 写的 ⊆ 还原认的」改由 PR-4.0 的往返守卫逐应用实测，不会说谎。理由与取舍见 ADR-0005 补记 | 13 个应用都过往返守卫；每个应用的钩子接线有一条经引擎入口的测试，去掉接线就红（逐个应用变异检查） | 已完成（ba703ed）。首批 `still_ours`、`refreshed`、`followed`（`refresh_model_profiles` 的 10 个应用清单改为遍历注册表）；新增 `every_tool_tells_its_own_files_from_changed_ones`、`dsh_and_zcode_refresh_stale_capabilities_through_the_engine`，补上 Claude Desktop/ZCode 的 `still_ours`、ZCode/DSH 的刷新原来没有经引擎入口的测试这一洞。后续批次接着往同一个 trait 里加方法，最终 14 个方法、53 处实现（见 PR-4.2） |
| PR-4.2 | 还原钩子拿 `ToolId`；其余工具专属规则分批搬进各适配器（就地，不建 `tools/adapters/` 新目录）。分三批提交：**200656b** `restore_bytes(tool, file, current)` 带工具，整份还原（`restore_whole`）、合并前后处理（`forget_touch`/`settle`）、`without_imported_copy`；**5539422** 13 路 `legacy_clean` 进各适配器，加 `legacy_claims_mode`、`outdated_gateway`（`requires_gateway_migration` 只剩一行转调）、`keeps_rollback_checkpoint`、`file_set_may_move`、`lock_for_restore`、`may_have_been_moved_away`；**b9a77cf** 纯搬移，`connection_recovery.rs` 拆成日志存储（773 行）+ `merge.rs`（355）+ `follow.rs`（198）。每批前后跑同一组测试 | 每批迁移前后测试同结果；M8 = 0（引擎生产代码里应用名、slug、`tool_adapters::<应用>` 引用为 0，见 09 · 9.5）；M6 的 recovery 部分 773 < 1000 | 已完成。**覆盖补洞**：搬完后给 53 处实现逐个埋点跑全量，11 处没有任何测试走到（5 个应用的 `legacy_clean`、`outdated_gateway`、`may_have_been_moved_away`、`without_imported_copy`、`legacy_claims_mode`）；补 7 条经引擎入口的测试，并把这些测试放回搬移前的 ba703ed 上跑，同样通过，证明搬移没有改行为（做法与结果见 09 · 9.5） |
| PR-4.3 | residue 清单收编 `"野菜API"` 类常量；journal 多文件单条目 | 旧版 journal 文件在新代码下仍可还原 | **residue 随 4.2 完成；journal 条目不做**。残留常量归各适配器的具名常量（`workbuddy::VENDOR`、`cursorpp::VENDOR`、`claude_desktop::PROFILE_NAME`），`legacy_clean` 引用它们，引擎里不再有；不建集中清单（第二份可漂移，见 ADR-0005）。journal 不做的理由：`Record.files` 本来就是每个工具一条记录覆盖本次全部文件，`finish`/`remove` 一次了结，没有「多条变一条」可做；还原先全部定好计划再动手，写到一半失败时记录还在、重试幂等（`pending_switch_recovers_files_written_before_or_after_crash`）。新版本号条目解决不了任何现有缺口，却要冒旧版本读不了的险（08 · R4），所以 `.sealed` 格式一个字节没动。「旧 journal 仍可还原」由既有的旧格式测试守着：`old_desktop_pending_journals_remain_readable_without_a_checkpoint`、`legacy_*` 一组、`encrypted_baseline_authenticates_tool_key_and_bytes`。没有真实旧版本落盘的样本可用（公开仓库历史只到 0.5.1），这是仍然成立的残留风险 |

**阶段退出**：M8 = 0；`connection_recovery` 生产行数 < 1000（M6）；还原回归全绿。

**P4 实际退出状态**：M8 达标（引擎生产代码 0 处应用名、0 处应用模块引用；剩下的是 1 处用户可见文案（手动恢复说明里的应用名）和 10 处注释，不是规则）；M6 的 recovery 部分达标（773 生产行，全仓库最大的是 vendored 的 `transform_codex_chat.rs` 2118，其次 `account_v2.rs` 3180、`dsh_web.rs` 1714、`tool_activation.rs` 881）；M4 持平（63 个模块、层间环 0、层内环 2）；`tool_literals` 428 → 309；全量 1028 通过、4 个声明过的忽略（P3 退出时 1017）。`Ownership` 数据声明与 `restore.rs` 没做，journal 格式没动，理由见 ADR-0005 和上面的 PR-4.3。实测见 09 · 9.5。

## 7.6 P5 转发管线（约 1.5 人周）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-5.0 | **契约先行**：三座桥一致性契约测试（`local_bridge/tests.rs`，`surfaces()` 三桥参数表）。真起桥、真发 HTTP、对着桩站点各跑一遍：无令牌/错令牌 401 且站点收不到、型号越权 400 点名型号、放行请求带该型号自己的 key + 应用 UA/x-app + 站点设备凭据（应用同名头被顶掉）、本机令牌不出本机、成功发一次验证事件、站点答复（含 SSE、429）原样回、站点不可达 502 | 先在旧实现上通过，再动管线；变异验证（OpenCode 用默认 key、Codex 漏贴站点凭据、Claude 越权回落）各让对应测试变红 | 已完成（9c024f3） |
| PR-5.1 | 转发管线：**放在 `local_bridge/pipeline.rs`**（原计划的 `bridges/pipeline.rs` 不建：P2 决定不搬目录，`local_bridge` 本来就是这几座桥共用的骨架）。共享步骤：`read_body`、`credential_for`（按型号挑 key；越权统一提示与日志）、`add_session_mark`、`post_upstream`（应用头 → `upstream_auth` → key）、`relay`（状态码与 content-type 原样、流式、成功才报验证事件）、`verified`，以及从 `local_bridge.rs` 搬来的 `app_headers`/`with_app_headers`/`session_mark`/`locally_authorized`。顺序按计划：Claude → Codex → OpenCode，Claude 的翻译路径（`claude_chat_bridge`）一并走管线 | 管线 1 份（M9，可复测命令见 09 · 9.4）；PR-5.0 的契约测试不改一个字就通过 | 已完成（0987afe） |
| PR-5.2 | D9：Claude 桥 `/v1/models` 与 `/v1/messages` 同一道门；验证事件语义统一（只在 `pipeline::verified` 一处发，站点成功回答后才发）；运行时归属统一 Tauri State | 事件发送点 1 处；三桥契约测试里的模型清单鉴权用例；**真机验证记录** | **部分完成（3847f00 与 0987afe）**。D9 的代码和测试已落地；**真实 Claude Desktop 的手工验证没有做**（本次做不了），08 · R3 仍开着。事件语义统一在 PR-5.1 里完成。**运行时归属统一不做**，理由见下 |
| PR-5.3 | `upstream_auth` 窄接口：桥接不再 import `account_v2::app_token`（6.2 唯一例外落地） | 导入扫描里例外显式化 | 已完成（08b260a）。`upstream_auth.rs` 是 station 层顶层模块，薄转调 `account_v2::app_token`；`check_module_boundaries.py` 的例外收窄为 `("bridges", "station"): ("upstream_auth",)`，变异验证（桥改回直调 `account_v2` → violations=1）通过 |

**没并进管线的东西，以及为什么。** 管线只收**三座桥必须一样**的步骤；下面这些各协议自己的事留在各桥，并进去只会把差异藏起来：协议转换（Claude↔Chat、Codex Responses↔Chat，后者要经 vendored `proxy/`）、各桥自己的错误体形状（Anthropic `error`、OpenAI `error`、Codex 的）、Codex 门禁比别的桥松一格（多认写进它配置的那把受限中转 key，见 `codex_authorized`）、Claude Desktop 的请求头白名单、Claude 的上下文超限重试一次（唯一允许的重试，AGENTS.md §6.8）。

**有一处用户可感知的行为变化，要写明。** Claude 桥的「首次使用已验证」事件原来在转发**之前**就发，现在站点**成功回答之后**才发，与另外两座桥和契约测试一致。站点回 401/429 或不可达时不再算「已验证」。

**运行时归属统一 Tauri State：评估后不做。** 现状是两种持有方式：Claude Code、Claude Desktop、Codex 三个桥的运行时放在 Tauri `State`（`ClaudeCodeRuntimeState` 等，`lib.rs` 的 `manage`），OpenCode、Cline、Hermes、OpenClaw 四个共用 `LocalBridgeRuntime` 类型、各放一个 `OnceLock`（`global()`）。统一要改启动恢复、`start_runtime`/`stop_helper_runtime`、退出时的 `drain`，也就是被 `exit_restore.rs` 逐字节守着的那条路径；换来的只是写法一致，没有任何已知缺陷对应它，用户可感知行为零变化。成本和风险都落在最不该动的地方，收益只是整齐，所以记入 [10](10-open-questions.md) Q11，等真有「两种持有方式造成的 bug」再做。

**阶段退出**：M9 = 1；桥接契约测试进 CI（`local_bridge/tests.rs`，随 `run-rust-tests.py` 跑）；T8 安全回归脚本通过；**D9 的真机验证未完成，所以 P5 不算完全关闭**。

**P5 实际退出状态**：M9 达标（五个文件（四座桥加骨架 `local_bridge.rs`）的生产代码里，十个样板特征的 `rg` 命中 28 → 0；这些实现现在只在 `pipeline.rs` 里有）；`upstream_auth` 例外落地；D9 代码已改；T8 脚本通过；全量 1038 通过、4 个声明过的忽略（P4 退出时 1028）；`check_module_boundaries.py`：64 个模块（多出的是 `upstream_auth`）、违规 0、层间环 0、层内环 2。**未完成**：Claude Desktop 真机验证（macOS + Windows）、运行时归属统一（评估后不做）。实测见 09 · 9.5。

## 7.7 P6 站点边界（可选，约 2 人周）

**触发条件**：[10](10-open-questions.md) Q2 的答案为「是」。内容：`StationTokens`/`StationSession` trait 化、`key_session` 独立成会话实现、`neutral` 契约测试、activation 只依赖 trait。不触发就跳过，直接 P7。

**评估结果（P7 之后）：不做。** Q2 没有触发：没人提出第二类站点或纯直连版，代码里也没有第二个会话实现等着 trait 去装（`key_session` 和授权登录都在 `account_v2` 里，共用同一套会话记录）。依赖面实测如下，真要做时这就是 trait 的面积：

- `account_v2` 之外有 13 个文件提到它（含注释）。大头是组合根 `lib.rs`（注册账户相关命令）、站点连接流程（`station_connect*`）、`connectivity`、`data_purge`，它们本来就属于站点层或组合根。
- 接入编排碰到的符号只有十来个：`tool_activation.rs` 用 6 个函数（`ensure_session_epoch`、`native_session_access`、`native_session_epoch`、`native_account_json`、`line_id_for_station_connect_origin`、`activation_line_id_is_valid`）加 `AccountV2State`、`ModelBinding`、`NativeSessionFailure` 三个类型；`configure.rs` 用 `NativeSessionEpoch` 和 `key_session::KeyAccess`；`tool_activation/models.rs`、`tool_activation_key.rs` 各用一次 `shared_http_client`。
- 转发桥只经 `upstream_auth` 一个入口（P5 已收）。`check_module_boundaries.py` 的例外只留这一条。

没有第二个实现就抽 trait，是纯成本（[06 · 6.15](06-target-architecture.md) 第 6 条）。重新评估的时机：出现第二类站点或纯直连版；或要给 `account_v2`（P4 时 3180 生产行，全仓库第二大）瘦身。

## 7.8 P7 前端（约 2 人周；可与 P4/P5 并行）

| PR | 内容 | 关键验收 | 状态 |
|---|---|---|---|
| PR-7.1 | `src/ipc/` 客户端层；先迁 `kaifan/` 6 个直接 invoke 的文件，再迁领域模块 | `rg '@tauri-apps/api/core' src/kaifan --glob '!*.test.*'` 为 0 | 已完成（030bc92）。`ipc/invoke.ts` 成为全前端唯一认得 `@tauri-apps/api/core` 的文件（此前 18 个）；`requestId.ts`、`contract.ts` 收掉 10 处 requestId 各自拼的写法、9 份「是不是对象」、4 份键恰好相等、3 份 reasonCode 正则；`desktop.ts` 只收界面组件直接用的 9 个命令。领域模块（account、configuration 等）仍各自带解码器，命令名仍留在各自的 api 文件里，没有为「每个命令一个客户端」再起一层。`@tauri-apps/api/event`、`window` 没动；夹在长条件里的内联 `!Array.isArray` 不抽。`ipc/boundary.test.ts` 守着，三类违规各做过变异验证。顺带修了 P2 留下的一个漏网：`connect/stationConnectPage.test.ts` 去读已搬走的名单，从 P2 起一直是红的（P2 到 P5 只跑了 Rust 侧） |
| PR-7.2a | `Join.tsx` 拆分（DOM/testid 不动） | 现有测试不改选择器仍绿；Join < 500 行 | 已完成（f605d48）。`Join.tsx` 1692 → 207 行，只剩编排。三个 hook：`joinScan.ts`（扫描、选中应用、安装份）164 行、`joinPricing.ts`（谁来干、型号、方案、分组）368 行、`joinActivate.ts`（安装、接入、撤销，定义 `Joined`）398 行；六个组件：`JoinPick`、`JoinApps`、`JoinAlong`、`JoinNotes`、`JoinFooter`（「选」屏）和 `JoinWork`（「办」屏），最大 311 行。`Join.test.tsx` 原 100 条一条没改选择器；顺手补 1 条「用户在找应用时先点了一个，晚到的扫描结果不把它换掉」。变异验证：`choose` 里去掉 `claim()` 让它变红；`restart` 不按 `initialApp` 认领让 34 条变红。应用专属的分支（`cursorpp`、`workbuddy`）现在在 `JoinNotes`、`JoinFooter`、`joinPricing` 里，不在一个文件里了 |
| PR-7.2b | `account ← configuration` 定向 | account 不再 import configuration，由测试守着 | 已完成（bea6523）。线路 ID 类型和判断挪到 `account/lineId.ts`（原 `ConfigurationLineId` 改名 `CatalogLineId`），21 个文件的 import 改指新位置。删死代码 `configuration/preview.ts` 及其测试（全仓库只有它自己的测试在用），`noInlineChinese` 豁免名单 5 → 4。`src/importDirection.test.ts` 守「领域文件夹不 import `kaifan/`」「`account/` 不 import `configuration/`」，带自检用例，两种违规都做过变异验证。account → configuration 0 处 |
| PR-7.2c | `KaifanApp` 的叠放规矩进 reducer | `KaifanApp.test.tsx` 与 flow 测试不改仍绿；规矩有直接的测试 | 已完成（5764b03），**范围比原计划小**。原计划是 20 个 `useState` 并成一个 `useReducer`；实测发现只有六个状态之间有「必须一起变」的规矩：连接站点、名片、三个面板、接入、登场、登场没打开成的记号。它们归进 `kaifan/overlay.ts` 的纯 reducer，规矩写在里面：抽屉只有一格（名片和面板互相顶掉）；连接站点和接入一打开，抽屉收起；连接站点打开时接入收起；接好后接入收起、换成登场。盖住首页的程度（`covered`/`drawer`）收成 `coverage()`。`KaifanApp` 的 `useState` 20 → 14，775 → 735 行。**其余 14 个 `useState`、12 个 ref、12 个 effect 没动**：它们是站点台词、连接重试、体检、账本读取中等各管各的数据和计时，彼此没有「必须一起变」的规矩，并进一个 reducer 只是换写法，却要动 12 个 effect 的触发时序（`greeted`、`reread`、`told`、`heralded`、`checkRun`、`ledgerRead` 这些 ref 防重入的写法都得跟着改）。`overlay.test.ts` 12 条；三种变异（面板不收名片、连接不收接入、接好不清记号）各让对应测试变红。行为不变：原来成对出现的 setter 里多收的那一步，在现有界面上走不到（盖住首页时别的入口是 `inert`）。uxaudit 里点过账本、公告、设置来回切、名片里点「让她去接入」、站点条打开连接 |
| PR-7.3 | CSS 拆分 + 短类名棘轮 | 短类名清单只减不增 | 已完成（9aeb4e4）。**没按 base/layout/components 三类分**：这份样式靠规则先后顺序覆盖，按类型重排会改层叠，等于改行为。改为按屏切，保持原来的顺序：`kaifan.css` 2899 → 14 行，只剩按层叠顺序排的 `@import`；`kaifan/styles/{base,home,connect,join,ledger,settings,chrome}.css` 共 2900 行。构建产物 `dist/assets/*.css` 与拆前逐字节相同（sha256 一致）。`cssClassNames.test.ts`：短类名（≤ 3 字符，不含 keyframes）清单只减不增，新增会红并点名，减少要求从清单划掉；`styles/` 下每个文件必须被 `kaifan.css` import 一次。两条都做过变异验证。基线数是 87，不是研究时估的 88（那是估算，postcss 实测 87） |
| PR-7.4 | `tsconfig` 纳入 `connect/`、`download/`，修暴露的类型错误 | `pnpm typecheck` 覆盖两目录 | 已完成（7cae2ac）。暴露 9 处类型错误：`connect/yeschoy-connect.ts` 的 `win` 参数类型补 `Partial<Pick<Window, "removeEventListener">>`；测试里的假窗口加 `asWindow` 转换、假 fetch 改 `as unknown as typeof fetch`。`pnpm build:connect` 后 `public/connect.js` 没有差异；变异验证（`download/entry.ts` 里加个类型错误，`pnpm typecheck` 会红） |

**阶段退出**：M3 维持；kaifan 零直接 invoke（不含测试）；`pnpm typecheck` + `pnpm test:unit` 全绿。

**P7 实际退出状态**：M3 维持（`toolRegistry.test.ts` 绿）；`rg '@tauri-apps/api/core' src --glob '!*.test.*'` 只剩 `src/ipc/invoke.ts`；`Join.tsx` 207 行；短类名 87 个，棘轮生效；`kaifan.css` 14 行加 7 份 `styles/*.css`，产物字节相同；`account` 不 import `configuration`；`pnpm typecheck` 覆盖 `connect/`、`download/`；`pnpm test:unit` 66 个文件、722 个测试通过（P0 时 59 个、682 个）。**没做**：原计划里「`KaifanApp` 全部 state 并成一个 reducer」只做了叠放那一部分（理由见 PR-7.2c）；CSS 没按三类分（理由见 PR-7.3）。**没验证**：只在浏览器里用 uxaudit 假数据目检了叠放和接入，没在真机上点过；`@tauri-apps/api/event`、`window` 的调用没经过 `src/ipc`。实测见 09 · 9.5。

## 7.9 P8 持续治理（不结束）

- 季度文档巡检（M14 保持 0 已知过期项）；决策变化写 ADR，被取代的 ADR 标状态。
- S11 清单逐项消化：死代码（`request_diagnostics`；`configuration/preview.ts` 已在 PR-7.2b 删除）、~~未用依赖（`sonner`、四个 Tauri JS 插件、`@tailwindcss/oxide` 的构建许可）~~ 已删：`src` 里没有任何 import，Rust 端 dialog/log/process 插件本来就没注册，`plugin-updater` 的 JS 包没人用（更新走自己的 IPC，Rust 侧的 `tauri-plugin-updater` 不动）；`pnpm install --frozen-lockfile`、typecheck、`test:unit` 723 个、`build:renderer` 都过，锁文件只少了这几个包。official/partner 代码处置（Q4）仍待维护者。README 应用表已有 ZCode、Cursor++，这一项已清。
- ~~内容签名（Q3）~~ 客户端验签、构建期注入公钥、发布脚本签名都已做；真实密钥、发布端落地和仓库变量待维护者。
- ~~发布门禁补 clippy 与 Rust 测试（Q9）~~ 改成了「核对 CI 在这个提交上已绿」，不在 gate 里重编（原因见 Q9）；还没在真实的 `release.yml` 运行里跑过，待维护者在第一次 dry-run 里确认。
- Rust 1.94/1.95 双版本统一评估（跟进上游 MSRV 与交叉编译矩阵）。
- `tools/station-connect-mock` 接进 nightly（Q6）或明确废弃。

## 7.10 顺序、并行与总量

```
P0 → P1 → P2 → P3 → P4 → P5 → (P6 可选) → P8
                       ↘ P7（与 P4/P5 并行，前端不动 Rust）
```

核心路线 P0–P5 + P7 合计约 11.5 人周（不含 P6），在 [05](05-candidate-architectures.md) 估的 10–16 区间内。串行为主：P3/P4/P5 都动 `tool_activation` 与适配器附近，单人开发不值得开两条冲突线；P7 完全在前端，可穿插。

## 7.11 每个 PR 的检查清单

1. `cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、相关 `cargo test --lib <模块>`。
2. `pnpm typecheck`、相关 vitest；动了文案则 zh/en 同步并跑 `src/i18n`。
3. `run-rust-tests.py` 名单与测试搬家同一个 PR 更新（PR-0.5 之后按测试名，成本极低）。
4. golden fixtures 更新且断言测试同步（不许只改 golden 不改断言，反之亦然）。
5. 声明行为变化（或「无行为变化」）；UI 相关跑 uxaudit 场景目检。
6. 更新本文件状态列；阶段收尾更新 09 实测值。
7. 引入新决策或推翻本目录决策 → 新 ADR，旧 ADR 标「已取代」。
8. diff 超过约 1000 行考虑拆分（大文件迁移类 PR 例外，但需逐块可读）。
