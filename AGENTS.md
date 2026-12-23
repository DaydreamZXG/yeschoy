# AGENTS.md

本文件写给在这个仓库里干活的代码代理（以及新来的人）。内容来自对整个仓库的通读，涉及路径、命令和约束时尽量给出出处。和代码冲突时以代码为准，并顺手修正本文件。

> 本文件已提交进仓库（Q8）。`CLAUDE.md`、`GEMINI.md` 等别名文件仍被 `.gitignore` 忽略；用别名的代理请直接读本文件。
>
> 想先看全貌：根目录的 `ARCHITECTURE.md` 是一页索引，`docs/architecture/12-open-source-restructure.md` 是当前 workspace 与前端分层架构的现状（`11-architecture-after-refactor.md` 是重组前的单 crate 快照）。本文件讲干活的规矩，那边讲结构。

---

## 1. 项目是什么

**YesChoy**（曾用名「野菜API 桌面助手」「开饭 / kaifan」）是一个 Tauri 2 桌面应用，支持 macOS、Windows，另有 Linux 社区包。

- 用户填一个中转站（station）网址并登录，或者粘贴密钥、直连主流厂商。
- 用户挑一位「AI 同学」。每位同学对应一个模型家族：橘子/Claude、阿青/GPT、小星/Gemini、小黑/Grok、小鲸/DeepSeek、小千/Qwen、小月/Kimi、小谱/GLM、小豆/Doubao，未识别的模型归「转校生」`new`。
- 一键把本机的 AI 应用接到站点上：写入它们的配置文件，必要时在本地起转发；一键还原时，只撤掉 YesChoy 写的那部分。
- 仓库：`DaydreamZXG/yeschoy`（GitHub，默认分支 `main`），Gitee 镜像 `kevincatcat/yeschoy`。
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
pnpm typecheck           # tsc --noEmit；也检查 web/connect/ 和 web/download/
pnpm test:unit           # vitest run apps/desktop/ui web/connect web/download（排除 tests/**、release/**、work/**）
pnpm exec vitest run apps/desktop/ui/features/card/Card.test.tsx   # 跑单个文件
pnpm build:renderer      # 输出 dist/；Rust 编译需要它
pnpm format              # prettier，覆盖 apps/desktop/ui/**
pnpm format:check
pnpm gen:registry        # 从 contracts/tool-registry.golden.json 生成 domain/configuration/toolRegistry.generated.ts
pnpm verify:catalog      # 校验 contracts/model-catalog.json
pnpm build:connect       # 重新生成 web/site/connect.js（已提交进仓库）
pnpm build:download      # 重新生成 web/site/download.js（已提交进仓库）
```

`pnpm lint` **不存在**，仓库里没有 ESLint 依赖、配置或脚本。测试要在仓库根目录跑，因为有的测试按 `process.cwd()` 读文件。

### Rust（workspace 根在仓库根目录，应用壳在 `apps/desktop/src-tauri/`，11 个领域 crate 在 `crates/`）

```bash
pnpm build:renderer      # 必须先有 dist/：custom-protocol 和 generate_context! 要用
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 scripts/ci/check_module_boundaries.py   # workspace 依赖图 + 零 tauri + proxy 白名单 + crate 内部环检查
python3 scripts/ci/run-rust-tests.py       # 和 CI 一样的跑法（见第 7 节）；一开头就会跑上一条
cargo test -p yeschoy-tools --lib <过滤词>  # 本地按 crate/模块跑
cargo test -p yeschoy-desktop --lib <过滤词>  # 应用壳单测（含 ipc_contract、exit_restore_guards 等）
```

开源分层重组（R0–R9，`docs/architecture/12-open-source-restructure.md`）已全部完成：11 个领域 crate 全部不依赖 `tauri`，应用壳 `lib.rs` 通过 `use yeschoy_*::…;` 接线并仅承载 11 个 app 层模块。

### Python（部署和 CI 脚本，只在发布门禁里跑）

```bash
python3 -B -m unittest discover -s deploy/yeschoy-app
python3 -B -m unittest discover -s scripts/ci
```

修改 `deploy/yeschoy-app/refresh-release.py` 或 `scripts/ci/mirror-gitee-release.py` 后，必须在本地跑这两条。PR 的 CI 不跑它们。

---

## 3. 目录地图

```
apps/desktop/ui/         React 渲染进程（Vite root = apps/desktop/ui，入口 index.html → main.tsx）
  main.tsx               先 import "./platform/storage/legacyStorage"（必须第一），再 import "./app/entry"
  app/                   根组件与叠放：App.tsx（唯一根组件，无路由）、entry.tsx、overlay.ts（叠放 reducer 与 coverage()）、stageState.ts、Stage/Boot/WindowBar/Fx
  features/              按屏分目录（组件、hook、纯逻辑、测试放一起；feature 间禁止互引）
                         connect/  card/  join/  ledger/  news/  settings/  shutdown/  trust/  reveal/  feedback/
                         join/ 包含 Join.tsx、JoinPick/JoinApps/JoinAlong/JoinNotes/JoinFooter/JoinWork/OtherApps、joinScan/joinPricing/joinActivate、joinOutcome.ts；join/tools/ 收拢按应用的专属 UI 分支（cursorpp.tsx、workbuddy.ts）
  domain/                与界面无关的领域逻辑与严格解码器
    account/             站点会话、账户投影、余额与用量、打开站点连接页；lineId.ts
    configuration/       toolRegistry.generated.ts（pnpm gen:registry 生成）、activation.ts、connections.tsx、connectionState.ts、joined.ts、launchApi.ts、billing.ts、cardInfo.ts、undo.ts
    installation/        安装 AI 应用、手动指定位置
    update/              应用自更新（UpdateProvider、api、contract、scheduling）
    model-profiles/      profile.ts、remoteCatalog.ts（内置目录已移至 contracts/model-catalog.json）
    workbench/           appCatalog.ts（WORKBENCH_APPS/RETIRED_APPS 从生成清单派生，TOOL_ICONS 穷尽映射）、announcements.ts
    roster/              roster.ts（同学、模型识别规则、drawerSpeaker）
    station/  diagnostics/  distribution/
  platform/              框架与运行时
    ipc/                 前端调原生命令的唯一入口：invoke.ts（全前端唯一认得 @tauri-apps/api/core）、requestId.ts、contract.ts、desktop.ts、boundary.test.ts
    storage/             legacyStorage.ts（旧 yeschoy* 键迁到 kaifan.*）
    query/               queryClient.ts
    i18n/                index.ts、language.ts、locales/{zh,en}.json（各屏文案键为 screens.*）、i18n.test.ts、noInlineChinese.test.ts
    sound/               sound.ts（WebAudio 合成）
    theme/               theme.ts（外观：深色/浅色/跟随系统，写 <html data-theme>，并通知原生侧涂窗口底色）
    diagnostics/         faults.ts（reportFault 记错误、readDiagnostics 读诊断数据与严格解码）、format.ts（诊断文字写法、单条错误的复制文本）
  shared/                跨 feature 领域无关小组件/工具（仅依赖 platform）：Drawer.tsx、useTyped.ts、quitSignal.ts、FaultNote.tsx（错误码 + 复制）
  styles/                index.css（仅按层叠顺序排的 @import）、7 份按屏拆分的 *.css、最后 import 的 light.css（浅色外观）、cssClassNames.test.ts
  importDirection.test.ts  守住 app→features→domain→platform、shared→platform、无跨 feature 引用、domain/account 不引 domain/configuration
  dev/                   mockIpc.ts + uxaudit.html + ipcContract.test.ts（浏览器用假 IPC 预览界面：?s=<场景>）
  assets/                brand/、icons/（应用图标）、roster/portrait/*.webp、roster/chibi/<id>-<mood>.webp
apps/desktop/src-tauri/  Tauri 应用壳（crate yeschoy-desktop，lib 名 yeschoy_desktop_lib）
  src/main.rs            12 行：先拦截 credential-helper、purge-after-exit 两个子命令，再 run()
  src/lib.rs             组合根：Builder、插件、state、启动时恢复本地转发、关闭/退出流程
  src/commands/          全部 47 条 Tauri IPC 命令（按领域分文件），commands/mod.rs 是唯一 generate_handler!
  src/                   其余 10 个 app 层模块：app_update、data_purge、deep_link、exit_restore_guards、feedback、ipc_contract、linux_renderer、native_shell、station_upstream、tauri_events、update_channel、window_appearance
  tauri.conf.json 及 overlay、capabilities/default.json、update-channels.json、community-updater.pub、windows/、wix/
crates/                  11 个零 tauri 依赖的领域 crate
  yeschoy-registry/      13 个接入应用的唯一清单（ToolId + TOOLS + 前端派生 4 字段），快照在 contracts/tool-registry.golden.json
  yeschoy-platform/      legacy、logging、log_digest（排障摘要：ui_fault 错误行、警告合并、脱敏）、login_item（开机自启的登录项）、platform、shutdown_coordinator、storage、ui_language、origin_rules、events（EventSink）
  yeschoy-net/           net_route（系统代理与不重发路由）
  yeschoy-catalog/       model_catalog、provider_presets、tool_model_profile（include_str! 编入 contracts/model-catalog.json）
  yeschoy-station/       account_v2（含 neutral、app_token、key_session）、connectivity*、probe_marks、request_diagnostics、station_*、upstream_auth
  yeschoy-credentials/   tool_credentials：钥匙串分块凭据和 credential-helper CLI 逻辑
  yeschoy-bridges/       local_bridge（含 pipeline.rs、upstream.rs、secure_equal、三桥契约测试）、*_bridge.rs（claude/codex_responses/opencode/cline/hermes/openclaw）、私有模块 proxy/（CC Switch 原样拷贝，禁止修改）与 provider.rs
  yeschoy-tools/         tool_adapters/（ToolAdapter trait、adapter(ToolId)、Box<dyn PreparedChange>、ToolRecovery、13 个适配器、desktop_lifecycle、terminal_launch、desktop_launch）、common.rs（FileTransaction）、*_discovery*.rs、manual_locations
  yeschoy-recovery/      connection_recovery（加密备份、三方合并 merge.rs、启动跟随 follow.rs）
  yeschoy-install/       app_installation（CLI/桌面应用下载安装与 SHA-256 校验，含 windows.ps1）
  yeschoy-activation/    tool_activation（configure、connections、models、tokens、pasted_key）、open_connection、claude_login_takeover、exit_restore 领域编排
web/
  connect/               站点「一键连接」嵌入脚本源码，构建到 web/site/connect.js
  download/              下载嵌入脚本源码，构建到 web/site/download.js（逻辑已过时，见第 13 节）
  site/                  yeschoy.app 静态站：首页、/download/、/desktop/connect/、site/
contracts/               ipc-commands.golden.json、tool-registry.golden.json、model-catalog.json、model-lookup.vectors.json、fixtures/connectivity-native.json、fixtures/account/
deploy/yeschoy-app/      yeschoy.app 的 nginx 配置、cron、refresh-release.py 及其测试
deploy/self-update/      构建、签名、公证脚本（build-local.mjs、community-release.mjs 等），README 写了现行发布流程
deploy/dsh-source-build/ 尚未启用的 DeepSeek Harness 源码构建工具（故意 fail closed）
scripts/                 gen-registry.mjs；ci/（run-rust-tests.py、check_module_boundaries.py、mirror-gitee-release.py 等）；qa/；ops/
tests/                   Vitest 的 setup 和 msw
tools/station-connect-mock/    独立 Rust crate，站点连接接口的本地 mock（cargo run，默认 127.0.0.1:8787）
docs/                    协议、契约、站长指南、发布说明；docs/architecture/（12 章为当前现状，11 章为重组前快照，adr/ 为决策记录）；docs/adding-a-tool.md
```

---

## 4. 架构要点

### 4.1 前端

- **启动顺序固定**：`main.tsx` 先加载 `platform/storage/legacyStorage`（把旧的 `yeschoy*` localStorage 键迁到 `kaifan.*`），再加载 `app/entry.tsx`。`entry.tsx` 先 import `../platform/i18n`，再加载 UI。调换顺序会出现裸露的 i18n 键，或者漏掉迁移。
- **没有路由**：`app/App.tsx` 用本地 state 叠放各个层：`phase`（开机、首页）和一组叠放状态（连接站点、名片、面板、接入、登场，在 `app/overlay.ts` 的 reducer 里，抽屉只有一格、整屏的纸互相顶掉等规矩写在那里，有测试）。界面状态由 `app/stageState.ts` 的 `deriveStage` 推导。
- **状态管理**：主要用自定义 hook 和 ref。React Query 只用了一处，而且**没有 `QueryClientProvider`**：`domain/configuration/connections.tsx` 把共享的 `queryClient`（`platform/query/queryClient.ts`）作为 `useQuery` 的第二个参数显式传入。新代码要么照这个写法，要么有意识地加 Provider。
- **调用原生命令**：全部经 `platform/ipc/`。`platform/ipc/invoke.ts` 是全前端唯一 import `@tauri-apps/api/core` 的文件，`platform/ipc/boundary.test.ts` 守着：别处再 import 它、组件（`app/`、`features/`、`shared/`）直接 `invoke(`、手拼 requestId、再抄 reasonCode 正则或「是不是对象」的谓词，测试都会红。界面组件调 `platform/ipc/desktop.ts` 的具名函数；领域模块（`domain/account`、`domain/configuration` 等）从 `platform/ipc/` 拿 `invoke`、`nextRequestId(前缀)`、`isRecord`/`hasExactKeys`/`isReasonCode`，各自带手写的严格解码器，命令名留在各自的 api 文件里。惯用写法如下：
  1. 请求带 `requestId`（`nextRequestId`，序号全前端共用）。
  2. 返回值交给手写的严格解码器：校验键数量、`schemaVersion`、`requestId` 回显、枚举，`reasonCode` 必须匹配 `/^[a-z0-9_]{1,80}$/`。
  3. 出错时只抛固定错误码。
  4. 不引入 zod，照现有解码器写。

  事件和窗口 API（`@tauri-apps/api/event`、`window`）没经过 `platform/ipc/`，各模块自己用。
- **localStorage**：键都用 `kaifan.` 前缀（例外：`kaifan-card-picks`），这是用户数据兼容键，不得随意改名。每次读写都包在 try/catch 里，存储失败不能卡住界面。
- **原生事件**：前端监听 `yeschoy://update-progress`、`yeschoy://activation-progress`、`yeschoy://station-connect-progress` 等，事件名在对应模块里有常量。
- **发行版标记**：`VITE_YESCHOY_DISTRIBUTION=official` 开启官方包行为，默认是 `oss`（`domain/distribution/identity.ts`）。
- **报错与诊断**：界面上真出了错（角色着急、`mood === "panic"`）时调 `platform/diagnostics/faults.ts` 的 `reportFault`，并在那句话下面放 `shared/FaultNote`；要用户点头的询问、输入校验不算错误。错误只记在原生日志一处（`diagnostics_fault_record` 写 `ui_fault …` 行，只收 `[a-z0-9_]` 的词和无空白的版本号/型号），设置「关于」里的「诊断信息」由 `domain/diagnostics/report.ts` 拼全文。诊断文字一律是英文代号，不带密钥、余额金额、网址和账户；日志行由 `log_digest` 脱敏（家目录 → `~`、网址 → `<url>`、`sk-…` → `<key>`）、截到 160 字符、同类合并。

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
  - 新命令必须加进 `commands/mod.rs` 的 `generate_handler!`，同时写进 `contracts/ipc-commands.golden.json`（`ipc_contract.rs` 和 `apps/desktop/ui/dev/ipcContract.test.ts` 会检查两边一致）。
  - `capabilities/default.json` 只放行了 `core:default` 和窗口控制，其他能力一律通过自定义命令提供。
- **关闭与退出**：
  - `CloseRequested` 一律被拦下，不会直接退出。关窗（窗口自带的关闭按钮、⌘W、Alt+F4）默认进轻量后台：托盘图标（macOS 是菜单栏图标）出来，主窗口整个销毁，本地转发照常在线；点托盘、程序坞图标、第二次启动或网页发来连接请求时，按 `tauri.conf.json` 的配置重建窗口。窗口的释放和重建在 `native_shell.rs`（`release_to_tray`、`show_main_window`；深链用 `focus_or_restore_window` 置前或重建主窗口，重建后收到的链接等界面发来 `station-trust-sync` 再处理）。重建失败时托盘保留，销毁最后一个窗口引起的那次 `ExitRequested` 由 `take_window_release` 认出来并拦住。托盘建不出来时退回最小化。
  - 要退出走托盘菜单的「退出…」、系统退出（⌘Q、任务栏）或设置里的「退出客户端」：Windows 弹原生 MessageBox，其他平台向前端发 `yeschoy://close-choice`，界面里是 `Shutdown.tsx` 的对话框。还原失败后再关窗也会问，不会直接释放界面。
  - **开机自启**（设置里的开关，默认开：第一次启动时由 `login_item::enable_by_default` 登记一次，在 `state/login-item-default-settled` 留记号，之后不再替用户拨；用户自己拨过也留这个记号，关掉的不会又被打开；开发构建不登记）：`yeschoy_platform::login_item` 在系统里登记「这个可执行文件 + `--launched-at-login`」，不引第三方库。macOS 是 `~/Library/LaunchAgents/com.yeschoy.desktop.login-item.plist`，Windows 是 `HKCU\…\CurrentVersion\Run` 下名为 `YesChoy` 的值，Linux 是 `$XDG_CONFIG_HOME/autostart/yeschoy.desktop`。带着这个参数起来的进程不建窗口（`lib.rs` 把窗口配置的 `create` 关掉），直接待在托盘里，和轻量后台是同一个状态；已经开着时登录项再拉一次，第二实例的回调不把窗口拽出来。「开着」指登记在、而且指向现在这个可执行文件；挪了位置由启动时的 `follow_executable` 改过来（开发构建不跟，免得 `target/` 下的程序把正式安装的登记抢走）。要清掉它的地方有三处，值名改了都要跟着改：`data_purge.rs`（彻底卸载）、`windows/installer-hooks.nsh` 和 `windows/installer.nsi`（真卸载时删，升级时不删）。界面语言顺带落了盘（`state/ui-language`），因为登录时带起来的那一次没有界面，托盘的字只能照上次记下的写。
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

### 4.4 Workspace 分层

Rust 后端已拆成 **11 个零 `tauri` 依赖的领域 crate**（`crates/yeschoy-*`：registry、platform、net、catalog、station、credentials、bridges、tools、recovery、install、activation）和 **1 个应用壳**（`apps/desktop/src-tauri`，`yeschoy-desktop`）。允许的依赖表与完整架构见 `docs/architecture/12-open-source-restructure.md` §12.3。

写代码时记住几条：

- 底层不许回头引用高层，越界依赖由 Cargo 编译器与 `scripts/ci/check_module_boundaries.py` 双重拦截：`yeschoy-registry` 无依赖；`yeschoy-platform` 只依赖注册表；`yeschoy-station` 不依赖接入、转发或还原；所有领域 crate 均不许依赖 `tauri`。
- `yeschoy-bridges` 不许依赖 `yeschoy-station`（无例外）：贴设备凭据走注入的 `local_bridge::upstream::UpstreamAuth`。`yeschoy-credentials` 只依赖注册表和平台层（站点地址规则在 `yeschoy_platform::origin_rules`）。
- `check_module_boundaries.py` 读 `cargo metadata` 核对全部 11 个领域 crate 的依赖表与零 `tauri` 约束，核对应用壳 `lib.rs` 只包含登记在 `APP_MODULES` 中的 app 层模块，核对 `proxy/` 引用白名单，并双向核对每个 `crates/*` 内部的模块环（`CRATE_CYCLES` 目前仅剩 `yeschoy-station` 的 4 模块环，`yeschoy-tools` 为 0）。
- 跨 crate 测试替身放进对应 crate 的 `test-support` feature（只在 `[dev-dependencies]` 打开；发布构建打开会 `compile_error!`）。

---

## 5. 接入的应用（适配器）

工具 ID、顺序、固定属性与前端派生属性（`direct`、`terminal`、`live_reload`、`model_room`）只在 `crates/yeschoy-registry/src/lib.rs` 的 `TOOLS` 里写一次，Rust 其余地方从它派生或经 `adapter(ToolId)` 分发。改了表后执行：

```bash
YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry
pnpm gen:registry
```

- 前端不再手写按应用列表：`apps/desktop/ui/domain/configuration/toolRegistry.generated.ts` 由 `pnpm gen:registry` 从 `contracts/tool-registry.golden.json` 生成，`ACTIVATION_TOOL_IDS`、`WORKBENCH_APPS`/`RETIRED_APPS` 名单、`cardInfo` 的直连/型号容量、`joinOutcome` 的 `usesTerminal`、`undo` 的 `liveReload` 全部从它派生。`domain/configuration/toolRegistry.test.ts` 通过 `scripts/gen-registry.mjs --check` 守住生成物新鲜度；`domain/workbench/appCatalog.ts` 的 `TOOL_ICONS` 为穷尽 `Record<ActivationToolId, string>`。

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

Codex 的型号各走各的路。Codex 只会说 Responses，一个型号过桥时转不转、转成什么，是接入时用一次真实的最小请求探出来的（`tool_activation/models.rs` 的 `probe_codex_transport`），结论记在凭据里每个型号的 `codex_transport`（`tool_credentials::CodexTransport`），桥按请求里的型号读它（`codex_responses_bridge::transport_for`）：

| 记的是 | 什么时候 | 桥做什么 |
|---|---|---|
| `direct_responses`（默认） | 站点的 `/v1/responses` 能用，或者问不出结论 | 原样透传，一个字节不碰 |
| `chat_bridge` | `/v1/responses` 被明确拒绝，而 `/v1/chat/completions` 可用 | 转成 Chat |
| `messages_bridge` | Claude 系型号（名字以 `claude` 开头），且站点的 `/v1/messages` 明确受理 | 转成 Anthropic Messages，带缓存断点；回程把思考块装进 reasoning 的 `encrypted_content`，下一轮再拆回去 |

- Claude 系型号先问 `/v1/messages`，受理了就不再问 Responses：站点的 `/v1/responses` 对 Claude 多半也回 200，但那是站点替 Codex 转了一道。中转（yeschoy/new-api，2026-12 核对）转的时候不标缓存断点、把 reasoning 项丢掉，每一轮都按全价重算，所以慢。
- 本机转不了的请求（上游转换器拒绝的那几种，比如不能关思考的型号上一步调工具时没带思考块）**不报错**，退回原样透传，日志里有一行 `codex_bridge stage=messages_conversion_declined`。
- 先看分组：站点 `/api/pricing` 里这个计费分组下这个型号的 `supported_endpoint_types`（new-api 按渠道类型算，写的是上游原生收的格式）含 `openai-response`，Codex 就直接记 `direct_responses`，不探；含 `anthropic`，Claude 系（和认不出的）型号进 Claude Code / Claude 桌面版就直接记 `direct_anthropic`；GPT 系和常见 Chat 系型号进这两个应用不信 `anthropic`（号池渠道什么都写，GPT 分组真发 `/v1/messages` 会回 403「This group does not allow /v1/messages dispatch」），GPT 系有 `openai-response` 用本机 Responses 转换，否则有 `openai` 用本机 Chat 转换，都没有就探；含 `openai`（Chat），WorkBuddy 和 Cursor++ 就直接用 Chat（GPT 系型号进 WorkBuddy 而分组有 `openai-response` 时用 Responses，Claude 系型号进 Cursor++ 而分组有 `anthropic` 时用 Anthropic）。唯一例外是 Claude 系型号进 Codex 而分组也有 `anthropic`，照旧探，走本机 Messages 桥。判断在 `tool_activation/protocol.rs` 的 `group_native_transport`。
- 探测结果是落盘的，之后不再探。老连接要重新接入一次 Codex 才会按新规矩重新探。
- 真机验收夹具 `real_codex_cli_drives_the_bridge_end_to_end`（`apps/desktop/src-tauri/src/codex_e2e.rs`，默认不跑）用本机的 codex CLI 把 Chat 和 Messages 两种转换各跑一遍；改了这座桥或同步了 `proxy/` 之后手动跑一次：`cargo test -p yeschoy-desktop --lib -- --ignored real_codex_cli --nocapture`。

### 5.1 适配器的写法

所有应用适配逻辑收拢在 `crates/yeschoy-tools/src/tool_adapters/adapter.rs` 定义的 **`ToolAdapter` trait** 与全仓库唯一穷尽匹配 **`adapter(id: ToolId) -> &'static dyn ToolAdapter`**：

- **写配置**：`prepare(&self, input: &PrepareInput<'_>) -> Result<Box<dyn PreparedChange>, AdapterError>`，内部经 `yeschoy_tools::common::FileTransaction` 原子写盘并做逐字节读回校验；`PreparedChange` 提供 `changes()`、`commit()`、`rollback()`、`validate_existing()`。生成配置的函数必须是纯函数，接收 `existing: Option<&[u8]>` 和 `home: &Path`，测试不碰真实 HOME。
- **还原**：`recovery(&self) -> &'static dyn ToolRecovery`（`tool_adapters/recovery.rs`，14 个方法全带默认实现，按需覆盖 `still_ours`、`refreshed`、`followed`、`restore_whole`、`legacy_clean` 等）。
- **其余声明**：`runtime()`（`LocalRuntime`：端口、启动、恢复、停止、换凭据、`needs_shell_environment`）、`desktop()`（`DesktopSpec`：各平台 `.app`/`.exe`/包名/过滤名/`requires_reload`）、`handoff()`、`env_vars()`（自动并入 `shell_environment`）、`legacy_paths()`、`install_guide()`、`supports_session_header()`。
- **守卫**：`adapter_declarations_are_consistent` 校对端口范围（`15728..=15739`、禁用 `15722`/`15730`、不重复）、桌面 bundle id、`helper_served` 必配 `followed`、环境变量格式与引导链接自洽；`every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 遍历全部 `TOOLS` 跑真实提交与还原往返。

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

官方清单是 `docs/adding-a-tool.md`（编译器查不出的手改清单已清空）。要点如下：

- **注册表**：改 `crates/yeschoy-registry/src/lib.rs`（`ToolId` 加变体、`TOOLS` 加一行含前端派生 4 字段），然后跑 `YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry && pnpm gen:registry`。
- **适配器**：新增 `crates/yeschoy-tools/src/tool_adapters/<id>.rs` 实现 `ToolAdapter`（含 `Box<dyn PreparedChange>` 与 `ToolRecovery`），在 `adapter(ToolId)` 加一个分支（编译器强制）；如需新本地转发，在 `crates/yeschoy-bridges/src/` 复用 `opencode_bridge` 或基于 `local_bridge/pipeline.rs` 新增桥。
- **前端**：图标放 `apps/desktop/ui/assets/icons/` 并在 `domain/workbench/appCatalog.ts` 的 `TOOL_ICONS` 补齐（TypeScript 强制）；如需接入屏专属交互分支放到 `features/join/tools/<id>.tsx` 并登记到 `features/join/tools/index.ts`；补 `dev/mockIpc.ts` 与 `platform/i18n/locales/{zh,en}.json`。
- **官网与文档**：`web/site/index.html`、`web/site/site/apps/`、`README.md` 的中英文应用表。
- `MAX_INSTALLATIONS = 8`（`crates/yeschoy-tools/src/tool_adapters/mod.rs`）必须和前端 `domain/configuration/activation.ts` 里的 8 一致；加应用不用动它，改上限时两边一起改。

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
9. **站点信任**：第一次连接某个站点，必须由用户在应用里点「信任并继续」。网页触发的 `yeschoy://connect` 不能静默完成登录。内置可信站点只有 `https://yeschoy.com` 和 `https://ai.yeschoy.io`。站点地址必须是 HTTPS，不能是 IP 字面量（`yeschoy_platform::origin_rules::connect_origin_is_acceptable`，`web/connect/stationConnectPage.ts` 里有一份对应实现）。
10. **出错就关闭（fail closed）**：社区版没有内置公钥时直接禁用更新器，**不跳过签名校验**；发行渠道只在编译期决定，不从登录态或 IPC 推断。
11. **不要提交或重新生成更新签名密钥**：`apps/desktop/src-tauri/community-updater.pub` 是社区版更新的信任根。

---

## 7. 不能改或改了会连带出错的地方

- **`crates/yeschoy-bridges/src/proxy/`**：从 CC Switch 逐字节拷贝。
  - `proxy::tests::vendored_files_are_unmodified` 会校验 sha256（清单在 `proxy/mod.rs` 和 `proxy/VENDOR.md`）。
  - `only_the_bridges_reach_into_the_vendored_code` 规定只有 `codex_responses_bridge.rs` 和 `claude_bridge/chat.rs` 可以引用 `proxy::`（proxy 是 yeschoy-bridges 的私有模块，crate 外够不着）。
  - 需要改行为时，在这两个桥接文件里包一层。`crates/yeschoy-bridges/src/provider.rs` 也必须和上游字段完全一致。
- **模块分层**（`scripts/ci/check_module_boundaries.py`，见 4.4）：越界引用、新模块没登记、出现名单之外的模块环，都会失败。它由 `run-rust-tests.py` 最先调用，`ci.yml` 里没有单独的步骤；脚本自己的单测是 `scripts/ci/test_check_module_boundaries.py`。
- **退出还原的源码守卫测试**（`apps/desktop/src-tauri/src/exit_restore_guards.rs`，领域编排与单测在 `crates/yeschoy-activation/src/exit_restore.rs`）：用 `include_str!` 检查跨越应用壳与各领域 crate 的 15 个退出链路源文件。其中会断言特定函数名和调用存在，比如 `drain_desktop_runtimes` 里不能出现 `restore_connection`，以及 `begin_user_shutdown(window.app_handle().clone(), true)`。`exit_restore_fixture_binary_matches_current_sources` 还要求这 15 个文件的磁盘内容和编译进测试的一致。重构这些文件时，跑一下 `cargo test -p yeschoy-desktop --lib exit_restore` 与 `cargo test -p yeschoy-activation --lib exit_restore`；新拆出来的文件如果会影响退出还原，要加进这份清单。
- **`scripts/ci/run-rust-tests.py`**：
  - 一开头先跑 `scripts/ci/check_module_boundaries.py`，分层违规时不用等编译。
  - 要求 7 个点名测试必须存在。名单只写测试函数名，脚本按名字找到唯一的完整路径；名字缺失或重名都会失败，所以挪动测试模块不用改名单。
  - 被 `#[ignore]` 的测试集合必须**正好等于** `ALLOWED_IGNORED` 加 `PLATFORM_IGNORED`。
  - 单线程运行，不允许任何测试被过滤掉。
  - **新增 `#[ignore]` 会让 CI 变红**，除非同时把它加进脚本里的名单。
- **`contracts/fixtures/account/`**：被 `crates/yeschoy-station/src/account_v2/key_session.rs` 的测试通过 `CARGO_MANIFEST_DIR` 读取。
- **已提交的构建产物**：
  - 改了 `web/connect/` 就要 `pnpm build:connect`，并一起提交 `web/site/connect.js`。它里面不能出现 `ergou`（`scripts/qa/station-connect-t8-security-regression.sh` 会检查）。
  - `web/download/` 同理，对应 `web/site/download.js`。
- **静态站与应用的数据联动**：`web/site/` 首页上的同学名字和台词抄自 `apps/desktop/ui/platform/i18n/locales/zh.json` 的 `roster.*`，颜色抄自 `apps/desktop/ui/domain/roster/roster.ts`。改一边要同步另一边（见 `docs/yeschoy-app-landing.md`）。
- **`apps/desktop/src-tauri/update-channels.json`**：只给 official/partner 构建用，T8 脚本会断言里面的 ergou 端点保持不变。

---

## 8. 前端约定

- **i18n**：
  - 只有 `zh` 和 `en` 两种语言，默认 `zh`，`fallbackLng: "zh"`。
  - 不要新建 `zh-TW.json`、`ja.json` 之类的语言文件。
  - 所有用户可见的文字都用 `useTranslation()` 的 `t("…")`。键按命名空间组织：`screens.<屏幕>.*`、`configuration.*`、`roster.<id>.*` 等（已不再使用 `kaifan.*` 顶层文案键）。
  - `apps/desktop/ui/platform/i18n/i18n.test.ts` 要求：`en` 和 `zh` 的键集合完全一致、不再出现 `kaifan` 顶层键、`en` 里不能有中文、`{{占位符}}` 两边一一对应。
  - 原生侧（Windows 对话框、菜单、OAuth 页面）的语言由 `app_ui_language_set`（在 `native_shell.rs`，顺带重建菜单）记进 `crates/yeschoy-platform/src/ui_language.rs`。
- **禁止在代码里写中文**：`apps/desktop/ui/platform/i18n/noInlineChinese.test.ts` 规定，`apps/desktop/ui/**` 下非测试的 `.ts`/`.tsx` 文件去掉注释后，不能出现中文、CJK 标点（U+3000–303F）或全角字符（U+FF00–FFEF）。
  - 豁免名单只有 4 个文件：`domain/configuration/billing.ts`、`domain/diagnostics/contract.ts`、`platform/i18n/language.ts`、`dev/mockIpc.ts`。
  - 豁免不再需要时，测试同样会失败。
  - 注释里写中文没问题。
- **组件**：具名函数组件（`export function X`），本地定义 `interface Props`，不用默认导出。用 `as const` 数组派生联合类型。
- **点弹层外面收起、按 Esc 收起**：一律用 `shared/dismiss.ts` 的 `useBackdropDismiss` 和 `isDismissKey`，不要自己写 `event.target === event.currentTarget`。Windows 上界面跑在 WebView2（Chromium）里，和 macOS 的 WebKit 有两处不一样，自己写就会中招：把窗口从后台点回来的那一下 Windows 会原样交给页面（macOS 不会），落在弹层外面就把弹层关了；在输入框里按下、拖到面板外才松手，click 会记在外层上。带输入框的步骤（连接站点里填网址、密钥的那几步）点外面不收起。
- **依赖方向**：严格遵守 `app → features → domain → platform`、`shared → platform`、feature 之间不许互相 import、`domain/account/` 不 import `domain/configuration/`（线路 ID 在 `domain/account/lineId.ts`）。`apps/desktop/ui/importDirection.test.ts` 守着。
- **文件命名**：逻辑文件用 camelCase，组件用 PascalCase。导入一律用相对路径；`@/` 别名虽然配置了，但没人用。
- **样式**：写在 `apps/desktop/ui/styles/*.css`（按屏拆成 7 份，外加浅色外观的 `light.css`），`styles/index.css` 只有按层叠顺序排的 `@import`；新增文件要在那里 import 一次（`styles/cssClassNames.test.ts` 会查）。规则靠先后顺序覆盖，别按类型重排。全局短类名（≤ 3 字符）的清单在 `styles/cssClassNames.test.ts`，只减不增，新类名取有意义的长名字。用 `:root` 上的 CSS 变量（`--ink`、`--acc` 等）作设计变量，组件状态通过 `data-*` 属性和内联 CSS 变量（如 `--c`、`--i`）传给 CSS。
- **外观（深色/浅色）**：默认深色，就是前面 7 份的原样；浅色全部写在最后 import 的 `styles/light.css`，选择器一律带 `[data-theme="light"]` 前缀（`platform/theme/theme.ts` 启动时写到 `<html>` 上，偏好存 `kaifan.theme`，可选 `dark`/`light`/`system`）。前面几份里新写了白字、白边、深底或绿/黄/红的字，要在 `light.css` 里补浅色版本；盖掉一条基础规则时，它后面更具体的状态（选中、悬停、`.warn` 等）也会被一起压过，要在 `light.css` 里再写一次。角色色当字用时在浅色里就地 `color-mix` 压暗（几位角色色很浅）。接入面板里拿角色色描边、铺底的地方读 `--tint`：默认等于 `--c`，带 `data-who="grk"` 的换成压暗的一档（小黑的颜色近白，铺在浅底上看不出选没选中）。原生侧由 `app_ui_theme_set`（`window_appearance.rs`）给窗口涂同色底，并落盘 `~/.yeschoy/state/window-palette`，下次启动第一帧就是对的颜色。
- **TypeScript**：开启 `strict`、`noUnusedLocals`、`noUnusedParameters`。
- **Prettier**：用默认配置（双引号、分号、尾逗号），仓库里没有 `.prettierrc`。
- **注释**：解释「为什么」，多数用中文。
- **新增 IPC 命令**：别忘了在 `apps/desktop/ui/dev/mockIpc.ts` 的 `handlers` 里补假实现，否则 uxaudit 预览会抛 `unstubbed:<cmd>`，`apps/desktop/ui/dev/ipcContract.test.ts` 也会失败。界面不调用的命令在 `contracts/ipc-commands.golden.json` 里标 `exempted` 并写理由，mockIpc 里不放它。
- **浏览器预览**：先 `pnpm dev:renderer`，再打开 `http://127.0.0.1:1420/dev/uxaudit.html?s=signed_in`。其他场景见 `apps/desktop/ui/dev/mockIpc.ts`。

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
  3. 用 prettier 检查 `ci.yml` 和 `wsl2-nightly.yml` 两个文件（**不检查 `apps/desktop/ui/`**）
  4. `pnpm test:unit`
  5. `pnpm build:renderer`
- **native**（windows-2025、macos-15 arm64；Intel Mac 需要手动开启）依次执行：
  1. `pnpm build:renderer`
  2. `cargo fmt --all --check`
  3. `cargo clippy --locked --workspace --all-targets -- -D warnings`
  4. `python scripts/ci/run-rust-tests.py`（先跑 `scripts/ci/check_module_boundaries.py`，再编译并跑全部 Rust 测试；`ci.yml` 里没有单独的分层检查步骤）
  5. `cargo build --locked -p yeschoy-desktop --bin yeschoy-desktop`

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

- `web/download/yeschoyDownload.ts`：仍然走 ergou 和 official/partner，不支持 Linux。线上站点不用它，`web/site/` 直接链接 `/dl/*` 和 `/api/latest`。
- 疑似已废弃、没有任何地方引用的脚本：`scripts/rewrite-updater-manifest.mjs`、`scripts/generate-download-manifest.mjs`。
- `docs/architecture/` 的 01–10 章是重构之前的研究和计划，11 章是 workspace 拆分前的单 crate 快照；**当前现状看 `12-open-source-restructure.md`**。

容易出错的地方：

- **两个 Rust 版本**：开发和 CI 用 1.95，发布用 1.94.0。
- **`proxy/` 里有一条上游测试怕系统代理**：`describe_reqwest_error_keeps_cause_and_drops_url` 期望连本机被拒，开着系统代理会拿到 502。`run-rust-tests.py` 已经给环回地址加了 `NO_PROXY`；直接跑 `cargo test -p yeschoy-bridges --lib` 时自己带上 `NO_PROXY=127.0.0.1,localhost`（见 `proxy/VENDOR.md`）。
- **Windows 上要另外想的几件事**（在 Mac 上开发看不到）：
  - 界面内核是 Chromium（WebView2），不是 WebKit。只在 Windows 出现的界面问题，先用 `pnpm dev:renderer` 起渲染层，在 Chrome 里开 `dev/uxaudit.html`（IPC 是假的）并把 UA 改成 Windows 来复现。
  - 窗口没有系统标题栏，最小化/关闭按钮和拖动区都在窗口最上面那一条。主窗口配置里的 `preventOverflow` 不能去掉：Windows 不会把比屏幕高的窗口缩回来，去掉之后 150% 缩放的 1080p 笔记本上这一条在屏幕外面。
  - 浏览器授权靠网页拉起 `yeschoy://`，网页等两秒没反应就当没装客户端、跳去下载页（yeschoy.app）。Chrome、Edge 有两种情况什么都不弹：一是「不经人点就拉起别的程序」只放行一次，之后人没在网页上点过东西，再来的都被悄悄拦下；二是系统里查不到 `yeschoy://` 的处理程序（Windows 上就是注册表 `HKCU\Software\Classes\yeschoy` 不在）。对应两处：`station_connect_page_open` 只有 macOS 上每次运行的第一次带 `auto=1`，其余都带 `manual`（网页停在按钮上等人点）；开网页之前 `deep_link::ensure_scheme_registered` 在 Windows 上确认登记还在，不在就补登，补不上回 `connect_scheme_unregistered`，界面改走密钥。日志里 `station_connect stage=scheme_check registered=…` 是启动时看到的登记状态。
- **固定端口**：本地转发端口 15728–15735 固定，同时只能有一个应用实例；跑真实的 codex 端到端测试时，要先关掉正在运行的 YesChoy。
- **Codex 是一个连接**：Codex CLI 和 Codex 桌面版共用 `codex_desktop` 这一个连接和同一份 `config.toml`。
- **`toml_edit`**：用 `[]` 索引不存在的键会 panic，要用 `.get`。
- **DSH Desktop** 读的是进程环境变量，不是登录 shell；DSH 的锁文件必须遵守。
- **OpenClaw** 的 schema 很严格：写回时会去掉注释；主 agent 的模型被固定成别的值时，会拒绝接入。
- **Hermes** 的 `CUSTOM_BASE_URL` 覆盖只会在 `.env` 里被检测到。
- **Cline** 会改写 `updatedAt`，还原逻辑已专门处理；编辑器扩展只能看到，不能接入。
- **应用图标**：`apps/desktop/src-tauri/icons/` 整套由 `pnpm tauri icon apps/desktop/ui/assets/brand/yecai-logo.png -o apps/desktop/src-tauri/icons --ios-color '#0e1930'` 生成，源图就是应用内徽标。源图圆角方块以外必须是透明的：留着不透明的白底，程序坞图标和侧栏徽标四周就会有一圈白边。
- **社区版更新器**：编译时没设置 `YESCHOY_COMMUNITY_UPDATER_PUBKEY`，社区版就没有更新功能。`build.rs` 不读 `community-updater.pub` 文件，这个环境变量由构建脚本注入。

---

## 14. 改完之后跑什么

| 改了哪里 | 至少要跑 |
|---|---|
| `apps/desktop/ui/**` 的 TS/TSX | `pnpm typecheck`、`pnpm test:unit`（或相关测试文件）、`pnpm format:check` |
| 用户可见文案 | 同时改 `zh.json` 和 `en.json`，然后 `pnpm exec vitest run apps/desktop/ui/platform/i18n` |
| `web/connect/`、`web/download/` | `pnpm test:unit`；`pnpm build:connect` 或 `pnpm build:download`，并提交 `web/site/*.js` |
| `crates/**`、`apps/desktop/src-tauri/**` | `pnpm build:renderer`（第一次）、`cargo fmt --all --check`、`cargo clippy --locked --workspace --all-targets -- -D warnings`、相关 crate 的 `cargo test -p <crate> --lib`；改动较大时跑 `python3 scripts/ci/run-rust-tests.py` |
| 注册表 `crates/yeschoy-registry` | `YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry`、`pnpm gen:registry`、`pnpm test:unit` |
| 适配器、还原、退出相关 | 额外跑 `cargo test -p yeschoy-tools adapter_declarations_are_consistent`、`cargo test -p yeschoy-recovery --lib connection_recovery`、`cargo test -p yeschoy-desktop --lib exit_restore` |
| 本地转发（`crates/yeschoy-bridges`） | `cargo test -p yeschoy-bridges --lib local_bridge`（三座桥一致性的契约测试），再跑改到的那座桥自己的测试 |
| 新增、删除 crate 或应用壳模块，或改 crate 依赖 | `python3 scripts/ci/check_module_boundaries.py` |
| 新增 IPC 命令或工具 | Rust 和前端两侧的测试都跑，并更新 `apps/desktop/ui/dev/mockIpc.ts`；新增应用照 `docs/adding-a-tool.md` |
| `deploy/yeschoy-app/` | `python3 -B -m unittest discover -s deploy/yeschoy-app` |
| `scripts/ci/*.py` | `python3 -B -m unittest discover -s scripts/ci` |
| `contracts/model-catalog.json` | `pnpm verify:catalog`；发布前更新 `verifiedAt` |
| `.github/workflows/` | 保持 action 按 SHA 固定；改了 `ci.yml` 或 `wsl2-nightly.yml` 要跑 prettier 检查 |
| UI 改动 | 用 `pnpm dev` 或 uxaudit 预览页实际打开看效果，单测通过不代表界面正常 |
