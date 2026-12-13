# 新增一个可一键配置的应用：改动清单

加一个应用，Rust 和前端合起来要碰二十来个位置，其中有写配置、备份还原、退出还原这些核心逻辑。参照是最近一次真实接入：ZCode 的合并提交 `eb89bfe`（PR #29，改了 27 个文本文件，用 `git show --stat eb89bfe` 可以看到全部改动）。那次之后，写配置的分派和还原规则已经重构过，所以下面的清单比那次的改动少，位置也不同。Cursor++ 是另一个不带本地转发、不负责安装的参照。

OpenCode 和 Codex CLI 都已支持：`tool_adapters/opencode.rs`；Codex CLI 和 Codex 桌面版共用 `codex_desktop` 这一个连接和同一份 `config.toml`。

> 做法是先改 `src-tauri/src/tool_registry.rs` 这一张表，再照编译器的提示补分支。应用的身份和固定属性只在这张表里写一次；写配置是对 `ToolId` 的穷尽匹配（`tool_adapters/mod.rs` 的 `PreparedAdapter` 和 `prepare_catalog`）；还原规则是适配器里的 `impl ToolRecovery`，由 `tool_adapters/recovery.rs` 的 `rules` 穷尽分派。编译器管不到的是下面单列的几处：它们按字符串或列表匹配，漏了只会在运行时或某个测试里暴露。结构全貌见 [`architecture/11-architecture-after-refactor.md`](architecture/11-architecture-after-refactor.md) 的 11.6。清单和代码对不上时以代码为准，并顺手改这里。

## 先定下来的事

- **工具 ID**：小写加下划线，例如 `zcode`。发布以后不能再改：钥匙串账户名和恢复日志的文件名都用它。
- **密钥放哪**：能用钥匙串加 helper 读取的就不写明文；应用只认自己配置文件的，写明文并尽量把文件权限收窄到 0600，还要在 README 的「密钥尽量不落明文」那句里加上它。
- **要不要本地转发**：需要时从 1572x–1573x 里挑一个**从未用过**的端口。15722 和 15730 是旧端口，只用来识别旧配置，不能复用。
- **形态**：桌面应用（要检测安装、优雅退出再重开）还是命令行（打开时给终端命令）。

## Rust（`src-tauri/src/`）

### 先写这两处

- `tool_adapters/<id>.rs`（新文件，在 `tool_adapters/mod.rs` 里声明）：生成配置的函数写成纯函数，接收 `existing: Option<&[u8]>` 和 `home: &Path`，测试就碰不到真实 HOME。`prepare` 返回带 `FileTransaction` 的 `Prepared`，提供 `changes()`、`commit()`（提交后逐字节读回校验）、`rollback()`、`validate_existing()`。只改自己写的键，别家的设置原样保留。再给它一个 `Recovery` 类型并 `impl ToolRecovery`（见下面 `recovery.rs` 那条）。
- `tool_registry.rs`：**先改这里。** `ToolId` 末尾加一个变体，`TOOLS` 末尾加一行，数组长度加一（行序和变体顺序不一致时编译不过）。各字段：
  - `slug`：上面定下的工具 ID。
  - `display_name`、`surface`：扫描结果和 Windows 还原失败提示里给人看的名字和一句说明。
  - `install`：命令行写 `Install::Cli { executable }`；桌面应用写 `Install::Desktop { macos_bundle_id }`，填 macOS 版实际的 `CFBundleIdentifier`；只认配置目录、不找程序的写 `Install::ConfigFolder`（Cursor++）。
  - `token_code`：旧密钥名里的两字母代码；`token_label`：新密钥名里的应用名，不带空格（站点对密钥名有 50 字节上限）。两者都不能和已有的重复，`identifying_fields_never_repeat` 会查。
  - `accepts_new`：新应用填 `true`。
  - `helper_served`：只有把 `credential-helper` 命令写进自己配置的应用才填 `true`（目前是 Claude Code、Pi、Codex）。填了 `true` 还要在适配器的 `ToolRecovery::followed` 里写明这条命令在配置里的位置：客户端挪了位置，启动时靠它把配置里的命令改过去（JSON 配置可以直接用 `recovery::follow_commands_in_json`）；并扩充 `tool_credentials` 里的 `helper_commands_in_released_configs_are_still_served` 测试。
  - 改完运行 `YESCHOY_UPDATE_GOLDEN=1 cargo test --lib tool_registry` 重写 `contracts/tool-registry.golden.json`，快照的 diff 和代码一起提交。

### 加了这一行，下面这些自动跟上，不用再改

- 扫描列表和「找到的能不能接」（`tool_adapters/mod.rs`）。
- 接入请求校验（`tool_activation.rs`、`tool_activation/models.rs`）；密钥命名（`tool_activation/tokens.rs`）和用量归因（`account_finance.rs`）。
- 凭据和还原的白名单（`tool_credentials.rs`、`connection_recovery.rs` 的 `allowed`）。
- 连接列表（`tool_activation/connections.rs`）、退出还原列表（`exit_restore.rs`）、彻底卸载（`data_purge.rs`）、登出清理（`account_v2.rs`）。
- 启动时按型号目录刷新已接好的配置、跟着客户端的新位置改取密钥命令（`connection_recovery/follow.rs`）。
- bundle id 和可执行文件名的使用处（`desktop_lifecycle.rs`、`desktop_app_discovery_core.rs`、`manual_locations.rs`、`app_installation/cli.rs`）。
- 往返守卫：`connection_recovery.rs` 里的 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 会遍历注册表，对每个应用跑一遍真实的 `prepare_catalog`、提交、还原，新应用的还原规则没写对它会红。

### 编译器会指出要补的穷尽匹配

- `tool_adapters/mod.rs`：`PreparedAdapter` 加一个变体（`changes`、`commit`、`rollback`、`validate_existing` 各有一段按变体的 `match`）；`prepare_catalog` 加一个分支：按凭据里的型号名单拼出该写的配置，只在内存里，不碰盘。接入写盘前、「打开使用」之前、连接列表判断设置有没有被改过，都走这一处。
- `tool_adapters/recovery.rs`：`rules` 加一个分支，指向适配器里的 `Recovery`。`ToolRecovery` 的方法全带默认实现，应用只填自己有的，没有必填项：`still_ours`（应用自己和用户平时也会改这份文件，只看我们写的那一块还在不在）、`refreshed`（按型号目录重写）、`legacy_clean`（还原记录出现之前写下的旧接入）等。动手前先读那个文件顶部的说明，再照一个相近的适配器写。
- `tool_activation.rs`：`start_runtime`（要不要起本地转发，不需要就写 `Ok(())`）和 `handoff`（接好之后怎么交到用户手上：终端里打开、桌面版的 `launch`、没在跑才打开，或者什么都不做）。接入的最后一步和「打开使用」（`open_connection.rs`）共用这两处，所以 `open_connection.rs` 自己不用改。

### 编译器不会指出的（按字符串或列表匹配，漏了不报错）

- `tool_activation/connections.rs`：
  - `needs_background`：不需要后台转发的应用（密钥写在文件里、不经本机桥）要加进开头那个 `matches!`。漏了，接入记录里的 `requires_background` 会错成 `true`。
  - `legacy_paths`：新应用写进 `Vec::new()` 那一行（还原记录出现之前没有这个应用的接入，没有旧文件可认）。漏了，还原时遇到有凭据、却没有还原记录的情况会直接失败（`legacy_paths` 返回 `UnsupportedProfile`，调用方把它丢成一个空错误）。
- 只有带本地转发的应用要加：`tool_activation.rs` 的 `stop_helper_runtime`（断开时停桥）和 `tool_activation/configure.rs` 的 `restore_after_failure`（接入失败回滚时，把桥换回上一次的凭据，没有上一次就停掉）。两处都按字符串 `match`，没写就当没有运行时。
- 要退出再重开的桌面应用（目前只有 claude_desktop 和 codex_desktop）：`tool_adapters/desktop_lifecycle.rs` 的 `requires_reload`，以及 `tool_activation/configure.rs` 的 `DesktopReloadGuard::drop`（回滚时把它重新打开）。其他桌面应用自己会重读配置，只检测在不在跑（`observes_running` 按注册表自动算），不用改。
- 桌面应用的检测：
  - `desktop_app_discovery_core.rs` 的 `DESKTOP_APP_SPECS` 里加一项（名字和 bundle id 从注册表取，这里只决定参不参加检测、排第几）。
  - `desktop_app_discovery.rs` 和 `desktop_app_discovery_core.rs` 里按 slug 补各平台的认法：macOS 的 `.app` 名、Windows 的 exe 名和包名、Linux 的文件名（ZCode 在 `desktop_app_discovery.rs` 里就有十来处）。
  - `manual_locations.rs` 里 Windows 文件选择框的 exe 过滤名（漏了退成 `*.exe`，不报错）。
  - 命令行应用不用改这些：它们按注册表里的 `executable` 名走 `tool_discovery::discover_candidates`。`tool_discovery_core.rs` 的 `TOOL_SPECS` 只给界面不调用的 `scan_tools_read_only` 用，也不用补。
- `app_installation/catalog.rs`：安装引导链接（YesChoy 不负责安装的应用不用改，例如 Cursor++）。
- 需要本地转发时：新增转发模块（用 `local_bridge/` 的骨架和 `pipeline.rs`），或复用 `opencode_bridge` 的路由；在 `lib.rs` 里加 `resume_if_configured`（读登录 shell 环境变量的放进等 `shell_environment::initialize()` 的那一组）和 `register_runtime_stops` 里的停止注册。新增的顶层模块要在 `scripts/ci/check_module_boundaries.py` 的 `LAYERS` 里登记，不登记的话 `run-rust-tests.py` 一开头就失败。改转发前先跑 `cargo test --lib local_bridge`：`local_bridge/tests.rs` 是三座桥一致性的契约测试。
- 适配器读环境变量时（例如设置目录被挪走的那种）：把变量名导出成适配器里的常量，加进 `shell_environment.rs` 的 `WANTED` 和 `CLEARED_BEFORE_PROBE`，并照 `the_probe_asks_for_the_variable_that_relocates_opencode_settings` 补一条测试，没有这条测试，漏加变量不会有任何提示。往返守卫那边的 `recovery_env_overrides`（`connection_recovery.rs` 的测试模块）也要列上这个变量，否则在设了它的开发机上，守卫会写到真目录里。
- 连接屏「云厂商」那组的预设（`provider_presets.rs`）：OpenCode Go 有 `only_tools` 白名单，新应用默认不在里面。只有经过本机桥、桥能补上它要求的会话标记的应用才加。
- `MAX_INSTALLATIONS = 8`（`tool_adapters/mod.rs`）要和前端 `activation.ts` 里的 8 一致。加应用不用动它，改这个上限时两边一起改。
- 可选：`tool_activation/tokens.rs` 的 `token_name` 只在测试里用，按字符串列了每个应用；想让测试里有这个应用的名字就补一行，不补会落到 `_` 兜底。

`tool_adapters/mod.rs` 的 `validate_settings` 里按字符串的那一段，只给没有型号名单的凭据用（老版本留下的）。接入写下的凭据一定带名单（`credential_for_models`），走上面的 `prepare_catalog`，所以新应用不用在那里补分支。

## 前端（`src/`）

- `configuration/activation.ts` 的 `ACTIVATION_TOOL_IDS`，以及 `activation.test.ts`。顺序要和 `TOOLS` 一样。
- `workbench/appCatalog.ts`，图标放进 `assets/icons/`。应用名要和注册表的 `display_name` 一字不差。
- 上面两条由 `configuration/toolRegistry.test.ts` 对着 `contracts/tool-registry.golden.json` 检查；`appCatalog.test.ts` 另外检查 `WORKBENCH_APPS` 和 `ACTIVATION_TOOL_IDS` 一致。
- 几处按应用写死的字符串，漏了不会编译失败：
  - `kaifan/cardInfo.ts` 的 `DIRECT_APPS`：自己连站点、不经本机转发的应用要加进去，不然会把只有走转发才能用的专属价方案也列给它；同文件的 `modelRoom` 决定一个应用里能放几个型号（默认「多个」）。
  - `kaifan/joinOutcome.ts` 的 `usesTerminal`：命令行应用，接好后打开的是新终端窗口。
  - `kaifan/undo.ts` 的 `LIVE`：自己会重读设置文件的应用，改回去马上生效，不用叫人重开。
- 接入面板：`kaifan/Join*.tsx`、`kaifan/join*.ts`（和 `Join.test.tsx`）。应用专属的分支在 `JoinNotes.tsx`、`JoinFooter.tsx`、`joinPricing.ts`，接好之后那一屏的专属提示在 `Reveal.tsx`；大多数应用不需要专属分支。
- `configuration/connections.test.tsx`。
- `dev/mockIpc.ts`：浏览器预览用的假数据（扫描结果里的应用列表）。
- `i18n/locales/zh.json` 和 `en.json`：两边的键必须一致。

不用改：`account/lineId.ts`。它只持有线路 ID 的类型和判断，和具体应用无关。

## 官网和文档

- `public/index.html` 的应用列表，图标复制到 `public/site/apps/`。
- `README.md` 的应用表（中文表格和英文列表两处）。

## 改完跑什么

```bash
pnpm typecheck && pnpm test:unit
pnpm build:renderer
cargo fmt --check --manifest-path src-tauri/Cargo.toml
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cd src-tauri && cargo test --lib exit_restore && cargo test --lib connection_recovery && cd ..
python3 scripts/ci/run-rust-tests.py
```

`run-rust-tests.py` 一开头会跑模块分层检查（`scripts/ci/check_module_boundaries.py`），新增了顶层模块时它先于编译报错。

最后用 `pnpm dev` 真机走一遍：接入、打开使用、改回原样、「还原并退出」。单测通过不代表界面和还原都对。
