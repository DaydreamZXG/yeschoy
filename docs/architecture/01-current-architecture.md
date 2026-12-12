# 01 现状架构

本章描述代码现在的样子，不做评价。问题和评价见 [03](03-problems-and-tech-debt.md)。

## 1.1 系统定位

YesChoy 帮用户把本机的 AI 编程应用接到一个中转站（station）或直连厂商上：

- 登录站点：授权登录，或粘贴密钥。
- 为每个应用签发限定范围的站点令牌。
- 把配置写进应用的配置文件。必要时在本机起一个转发，替它做鉴权和协议转换。
- 退出或还原时，只撤掉自己写的那部分。

目前支持 13 个应用（`tool_adapters/mod.rs:78` 的 `TARGETS`；P1 之后改为 `tool_registry.rs` 的 `TOOLS`），其中 `dsh_web` 只能还原，不再接受新接入。

## 1.2 运行时视图

```mermaid
flowchart LR
  subgraph APP["YesChoy 进程（Rust 主进程 + WebView）"]
    UI["渲染进程 React<br/>src/kaifan"]
    CMD["Tauri 命令<br/>46 个（lib.rs:244-291）"]
    CORE["接入 / 还原 / 账户 / 目录 / 安装 / 更新"]
    BR["本地转发：7 个监听<br/>127.0.0.1:15728-15735"]
    UI -- "invoke + 事件" --> CMD --> CORE
    CORE -- "启动 / 恢复" --> BR
  end
  HELPER["同一个可执行文件的<br/>credential-helper 子命令"]
  TOOLS["13 个第三方 AI 应用<br/>及其配置文件"]
  UP["上游：中转站或直连厂商"]
  KC["系统钥匙串"]
  GH["GitHub Releases"]
  CORE -- "FileTransaction 写配置" --> TOOLS
  TOOLS -- "读密钥" --> HELPER --> KC
  TOOLS -- "HTTP 请求" --> BR -- "net_route，不重发" --> UP
  CORE -- "net_route" --> UP
  CORE --> KC
  CORE -- "自更新" --> GH
```

要点：

- **一个可执行文件，两种身份。** `main.rs` 在启动 Tauri 之前先拦截 `credential-helper` 和 `gateway-credential-helper` 子命令。第三方应用（Claude Code、Pi、Codex）通过这个子命令向钥匙串要密钥。
- **本地转发跑在应用进程里。** 共用 `local_bridge::LocalBridgeRuntime`，各占一个固定端口。协议转换复用 vendored 的 `proxy/`，只有 `codex_responses_bridge.rs` 和 `claude_chat_bridge.rs` 可以引用它（有测试守着）。
- **所有站点流量走 `net_route`。** 只有在连接尚未建立时才换线路重试，连接建立后绝不重发，因为站点按次计费。更新器单独用 reqwest 0.12。

## 1.3 规模（已核实）

| 范围 | 数字 | 口径 |
|---|---|---|
| Rust 源码 | 75,719 行，102 个文件 | `src-tauri/src`，不含 `lib.rs`、`main.rs`、`app_installation/tests.rs`；由 `tools/module_graph.py` 统计 |
| 其中生产代码 | 47,607 行 | 去掉文件末尾的 `#[cfg(test)] mod tests` |
| 其中 vendored proxy | 14,826 行 | `src-tauri/src/proxy/`，来自 CC Switch commit `06082e18` |
| 顶层模块 | 60 个，生产依赖边 184 条 | 同上 |
| 前端非测试代码 | 18,980 行 | `src`、`connect`、`download` 下的 `.ts/.tsx/.css`，不含 `*.test.*` |
| 提交历史 | 82 个提交 | 仓库从一次压缩快照开始 |

最大的 Rust 文件（总行数 / 生产行数）：

| 文件 | 总行数 | 生产行数 |
|---|---:|---:|
| `tool_activation.rs` | 5678 | 3894 |
| `proxy/providers/transform_codex_chat.rs`（vendored） | 5268 | 2118 |
| `account_v2.rs` | 3993 | 3221 |
| `connection_recovery.rs` | 3527 | 1753 |
| `tool_adapters/dsh_web.rs` | 2723 | 1583 |
| `desktop_app_discovery.rs` | 1929 | 1436 |
| `claude_bridge.rs` | 1745 | 778 |
| `codex_responses_bridge.rs` | 1681 | 519 |
| `tool_adapters/codex_desktop.rs` | 1654 | 803 |
| `oauth_pkce.rs` | 1384 | 1067 |
| `tool_adapters/common.rs` | 1263 | 969 |

最大的前端文件：`kaifan/kaifan.css` 2899 行、`kaifan/Join.tsx` 1692 行、`dev/mockIpc.ts` 780 行、`kaifan/KaifanApp.tsx` 775 行、`kaifan/Stage.tsx` 741 行、`kaifan/Settings.tsx` 677 行、`account/session.ts` 645 行。

## 1.4 后端：按职责归类的模块

后端是一个扁平的模块命名空间：`lib.rs` 下直接挂着 60 个顶层模块，没有按领域分目录（`tool_adapters/`、`app_installation/`、`account_v2/` 除外）。下表按实际职责归类。

| 领域 | 模块 | 说明 |
|---|---|---|
| 组合根 | `lib.rs`、`main.rs` | Builder、插件、state、46 个命令注册、关闭与退出事件 |
| 应用外壳与平台 | `native_shell`、`linux_renderer`、`window_appearance`、`ui_language`、`logging`、`storage`、`legacy`、`data_purge`、`feedback`、`update_channel`、`app_update` | 菜单、托盘、日志、数据目录、旧版迁移、彻底卸载、自更新 |
| 退出与还原协调 | `shutdown_coordinator`、`exit_restore` | 用户退出时还原；更新器重启只停转发、不还原 |
| 网络 | `net_route`、`connectivity`、`connectivity_core` | 跟随系统代理，换线路，不重发 |
| 账户与站点 | `account_v2`（含 `neutral`、`key_session`=`account_key_session.rs`）、`account_finance`、`oauth_pkce`、`station_connect`、`station_connect_exchange`、`station_connect_loopback`、`station_trust`、`station_probe`、`probe_marks`、`service_catalog`、`service_catalog_core` | 登录、会话、余额与用量、站点信任、公告、钱包 |
| 目录与预设 | `model_catalog`、`tool_model_profile`、`provider_presets`、`provider.rs` | 内置加远程模型目录；直连厂商预设是数据表；`provider.rs` 字段必须和上游一致 |
| 接入 | `tool_activation`（含 `tool_activation_key.rs`）、`open_connection`、`tool_credentials`、`claude_login_takeover`、`codex_history_takeover`、`tool_adapters/*` | 接入事务、凭据与 helper CLI、13 个适配器、事务写入 |
| 还原 | `connection_recovery` | 加密基线、明文应急副本、三方合并 |
| 本地转发 | `local_bridge`、`claude_bridge`、`claude_chat_bridge`、`codex_responses_bridge`、`opencode_bridge`、`cline_bridge`、`hermes_bridge`、`openclaw_bridge`、`codex_bridge`、`token_estimate`、`proxy/` | `codex_bridge` 只剩常量时间比较等共享原语；`token_estimate` 为 Claude Desktop 本地估算 token |
| 发现与安装 | `tool_discovery`、`tool_discovery_v2`、`tool_discovery_core`、`tool_selection_core`、`desktop_app_discovery`、`desktop_app_discovery_core`、`windows_cli_locations`、`manual_locations`、`shell_environment`、`config_reveal`、`app_installation/` | 只读扫描、登录 shell 环境变量、下载安装（SHA-256 校验） |
| 疑似残留 | `request_diagnostics` | 文件头说明写入侧已删除，只保留投影类型和清理入口 |

纯逻辑模块用 `_core.rs` 后缀（`tool_discovery_core`、`desktop_app_discovery_core`、`connectivity_core`、`service_catalog_core`、`tool_selection_core`）。这个约定是好的，但只覆盖了发现类模块，接入和还原没有对应的纯逻辑层。

### 适配器层

`tool_adapters/` 下每个应用一个文件，另有 `common.rs`（`FileTransaction`、`atomic_write`、`ensure_safe_target`）、`desktop_lifecycle.rs`、`terminal_launch.rs`、`desktop_launch.rs`。

- 适配器**没有公共 trait**。`tool_activation.rs` 按工具 ID 字符串 `match` 分派。
- 每个适配器自己实现 `prepare*`、`config_error`，以及可选的 `refreshed`、`still_ours`、`resume_if_configured` 和还原钩子。
- 工具 ID 是 `&str`，没有枚举。

## 1.5 前端结构

```
src/
  main.tsx            先 import legacyStorage，再 import kaifan/entry
  kaifan/             全部界面；KaifanApp.tsx 是唯一根组件，没有路由
  account/            站点会话、账户投影、余额用量
  configuration/      接入协议 activation.ts、connections.tsx、launchApi.ts、billing.ts、preview.ts
  installation/ update/ model-profiles/ workbench/ station/ distribution/ diagnostics/ lib/query/
  i18n/               zh/en 两套文案和守卫测试
  dev/mockIpc.ts      浏览器预览用的假 IPC
```

- **领域文件夹不反向依赖界面。** `account/`、`configuration/` 等从不 import `kaifan/`，这是好的。但 `account/` 和 `configuration/` 之间互相 import。
- **界面状态。** 由 `KaifanApp.tsx` 的本地 state 叠放各层：20 个 `useState`、12 个 `useRef`、12 个 effect。阶段由 `stageState.ts` 的纯函数 `deriveStage` 推导。
- **调用原生命令。** 没有统一的客户端层。17 个非测试文件直接 import `@tauri-apps/api/core`，其中 6 个在 `kaifan/` 界面目录里（`Connect.tsx`、`Feedback.tsx`、`Settings.tsx`、`Shutdown.tsx`、`providers.ts`、`useStationLink.ts`）。
- **解码器。** 返回值用手写的严格解码器校验：键数量、`schemaVersion`、`requestId` 回显、`reasonCode` 格式。这些工具函数各模块各写一份，共有 10 个 requestId 生成器、9 个对象判断函数、9 个精确键检查。
- **样式。** 只有一个样式表 `kaifan/kaifan.css`，2899 行。

> **P7 之后，这一节的这几条变了**（上面是研究时的基线）：原生命令只经 `src/ipc/invoke.ts` 一个入口（非测试源码里只有它认得 `@tauri-apps/api/core`），界面组件调 `ipc/desktop.ts` 的具名函数；`account/` 不再 import `configuration/`，线路 ID 在 `account/lineId.ts`，`configuration/preview.ts` 已删；`Join.tsx` 207 行，其余在 `Join*.tsx` 和 `join{Scan,Pricing,Activate}.ts`；`kaifan.css` 只剩 `@import`，样式在 `kaifan/styles/*.css`；`KaifanApp` 里叠放状态在 `kaifan/overlay.ts`。见 [07 · 7.8](07-migration-roadmap.md)。

## 1.6 数据存放在哪里

| 数据 | 位置 | 格式与保护 |
|---|---|---|
| 运行期文件 | `<data_root>/{logs,state,cache}`，`data_root` 通常是 `~/.yeschoy`（`legacy::data_root`） | 普通文件 |
| 加密基线 | `<data_root>/connection-recovery/<tool>.sealed` | AES-256-GCM，AAD 是工具 ID，密钥在钥匙串；密钥丢失时直接失败 |
| 明文应急副本 | `<data_root>/original/<tool>/` | 只有本人可读，附 `如何手动恢复.txt` |
| 设备标识 | `<data_root>/device-id` | 用于令牌名的设备作用域（`tool_activation.rs:1174`） |
| 账户会话 | 钥匙串 `com.yeschoy.desktop.account` | 经 `legacy::{read,write,delete}_secret` 访问，兼容旧服务名 |
| 工具凭据 | 钥匙串 `com.yeschoy.desktop.tool-credential.v2` | 每块 2048 字节分块存储 |
| 第三方配置 | 13 个应用各自的配置文件 | 只能通过 `FileTransaction` 写 |
| 前端偏好 | localStorage `kaifan.*` | 读写都包在 try/catch 里 |

**需要长期兼容的格式。** 改动下面任何一项，都会影响已经装了旧版本的用户：

- `.sealed` 日志的格式和 AAD。
- 钥匙串服务名和分块格式。
- 写进第三方配置的 helper 命令行（例如 `"<exe>" credential-helper claude_code`）。
- 本地转发的端口和路径。
- 站点上的令牌命名规则：令牌名里带两字母的 `token_code` 和设备作用域，靠它找回和吊销令牌。

## 1.7 构建、测试与发布

- **测试。** Rust 测试全部内联在 `#[cfg(test)]` 里（`autotests = false`）；前端用 Vitest，测试和源码放在一起。
- **CI**（`.github/workflows/ci.yml`）。前端跑在 ubuntu 上，原生代码跑在 windows-2025 和 macos-15 上。PR 阶段不在 Linux 上编译原生代码。
- **`scripts/ci/run-rust-tests.py`。** 按完整模块路径点名必须存在的测试，要求被忽略的测试集合与名单完全相等，单线程运行。
- **源码守卫测试。** `exit_restore.rs` 用 `include_str!` 读取 7 个源文件的文本，断言其中出现或不出现特定的函数名和调用。
- **发布。** 走 `release.yml`：Windows 在 Linux 上交叉编译，macOS 签名并公证，Linux 出 AppImage 和 deb。发布构建用 Rust 1.94.0，开发和 CI 用 1.95。
- **`build.rs`。** 只接受两个授权页来源，其他值直接 panic（`build.rs:4-11`）。

## 1.8 现有设计中必须保留的部分

这些设计经过了真实问题的检验，重构时**只能搬家，不能改语义**。

| 设计 | 位置 | 为什么要保留 |
|---|---|---|
| `FileTransaction`：快照、提交前比对、`atomic_write`、逐字节读回、失败时从新到旧回滚 | `tool_adapters/common.rs` | 防止写坏第三方配置；同类项目 cc-switch 正是因为缺少这一层出过数据丢失问题（见 04） |
| `ensure_safe_target`：绝对路径、不许 `..`、祖先不能是符号链接、不超过 2 MiB | 同上 | 防止路径穿越和符号链接攻击 |
| 先写日志再提交；「发布凭据」和「提交文件」之间没有取消点 | `tool_activation.rs` 的接入事务 | 保证任何时刻崩溃都能还原 |
| 加密日志，密钥缺失时直接失败 | `connection_recovery.rs` | 绝不覆盖已有的加密数据 |
| 三方合并，只撤销我们写的、且没被用户改过的键 | 同上 | 尊重用户后来的修改 |
| 钥匙串分块存储，兼容旧服务名迁移 | `tool_credentials.rs`、`legacy.rs` | 绕开 Windows 凭据 2560 字节上限 |
| `ShutdownCoordinator`；更新器退出和用户退出分成两条路 | `shutdown_coordinator.rs`、`lib.rs` | 更新时绝不还原用户设置 |
| `net_route` 不重发；转发不重试、不跟随重定向 | `net_route.rs`、各 bridge | 避免重复计费 |
| vendored proxy 防火墙：sha256 校验，只许两个文件引用 | `proxy/mod.rs` | 上游代码可追溯，可以重新同步 |
| 直连厂商预设是数据表 | `provider_presets.rs` | 新增厂商只加一行 |
| 站点信任门：首次连接必须由用户在应用里确认 | `station_trust.rs`、`station_connect.rs` | 防止网页静默完成登录 |
| 发行渠道只在编译期决定；缺公钥就禁用更新 | `update_channel.rs`、`build.rs` | 出错即关闭 |
| 前端：纯函数 `deriveStage`；严格解码器回显 `requestId`；纯逻辑辅助模块 `cardInfo.ts`、`joinOutcome.ts`；i18n 守卫测试 | `src/` | 界面状态可测，契约不会悄悄漂移 |
| CLI 子命令在 Tauri 启动前处理 | `main.rs` | 第三方应用调用 helper 时不会拉起窗口 |
