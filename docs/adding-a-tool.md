# 新增一个可一键配置的应用：改动清单

加一个应用要同时改二十多个文件，其中有写配置、备份还原、退出还原这些核心逻辑。下面的清单按最近一次真实接入整理：ZCode 的合并提交 `eb89bfe`（PR #29）改了 27 个文本文件，用 `git show --stat eb89bfe` 可以看到全部改动；Cursor++ 是另一个不带本地转发、不负责安装的参照。

OpenCode 和 Codex CLI 都已支持：`tool_adapters/opencode.rs`；Codex CLI 和 Codex 桌面版共用 `codex_desktop` 这一个连接和同一份 `config.toml`。

> 应用的身份和固定属性已经收进 `src-tauri/src/tool_registry.rs` 一张表（架构路线图 P1，见 [`architecture/07-migration-roadmap.md`](architecture/07-migration-roadmap.md)）。下面先改这张表，其余各处要么从它派生，要么由编译器指出待补的分支；还剩的手改项是适配器分派和还原规则，后续阶段会继续收。清单和代码对不上时以代码为准，并顺手改这里。

## 先定下来的事

- **工具 ID**：小写加下划线，例如 `zcode`。发布以后不能再改：钥匙串账户名和恢复日志的文件名都用它。
- **密钥放哪**：能用钥匙串加 helper 读取的就不写明文；应用只认自己配置文件的，写明文并尽量把文件权限收窄到 0600，还要在 README 的「密钥尽量不落明文」那句里加上它。
- **要不要本地转发**：需要时从 1572x–1573x 里挑一个**从未用过**的端口。15722 和 15730 是旧端口，只用来识别旧配置，不能复用。
- **形态**：桌面应用（要检测安装、优雅退出再重开）还是命令行（打开时给终端命令）。

## Rust（`src-tauri/src/`）

- `tool_adapters/<id>.rs`（新文件）：生成配置的函数写成纯函数，接收 `existing: Option<&[u8]>` 和 `home: &Path`，测试就碰不到真实 HOME。`prepare` 返回 `FileTransaction`，提交后逐字节读回校验。只改自己写的键，别家的设置原样保留。
- `tool_registry.rs`：**先改这里。** `ToolId` 末尾加一个变体，`TOOLS` 末尾加一行，数组长度加一（行序和变体顺序不一致时编译不过）。各字段：
  - `slug`：上面定下的工具 ID。
  - `display_name`、`surface`：扫描结果和 Windows 还原失败提示里给人看的名字和一句说明。
  - `install`：命令行写 `Install::Cli { executable }`；桌面应用写 `Install::Desktop { macos_bundle_id }`，填 macOS 版实际的 `CFBundleIdentifier`；只认配置目录、不找程序的写 `Install::ConfigFolder`（Cursor++）。
  - `token_code`：旧密钥名里的两字母代码；`token_label`：新密钥名里的应用名，不带空格（站点对密钥名有 50 字节上限）。两者都不能和已有的重复，`identifying_fields_never_repeat` 会查。
  - `accepts_new`：新应用填 `true`。
  - `helper_served`：只有把 `credential-helper` 命令写进自己配置的应用才填 `true`（目前只有 Claude Code、Pi、Codex）。填了 `true` 还要让 `connection_recovery::followed_bytes` 认得它写命令的位置，并扩充 `tool_credentials` 里的 `helper_commands_in_released_configs_are_still_served` 测试。
  - 改完运行 `YESCHOY_UPDATE_GOLDEN=1 cargo test --lib tool_registry` 重写 `contracts/tool-registry.golden.json`，快照的 diff 和代码一起提交。
- 加了这一行，下面这些自动跟上，不用再改：扫描列表和「找到的能不能接」（`tool_adapters/mod.rs`）、接入请求校验、密钥命名和用量归因（`tool_activation.rs`）、凭据和还原的白名单（`tool_credentials.rs`、`connection_recovery::allowed`）、退出还原列表（`exit_restore.rs`）、登出清理（`account_v2.rs`）、bundle id 和可执行文件名的使用处（`desktop_lifecycle.rs`、`desktop_app_discovery_core.rs`、`manual_locations.rs`、`app_installation/cli.rs`）。
- 编译器会指出要补的穷尽匹配：目前是 `open_connection.rs`（「打开使用」）。
- `tool_adapters/desktop_lifecycle.rs`：桌面应用的退出与重开（只有桌面应用要改，例如 `requires_reload`）。
- `tool_activation.rs`：`PreparedAdapter`、`prepare_adapter`、`start_local_adapter`、`open_configured_adapter`、`stop_helper_runtime`、`restore_after_failure`、`needs_background`、`legacy_paths`。这些还是按字符串 `match`，漏了不会编译失败，逐个搜一遍。
- `tool_adapters/mod.rs` 的 `validate_settings`：两段 `match`（凭据带型号集的、只有一个型号的）都要补分支。漏了不会编译失败，但「打开使用」会一直报设置被改过，连接列表也不会显示已连接。
- `connection_recovery.rs`：`refreshed_bytes`、`still_ours`/`configuration_matches`、还原钩子、`legacy_clean`。
- `app_installation/catalog.rs`：安装引导链接（YesChoy 不负责安装的应用不用改，例如 Cursor++）。
- 桌面应用：在 `desktop_app_discovery_core.rs` 的 `DESKTOP_APP_SPECS` 里加一项（名字和 bundle id 从注册表取，这里只决定参不参加检测、排第几），`desktop_app_discovery.rs` 里补各平台的查找；`manual_locations.rs` 里补 Windows 上的 exe 名。命令行工具的检测在 `tool_discovery*.rs`。
- 需要本地转发时：新增转发模块，或复用 `opencode_bridge` 的路由；在 `lib.rs` 里加 `resume_if_configured` 和 runtime 停止的注册，读登录 shell 环境变量的放进等 `shell_environment::initialize()` 的那一组。
- 适配器读环境变量时（例如设置目录被挪走的那种）：把变量名导出成适配器里的常量，加进 `shell_environment.rs` 的 `WANTED` 和 `CLEARED_BEFORE_PROBE`，并照 `the_probe_asks_for_the_variable_that_relocates_opencode_settings` 补一条测试。没有这条测试，漏加变量不会有任何提示。
- `MAX_INSTALLATIONS = 8`（`tool_adapters/mod.rs`）要和前端 `activation.ts` 里的 8 一致。

不用改：`config_reveal.rs`（只服务一个界面不再调用的命令，见 `contracts/ipc-commands.golden.json`）。

## 前端（`src/`）

- `configuration/activation.ts` 的 `ACTIVATION_TOOL_IDS`，以及 `activation.test.ts`。顺序要和 `TOOLS` 一样。
- `workbench/appCatalog.ts`，图标放进 `assets/icons/`。应用名要和注册表的 `display_name` 一字不差。
- 上面两条由 `configuration/toolRegistry.test.ts` 对着 `contracts/tool-registry.golden.json` 检查；`appCatalog.test.ts` 另外检查 `WORKBENCH_APPS` 和 `ACTIVATION_TOOL_IDS` 一致。
- 接入面板：`kaifan/Join*.tsx`、`kaifan/join*.ts`（和 `Join.test.tsx`）；应用专属的分支在 `JoinNotes`、`JoinFooter`、`joinPricing`。另有 `kaifan/Reveal.tsx`、`kaifan/Settings.tsx`、`kaifan/cardInfo.ts`、`kaifan/undo.ts`（和 `undo.test.ts`）。
- `configuration/connections.test.tsx`。
- `dev/mockIpc.ts`：浏览器预览用的假数据。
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

最后用 `pnpm dev` 真机走一遍：接入、打开使用、改回原样、「还原并退出」。单测通过不代表界面和还原都对。
