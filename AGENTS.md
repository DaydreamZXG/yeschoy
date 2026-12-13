# AGENTS.md

本文件写给在这个仓库里干活的代码代理（以及新来的人）。内容来自对整个仓库的通读，涉及路径、命令和约束时尽量给出出处。和代码冲突时以代码为准，并顺手修正本文件。

> 本文件已提交进仓库（Q8）。`CLAUDE.md`、`GEMINI.md` 等别名文件仍被 `.gitignore` 忽略；用别名的代理请直接读本文件。
>
> 想先看全貌：根目录的 `ARCHITECTURE.md` 是一页索引，`docs/architecture/11-architecture-after-refactor.md` 是重构之后的现状，每条结论带出处，也列了已知的不一致和没验证的部分。本文件讲干活的规矩，那边讲结构。

---

## 1. 项目是什么

**YesChoy**（曾用名「野菜API 桌面助手」「开饭 / kaifan」）是一个 Tauri 2 桌面应用，支持 macOS、Windows，另有 Linux 社区包。

- 用户填一个中转站（station）网址并登录，或者粘贴密钥、直连主流厂商。
- 用户挑一位「AI 同学」。每位同学对应一个模型家族：橘子/Claude、阿青/GPT、小星/Gemini、小黑/Grok、小鲸/DeepSeek、小千/Qwen、小月/Kimi、小谱/GLM、小豆/Doubao，未识别的模型归「转校生」`new`。
- 一键把本机的 AI 应用接到站点上：写入它们的配置文件，必要时在本地起转发；一键还原时，只撤掉 YesChoy 写的那部分。
- 仓库：`DaydreamZXG/yeschoy`（GitHub，默认分支 `main`），Gitee 镜像 `zeng-xiangguo/yeschoy`。
- 许可：MIT。项目起源于 CC Switch 的分叉，`crates/yeschoy-bridges/src/proxy/` 原样保留了上游代码，见 `THIRD_PARTY_NOTICES.md`。
- 当前版本：`0.5.8`。

技术栈：

- 前端：React 18、TypeScript（strict）、Vite 7、i18next。样式是手写 CSS，**不用 Tailwind**。
- 后端：Rust（edition 2021）、Tauri 2、axum 0.8、reqwest、keyring、toml_edit、serde_yaml、rusqlite。
- 测试：前端用 Vitest + jsdom + Testing Library；Rust 用内联 `#[cfg(test)]`；部署和 CI 脚本用 Python unittest。

---

## 2. 环境与常用命令

工具链版本：

| 工具 | 版本 | 出处 |
|---|---|---|
| Node | 22（本地 `22.12.0`） | `.node-version` |
| pnpm | `10.12.3` | `package.json` 的 `packageManager`，建议 `corepack enable` |
| Rust（开发与 CI） | 1.95，带 rustfmt 和 clippy | `rust-toolchain.toml` |
| Rust（发布构建） | **1.94.0** | `deploy/self-update/build-local.mjs`、`release.yml` |

`Cargo.toml` 声明 `rust-version = "1.89.0"`。代码必须同时能在 1.95 和 1.94.0 上编译，不要用 1.95 才有的特性。

### 前端（在仓库根目录执行）

```bash
pnpm install
pnpm dev                 # tauri dev；会先跑 dev:renderer（vite，127.0.0.1:1420）
pnpm dev:renderer        # 只起前端；端口必须是 1420，vite.config.ts 默认的 3000 不是给 Tauri 用的
pnpm typecheck           # tsc --noEmit；也检查 connect/ 和 download/
pnpm test:unit           # vitest run src connect download（排除 tests/**、release/**、work/**）
pnpm exec vitest run src/kaifan/Card.test.tsx   # 跑单个文件
pnpm build:renderer      # 输出 dist/；Rust 编译需要它
pnpm format              # prettier，只覆盖 src/**
pnpm format:check
pnpm verify:catalog      # 校验 src/model-profiles/catalog.json
pnpm build:connect       # 重新生成 public/connect.js（已提交进仓库）
pnpm build:download      # 重新生成 public/download.js（已提交进仓库）
```

`pnpm lint` **不存在**，仓库里没有 ESLint 依赖、配置或脚本。测试要在仓库根目录跑，因为有的测试按 `process.cwd()` 读文件。

### Rust（workspace 根在仓库根目录，应用壳在 `apps/desktop/src-tauri/`，其余 crate 在 `crates/`）

```bash
pnpm build:renderer      # 必须先有 dist/：custom-protocol 和 generate_context! 要用
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 scripts/ci/check_module_boundaries.py   # 模块分层检查：文本扫描，不用编译，不到一秒
python3 scripts/ci/run-rust-tests.py       # 和 CI 一样的跑法（见第 7 节）；一开头就会跑上一条
cargo test -p yeschoy-desktop --lib <过滤词>  # 本地按模块跑
cargo test -p yeschoy-platform               # 已搬进 crates/ 的模块按 crate 跑（registry/platform/net/catalog）
```

重组进行中（`docs/architecture/12-open-source-restructure.md`）：搬进 `crates/` 的模块在应用壳的 `lib.rs` 里取了同名别名（如 `use yeschoy_platform::legacy;`），应用壳里照旧写 `crate::legacy::…`。下文提到的 `legacy.rs`、`net_route.rs` 等文件路径以 12 章的对照表为准。

### Python（部署和 CI 脚本，只在发布门禁里跑）

```bash
python3 -B -m unittest discover -s deploy/yeschoy-app
python3 -B -m unittest discover -s scripts/ci
```

修改 `deploy/yeschoy-app/refresh-release.py` 或 `scripts/ci/mirror-gitee-release.py` 后，必须在本地跑这两条。PR 的 CI 不跑它们。

---

## 3. 目录地图

```
src/                     React 渲染进程（Vite root = src/，入口 src/index.html → main.tsx）
  main.tsx               先 import "./legacyStorage"（必须第一），再 import "./kaifan/entry"
  kaifan/                当前全部界面（「开饭」）。KaifanApp.tsx 是唯一根组件，没有路由
                         Stage/Boot/Connect/Card/Ledger/News/Settings/Reveal/TrustAsk/Shutdown/WindowBar/Drawer/Fx/Feedback/OtherApps
                         Join.tsx（只做编排）+ JoinPick/JoinApps/JoinAlong/JoinNotes/JoinFooter/JoinWork（子组件）+ joinScan/joinPricing/joinActivate（三个 hook）；joinOutcome.ts 把后端的十五种结果状态收成十几种说法
                         overlay.ts（连接站点、名片、面板、接入、登场的叠放规矩，纯 reducer；`coverage()` 算首页被盖住的程度）
                         roster.ts（同学与模型识别规则）、stageState.ts、cardInfo.ts、undo.ts、sound.ts（WebAudio 合成）
                         kaifan.css 只有按层叠顺序排的 @import，样式在 styles/*.css（按屏拆成 7 份，深色）
  ipc/                   前端调原生命令的唯一入口：invoke.ts（全前端唯一认得 @tauri-apps/api/core 的文件）、requestId.ts、contract.ts、desktop.ts（界面组件直接用的 9 个命令）
  account/               站点会话、账户投影、余额与用量、打开站点连接页；lineId.ts（线路 ID 类型）；fixtures/ 也被 Rust 测试读取
  configuration/         接入协议：activation.ts（ACTIVATION_TOOL_IDS）、connections.tsx、launchApi.ts、billing.ts
  installation/          安装 AI 应用、手动指定位置
  update/                应用自更新（UpdateProvider、api、contract、scheduling）
  model-profiles/        catalog.json（模型元数据）、remoteCatalog.ts
  workbench/             appCatalog.ts（WORKBENCH_APPS，必须和 ACTIVATION_TOOL_IDS 一致）、announcements.ts
  station/ distribution/ diagnostics/ lib/query/
  i18n/                  index.ts、language.ts、locales/{zh,en}.json，以及两个守卫测试
  dev/                   mockIpc.ts + uxaudit.html：在浏览器里用假 IPC 预览界面（?s=<场景>）
  assets/                brand/、icons/（应用图标）、roster/portrait/*.webp、roster/chibi/<id>-<mood>.webp
apps/desktop/src-tauri/               Rust 后端（crate yeschoy-desktop，lib 名 yeschoy_desktop_lib）
  src/lib.rs             组合根：Builder、插件、state、启动时恢复本地转发、关闭/退出流程；命令注册在 commands/mod.rs
  src/main.rs            12 行：先拦截 credential-helper、purge-after-exit 两个子命令，再 run()
  src/<名字>.rs、src/<名字>/   顶层模块共 60 个，分成 13 层，登记在 scripts/ci/check_module_boundaries.py（见 4.4）；目录没有按层摆
  src/tool_registry.rs   13 个接入应用的唯一清单（ToolId 枚举 + TOOLS 表），快照在 contracts/tool-registry.golden.json
  crates/yeschoy-tools/src/tool_adapters/  每个应用一份适配器，外加 mod.rs（PreparedAdapter 枚举和 prepare_catalog：写配置的穷尽分派）、recovery.rs（ToolRecovery trait 和 rules：还原规则的穷尽分派）、catalog_rules.rs、desktop_lifecycle.rs、terminal_launch.rs、desktop_launch.rs；事务写入在 crate 根的 common.rs
  crates/yeschoy-bridges/src/proxy/  从 CC Switch 原样拷贝的协议转换代码，禁止修改（见第 7 节）
  crates/yeschoy-bridges/src/*_bridge.rs  本地转发（claude/codex_responses/opencode/cline/hermes/openclaw），自成 crate yeschoy-bridges；claude_bridge/chat.rs 是 Claude 桥的 Chat Completions 转换
  crates/yeschoy-bridges/src/local_bridge.rs、local_bridge/  转发的共用骨架（含常数时间比较 secure_equal）（监听、优雅停机、换凭据不打断在途请求）；pipeline.rs 是 Claude/Codex/OpenCode 三座桥共用的转发步骤（门禁、读体、按型号挑 key、贴头、发站点、原样回流、成功才报验证）；tests.rs 是三桥一致性契约测试，改任何一座桥先跑它
  local_bridge/upstream.rs  桥给站点请求贴设备凭据的 UpstreamAuth trait；应用壳的 station_upstream.rs 用站点层的 upstream_auth 实现它，run() 一开始装上
  src/tool_activation.rs      「接入一个应用」的入口：命令、ACTIVATION_LOCK、start_runtime、handoff（生产代码不到一千行，其余是测试）。事务本体在 tool_activation/configure.rs；connections.rs 是连接列表和还原入口；models.rs 是型号检查与协议探测；tokens.rs 是站点令牌；tool_activation_key.rs 经 #[path] 挂成 pasted_key，是粘贴密钥的接入
  src/connection_recovery.rs  加密的原配置备份和还原记录；connection_recovery/merge.rs 是三方合并，follow.rs 是启动时跟着客户端位置和型号目录改配置。引擎不认识任何应用，应用专属的判断问 tool_adapters/recovery.rs
  crates/yeschoy-station/      站点层（R4 搬出）：account_v2.rs 是站点账户登录、会话、公告、钱包；account_v2/neutral.rs 读中立的 desktop-connect 站点，app_token.rs 是站点发给本设备的凭据，key_session.rs 是粘贴密钥的会话；另有 station_*、connectivity*、oauth_pkce、probe_marks、upstream_auth
  crates/yeschoy-credentials/  tool_credentials.rs：钥匙串凭据和 credential-helper CLI（入口仍在 main.rs）
  src/app_installation/        下载安装 CLI 或桌面应用（SHA-256 校验）：cli、origins、download、catalog、cache、zip_package、platform 各管一块，测试在 tests.rs
  crates/yeschoy-tools/src/*_discovery*.rs  只读的本机应用检测；*_core.rs 是不做 I/O 的纯逻辑；manual_store.rs 是手动指定位置的记录，manual_locations.rs 是选择和校验
  src/ipc_contract.rs          注册的命令和 contracts/ipc-commands.golden.json 对齐的测试
  tauri.conf.json 及 overlay、capabilities/default.json、update-channels.json、community-updater.pub、windows/、wix/
connect/                 站点「一键连接」嵌入脚本，构建到 public/connect.js
download/                下载嵌入脚本，构建到 public/download.js（逻辑已过时，见第 13 节）
public/                  yeschoy.app 静态站：首页、/download/、/desktop/connect/、site/
contracts/               fixtures/connectivity-native.json（诊断投影的线上写法，Rust 与前端测试共读；Rust 测试用 include_str! 引用，不要挪动）；ipc-commands.golden.json（全部原生命令清单，两侧测试对齐）；tool-registry.golden.json（应用注册表快照）；model-lookup.vectors.json（型号查找测试向量，两侧都跑）
deploy/yeschoy-app/      yeschoy.app 的 nginx 配置、cron、refresh-release.py 及其测试
deploy/self-update/      构建、签名、公证脚本（build-local.mjs、community-release.mjs 等），README 写了现行发布流程
deploy/dsh-source-build/ 尚未启用的 DeepSeek Harness 源码构建工具（故意 fail closed）
scripts/ci/              CI 和发布脚本（run-rust-tests.py、check_module_boundaries.py、mirror-gitee-release.py、签名和交叉编译）
scripts/qa/              模型目录校验、station-connect 验收脚本、Windows 手工 QA
scripts/ops/ oss/ governance/  模型目录发布、开源快照清理、治理验收工具（不在 CI 里）
tests/                   Vitest 的 setup 和 msw
tools/station-connect-mock/    独立 Rust crate，站点连接接口的本地 mock（cargo run，默认 127.0.0.1:8787）
docs/                    协议、契约、站长指南、发布说明；docs/ui-redesign/ 只有 UI 参考截图
                         docs/architecture/ 架构研究和决定记录：README.md 是目录，11 章是重构之后的现状，adr/ 是决定记录，tools/module_graph.py 是依赖度量脚本
                         docs/adding-a-tool.md 新增一个应用要改哪些地方
```

---

## 4. 架构要点

### 4.1 前端

- **启动顺序固定**：`main.tsx` 先加载 `legacyStorage`（把旧的 `yeschoy*` localStorage 键迁到 `kaifan.*`），再加载 `kaifan/entry.tsx`。`entry.tsx` 先 import `../i18n`，再加载 UI。调换顺序会出现裸露的 i18n 键，或者漏掉迁移。
- **没有路由**：`KaifanApp.tsx` 用本地 state 叠放各个层：`phase`（开机、首页）和一组叠放状态（连接站点、名片、面板、接入、登场，在 `overlay.ts` 的 reducer 里，抽屉只有一格、整屏的纸互相顶掉等规矩写在那里，有测试）。界面状态由 `stageState.ts` 的 `deriveStage` 推导。
- **状态管理**：主要用自定义 hook 和 ref。React Query 只用了一处，而且**没有 `QueryClientProvider`**：`connections.tsx` 把共享的 `queryClient`（`src/lib/query/queryClient.ts`）作为 `useQuery` 的第二个参数显式传入。新代码要么照这个写法，要么有意识地加 Provider。
- **调用原生命令**：全部经 `src/ipc/`。`ipc/invoke.ts` 是全前端唯一 import `@tauri-apps/api/core` 的文件，`ipc/boundary.test.ts` 守着：别处再 import 它、手拼 requestId、再抄 reasonCode 正则或「是不是对象」的谓词，测试都会红。界面组件调 `ipc/desktop.ts` 的具名函数；领域模块（account、configuration 等）从 `ipc/` 拿 `invoke`、`nextRequestId(前缀)`、`isRecord`/`hasExactKeys`/`isReasonCode`，各自带手写的严格解码器，命令名留在各自的 api 文件里。惯用写法如下：
  1. 请求带 `requestId`（`nextRequestId`，序号全前端共用）。
  2. 返回值交给手写的严格解码器：校验键数量、`schemaVersion`、`requestId` 回显、枚举，`reasonCode` 必须匹配 `/^[a-z0-9_]{1,80}$/`。
  3. 出错时只抛固定错误码。
  4. 不引入 zod，照现有解码器写。

  事件和窗口 API（`@tauri-apps/api/event`、`window`）没经过 `ipc/`，各模块自己用。
- **localStorage**：键都用 `kaifan.` 前缀（例外：`kaifan-card-picks`）。每次读写都包在 try/catch 里，存储失败不能卡住界面。
- **原生事件**：前端监听 `yeschoy://update-progress`、`yeschoy://activation-progress`、`yeschoy://station-connect-progress` 等，事件名在对应模块里有常量。
- **发行版标记**：`VITE_YESCHOY_DISTRIBUTION=official` 开启官方包行为，默认是 `oss`（`src/distribution/identity.ts`）。

### 4.2 Rust 后端

- **同一个可执行文件有三种身份**：桌面应用（不带子命令）、取密钥的 CLI、卸载清理。其他应用会调用 `"<exe>" credential-helper <tool>` 和 `gateway-credential-helper claude_code` 取密钥；「彻底卸载」退出之后，由 `"<exe>" purge-after-exit <pid> <nonce> [--remove-app]` 这个子进程动手删数据（`data_purge.rs`）。`main.rs` 按 `credential_helper_exit_code()`、`purge_helper_exit_code()`、`run()` 的顺序判断，不要在前两个之前加任何启动逻辑。取密钥 CLI 的退出码：0 正常、64 用法错误、65 无效、69 缺失、70 钥匙串不可用、71 写 stdout 失败。
- **`lib.rs::run()` 的启动顺序**（有依赖关系，别随意调整；完整的表在 `docs/architecture/11-architecture-after-refactor.md` 的 11.4）：
  1. 仅 Linux：`linux_renderer::prefer_cpu_painting`，要在 WebView 创建之前。
  2. `legacy::move_in()`：迁移 `~/.kaifan` 到 `~/.yeschoy`，必须在任何人碰数据目录之前（日志也在数据目录里）。
  3. `logging::init()`，然后 `model_catalog::adopt_cached()` 装上缓存里的远程型号目录。
  4. 插件里 **最先** 注册 single-instance（固定端口只允许一个进程持有），然后是 deep-link 和 updater。
  5. `setup` 里依次做：窗口外观、macOS 菜单、`storage::gather_scattered`、`station_trust::initialize`、`probe_marks::initialize`（必须在 `gather_scattered` 之后，它的文件可能刚被收拢过来）、深链接线、`register_runtime_stops`。
  6. 后台恢复任务：先拿 `ACTIVATION_LOCK`（和接入、还原互斥），串行做 `follow_client_location` 和 `refresh_model_profiles`，再并行恢复各个本地转发。Codex、Hermes、OpenClaw 必须等 `shell_environment::initialize()` 完成，因为它们读登录 shell 里的 `CODEX_HOME`、`HERMES_HOME`、`OPENCLAW_*`；Claude Code、Claude Desktop、OpenCode、Cline 立刻并行恢复。
- **Tauri 命令约定**：
  - 命令名一律 `<领域>_<对象>_<动作>`（如 `account_authorization_begin`、`activation_configure`），不带 `_v1`/`_v2` 后缀：线上格式的版本由载荷里的 `schemaVersion` 承担。改名表见 `docs/architecture/12-open-source-restructure.md` 12.7。
  - 命令全部在应用壳的 `commands/`（按领域分文件），只做三件事：从 Tauri state 取出领域对象、调领域函数、原样返回。领域模块不写 `tauri::`，要发进度事件就接 `events::EventSink`（应用壳的 `tauri_events.rs` 实现它）；`check_module_boundaries.py` 守着，只有 app 层的模块可以用 Tauri。
  - 请求和响应结构体用 `#[serde(rename_all = "camelCase", deny_unknown_fields)]`。
  - 错误返回稳定的 snake_case 原因码字符串（例如 `activation_already_running`），由前端翻译成文案。
  - 新命令必须加进 `commands/mod.rs` 的 `generate_handler!`，同时写进 `contracts/ipc-commands.golden.json`（`ipc_contract.rs` 和 `src/dev/ipcContract.test.ts` 会检查两边一致）。
  - `capabilities/default.json` 只放行了 `core:default` 和窗口控制，其他能力一律通过自定义命令提供。
- **关闭与退出**：
  - `CloseRequested` 一律被拦下，不会直接退出。窗口自带的关闭按钮和设置里的「退出客户端」走界面里的对话框（`Shutdown.tsx`）；Alt+F4、任务栏和托盘菜单走系统的关闭：Windows 弹原生 MessageBox，其他平台向前端发 `yeschoy://close-choice`。
  - 平常的选择只有「恢复原设置并退出」「后台运行」「取消」，没有「直接退出」：不还原就退出的话，靠本机转发的 Codex 和 Claude 桌面版会指向一个没人运行的转发。
  - 退出时只有用户选「恢复原设置并退出」才会还原设置（`begin_user_shutdown(…, true)`）。应用内更新只做 `request_shutdown` 和 `drain_desktop_runtimes`；Windows 安装器要求关闭时走 `begin_user_shutdown(…, false)`。这两条路**永远不还原用户设置**，有测试守着（`exit_restore.rs`）。
  - 还原失败时应用保持运行，可以重试，也可以选「保留剩余设置并退出」（只有这时才出现这个选项）。
  - 「彻底卸载」（`app_data_purge`）是另一条路：先还原，任何一个应用还原失败、或还有 `.sealed` 残留，就什么都不删。
- **数据目录**：用 `legacy::data_root(home)` 取，通常是 `~/.yeschoy`，迁移未完成时可能还是 `~/.kaifan`，不要硬编码。运行期文件统一放在数据目录下：`logs/`、`state/`（station_trust、probe_marks、更新恢复标记）、`cache/`（安装包缓存），见 `storage.rs`；旧位置的文件会在启动时迁过来。设置页「彻底卸载」走 `data_purge.rs`。
- **日志**：自写的 `logging.rs`，只记录 Info 及以上，格式为 `component stage=<snake> key=value`。**只记阶段、错误类别和耗时，不记请求体、密钥、账户或路径内容。** 日志位置：`<data_root>/logs/yeschoy.log`（通常是 `~/.yeschoy/logs/yeschoy.log`）。
- **网络**：站点流量走 `net_route`（`SendWithFallback`）。它跟随系统代理；只有在**连接尚未建立**时才换线路重试。连接建立或响应开始后**绝不重发**，因为站点按次计费。更新器单独使用 reqwest 0.12（`reqwest_updater`）。
- **远程模型目录**：`model_catalog.rs` 拉 `<url>` 和 `<url>.sha256`；构建时编入了 `YESCHOY_MODEL_CATALOG_PUBKEY`（minisign 公钥）就再要 `<url>.minisig` 并验签，只收 Ed25519 的预哈希签名，缺签名或验不过都保留当前目录。没编入公钥就只看 sha256。发布用 `scripts/ops/publish-model-catalog.mjs`，做法见 `docs/OPEN_SOURCE.md`。
- **错误类型**：不用 anyhow。项目自己的代码用小型手写枚举，再 `map_err(|_| …)` 丢掉细节，防止信息泄露。`thiserror` 只给 vendored 的 `proxy/` 用。
- **新增依赖**：`Cargo.toml` 的注释要求只用 `Cargo.lock` 和本地缓存里已有的 crate，保证 `--locked --offline` 能构建。很多依赖用 `=` 锁定了版本，不要随手升级。

### 4.3 钥匙串、加密备份与凭据

- **钥匙串访问**：一律通过 `legacy::{read_secret, write_secret, delete_secret}`。它们会把旧服务名 `com.kaifan.desktop…` 迁移过来（复制、读回校验、再删旧的）。只有 `claude_login_takeover.rs` 直接操作 Claude 自己的条目。
- **服务名**：`com.yeschoy.desktop.account`、`.tool-credential.v2`、`.connection-recovery.v1`、`.displaced-login.v1`。新服务名按 `com.yeschoy.desktop.<用途>.v<N>` 命名。
- **`tool_credentials.rs`**：
  - 存哪些应用的凭据看 `tool_registry`；`credential-helper` 只给注册表里标了 `helper_served` 的应用（claude_code、pi、codex_desktop）发站点密钥。
  - 凭据分块存储（每块 2048 字节），因为 Windows 凭据 blob 上限是 2560 字节。
  - 本地令牌格式是 `ycg-` 加 64 位十六进制，共 68 个字符。
  - `Debug` 输出会脱敏。
- **`connection_recovery.rs`**：
  - 每个工具一份 AES-256-GCM 加密的基线，存在 `<data_root>/connection-recovery/<tool>.sealed`，密钥放在钥匙串里。
  - 另存一份只有本人可读的明文应急副本，放在 `original/<tool>/`，内含 `如何手动恢复.txt`。
  - 还原是三方合并（原始值 / 我们写的值 / 当前值）：只撤销我们写的、而且没被用户改过的键。
  - 支持 TOML（保留注释）、YAML 和 JSON5。
  - 密钥缺失但目录里已有加密数据时，直接失败，**绝不新生成一把密钥覆盖已有数据**。
  - 引擎不认识任何应用，生产代码里没有应用名字面量：哪些文件是我们的、整份怎么还、跟随客户端位置怎么改，都问适配器的 `ToolRecovery`（`tool_adapters/recovery.rs`，`rules(ToolId)` 穷尽分派）。三方合并在 `connection_recovery/merge.rs`，启动时的跟随在 `follow.rs`。

### 4.4 模块分层

`apps/desktop/src-tauri/src` 的顶层模块（`src/<名字>.rs` 或 `src/<名字>/`）分成 13 层：registry、platform、net、catalog、proxy、station、credentials、bridges、tools、recovery、install、activation、app。每个模块属于哪一层、每一层能引用哪些层，只写在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 和 `ALLOWED` 里（逐层的模块清单见 `docs/architecture/11-architecture-after-refactor.md` 的 11.3）。目录没有按层搬；`lib.rs` 和 `main.rs` 是组合根，不受限。

写代码时记住几条：

- 底层不许回头引用高层：`tool_registry` 谁也不引用；`platform`（日志、数据目录、关闭协调等）只引用注册表；站点层（账户、站点信任、连接）不引用任何接入、转发、还原代码。
- 本地转发（`*_bridge`、`local_bridge`）不许碰站点层，没有例外：贴设备凭据走注入的 `local_bridge::upstream::UpstreamAuth`。凭据层（`yeschoy-credentials`）只依赖注册表和平台层（站点地址规则在 `yeschoy_platform::origin_rules`）。`EXCEPTIONS` 是空的。
- 越界引用、新模块没登记、登记的模块已不存在、出现名单之外的模块环，`check_module_boundaries.py` 都会失败。搬进 `crates/` 的 crate 内部也查模块环（`CRATE_CYCLES`），现在只允许站点 crate 里的一个；迁移期的 `KNOWN_VIOLATIONS` 是空的。
- 它是词法扫描：只数生产代码里的 `crate::` 路径，测试、注释和字符串不算。`#[path]` 挂载的 `tool_activation_key.rs` 算进挂载它的模块。已经搬进 `crates/` 的模块不再逐行扫描，crate 之间的依赖读 `cargo metadata` 核对（`crate_problems`）。

---

## 5. 接入的应用（适配器）

工具 ID、顺序和固定属性只在 `crates/yeschoy-registry/src/lib.rs` 的 `TOOLS` 里写一次，Rust 其余地方从它派生或对 `ToolId` 穷尽匹配。改了表要用 `YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry` 重写 `contracts/tool-registry.golden.json`。

- 前端仍手写：`src/configuration/activation.ts` 的 `ACTIVATION_TOOL_IDS`（顺序同 `TOOLS`）和 `src/workbench/appCatalog.ts`（名字同 `display_name`）。`src/configuration/toolRegistry.test.ts` 拿 golden 快照核对两者，`appCatalog.test.ts` 另外核对它们彼此一致。

| ID | 文件 | 配置文件 | 密钥放在哪里 | 本地转发 |
|---|---|---|---|---|
| `claude_code` | `claude_code.rs` | `~/.claude/settings.json` | 钥匙串，通过 `apiKeyHelper` 读取 | `127.0.0.1:15728/claude-code` |
| `claude_desktop` | `claude_desktop.rs` | macOS `~/Library/Application Support/Claude*/…`，Windows `%LOCALAPPDATA%\Claude*`；Linux 不支持 | 文件里只有本地令牌 | `15729/claude-desktop` |
| `codex_desktop`（同时覆盖 Codex CLI） | `codex_desktop.rs` | `$CODEX_HOME` 或 `~/.codex/config.toml` 加模型目录 JSON | 文件里是限定范围的站点密钥 | `15731/codex/v1` |
| `pi` | `pi.rs` | `~/.pi/agent/models.json`、`settings.json` | 钥匙串，通过 helper 读取 | 无（直连） |
| `opencode` | `opencode.rs` | `~/.config/opencode/opencode.json`（或 `.jsonc`，写回后注释会丢） | 本地令牌 | `15732/opencode/v1` |
| `cline`（只支持 CLI） | `cline.rs` | `~/.cline/data/settings/providers.json` | 本地令牌 | `15733/cline/v1` |
| `hermes` | `hermes.rs` | `$HERMES_HOME` 或 `~/.hermes/config.yaml`（会跟随 `active_profile`），只拼接替换 `model:` 块 | 本地令牌 | `15734/hermes/v1` |
| `openclaw` | `openclaw.rs` | `~/.openclaw[-<profile>]/openclaw.json` | 本地令牌 | `15735/openclaw/v1` |
| `dsh_web`（**不再接受新接入**，只能还原） | `dsh_web.rs` | `~/.dsh/profiles/web/…` | 进程环境变量 | 无 |
| `dsh_desktop` | `dsh_web.rs` | `~/.dsh/profiles/desktop/…`、`.credentials.yaml` | 凭据文件 | 无 |
| `workbuddy` | `workbuddy.rs` | `~/.workbuddy/models.json` | **明文密钥**（尽量收窄到 0600） | 无（拒绝 loopback 地址） |
| `cursorpp` | `cursorpp.rs` | `~/.ccursor/providers.json` | 明文密钥 | 无，也不负责启动它 |
| `zcode` | `zcode.rs` | `~/.zcode/v2/provider_config.json` | 明文密钥 | 无 |

端口说明：

- 15722 曾是旧版 Codex 网关的端口，15730 曾是旧版 pi/dsh_web 的端口。它们只在 `connection_recovery.rs` 里用来识别和清理旧配置，**不要复用**。
- 新转发从未用过的 1572x–1573x 端口里选一个。
- 测试一律绑定 `127.0.0.1:0`，不要占用上面这些固定端口。

### 5.1 适配器的写法

适配器没有一个统一的「适配」trait。写配置和还原各有一个接缝，都靠对 `ToolId` 的穷尽匹配保证新增应用不会漏：

- **写配置**：`tool_adapters/mod.rs` 的 `PreparedAdapter` 枚举（12 个变体，`Dsh` 同时承载 `dsh_web` 和 `dsh_desktop`）和 `prepare_catalog(home, tool, credential, …)`。每个适配器模块提供 `prepare(...)`，返回 `Prepared { transaction: FileTransaction, … }`，带有 `changes()`、`commit()`（提交后做严格读回校验）、`validate_existing()` 和 `rollback()`；`PreparedAdapter` 逐变体转发这几个方法。`validate_settings` 复用同一份 `prepare`，拿内存里的结果和盘上比。
- **还原**：每个适配器有一个 `Recovery` 类型，`impl ToolRecovery`（`tool_adapters/recovery.rs`）。trait 的 14 个方法全带默认实现，只覆盖自己有的（`still_ours`、`refreshed`、`followed`、`restore_whole`、`legacy_clean` 等）；`rules(ToolId)` 穷尽分派。
- 本模块自己的 `config_error`；带本地转发的适配器还有 `resume_if_configured`，启动时由 `lib.rs` 的后台恢复任务调用。
- 生成配置内容的函数必须是纯函数，接收 `existing: Option<&[u8]>` 和 `home: &Path`，这样测试不会碰到真实的 HOME。

### 5.2 接入事务的顺序（`activation_configure`）

入口在 `tool_activation.rs`，步骤在 `tool_activation/configure.rs`，`attempt` 从上往下读就是顺序（完整的表在 `docs/architecture/11-architecture-after-refactor.md` 的 11.7）：

1. 准入：同一时间只允许一个接入，第二个请求立即拒绝，返回 `activation_already_running`；拿 `ACTIVATION_LOCK` 和跨进程的 `operation_lock`；上一次没做完的接入先还原掉（`finish_interrupted`）。
2. 认证（`authenticate`）、校验型号（`validate_models`）。
3. 备料（`stage`）：为每个计费分组签发限定范围的站点令牌；探测协议；如果桌面应用正在运行，先优雅退出它；`prepare_adapter`（纯内存）；`begin_journal`：先写加密日志，状态为 pending；可选：接管 Claude 登录、接管 Codex 历史记录。
4. 提交前有 6 处取消点，最后一处在接管之后。从「发布凭据」到「提交文件」之间不再有取消点。
5. 落盘（`apply`）：`tool_credentials::store`，然后 `prepared.commit()`；启动本地转发；需要重开的桌面应用在这里重开；`store.finish`。
6. 交付（`deliver`）：按需打开应用。打开失败不回滚，设置已经写好，结果是 `launch_failed`。

任何一步失败都要显式回滚（`roll_back`）：恢复文件、Codex 历史、凭据、登录和转发，删除本次签发的令牌，然后 `abandon` 日志。回滚本身失败就保留新旧令牌和 pending 日志，等用户之后还原（fail closed）。`configure.rs` 里的原话是「failures require an explicit successful rollback, not a Drop」。

### 5.3 新增一个应用

官方清单是 `docs/adding-a-tool.md`，逐处写了位置和原因；结构上的来龙去脉在 `docs/architecture/11-architecture-after-refactor.md` 的 11.6。做法是先改 `tool_registry.rs` 这一张表，再照编译器的提示补分支。要点如下：

- Rust：
  - 先写这两处：`tool_adapters/<id>.rs`（`prepare` 返回带 `FileTransaction` 的 `Prepared`，再给它一个 `Recovery` 类型并 `impl ToolRecovery`）和 `tool_registry.rs`（枚举末尾加变体、`TOOLS` 末尾加一行；`token_code` 两字母且唯一；`helper_served` 只有把 helper 命令写进配置的应用才是 `true`），然后 `YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry` 重写 golden 快照。
  - 自动跟上的：扫描列表、接入校验、密钥命名、凭据与还原白名单、连接列表、退出还原、彻底卸载、登出清理。往返守卫（`connection_recovery.rs` 的 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added`）会遍历注册表，对新应用跑一遍真实的 `prepare_catalog`、提交、还原，还原规则写错它会红。
  - **编译器会指出的穷尽匹配**：`tool_adapters/mod.rs` 的 `PreparedAdapter` 和 `prepare_catalog`；`tool_adapters/recovery.rs` 的 `rules`；`tool_activation.rs` 的 `start_runtime` 和 `handoff`。`open_connection.rs` 不用改。
  - **编译器不会指出的**（按字符串或列表匹配，漏了不报错）：`tool_activation/connections.rs` 的 `needs_background`、`legacy_paths`；带本地转发的应用还要加 `tool_activation.rs` 的 `stop_helper_runtime` 和 `tool_activation/configure.rs` 的 `restore_after_failure`；要退出再重开的桌面应用要加 `desktop_lifecycle.rs` 的 `requires_reload` 和 `configure.rs` 的 `DesktopReloadGuard::drop`；桌面应用检测要补 `desktop_app_discovery_core.rs` 的 `DESKTOP_APP_SPECS`、`desktop_app_discovery.rs`、`manual_locations.rs` 的 Windows exe 名、`app_installation/catalog.rs`；`provider_presets.rs` 的 `only_tools`（只有经本机桥的应用才加）。
  - 需要本地转发：新增转发模块（用 `local_bridge/` 的骨架和 `pipeline.rs`）或复用 `opencode_bridge` 的路由；适配器里写 `resume_if_configured`，在 `lib.rs` 的后台恢复任务里加上它（读登录 shell 环境变量的放进等待 `shell_environment::initialize()` 的那一组），`register_runtime_stops` 里加停止注册；相关环境变量加进 `shell_environment.rs` 的 `WANTED` 和 `CLEARED_BEFORE_PROBE`。新增的顶层模块要在 `check_module_boundaries.py` 的 `LAYERS` 里登记，不登记的话 `run-rust-tests.py` 一开头就失败。
- 前端：
  - `ACTIVATION_TOOL_IDS` 及 `activation.test.ts`（`toolRegistry.test.ts` 会核对）。
  - `appCatalog.ts`，图标放进 `src/assets/icons/`。
  - 按应用写死的字符串（漏了不会编译失败）：`cardInfo.ts` 的 `DIRECT_APPS` 和 `modelRoom`、`joinOutcome.ts` 的 `usesTerminal`、`undo.ts` 的 `LIVE`。
  - 接入面板 `Join*.tsx` 和 `join*.ts`（应用专属的分支在 `JoinNotes`、`JoinFooter`、`joinPricing`）、`Reveal.tsx`。
  - `src/dev/mockIpc.ts`。
  - `zh.json` 和 `en.json`。
- 文档：README 的应用表（中文表格和英文列表两处），官网 `public/index.html` 的应用列表。
- `MAX_INSTALLATIONS = 8`（`tool_adapters/mod.rs`）必须和前端 `activation.ts` 里的 8 一致；加应用不用动它，改上限时两边一起改。

---

## 6. 必须遵守的安全不变量

下面每一条都有代码或测试守着，改动前要先想清楚。

1. **用户没点确认，一个字都不写。** 浏览、扫描、看名片都是只读的。
2. **写配置一律通过 `common::FileTransaction`**：快照 → 提交前确认文件没被外部改过 → `atomic_write`（临时文件、0600、fsync、rename）→ 逐字节读回 → 任何失败就整体回滚。禁止直接 `fs::write` 第三方配置。
3. **`ensure_safe_target`**：只接受绝对路径；不允许 `..`；祖先目录不能是符号链接（macOS 的 `/var`、`/tmp` 除外）；目标必须是普通文件，且不超过 2 MiB。
4. **先记日志再写文件**：`connection_recovery::Store::begin`（接入里由 `begin_journal` 调它）必须在提交配置之前。
5. **还原只撤我们写的**：用户之后改过的值、自己加的设置、删掉的文件都要尊重。
6. **渲染进程永远不传路径或进程**：安装位置用不透明 ID（`i{16 hex}`）表示；手动位置只能来自原生文件选择器；runtime 停止靠注册的闭包，不接受 IPC 传来的 PID 或进程名。
7. **密钥尽量只放钥匙串**：日志和 IPC 响应里绝不出现密钥；本地转发比对令牌时用常数时间比较（`local_bridge::secure_equal`）。Claude 桥和 OpenCode 一族的桥，所有端点（含 `/v1/models`）都要出示本地令牌；Codex 桥只服务 `POST /v1/responses`，它的门禁 `codex_authorized` 接受本地令牌，也接受 `config.toml` 里那把限定范围的站点密钥（为了不改已有用户的配置）。
8. **上游请求不重试**，因为会重复计费。唯一的例外是 Claude 转发在上下文溢出时重试一次。
9. **站点信任**：第一次连接某个站点，必须由用户在应用里点「信任并继续」。网页触发的 `yeschoy://connect` 不能静默完成登录。内置可信站点只有 `https://yeschoy.com` 和 `https://ai.yeschoy.io`。站点地址必须是 HTTPS，不能是 IP 字面量（`station_origin::connect_origin_is_acceptable`，`connect/stationConnectPage.ts` 里有一份对应实现）。
10. **出错就关闭（fail closed）**：社区版没有内置公钥时直接禁用更新器，**不跳过签名校验**；发行渠道只在编译期决定，不从登录态或 IPC 推断。
11. **不要提交或重新生成更新签名密钥**：`apps/desktop/src-tauri/community-updater.pub` 是社区版更新的信任根。

---

## 7. 不能改或改了会连带出错的地方

- **`crates/yeschoy-bridges/src/proxy/`**：从 CC Switch 逐字节拷贝。
  - `proxy::tests::vendored_files_are_unmodified` 会校验 sha256（清单在 `proxy/mod.rs` 和 `proxy/VENDOR.md`）。
  - `only_the_bridges_reach_into_the_vendored_code` 规定只有 `codex_responses_bridge.rs` 和 `claude_bridge/chat.rs` 可以引用 `proxy::`（proxy 是 yeschoy-bridges 的私有模块，crate 外够不着）。
  - 需要改行为时，在这两个桥接文件里包一层。`crates/yeschoy-bridges/src/provider.rs` 也必须和上游字段完全一致。
- **模块分层**（`scripts/ci/check_module_boundaries.py`，见 4.4）：越界引用、新模块没登记、出现名单之外的模块环，都会失败。它由 `run-rust-tests.py` 最先调用，`ci.yml` 里没有单独的步骤；脚本自己的单测是 `scripts/ci/test_check_module_boundaries.py`。
- **`exit_restore.rs` 的源码守卫测试**：用 `include_str!` 检查 15 个文件的源码：`exit_restore.rs`、`lib.rs`、`commands/app.rs`、`app_update.rs`、`tool_adapters/desktop_lifecycle.rs`、`tool_activation.rs` 及 `tool_activation/{configure,connections,models,tokens}.rs`、`connection_recovery.rs` 及 `connection_recovery/{merge,follow}.rs`、`crates/yeschoy-credentials/src/tool_credentials.rs`、`crates/yeschoy-platform/src/shutdown_coordinator.rs`。其中会断言特定函数名和调用存在，比如 `drain_desktop_runtimes` 里不能出现 `restore_connection`，以及 `begin_user_shutdown(window.app_handle().clone(), true)`。`exit_restore_fixture_binary_matches_current_sources` 还要求这 15 个文件的磁盘内容和编译进测试的一致。重构这些文件时，跑一下 `cargo test --lib exit_restore`；新拆出来的文件如果会影响退出还原，要加进这份清单。
- **`scripts/ci/run-rust-tests.py`**：
  - 一开头先跑 `scripts/ci/check_module_boundaries.py`，分层违规时不用等编译。
  - 要求 7 个点名测试必须存在。名单只写测试函数名，脚本按名字找到唯一的完整路径；名字缺失或重名都会失败，所以挪动测试模块不用改名单。
  - 被 `#[ignore]` 的测试集合必须**正好等于** `ALLOWED_IGNORED` 加 `PLATFORM_IGNORED`。
  - 单线程运行，不允许任何测试被过滤掉。
  - **新增 `#[ignore]` 会让 CI 变红**，除非同时把它加进脚本里的名单。
- **`contracts/fixtures/account/`**：被 `crates/yeschoy-station/src/account_v2/key_session.rs` 的测试通过 `CARGO_MANIFEST_DIR` 读取。
- **已提交的构建产物**：
  - 改了 `connect/` 就要 `pnpm build:connect`，并一起提交 `public/connect.js`。它里面不能出现 `ergou`（`scripts/qa/station-connect-t8-security-regression.sh` 会检查）。
  - `download/` 同理，对应 `public/download.js`。
- **静态站与应用的数据联动**：`public/` 首页上的同学名字和台词抄自 `src/i18n/locales/zh.json` 的 `roster.*`，颜色抄自 `src/kaifan/roster.ts`。改一边要同步另一边（见 `docs/yeschoy-app-landing.md`）。
- **`apps/desktop/src-tauri/update-channels.json`**：只给 official/partner 构建用，T8 脚本会断言里面的 ergou 端点保持不变。

---

## 8. 前端约定

- **i18n**：
  - 只有 `zh` 和 `en` 两种语言，默认 `zh`，`fallbackLng: "zh"`。
  - 不要新建 `zh-TW.json`、`ja.json` 之类的语言文件。
  - 所有用户可见的文字都用 `useTranslation()` 的 `t("…")`。键按命名空间组织：`kaifan.<屏幕>.*`、`configuration.*`、`roster.<id>.*` 等。
  - `src/i18n/i18n.test.ts` 要求：`en` 和 `zh` 的键集合完全一致；`en` 里不能有中文；`{{占位符}}` 两边一一对应。
  - 原生侧（Windows 对话框、菜单、OAuth 页面）的语言由 `app_ui_language_set`（在 `native_shell.rs`，顺带重建菜单）记进 `crates/yeschoy-platform/src/ui_language.rs`。
- **禁止在代码里写中文**：`src/i18n/noInlineChinese.test.ts` 规定，`src/**` 下非测试的 `.ts`/`.tsx` 文件去掉注释后，不能出现中文、CJK 标点（U+3000–303F）或全角字符（U+FF00–FFEF）。
  - 豁免名单只有 4 个文件：`configuration/billing.ts`、`diagnostics/contract.ts`、`i18n/language.ts`、`dev/mockIpc.ts`。
  - 豁免不再需要时，测试同样会失败。
  - 注释里写中文没问题。
- **组件**：具名函数组件（`export function X`），本地定义 `interface Props`，不用默认导出。用 `as const` 数组派生联合类型。
- **依赖方向**：领域文件夹（`account/`、`configuration/` 等）不 import `kaifan/`；`account/` 不 import `configuration/`（线路 ID 在 `account/lineId.ts`）。`src/importDirection.test.ts` 守着。
- **文件命名**：逻辑文件用 camelCase，组件用 PascalCase。导入一律用相对路径；`@/` 别名虽然配置了，但没人用。
- **样式**：写在 `src/kaifan/styles/*.css`（按屏拆成 7 份），`kaifan.css` 只有按层叠顺序排的 `@import`；新增文件要在那里 import 一次（`cssClassNames.test.ts` 会查）。规则靠先后顺序覆盖，别按类型重排。全局短类名（≤ 3 字符）的清单在 `cssClassNames.test.ts`，只减不增，新类名取有意义的长名字。用 `:root` 上的 CSS 变量（`--ink`、`--acc` 等）作设计变量，组件状态通过 `data-*` 属性和内联 CSS 变量（如 `--c`、`--i`）传给 CSS。只有深色主题。
- **TypeScript**：开启 `strict`、`noUnusedLocals`、`noUnusedParameters`。
- **Prettier**：用默认配置（双引号、分号、尾逗号），仓库里没有 `.prettierrc`。
- **注释**：解释「为什么」，多数用中文。
- **新增 IPC 命令**：别忘了在 `src/dev/mockIpc.ts` 的 `handlers` 里补假实现，否则 uxaudit 预览会抛 `unstubbed:<cmd>`，`src/dev/ipcContract.test.ts` 也会失败。界面不调用的命令在 `contracts/ipc-commands.golden.json` 里标 `exempted` 并写理由，mockIpc 里不放它。
- **浏览器预览**：先 `pnpm dev:renderer`，再打开 `http://127.0.0.1:1420/dev/uxaudit.html?s=signed_in`。其他场景见 `mockIpc.ts`。

### 前端测试

- 测试文件和源码放在一起，命名为 `*.test.ts(x)`，测试描述常用中文。
- `tests/setupTests.ts` 用真实的 zh/en 文案初始化 i18next，默认语言是 **zh**，所以断言时按中文文本或 `data-testid` 查找。
- 每个测试结束后会自动执行 `cleanup()`、`queryClient.clear()`、`vi.clearAllMocks()`。
- `tests/msw/tauriMocks.ts` 有全局 Tauri mock，但实际写法是每个测试文件自己 mock：`vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }))`，再 `vi.mocked(invoke).mockResolvedValue(...)`。`./sound`、`./Boot`、`./Fx` 这类模块通常也会被 mock。
- jsdom 里 `matchMedia` 总是返回 `false`，所以「减少动画」的分支默认不会走到。

---

## 9. Rust 约定与测试

- **测试位置**：内联 `#[cfg(test)] mod tests`，`app_installation/tests.rs` 是例外。没有 `apps/desktop/src-tauri/tests/` 目录（`autotests = false`），doctest 关闭。异步测试用 `#[tokio::test]`。
- **测试隔离**：绝不碰真实的 HOME 和系统钥匙串。
  - `Store::open`、`tool_credentials::load/store`、`operation_lock()`、`user_home()`、`legacy::move_in()` 都会碰真实环境。测试时改用带 `_at`/`_in` 后缀、或通过 trait 注入依赖的版本。
  - 内存版钥匙串替身：`legacy::tests::Memory`、`tool_credentials` 的 `FixtureStore`/`Rotating`、`tool_activation` 的 `FakeTokens`。
  - 临时目录用 `common::temporary_working_directory(label)` 或 `std::env::temp_dir()` 加唯一名，项目不用 `tempfile` crate。
  - 假的 CLI 用 `common::test_support::Script`（仅 unix）。
  - 测试里的 HTTP 服务绑定 `127.0.0.1:0`，客户端要设 `no_proxy()`。否则开发机上的系统代理会让测试在本地失败，而在 CI 里通过。
- **命名**：
  - 纯逻辑文件加 `_core.rs` 后缀。
  - 可见性多用 `pub(crate)`。
  - 全局状态用 `OnceLock`/`LazyLock`，通过 `global()` 访问。
  - 测试名常带需求编号前缀，例如 `ru042_…`。
- **注释语言**：新模块多用中文，老的安全核心模块多用英文；模块顶部用 `//!` 写「为什么」。常引用 PRD 章节、RU-xxx 或 T-x 编号。
- **clippy**：以 `-D warnings` 运行。确实需要 `#[allow(...)]` 时写明理由。
- **Windows 相关**：
  - `.cargo/config.toml` 让 msvc 目标静态链接 CRT。
  - `build.rs` 给测试二进制嵌入 common-controls manifest。
  - 给 cmd.exe 的路径要去掉 `\\?\` 前缀，`shell_quote` 会拒绝 cmd 元字符。
- **大文件**：除 `proxy/` 里原样拷贝的以外，最大的是 `account_v2.rs`（3952 行）、`connection_recovery.rs`（3368）、`tool_activation.rs`（2978）和 `tool_adapters/dsh_web.rs`（2854）。`connection_recovery.rs` 和 `tool_activation.rs` 的生产代码只有 770 和 880 行左右，其余是文件底部的测试模块。改动前先搜索相关函数，不要整文件重写。

---

## 10. CI（`.github/workflows/ci.yml`）

触发条件：push 或 PR 到 `main` 和 `product/**`。

- **frontend**（ubuntu-24.04）依次执行：
  1. `pnpm install --frozen-lockfile`
  2. `pnpm typecheck`
  3. 用 prettier 检查 `ci.yml` 和 `wsl2-nightly.yml` 两个文件（**不检查 `src/`**）
  4. `pnpm test:unit`
  5. `pnpm build:renderer`
- **native**（windows-2025、macos-15 arm64；Intel Mac 需要手动开启）依次执行：
  1. `pnpm build:renderer`
  2. `cargo fmt --check`
  3. `cargo clippy --all-targets -D warnings`
  4. `python scripts/ci/run-rust-tests.py`（先跑 `scripts/ci/check_module_boundaries.py`，再编译并跑全部 Rust 测试；`ci.yml` 里没有单独的分层检查步骤）
  5. `cargo build --bin yeschoy-desktop`

CI **不在 Linux 上编译原生代码，也不跑 Python 单测**。这两件事只在发布流程里做。GitHub Actions 的分钟数很紧（macOS 按 10 倍计费），不要随意增加矩阵维度或放宽超时。

其他 workflow：

| workflow | 用途 |
|---|---|
| `release.yml` | 正式发布，见第 11 节 |
| `mirror-gitee.yml` | 补镜像到 Gitee |
| `labeler.yml`、`stale.yml` | 打标签、清理长期不活跃的 issue |
| `wsl2-nightly.yml` | 手动重跑 CI |
| `yeschoy-release-toolchain-test.yml` | 演练交叉编译和 actionlint |
| `*-discovery.yml` | 在真机上安装 DSH/WorkBuddy 后跑被 ignore 的检测测试 |
| `yeschoy-windows-internal.yml` | 旧的内部构建流程 |

主要 workflow 里的 action 都按 SHA 固定版本，新增 action 也照此办理。

---

## 11. 发布流程

### 版本号

一次版本提升（例如 `release: 版本 0.5.8 (#32)`）只改以下 4 个文件，发布门禁会逐一核对：

- `package.json` 的 `version`
- `apps/desktop/src-tauri/Cargo.toml` 的 `version`
- 仓库根的 `Cargo.lock` 中 `yeschoy-desktop` 的版本
- `apps/desktop/src-tauri/tauri.conf.json` 的 `version`

### 流程

1. 版本提升的 PR 合并到 `main`。
2. 在 Actions 里手动运行 `release.yml`。参数：`version`、`mode`（先 `dry-run`，再 `publish`）、`notes`（1–600 字）。
3. **gate**：
   - `publish` 模式只能从 `main` 运行。
   - 4 处版本必须一致，而且必须严格大于最新的 GitHub release。
   - 查 GitHub API：这个提交上 ci.yml 的 `Native tests (Windows x64)`、`Native tests (macOS Apple Silicon)` 必须已成功（`scripts/ci/require_green_ci.py`；publish 不绿就拦，dry-run 只告警）。clippy 和 Rust 测试靠它间接保证，gate 自己不编原生代码。
   - 依次执行 `pnpm typecheck`、`pnpm test:unit`、两组 Python unittest、`cargo fmt --check`。
4. **构建**（用 Rust 1.94.0，通过 `deploy/self-update/build-local.mjs`）：
   - **Windows**：在 Linux 上用 cargo-xwin、zig 和 NSIS 交叉编译。**没有 Authenticode 签名。**
   - **macOS**：Developer ID 签名，app 和 dmg 都做公证（`notarize-local.mjs`、`scripts/ci/notarize-wait.sh`）。
   - **Linux**：在 ubuntu-22.04 上构建 AppImage 和 deb。minisign 0.11 从官方 tarball 安装并校验 sha256。
5. **release**（`yeschoy-release` 环境需要人工批准）：
   - `community-release.mjs` 用 minisign 校验签名，并生成 `latest.json`（schemaVersion 2）和 `SHA256SUMS.txt`。
   - 执行 `gh release create v<ver> … --latest`。
   - 再执行 `scripts/ci/mirror-gitee-release.py`。这一步设了 `continue-on-error`，失败不会挡住 GitHub 发布。附件从小到大上传，单个超过 100 MB 的跳过，整个仓库配额 1 GB。
6. **下载站**：服务器上的 cron 每 10 分钟运行一次 `deploy/yeschoy-app/refresh-release.py`。它优先使用已校验过的 Gitee 链接，更新 `/dl/*` 跳转和 `/api/latest`。详见 `docs/download-page.md`。
7. **应用内更新**：社区版读取 GitHub `releases/latest/download/latest.json`，用编译期注入的 `YESCHOY_COMMUNITY_UPDATER_PUBKEY` 校验签名。

### 本地构建

`build-local.mjs` 要求：

- 输出目录必须在 `release/internal/` 下（该目录已被 gitignore）。
- 不允许覆盖已有产物。
- 构建期间源码被改动会直接失败。

---

## 12. Git 与协作约定

- **提交信息**：Conventional Commits 格式 `type(scope): 主题`，**主题用口语化中文，描述用户能感知到的行为**。示例：
  - `fix(release): Gitee 探测超时时保留已校验的下载链接 (#37)`
  - `fix(zcode): 标准分组的供应商只叫 YesChoy，不显示内部名 default`
- **常见 type**：`fix`（最多）、`feat`、`docs`、`site`（落地页）、`release`、`ci`、`chore`。
- **常见 scope**：connect、release、join、codex、ui、update、quit、network、claude-code、claude-desktop、workbuddy、windows、linux、account、catalog、bridge、zcode、deps。
- **合并方式**：squash merge，标题末尾带 ` (#NN)`。
- **分支命名**：`devin/<id>-<slug>`、`dependabot/<生态>/…`；外部贡献者用 `feat/…`、`fix/…`。PR 目标分支是 `main`。
- **CODEOWNERS**：`* @DaydreamZXG`。
- **PR 模板**是双语的，检查清单包括 typecheck、单测、format:check、fmt/clippy/Rust 测试、i18n 和新增命令的三处登记。
- **不要做的事**：重写已发布的历史；修改 Git 作者身份；用 `--no-verify` 跳过钩子。
- **换行符**：`.gitattributes` 强制 ts、tsx、json、css、md、rs、toml 等文件用 LF。

---

## 13. 已知过时的文档和容易踩的坑

文档与代码不一致的地方（以代码为准）：

- `download/yeschoyDownload.ts`：仍然走 ergou 和 official/partner，不支持 Linux。线上站点不用它，`public/` 直接链接 `/dl/*` 和 `/api/latest`。
- 疑似已废弃、没有任何地方引用的脚本：`scripts/rewrite-updater-manifest.mjs`、`scripts/generate-download-manifest.mjs`。
- `docs/architecture/` 的 01–10 章是重构之前的研究和计划，里面的数字（依赖环、写死的应用名、文件行数）是当时的；现状看 `11-architecture-after-refactor.md`。

容易出错的地方：

- **两个 Rust 版本**：开发和 CI 用 1.95，发布用 1.94.0。
- **固定端口**：本地转发端口 15728–15735 固定，同时只能有一个应用实例；跑真实的 codex 端到端测试时，要先关掉正在运行的 YesChoy。
- **Codex 是一个连接**：Codex CLI 和 Codex 桌面版共用 `codex_desktop` 这一个连接和同一份 `config.toml`。
- **`toml_edit`**：用 `[]` 索引不存在的键会 panic，要用 `.get`。
- **DSH Desktop** 读的是进程环境变量，不是登录 shell；DSH 的锁文件必须遵守。
- **OpenClaw** 的 schema 很严格：写回时会去掉注释；主 agent 的模型被固定成别的值时，会拒绝接入。
- **Hermes** 的 `CUSTOM_BASE_URL` 覆盖只会在 `.env` 里被检测到。
- **Cline** 会改写 `updatedAt`，还原逻辑已专门处理；编辑器扩展只能看到，不能接入。
- **社区版更新器**：编译时没设置 `YESCHOY_COMMUNITY_UPDATER_PUBKEY`，社区版就没有更新功能。`build.rs` 不读 `community-updater.pub` 文件，这个环境变量由构建脚本注入。

---

## 14. 改完之后跑什么

| 改了哪里 | 至少要跑 |
|---|---|
| `src/**` 的 TS/TSX | `pnpm typecheck`、`pnpm test:unit`（或相关测试文件）、`pnpm format:check` |
| 用户可见文案 | 同时改 `zh.json` 和 `en.json`，然后 `pnpm exec vitest run src/i18n` |
| `connect/`、`download/` | `pnpm test:unit`；`pnpm build:connect` 或 `pnpm build:download`，并提交 `public/*.js` |
| `apps/desktop/src-tauri/**` | `pnpm build:renderer`（第一次）、`cargo fmt --check`、`cargo clippy … -D warnings`、相关模块的 `cargo test --lib <模块>`；改动较大时跑 `python3 scripts/ci/run-rust-tests.py` |
| 适配器、还原、退出相关 | 额外跑 `cargo test --lib exit_restore` 和 `cargo test --lib connection_recovery` |
| 本地转发（`*_bridge.rs`、`local_bridge/`） | `cargo test --lib local_bridge`（三座桥一致性的契约测试），再跑改到的那座桥自己的测试 |
| 新增、删除、挪动 `apps/desktop/src-tauri/src` 的顶层模块，或加了跨模块引用 | `python3 scripts/ci/check_module_boundaries.py`；想看趋势再跑 `python3 docs/architecture/tools/module_graph.py` |
| 新增 IPC 命令或工具 | Rust 和前端两侧的测试都跑，并更新 `src/dev/mockIpc.ts`；新增应用照 `docs/adding-a-tool.md` |
| `deploy/yeschoy-app/` | `python3 -B -m unittest discover -s deploy/yeschoy-app` |
| `scripts/ci/*.py` | `python3 -B -m unittest discover -s scripts/ci` |
| `src/model-profiles/catalog.json` | `pnpm verify:catalog`；发布前更新 `verifiedAt` |
| `.github/workflows/` | 保持 action 按 SHA 固定；改了 `ci.yml` 或 `wsl2-nightly.yml` 要跑 prettier 检查 |
| UI 改动 | 用 `pnpm dev` 或 uxaudit 预览页实际打开看效果，单测通过不代表界面正常 |
