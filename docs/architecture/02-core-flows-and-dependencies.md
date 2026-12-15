# 02 核心流程与模块依赖

## 2.1 启动

顺序有依赖关系，出处是 `lib.rs::run()`：

1. `legacy::move_in()`：把 `~/.kaifan` 迁到 `~/.yeschoy`。必须最先执行，因为日志也在数据目录里。
2. `logging::init()`；`storage::gather_scattered(...)`（`lib.rs:158`）：把旧版本散在系统目录里的文件收回数据目录。
3. 先注册 single-instance 插件，再注册 deep-link 和 updater。
4. `setup` 里初始化 station_trust、probe_marks、deep link，注册 runtime 停止回调。
5. 后台恢复各个本地转发。Codex、Hermes、OpenClaw 要等 `shell_environment::initialize()` 完成，因为它们读登录 shell 里的环境变量；其余的并行恢复。

## 2.2 连接站点

```mermaid
sequenceDiagram
  participant U as 用户
  participant W as 站点网页 / connect.js
  participant FE as 前端 Connect / TrustAsk
  participant RS as Rust（station_connect, account_v2）
  participant ST as 站点
  U->>FE: 填站点网址，或在站点网页点「一键连接」
  W-->>RS: yeschoy://connect deep link（可选）
  RS->>RS: connect_origin_is_acceptable：HTTPS、非 IP 字面量
  RS-->>FE: 首次见到的站点，要求用户确认
  U->>FE: 点「信任并继续」
  FE->>RS: station_trust_origin_v1
  FE->>RS: account_begin_authorization_v2 / open / poll
  RS->>ST: 授权（oauth_pkce）与 desktop bootstrap
  RS->>RS: 会话写入钥匙串
  FE->>RS: account_session_snapshot_v2，读取账户投影
```

- 只有密钥、没有账户接口的站点走 `account_connect_with_key_v1`（`account_v2::key_session`）。
- `station_connect_loopback` 的 3 个命令已经注册，但前端没有调用（见 03 · C1）。

## 2.3 接入一个应用（`configure_desktop_tool_v2`）

命令本体是 `tool_activation.rs` 里约 35 行的包装器（校验请求、登记取消句柄、组装 `Runtimes`）；事务本体在 `tool_activation/configure.rs`，`run → attempt` 一条主线从上往下读就是接入顺序，每段是一个具名阶段函数。

```mermaid
sequenceDiagram
  participant FE as 前端 Join
  participant ACT as tool_activation::configure
  participant ST as 站点 TokenApi
  participant AD as 适配器 prepare
  participant REC as connection_recovery
  participant CR as tool_credentials
  participant BR as 本地转发
  FE->>ACT: configure_desktop_tool_v2(request)
  ACT->>ACT: 准入：拿锁；先把上一次没做完的接入还原掉（finish_interrupted）
  ACT->>ACT: authenticate：站点会话、检查型号、快照钥匙串里的旧凭据
  ACT->>ST: stage：按计费分组签发限定范围的令牌（mint_tokens）
  ACT->>ACT: 桌面应用在运行就先让它优雅退出
  ACT->>AD: prepare_adapter → tool_adapters::prepare_catalog
  ACT->>REC: begin_journal，加密日志状态为 pending
  ACT->>ACT: take_over_existing：可选接管 Claude 登录、Codex 历史；最后的取消检查点
  ACT->>CR: publish：store 凭据（同步，无取消点）
  ACT->>AD: prepared.commit()，提交后读回校验
  ACT->>BR: start_local_adapter 启动本地转发
  ACT->>REC: finish
  Note over ACT: 提交前停下：Footprint::discard 一处收回。<br/>提交后失败：roll_back 还原文件、Codex 历史、凭据、登录态、转发，<br/>再汇到同一个 Footprint::release（删本次签发的令牌，最后撤日志）
```

已核实的结构特征（P3 重构之后）：

- 收回逻辑只有一个实现：`Footprint` 边做边记这次接入留下的痕迹（铸出的令牌、pending 日志、挪走的登录态、接管的 Codex 历史、关掉的桌面应用），提交前的 `discard` 和提交后的 `roll_back` 共用 `Footprint::release` 收尾。`delete_created_tokens` 全仓库只剩这一个调用点。
- 「先记日志再写文件」由签名保证：`publish` 是同步函数，必须传入 pending 日志的 `Record`；凭据发布到文件提交之间没有 `await`，也就没有取消点。
- 提交后的还原**不是逆序撤销**，是 fail-closed 的固定顺序：文件（按 `requires_reload` 分 `connection_recovery::restore_attempt` / `prepared.rollback`）→ Codex 历史 → 凭据 → 登录态 → 本机转发；任何一步还原不了就停在那一步，令牌和 pending 日志都留着，用户还能点「还原」重试，下一次接入的 `finish_interrupted` 也会先处理它。
- `prepare` 的分派只有一处（`tool_adapters::prepare_catalog`）；打开已接应用的入口只有一处（`open_configured_adapter`）。
- 整条命令没法直接驱动（要 Tauri handle、真钥匙串和真网络），只演练后半段：`configure.rs` 的 `tests` 用 Cursor++ 加粘贴密钥的线路，手工造出鉴权结果，真走 `stage_or_discard → settle`（见 06 · 6.15 第 3 条）。前半段（鉴权、铸令牌、型号探测、应用发现）仍测不到。另外抽成了可注入的函数：`mint_tokens`（FakeTokens 覆盖「分组失败跳过」「全局失败整单停」「取消保留已铸 leases」）、`surviving_bindings`、`needs_claude_login_consent`、`Footprint::discard/release`（临时目录 `Store::at` + FakeTokens）。
- `exit_restore.rs` 的源码守卫守的是**退出接线**（`drain_desktop_runtimes` 不调 restore、更新器只走 drain 不走 `begin_user_shutdown`、关窗传 `true`、exit restore 只用 normal quit），不是这条命令的顺序；守卫只锚定单个函数体（`function_body` 按括号配对截取），另有退出路径文件的逐字节清单防止旧测试二进制冒充新代码。

调研时（`cb453d2`）它还是一个 929 行的单函数：67 个 `return`、22 处 `delete_created_tokens`、7 处 `abandon`、11 个取消检查点，回滚在各出错分支手写，`prepare` 分派写了三遍。那段历史见 [03](03-problems-and-tech-debt.md) S2 和 [ADR-0006](adr/0006-activation-plan-and-compensation.md)。

## 2.4 本地转发处理一个请求

```mermaid
flowchart LR
  T["第三方应用"] -->|"127.0.0.1:端口/路径<br/>带本地令牌 ycg-…"| L["local_bridge 监听"]
  L --> A["校验本地令牌<br/>codex_bridge::secure_equal"]
  A --> M["型号范围检查"]
  M --> R{"按客户端分路"}
  R -->|Claude| CB["claude_bridge<br/>原样转 /v1/messages，<br/>或 claude_chat_bridge 转成 Chat"]
  R -->|Codex| XB["codex_responses_bridge<br/>Responses ↔ Chat（proxy）"]
  R -->|"OpenAI 兼容<br/>OpenCode/Cline/Hermes/OpenClaw"| OB["opencode_bridge 路由"]
  CB --> N["net_route 上游<br/>不重发"]
  XB --> N
  OB --> N
```

- 请求处理的样板代码（取凭据、校验、转发、写回）在三个路由里各写了一份：`claude_bridge`、`codex_responses_bridge`、`opencode_bridge`。型号范围检查也写了三遍。
- 转发的运行时状态有两种归属方式：有的用 Tauri `State`，有的用 `OnceLock` 全局变量。
- 转发反向依赖适配器：`local_bridge.rs:27`、`codex_responses_bridge.rs:225`。
- Claude 转发的 `/v1/models` 不做本地令牌校验。

## 2.5 退出与还原

```mermaid
flowchart TD
  C["窗口 CloseRequested（总是拦下）"] --> P{"平台"}
  P -->|Windows| MB["原生 MessageBox"]
  P -->|其他| EV["发 yeschoy://close-choice 给前端"]
  MB --> Q{"用户选择"}
  EV --> Q
  Q -->|还原并退出| S["begin_user_shutdown(app, true)"]
  Q -->|保留设置退出| K["只停转发，退出"]
  S --> RS["逐个应用：解密基线，三方合并还原"]
  RS -->|全部成功| X["退出"]
  RS -->|有失败| F["保持运行，提示失败的应用<br/>（Windows 对话框见 03 · D2）"]
  U["更新器重启 / 安装器关闭"] --> D["drain_desktop_runtimes<br/>永远不还原"]
```

`exit_restore.rs` 用源码文本断言守着这两条路。例如 `drain_desktop_runtimes` 里不能出现 `restore_connection`。

## 2.6 模型目录刷新

1. 内置目录 `src/model-profiles/catalog.json` 由 Rust 用 `include_str!` 编译进程序，前端也读同一份。
2. `refresh_model_catalog_v1` 拉取远程目录：走 `net_route`、不跟随重定向、核对响应来自编译期给定的主机。先用同一主机上的 `.sha256` 校验；构建时编入了 `YESCHOY_MODEL_CATALOG_PUBKEY`，再要 `.minisig` 并验 minisign 签名（`model_catalog::fetch_verified`）。没编入公钥就没有这一步。
3. 校验通过且换上了新目录后，`lib.rs` 里的命令再调用 `connection_recovery::refresh_model_profiles`，改写已接入应用的配置（P2 把这个编排从 `model_catalog` 挪到了组合根）。

远程数据能触发改写第三方配置：没有签名时它的真实性只靠下载主机本身，有签名则靠私钥，见 03 · D10。Rust 和 TS 两侧的型号查找逻辑曾在大小写处理上出现分歧；现在档位后缀已对齐，只剩 Claude 官方写法一类有意的差别（见 10 · Q10）。

## 2.7 自更新

- 社区版读取 GitHub `releases/latest/download/latest.json`，用编译期注入的 `YESCHOY_COMMUNITY_UPDATER_PUBKEY` 校验签名。没有公钥就禁用更新器。
- 更新器重启只停转发，不还原用户设置（见 2.5）。

<a id="tool-change-surface"></a>

## 2.8 新增一个应用的真实改动面

ZCode 是最近新增的应用，它的合并提交是 `eb89bfe`（PR #29）。`git diff --stat eb89bfe^1 eb89bfe` 显示改了 29 个文件，去掉 2 张图标后是 27 个文本文件：

| 侧 | 文件 |
|---|---|
| Rust（13） | `tool_adapters/zcode.rs`（新增，816 行）、`tool_adapters/mod.rs`、`tool_adapters/desktop_lifecycle.rs`、`tool_activation.rs`、`open_connection.rs`、`connection_recovery.rs`、`tool_credentials.rs`、`exit_restore.rs`、`account_v2.rs`、`app_installation/catalog.rs`、`desktop_app_discovery.rs`、`desktop_app_discovery_core.rs`、`manual_locations.rs` |
| 前端（13） | `configuration/activation.ts`、`activation.test.ts`、`connections.test.tsx`、`workbench/appCatalog.ts`、`kaifan/Join.tsx`、`Join.test.tsx`、`Settings.tsx`、`cardInfo.ts`、`undo.ts`、`undo.test.ts`、`dev/mockIpc.ts`、`i18n/locales/zh.json`、`en.json` |
| 官网（1） | `public/index.html` |

之后的 PR #30 又为 Linux 上的 ZCode 补了一轮改动。截至基线，生产代码里字面量 `"zcode"` 出现在 12 个 Rust 文件中，共 30 多处。其中 `desktop_app_discovery.rs` 有 9 处，`open_connection.rs`、`desktop_app_discovery_core.rs`、`connection_recovery.rs` 各 4 处。

其他跨面改动作参照：

- 「型号目录更新后自动刷新已接入应用」（PR #26）改了 13 个 Rust 文件，其中 9 个是适配器。
- 「站点流量跟随系统代理」（PR #15）改了 21 个文件。

## 2.9 模块依赖

数字由 `python3 docs/architecture/tools/module_graph.py` 产生（口径见脚本说明，基于文本匹配，是近似值）：

- 60 个顶层模块，184 条生产依赖边。
- **最大的强连通分量（依赖环）包含 30 个模块**，占全部模块的一半：

  `account_finance account_v2 app_installation claude_bridge cline_bridge codex_history_takeover codex_responses_bridge connection_recovery desktop_app_discovery hermes_bridge legacy local_bridge manual_locations model_catalog open_connection openclaw_bridge opencode_bridge probe_marks provider_presets shell_environment station_connect station_connect_exchange station_probe station_trust tool_activation tool_adapters tool_credentials tool_discovery tool_model_profile windows_cli_locations`
- 另有一个小环：`native_shell ↔ ui_language`。
- 被依赖最多（fan-in）：`tool_adapters` 15、`account_v2` 12、`net_route` 11、`legacy` 11、`provider_presets` 9、`local_bridge` 8。
- 依赖别人最多（fan-out）：`tool_activation` 19、`tool_adapters` 18、`account_v2` 12、`data_purge` 10、`connection_recovery` 10。

### 闭合这个环的典型边

很多边并不是领域之间真的需要依赖，而是通用工具函数放错了位置：

| 被借用的函数 | 所在模块 | 借用方（举例） | 本该放在 |
|---|---|---|---|
| `tool_adapters::user_home` | 适配器层 | `legacy.rs:83`、`connection_recovery.rs:145`、`tool_activation.rs:1176` | 平台层 |
| `account_v2::open_system_browser` | 账户 | `provider_presets.rs:332`、`feedback`、`station_connect` | 平台层 |
| `account_v2::shared_http_client` | 账户 | 多处 | 网络层 |
| `station_connect::connect_origin_is_acceptable` | 站点连接 | `tool_credentials.rs:142`、`station_trust.rs:14` | 纯逻辑的来源校验模块 |
| `tool_activation::tool_for_token_name` | 接入编排 | `account_finance.rs:203` | 工具注册表 |
| `activation_line_id_is_valid` | 接入编排 | `app_installation/mod.rs:49` | 纯逻辑模块 |
| `connection_recovery::refresh_model_profiles` | 还原 | `model_catalog.rs:287` | 目录刷新用例（应用层） |
| `tool_activation` ↔ `open_connection` | 接入 | 互相调用 | 合并为同一模块 |

这张表是研究时的快照。P2 实际挪到了哪里、哪些没挪，见 [06 · 6.2](06-target-architecture.md#62-目标模块布局与依赖规则)。

### 前端依赖

- 领域文件夹不依赖 `kaifan/`，方向正确。
- `account/` 和 `configuration/` 互相 import。（P7 已定向：`account/` 不再 import `configuration/`，由 `src/importDirection.test.ts` 守着。）
- 工具相关的知识分布在 `configuration/activation.ts`、`workbench/appCatalog.ts`、`kaifan/joinOutcome.ts`、`kaifan/cardInfo.ts`、`kaifan/undo.ts`、`kaifan/Join.tsx`、`kaifan/Reveal.tsx`、i18n 和 `dev/mockIpc.ts`。工具 ID 的类型是 `string`，编译器无法检查是否穷尽。
