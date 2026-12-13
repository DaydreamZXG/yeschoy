# 新增一个可一键配置的应用：改动清单

开源分层重组（R0–R9）之后，新增一个应用的扩展点已经收敛为 **「注册表加一行 + 实现一个 `ToolAdapter` + 生成前端清单并补图标/文案」**。Rust 侧的按应用分发全部收敛在 `crates/yeschoy-tools/src/tool_adapters/adapter.rs` 的 `adapter(ToolId)` 一处穷尽匹配里，前端 6 处按应用列表全部由 `pnpm gen:registry` 自动派生，**编译器查不出的手改点已归零**。

参照：

- 需要本地转发的 CLI：OpenCode（`crates/yeschoy-tools/src/tool_adapters/opencode.rs` + `crates/yeschoy-bridges/src/opencode_bridge.rs`）
- 直连桌面应用：ZCode（`crates/yeschoy-tools/src/tool_adapters/zcode.rs`）
- 不带本地转发、不负责安装、带专属前端勾选分支：Cursor++（`crates/yeschoy-tools/src/tool_adapters/cursorpp.rs` + `apps/desktop/ui/features/join/tools/cursorpp.tsx`）

Codex CLI 和 Codex 桌面版共用 `codex_desktop` 这一个连接和同一份 `config.toml`。结构全貌见 [`architecture/12-open-source-restructure.md`](architecture/12-open-source-restructure.md)。清单和代码对不上时以代码为准，并顺手改这里。

## 先定下来的事

- **工具 ID**：小写加下划线，例如 `zcode`。发布以后不能再改：钥匙串账户名和恢复日志的文件名都用它。
- **密钥放哪**：能用钥匙串加 helper 读取的就不写明文；应用只认自己配置文件的，写明文并尽量把文件权限收窄到 0600，还要在 `README.md` 的「密钥尽量不落明文」那句里加上它。
- **要不要本地转发**：需要时从 `15728..=15739` 里挑一个**从未用过**的端口。`15722` 和 `15730` 是旧端口，只用来识别旧配置，不能复用（`adapter_declarations_are_consistent` 会拦截）。
- **形态**：桌面应用（`Install::Desktop` + 适配器的 `desktop()`）还是命令行（`Install::Cli`）或纯配置目录（`Install::ConfigFolder`）。

## 第一步：更新注册表并生成快照（`crates/yeschoy-registry`）

修改 `crates/yeschoy-registry/src/lib.rs`：

- `ToolId` 末尾加一个变体，`TOOLS` 末尾加一行（数组长度 +1，行序必须和变体顺序一致）。
- 填写各字段：
  - `slug`：上面定下的工具 ID。
  - `display_name`、`surface`：扫描结果、界面展示名和 Windows 还原失败提示里的一句说明。
  - `install`：命令行写 `Install::Cli { executable }`；桌面应用写 `Install::Desktop { macos_bundle_id }`；只认配置目录的写 `Install::ConfigFolder`。
  - `token_code`（两字母代码）与 `token_label`（不带空格，满足站点 50 字节上限），均不可重复（`identifying_fields_never_repeat` 会校验）。
  - `accepts_new`：新应用填 `true`。
  - `helper_served`：只有把 `credential-helper` 命令写进配置的应用填 `true`（目前为 Claude Code、Pi、Codex）。若为 `true`，必须在适配器里提供 `ToolRecovery::followed`（否则 `adapter_declarations_are_consistent` 直接失败），并扩充 `yeschoy-credentials` 的 `helper_commands_in_released_configs_are_still_served` 测试。
  - 前端派生 4 字段：`direct`（是否直连站点、不经本机桥）、`terminal`（接好后是否打开终端窗口）、`live_reload`（改回去是否立即热加载生效）、`model_room`（`ModelRoom::One` / `SameKey` / `Many`）。
- 刷新跨语言契约和前端生成物：
  ```bash
  YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry
  pnpm gen:registry
  ```
  把更新后的 `contracts/tool-registry.golden.json` 和 `apps/desktop/ui/domain/configuration/toolRegistry.generated.ts` 一起提交。

### 加上这一行后自动跟上的部分（不用手改）

- 扫描列表、接入请求校验、密钥命名、用量归因、凭据和还原白名单、连接列表、退出还原、彻底卸载、登出清理。
- 启动时按型号目录刷新已接好的配置、跟随客户端新位置改取密钥命令、启动恢复本地转发和退出停止注册。
- 前端 `ACTIVATION_TOOL_IDS`、`WORKBENCH_APPS`/`RETIRED_APPS` 名单与展示名、`cardInfo` 的直连/型号容量规则、`joinOutcome` 的 `usesTerminal`、`undo` 的 `liveReload`。

## 第二步：实现 `ToolAdapter`（`crates/yeschoy-tools`）

1. 新增 `crates/yeschoy-tools/src/tool_adapters/<id>.rs`（在 `tool_adapters/mod.rs` 声明模块），实现 `ToolAdapter` trait（`tool_adapters/adapter.rs`）：
   - `prepare`：纯函数，接收 `PrepareInput`（不碰真实 HOME），返回 `Result<Box<dyn PreparedChange>, AdapterError>`，内部必须经 `common::FileTransaction` 原子写盘并做逐字节读回校验；只改自己写的键，别家设置原样保留。
   - `recovery`：返回本适配器的 `&'static dyn ToolRecovery`（`still_ours`、`refreshed`、`followed`、`restore_whole`、`legacy_clean` 等均带默认实现，按需覆盖）。
   - `runtime`（可选）：带本地转发的应用实现 `LocalRuntime`（声明 `port()`、`start()`、`resume_if_configured()`、`stop()`、`reconfigure_or_stop()`、`needs_shell_environment()`）。无转发用默认 `None`。
   - `desktop`（可选）：桌面应用声明 `DesktopSpec`（各平台 `.app` / `.exe` / 包名 / 身份 / 文件选择器过滤名、是否 `requires_reload`）。CLI 用默认 `None`。
   - `handoff`：接好后的交付方式（`Handoff::Terminal`、`DesktopLaunch`、`DesktopLaunchIfNotRunning`、`None`）。
   - `env_vars`（可选）：适配器读取的环境变量清单，自动进入 `shell_environment` 的 `WANTED` 和 `CLEARED_BEFORE_PROBE`。（若在开发机上该变量可能已设值，记得也加入 `crates/yeschoy-recovery/src/connection_recovery.rs` 测试里的 `recovery_env_overrides`。）
   - `legacy_paths`（可选）：还原记录出现前的旧配置文件路径；新应用直接用默认的空列表。
   - `install_guide`（可选）：官网安装引导链接；YesChoy 不负责安装的应用用默认 `None`。
   - `supports_session_header`（可选）：经过本机桥且能补齐会话标记（如 OpenCode Go 预设要求）的应用返回 `true`。
2. 在 `crates/yeschoy-tools/src/tool_adapters/adapter.rs` 的 `adapter(ToolId)` 补上新分支（**全仓库唯一的按应用穷尽匹配，漏了编译不过**）。

### 第三步（仅需本地转发时）：新增或复用桥（`crates/yeschoy-bridges`）

- 优先复用 `opencode_bridge` 的路由，或基于 `local_bridge/` 骨架与 `local_bridge/pipeline.rs` 新增一座桥。
- 改任何一座桥之前先跑 `cargo test -p yeschoy-bridges --lib local_bridge`（三桥一致性契约测试）。
- `proxy/` 是原样拷贝的上游代码，**禁止修改**，且只有 `codex_responses_bridge.rs` 和 `claude_bridge/chat.rs` 可以引用它。

### 编译器和守卫自动拦住的项

以下项目原来需要人工记忆，现已全部由编译器或守卫自动检查（不再有「编译器不会指出的手改清单」）：

- `adapter(ToolId)` 穷尽匹配（编译期强制）
- `adapter_declarations_are_consistent`（端口在 `15728..=15739` 且不复用 `15722`/`15730`、互不重复、`desktop()` 与注册表 `Install` 及 macOS bundle id 一致、`helper_served` 必配 `followed`、环境变量合法且不含 `PATH`、交付与安装引导自洽）
- `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added`（遍历全部 `TOOLS` 执行真实 `prepare` → `commit` → 三方合并还原，验真还原不丢用户自定义键）
- `yeschoy-tools` `MAX_INSTALLATIONS = 8` 需与前端 `domain/configuration/activation.ts` 保持一致（加应用无需改动）。

## 第四步：前端（`apps/desktop/ui/`）

- 图标放入 `apps/desktop/ui/assets/icons/`，并在 `apps/desktop/ui/domain/workbench/appCatalog.ts` 的 `TOOL_ICONS`（`Record<ActivationToolId, string>`，**漏了 `pnpm typecheck` 报错**）补齐映射；如需默认露在首页常用栏，加入 `COMMON_ORDER`。
- 如有应用专属的接入界面分支（同意勾选、只增不删目录等），新增 `apps/desktop/ui/features/join/tools/<id>.tsx`（或 `.ts`）并登记到 `features/join/tools/index.ts`；如需接好后专属提示，在 `features/reveal/Reveal.tsx` 补充。大多数应用不需要专属分支。
- 更新 `apps/desktop/ui/dev/mockIpc.ts`（浏览器 uxaudit 预览假数据）与相关单测。
- 更新 `apps/desktop/ui/platform/i18n/locales/zh.json` 和 `en.json`（两份键和占位符必须完全一致）。

不用改：`domain/account/lineId.ts`、`domain/configuration/activation.ts`、`domain/configuration/cardInfo.ts`、`domain/configuration/undo.ts`、`features/join/joinOutcome.ts`（均自动派生自 `toolRegistry.generated.ts`）。

## 第五步：官网和文档

- `web/site/index.html` 的应用列表，图标复制到 `web/site/site/apps/`。
- `README.md` 的应用表（中文表格和英文列表两处）。

## 改完跑什么

```bash
pnpm gen:registry
pnpm typecheck && pnpm format:check && pnpm test:unit
pnpm build:renderer
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test -p yeschoy-tools adapter_declarations_are_consistent
cargo test -p yeschoy-recovery --lib connection_recovery
cargo test -p yeschoy-desktop --lib exit_restore
python3 scripts/ci/run-rust-tests.py
```

`run-rust-tests.py` 一开头会跑 `scripts/ci/check_module_boundaries.py` 校验 workspace 依赖图、零 `tauri` 依赖、`proxy/` 白名单与 crate 内模块环。

最后用 `pnpm dev` 真机走一遍：接入、打开使用、改回原样、「还原并退出」。单测通过不代表界面和还原都对。
