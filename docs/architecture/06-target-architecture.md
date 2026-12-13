# 06 目标架构（推荐方案）

> 状态：**提案**。本文件描述终态设计，不描述现状（现状见 [01](01-current-architecture.md)）。从这里怎么走到，见 [07](07-migration-roadmap.md)。

## 6.1 方案与论证

**单 crate 模块化单体，以工具注册表为脊柱；接入编排改为「显式计划 + 补偿步骤」；还原规则跟着适配器走（所有权即数据）；本地转发共用一条请求管线；IPC 与工具清单用 golden 文件钉住；vendored proxy 拆成唯一一个新 crate（P2 实测后推迟，见 6.12）。**

对照 [03](03-problems-and-tech-debt.md) 的三条根因：

| 根因（03 · 3.4） | 本方案的回答 | 章节 |
|---|---|---|
| 工具知识散落（S1） | 封闭枚举 + 常量描述表，6 份列表全部派生 | 6.3 |
| 通用函数放错位置（S5） | 分层 + 依赖白名单 + 导入扫描测试 | 6.2 |
| 守卫守的是代码文本（S10） | 先写行为测试，再删文本守卫 | 6.11 |

对结构债的其余回应：S2 接入编排→6.5，S3 适配器契约→6.4，S4 还原耦合→6.6，S6 转发重复→6.7，S7 站点渗入→6.8，S8 IPC 契约→6.9，S9 前端→6.10。为什么不是别的方案，见 [05](05-candidate-architectures.md)。

## 6.2 目标模块布局与依赖规则

```
src-tauri/
  Cargo.toml            # 原计划在这里定义 workspace（PR-2.4 推迟，见 6.12）
  Cargo.lock            # 位置不变
  crates/
    yeschoy-proxy/      # 原计划的 vendored 协议转换 crate；推迟，今天仍在 src/proxy/
  src/
    platform/           # 平台原语：只依赖标准库和外部 crate
    net/                # 线路与 HTTP
    catalog/            # 模型目录与厂商预设
    tools/              # 注册表 + 适配器 + 发现 + 凭据
    recovery/           # 加密日志 + 三方合并 + 格式编解码
    station/            # 账户、站点连接、信任、计费
    bridges/            # 本地转发运行时与管线
    activation/         # 接入用例：计划、执行、连接管理
    install/            # 下载安装与手动位置
    ipc/                # 命令薄包装（Tauri 入口）
    app/                # 组合根：Builder、事件、退出协调、卸载、更新
    lib.rs / main.rs    # 不变
```

**依赖白名单**（P2 起以 `scripts/ci/check_module_boundaries.py` 里的 `LAYERS`、`ALLOWED`、`EXCEPTIONS` 为准，下表是它的摘要；层由下往上排）：

| 层 | 可以依赖 |
|---|---|
| registry（`tool_registry`） | 无 |
| platform | registry |
| net | registry、platform |
| catalog | registry、platform、net |
| proxy（vendored，`proxy`、`provider`） | 无；只有两个桥接文件可以引用（测试守着）。拆 crate 推迟，见 6.12 |
| station | registry、platform、net、catalog |
| credentials（`tool_credentials`） | registry、platform；station 只许 `station_origin::connect_origin_is_acceptable` |
| bridges | registry、platform、net、catalog、proxy、credentials；station 只许 `upstream_auth`（唯一例外，见 6.8；P5 已落地，`check_module_boundaries.py` 的 `EXCEPTIONS`） |
| tools | registry、platform、net、catalog、credentials、bridges |
| recovery | registry、platform、catalog、credentials、bridges、tools |
| install | registry、platform、net、catalog、station、credentials、tools |
| activation | 除 app 以外的所有层 |
| app | 所有层；`lib.rs`、`main.rs` 是组合根，不在表里 |

**P2 实测后对研究阶段草案的修订**（证据是逐条引用统计，脚本可复现）：

- **适配器在转发之上，不是反过来。** 草案让 bridges 依赖 tools、禁止 tools 依赖 bridges。代码正好相反：适配器负责起停自己的转发、把转发地址写进应用配置，`tool_adapters → *_bridge` 有 29 处引用；反方向只有 3 处（`local_bridge` 用 `AdapterFailure`、`codex_responses_bridge` 用 `CodexTransport`）。照草案拆，要先把转发的起停搬出适配器，那是 P3 的 PR-3.3；照实际方向拆，只需挪走这 3 处。
- **凭据单独一层，在转发之下。** 转发要读 `ToolCredential`，而凭据只依赖钥匙串和站点地址规则。
- **注册表单独一层，谁都能用。** 草案只给 recovery 开了口子；实际上 station 的登出清理、activation、`exit_restore` 都在读它，而它不引用任何模块。
- **几个模块的归属按实际用途改了**：`shutdown_coordinator` 归 platform（不依赖任何模块，是全进程的退出闸门，station 和 activation 都要问它）；`exit_restore` 归 activation（只依赖注册表，被接入流程调用）；`shell_environment` 归 tools（只有适配器和发现在用，而且它要知道各应用的环境变量名）；`connectivity(+_core)` 归 station（它读账户状态）。
- **转发和还原可以依赖 catalog**：转发要按型号档案改写请求，还原要认出我们写过的厂商地址。**install 可以依赖 station**：装应用前要校验登录会话。

**PR-2.1 挪了什么、放到哪**（违规 12 → 2，最大模块环 31 → 14）：

| 挪走的东西 | 原来在 | 现在在 | 修掉的违规 |
|---|---|---|---|
| `user_home`、`without_long_path_prefix`、`open_system_browser` | `tool_adapters`、`tool_credentials`、`account_v2` | 新的 `platform.rs`（platform 层，不依赖任何模块） | `legacy`、`storage`、`model_catalog` → tools；`legacy` → credentials；`provider_presets` → station |
| `connect_origin_is_acceptable`、`station_host_is_refused` | `station_connect` | 新的 `station_origin.rs`（station 层，不依赖任何模块）；凭据层的例外改指向它 | 无（原本是例外），但 `station_probe` 因此退出站点环 |
| `tool_for_token_name`（加 `TOKEN_NAME_PREFIX`，铸密钥名也改用它） | `tool_activation` | `tool_registry`，和 `cli_tool_for` 一样是表的反查 | `account_finance` → activation |
| `ModelBinding`、`activation_line_id_is_valid` | `tool_activation` | `account_v2`，和线路 id 的编解码放在一起，没有另建模块 | `app_installation` → activation |
| `CodexTransport` | `tool_adapters::codex_desktop` | `tool_credentials`：它是凭据里 `codex_transport` 字段的取值，凭据校验也改用这个枚举 | `codex_responses_bridge` → tools |
| `local_bridge` 返回的错误 | `AdapterFailure` | `local_bridge::BridgeFailure`，适配器用 `From` 换成 `AdapterFailure`，界面看到的原因码不变 | `local_bridge` → tools |
| 客户端自装命令行工具的目录 | `app_installation::cli` | `storage`（数据目录的布局本来就归它管）：`OWN_CLI_TOOLS`、`cli_tools_dir`、`own_cli_directories` | `tool_discovery` → install |

没挪的：`account_v2::shared_http_client`。调用方全在 station 层，不构成违规；挪走也拆不掉 `station_connect_exchange → account_v2` 这条边（它还要 `StationConnectAuthBundle`）。

**PR-2.2、PR-2.3 之后**：违规 0、层间环 0，层内环 4 → 2，最大模块环 14 → 5（`module_graph.py`：215 条边）。四处改动：

| 改了什么 | 原来 | 现在 | 拆掉的边 |
|---|---|---|---|
| `refresh_model_catalog_v1` 命令 | `model_catalog` 里，换上新目录后直接调 `connection_recovery::refresh_model_profiles` | 命令挪到 `lib.rs`：先 `model_catalog::refresh`，`installed()` 为真才改写已接应用，和启动时那一遍在同一处 | `model_catalog → connection_recovery`（违规） |
| 启动时换上缓存的型号目录 | `tool_model_profile` 第一次查表时回头调 `model_catalog::initial()` 读盘 | `lib.rs::run()` 开日志后调 `model_catalog::adopt_cached()`；`tool_model_profile` 从编进程序的那份起步，自己不读盘 | `tool_model_profile → model_catalog`（层内环） |
| `set_ui_language_v1` 命令 | `ui_language` 里，顺带调 `native_shell::refresh_menu` | `native_shell` 里；`ui_language` 只记住值 | `ui_language → native_shell`（违规） |
| `validate_settings`（配置还是不是这份凭据该有的样子） | `open_connection`，`tool_activation` 的连接列表也调它 | `tool_adapters`，两边都往下调 | `tool_activation → open_connection`（层内环） |

和研究阶段计划的出入：PR-2.2 原计划把编排放进 activation 用例，实际放进了组合根，因为启动时的同一步本来就在 `lib.rs`，放进 `tool_activation` 还会让最大的文件更大；`connection_recovery` 的函数名没改。PR-2.3 原计划把 `open_connection` 并入 activation，实际只挪了一个函数，环就没了。

说明：

- **唯一例外**：`bridges → station::upstream_auth`。**P5 已落地（08b260a）**：`upstream_auth.rs` 是 station 层的顶层模块，薄转调 `account_v2::app_token::{attach, is_reserved}`；五座桥（`claude_bridge`、`claude_chat_bridge`、`codex_responses_bridge`、`opencode_bridge`、`local_bridge`）都只经它贴站点设备凭据，不再 import `account_v2`。检查脚本里例外收窄为 `("bridges", "station"): ("upstream_auth",)`；把桥改回直调 `account_v2` 会得到 violations=1。P6 才移除这个例外。
- **禁边举例**（研究时都存在）：platform → tools（`legacy`、`storage` 借用 `tool_adapters::user_home`）、station → activation（`account_finance` 借用 `tool_for_token_name`）、catalog → recovery（`model_catalog` 直接调还原）、bridges → tools 的适配器内部。catalog → recovery 在 PR-2.2 修掉，其余在 PR-2.1。
- `native_shell ↔ ui_language` 这个 2 模块环的解法：`ui_language` 归 platform，`native_shell` 归 app，命令挪进 `native_shell`（PR-2.3）。
- 还剩的两个层内环在脚本里点名：station 层的 `account_v2`/`station_connect`/`station_connect_exchange`/`station_trust`（站点连接和账户会话互相要对方的类型，P6 站点边界再拆），tools 层的 `desktop_app_discovery`/`manual_locations`/`shell_environment`/`tool_adapters`/`tool_discovery`（检测、手动位置和适配器互相借函数，P3 的 PR-3.3 收分派时一起看）。

**目录暂不落地。** P2 决定文件原地不动：模块归层只记在检查脚本里，按层检查依赖方向。搬目录会改动几乎所有文件的路径和 `crate::` 引用、打断 git blame、让在途分支大量冲突，而拆环要的只是依赖方向。真要拆 crate（6.13 的触发条件）时再按层搬。下表是研究阶段的去处草案，和脚本有出入时以脚本为准。

**现模块 → 去处**（提案；阶段内可微调，但 11 个顶层域不变）：

| 现模块 | 去处 |
|---|---|
| `platform`（PR-2.1 新建）、`legacy`、`storage`、`logging`、`ui_language`、`shell_environment`、`window_appearance`、`linux_renderer`、`tool_adapters::common`（FileTransaction/atomic_write/ensure_safe_target 部分） | `platform/` |
| `net_route`、`connectivity(+_core)` | `net/` |
| `model_catalog`、`tool_model_profile`、`provider_presets`、`provider.rs` | `catalog/` |
| `tool_adapters/*`、`tool_credentials`、`tool_discovery*`、`tool_selection_core`、`desktop_app_discovery*`、`windows_cli_locations`、`manual_locations`、`config_reveal`、新增 `registry.rs` | `tools/` |
| `connection_recovery`（引擎与格式部分） | `recovery/` |
| `account_v2(含 neutral)`、`account_key_session`、`account_finance`、`oauth_pkce`、`station_connect*`、`station_origin`（PR-2.1 新建）、`station_trust`、`station_probe`、`probe_marks`、`service_catalog(+_core)`、`request_diagnostics`（若保留） | `station/` |
| `local_bridge`、各 `*_bridge`、`token_estimate`、`codex_bridge`（常量时间比较） | `bridges/` |
| `tool_activation`（拆分）、`tool_activation_key`、`open_connection`、`claude_login_takeover`、`codex_history_takeover` | `activation/` |
| `app_installation/` | `install/` |
| 各模块里的 `#[tauri::command]` | `ipc/` 薄包装，调领域函数 |
| `shutdown_coordinator`、`exit_restore`、`data_purge`、`app_update`、`native_shell`、`feedback`（处理器）、`update_channel` | `app/` |

**守卫**：`scripts/ci/check_module_boundaries.py`（P2 落地，`run-rust-tests.py` 最先调用它，不用编译、不到一秒）。它解析 `src-tauri/src` 下每个文件生产代码里的 `crate::` 引用（展开嵌套的 `use` 分组，注释、字符串和 `#[cfg(test)]` 条目不算），按上表判定。迁移期的棘轮是 `KNOWN_VIOLATIONS`：现存违规逐条点名，新增的失败，修掉了还留在名单里的也失败（PR-2.3 之后名单为空）；层内环同样逐个点名（`INTRA_LAYER_CYCLES`，现在 2 个）。新顶层模块不登记归属也失败。分层表和检查在同一个文件里，改分层必须改脚本。

## 6.3 工具注册表

```rust
// tools/registry.rs —— 唯一事实来源
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolId {
    ClaudeCode, ClaudeDesktop, CodexDesktop, Pi, Opencode,
    DshWeb, Workbuddy, DshDesktop, Cline, Hermes, Openclaw, Cursorpp, Zcode,
}

pub(crate) struct ToolSpec {
    pub(crate) id: ToolId,
    pub(crate) slug: &'static str,          // IPC 与磁盘上的字符串，如 "claude_code"
    pub(crate) display_name: &'static str, // 展示名，如 "Claude Code"
    pub(crate) token_code: &'static str,   // 两字母令牌代码，接入时铸令牌用
    pub(crate) accepts_new: bool,          // dsh_web = false：只还原，不接新
    pub(crate) helper_served: bool,        // credential-helper 是否给这个工具发密钥（D7 收窄后）
    pub(crate) bridge: Option<BridgeBinding>, // 端口、路径、协议选择
    pub(crate) discovery: DiscoverySpec,   // 合并 tool_discovery_core::TOOL_SPECS 与 3 处 macOS bundle id
    pub(crate) adapter: AdapterKind,       // 分派到适配器（见 6.4）
}

pub(crate) const TOOLS: [ToolSpec; 13] = [ /* 一行一个工具 */ ];

impl ToolId {
    // 关联常量取规格：cc-switch 的做法，编译器保证穷尽，写不了 `_ =>`
    pub(crate) const fn spec(self) -> &'static ToolSpec;
}
```

**P1 实际落地的样子**：

- 文件是 `src-tauri/src/tool_registry.rs`，不是 `tools/registry.rs`。目录布局等 P2 再动，P1 不挪文件。
- 字段是 `id`、`slug`、`display_name`、`surface`、`install`、`token_code`、`token_label`、`accepts_new`、`helper_served`，共 9 个。
- `install: Install` 取代了设计稿里的 `discovery`：`Cli { executable }`、`Desktop { macos_bundle_id }`、`ConfigFolder` 三种形态。可执行文件名、bundle id、「找到的是文件还是目录才算能接」都从它派生。`tool_discovery_core::TOOL_SPECS` 没有合并进来，它服务的命令在 IPC golden 里是豁免状态。
- `bridge`、`adapter` 两个字段没有加。端口和路径今天各自只在一个转发模块里出现，不算重复点，P5 统一管线时再看；适配器分派归 P3 的 PR-3.3。
- 加了设计稿里没有的 `surface`、`token_label`：前者是扫描结果里的说明文字，后者是新密钥名里的应用名，原来都在 `TARGETS` 或 `tool_activation` 里各写一份。
- `TOOLS` 的第 i 行必须是第 i 个变体，由编译期断言保证；`ToolId::ALL`、`SLUGS` 由它在编译期算出来。

**派生关系**（今天手写的 6 份 13 项列表全部消灭，改为派生或直接用方法）：

| 今天的列表 | 去处 |
|---|---|
| `tool_adapters::TARGETS`（`mod.rs:78`） | `TOOLS.map(spec => (slug, display_name, …))` |
| `tool_activation::CONNECTION_TOOLS`（`:3300`） | `TOOLS` 的 slug 迭代 + `accepts_new` 门禁 |
| `tool_credentials::ALLOWED_TOOLS`（`:7`） | `ToolId::ALL` / `TOOLS` 判断 |
| `connection_recovery::allowed()`（`:149`） | 同上 |
| `exit_restore::TOOLS`（`:65`） | 同上 |
| `account_v2.rs:2818` 的清理循环 | 挪进 `activation/` 的退出用例，迭代 `TOOLS` |

P1 的实际处理：`TARGETS`、`CONNECTION_TOOLS`、`ALLOWED_TOOLS` 删除；`allowed()` 改成 `ToolId::from_slug(tool).is_some()`；`exit_restore::TOOLS` 直接等于 `tool_registry::SLUGS`；`account_v2` 的清理循环原地改为迭代 `SLUGS`，没有挪进 `activation/`（那个目录 P3 才有）。

`helper_serves`（`tool_credentials.rs:128`）改为读 `helper_served` 标志；`tool_for_token_name`、`token_code`、`token_label` 全部从 spec 取。

**golden 对齐**（cc-switch 的做法，不引入代码生成框架）：

- Rust 测试把 `TOOLS` 序列化成 JSON，和 `contracts/tool-registry.golden.json` 逐项比对；不一致即失败，附再生成命令。
- 前端 Vitest 读同一份 JSON，断言 `ACTIVATION_TOOL_IDS` 与 `WORKBENCH_APPS` 与之完全一致。前端列表仍手写（不生成代码），但对齐由测试强制，两边任何一边漂移都会红。
- Rust 和 TS 的型号查找分歧（大小写处理）顺带收敛：查找函数两侧对同一份测试向量表跑测试。P1 落地为 `contracts/model-lookup.vectors.json`，Rust（`tool_model_profile` 的测试）和 TS（`src/model-profiles/lookupVectors.test.ts`）都跑它。当时没有改代码去对齐，而是逐条写进向量（`rust`/`ts` 两个答案加 `why`）。之后 Q10 的处理：档位后缀的大小写已对齐，只剩 Claude 官方写法这一类有意的分歧，见 [10](10-open-questions.md) Q10。

**为什么不用 `inventory`/`linkme` 链接期注册**：注册不透明、离线构建更脆弱、枚举穷尽性检查反而没了（见 04 · 4.2 的分派结论）。

## 6.4 适配器契约

> **P4 落地后的修正**：下面的代码块是研究阶段的设计。`ownership` 必需项和 `Restorable`/`Refreshable` 两个可选 trait 没有照做，换成了 `tool_adapters/recovery.rs` 的 `ToolRecovery`（没有必需方法，14 个方法都有默认实现，按 `ToolId` 穷尽匹配的 `rules()` 分派）。理由见 [ADR-0005](adr/0005-adapter-contract-and-ownership.md) 的补记和 6.6。`prepare` 的统一签名、`Resumable` 合并 7 份 `resume_if_configured` 等其余部分仍是目标，07 里归属各自的 PR。

```rust
// tools/adapters/mod.rs —— 小 trait（new-api 的教训：必需面越小越好）
pub(crate) trait ToolAdapter: Send + Sync {
    const ID: ToolId;                                                  // 必需 1：身份
    fn prepare(&self, ctx: &PrepareCtx) -> Result<Prepared, AdapterFailure>;  // 必需 2：写配置
    fn ownership(&self) -> &'static Ownership;                         // 必需 3：我们拥有什么（见 6.6）
}

// 可选能力：各自独立的小 trait，默认实现共享骨架，工具只填差异
pub(crate) trait Resumable  { fn resume_if_configured(&self, …) -> …; }   // 今天 7 份拷贝
pub(crate) trait Refreshable { fn refreshed(&self, …) -> …; }
pub(crate) trait Restorable { fn restore(&self, ctx: &RestoreCtx) -> RestoreOutcome; }  // 见 6.6
pub(crate) trait TakesOverLogin { …; }   // 仅 claude_code / codex_desktop

pub(crate) fn adapter(id: ToolId) -> &'static dyn ToolAdapter;  // 常量表分派
```

- `PrepareCtx` 统一 `prepare` 的三种签名风格；适配器仍尽量是纯函数（`existing: Option<&[u8]>` + `home: &Path`），测试不碰真实 HOME 的约定不变。
- 12 份相同的 `config_error` 合并进 `common`；9 份 `ycg-` 格式检查（如 `opencode.rs:187`）合并进 `tool_credentials` 的一个 helper。
- **纪律**：出现第 4 个必需项（常量或方法）之前必须先写 ADR。LiteLLM 的 36 钩子基类就是这样长出来的。
- `ToolSpec` 同理：新增字段必须对应一个已经存在的重复点，否则不加。

## 6.5 接入编排：具名阶段与统一收回

> 本节最初写的是「纯函数 `build_plan` + 执行器逆序 undo」。P3 落地前改定为下面这套更轻的结构，理由见 [ADR-0006](adr/0006-activation-plan-and-compensation.md) 的补记：步骤之间要传的东西（leases、日志、凭据、安装、取消信号）很杂，闭包步骤对象得为此发明一整套上下文类型，换来的只是「顺序能打印出来」——而顺序在一条从上往下的主线函数里同样读得出来。下面的内容是已落地的现状（P3，07 · 7.4）。

`configure_desktop_tool_v2` 只剩约 35 行包装器（校验请求、登记取消句柄、组装 `Runtimes`）；事务本体在 `tool_activation/configure.rs`：

- `run → attempt` 一条主线：准入（拿锁、`finish_interrupted` 先处理上次没做完的接入）→ `authenticate`（会话、型号、旧凭据快照）→ `stage`（`mint_tokens` 铸令牌、prepare、`begin_journal` 记 pending 日志、`take_over_existing` 接管登录态与 Codex 历史）→ `apply`（`publish` 提交、`start_local_adapter` 起转发、重开应用、finish 日志）→ `deliver`（打开应用、后台退旧令牌）。
- 收回只有一个实现：`Footprint` 边做边记，提交前停下走 `Footprint::discard`，提交后失败走 `roll_back`（先还原文件、Codex 历史、凭据、登录态、转发）再汇到同一个 `Footprint::release`——删本次铸的令牌，**最后**撤日志。`delete_created_tokens` 只有这一个调用点。
- 三条不变量由类型和签名保证，不靠文本守卫：
  1. `publish` 必须传入 pending 日志的 `Record`：拿不到日志就调不了它（先记日志再写文件）。
  2. `publish` 是同步函数：发布凭据到提交文件之间没有 `await`，不存在取消点。
  3. 提交后还原失败是 fail-closed：停在那一步，令牌与 pending 日志保留，`finish_interrupted` 会在下一次接入先处理它，用户也能点「还原」重试。
- 可测性：需要 Tauri handle、钥匙串、真网络的部分留在阶段函数里；判定与收回抽成可注入的函数——`mint_tokens`、`surviving_bindings`、`needs_claude_login_consent`、`Footprint::discard/release`——用 `FakeTokens` 和临时目录 `Store::at` 直接测。
- IPC 名称与语义不变，前端无感；`FileTransaction` 继续保单文件原子性（快照、CAS、原子写、读回、回滚），编排保跨步骤的顺序、取消点和收回。

## 6.6 还原：引擎问适配器

> 本节最初写的是「所有权即数据」：每个适配器声明 `Ownership { files, keys, residue }`，搬进各自的 `restore.rs`，配一条「`prepare` 写的 ⊆ 声明的键」守卫。P4 动手前改道，理由见 [ADR-0005](adr/0005-adapter-contract-and-ownership.md)：声明和 `prepare` 是两份要同步的清单，声明过宽或过窄测试都不红（本节 6.15 第 2 条自己提过）。下面是已落地的现状（P4，07 · 7.5）。

```rust
// tool_adapters/recovery.rs —— 没有必需方法，默认实现 = 「这个应用没有这回事」
pub(crate) trait ToolRecovery {
    fn still_ours(&self, path, ours, now) -> Option<bool>;     // 认文件：还是不是接入时写的样子
    fn restore_whole(&self, path, before, ours, now) -> …;      // 还原：整份文件应用自己还
    fn forget_touch(&self, path, ours, now: &mut Value);        //       合并前：抹掉应用自己顺手改的
    fn settle(&self, merge: &Merge, restored, preserved);       //       合并后：重排、补默认值的收尾
    fn without_imported_copy(&self, path, bytes) -> …;          //       没有接入前记录时去掉被应用导入的副本
    fn legacy_clean(&self, legacy: &Legacy, value) -> …;        // 旧接入：只拿走确认是我们写的
    fn legacy_claims_mode / outdated_gateway / …                //       以及旧端点判断
    fn refreshed(&self, path, bytes) -> Option<Vec<u8>>;        // 跟着更新：型号目录换了重写
    fn followed(&self, path, bytes, current, quote) -> …;       //       取密钥命令的位置换了
    fn keeps_rollback_checkpoint / file_set_may_move / lock_for_restore / may_have_been_moved_away   // 流程开关
}
pub(crate) fn rules(tool: ToolId) -> &'static dyn ToolRecovery;  // 按 ToolId 穷尽匹配，没有 `_ =>`
```

- 还原钩子**拿到工具 ID**：`restore_bytes(tool, file, current)` 带 `tool`，引擎经 `rules(tool)` 分派，不再嗅探文件内容（S4）。
- 工具专属规则**就地**放进各适配器文件里的 `impl ToolRecovery`，不另建 `restore.rs`；加密日志（`connection_recovery.rs`，生产 773 行）、三方合并与格式编解码（`connection_recovery/merge.rs`）、跟随更新（`connection_recovery/follow.rs`）留在引擎，生产代码里没有应用名或 slug。
- 旧版残留常量（`"野菜API"` 等）归适配器的具名常量（`workbuddy::VENDOR`、`cursorpp::VENDOR`、`claude_desktop::PROFILE_NAME`），旧值就在认旧值的 `legacy_clean` 旁边，**不做**集中的 `residue` 清单（第二份清单可漂移）。
- **守卫**：往返守卫 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 让 13 个应用真走 `prepare_catalog → begin → commit → finish → restore_files`，逐字节还原、用户在我们之后加的东西保留；`every_tool_tells_its_own_files_from_changed_ones` 守 `still_ours` 三态（我们写的 / 用户改过的 / 别人的）。它们测真实写入，不依赖任何声明。
- 多文件还原：journal 每个工具**已经**是一条记录（`Record.files`）覆盖本次全部文件，`finish`/`remove` 时一次了结。还原先给每个文件定好计划再动手（任何一份文档不合法就一个字都不改），然后逐个写，每个都先核对「没被外部改过」再写后读回；写到一半失败，记录还在，重试是幂等的（`pending_switch_recovers_files_written_before_or_after_crash` 连还原两次）。**不做**「新版本号的多文件条目」：没有它要解决的缺口，却要冒旧版本读不了新条目的险（08 · R4）。
- JSONC/YAML 写回丢注释的问题**不在本轮解决**（现状如此，不回归即可），记入 10 的长期问题。

## 6.7 本地转发：一条管线

```
请求 → 鉴权（本地令牌，常量时间比较 codex_bridge::secure_equal）
     → 型号范围检查
     → attach 上游鉴权（station::upstream_auth 窄接口）
     → 协议转换（vendored proxy / claude_chat 桥 / 直通）
     → net_route 发送（不重发、不跟随重定向）
     → 回写响应 + 验证事件
```

- **P5 实际做法**：共享步骤放在 `local_bridge/pipeline.rs`（`read_body`、`credential_for`、`add_session_mark`、`post_upstream`、`relay`、`verified`，加上 `app_headers`/`with_app_headers`/`session_mark`/`locally_authorized`），三座桥各自的函数只剩协议自己的部分。没有建 `bridges/pipeline.rs`（不搬目录），也没有让 `ToolSpec.bridge` 驱动管线参数：三座桥的差异（监听路径、令牌来源、协议转换、鉴权松紧、错误体形状）是各协议的事，写在各桥里比塞进一张参数表直观。协议转换、各桥的错误体形状、Codex 多认一把受限中转 key、Claude Desktop 的头白名单、Claude 的超限重试一次，都**没有**并进管线。
- `/v1/models` 也过鉴权（D9）：Claude 桥已改（3847f00），**真机验证没做**，见 03 · D9、08 · R3。
- 「桥起来了」和「收到过一次成功请求」两级验证事件的语义全桥一致：只在 `pipeline::verified` 一处发，站点成功回答后才发。
- ~~转发运行时归属统一为 Tauri `State`（去掉 `OnceLock` 全局双轨）~~：评估后**不做**，理由见 07 · 7.6 和 10 · Q11。
- `bridges → tools` 只允许碰注册表数据（令牌校验要用 `ToolCredential`），不允许调适配器内部（今天的 `local_bridge.rs:26-28` 只取 `AdapterFailure` 类型，照此收敛）。

## 6.8 站点边界（P6，可选）

现状：没有站点抽象，只有请求级的 `TokenApi`（`tool_activation.rs:1399`）和测试替身 `FakeTokens`；`neutral.rs` 把 desktop-connect-v1 翻译成 New API 形状；`key_session` 是 `account_v2` 的子模块；桥接用 `account_v2::app_token`。

**P5 做的两步低风险准备**（不做完整解耦）：

1. `app_token` 相关函数收进 `upstream_auth` 一个窄模块，桥接只 import 它（对应 6.2 的唯一例外）。**已做（PR-5.3，08b260a）。**
2. `neutral` 的翻译表加契约测试（输入输出 fixture），把 desktop-connect-v1 契约钉住。

**P6 终态**（仅当 [10](10-open-questions.md) 的 Q2 出现第二类站点或纯直连版时才做）：

```rust
pub(crate) trait StationTokens { /* mint / revoke / list：TokenApi 泛化 */ }
pub(crate) trait StationSession { /* 会话快照、bootstrap、公告、钱包 */ }
// key_session 与授权登录实现同一个 Session trait；
// activation 只依赖这两个 trait，不知道 account_v2 的存在。
```

在此之前**不做**：不提前抽 trait、不搬 `key_session`。没有第二个实现之前，trait 是纯成本（也是 6.15 自我批判的第 6 条）。

## 6.9 IPC 契约层

- **Rust 侧**：`contracts/ipc-commands.golden.json` 记录注册命令清单（名称 + 一行职责 + 状态）。cargo 测试从 `lib.rs` 的 `generate_handler!` 侧断言与 golden 完全一致（防止注册了没写进 golden，或 golden 里删了没注册的）。
- **前端侧**：新增 `src/ipc/`，每个命令组一个客户端模块。全前端**只剩一份** requestId 生成器、一份对象谓词库、一份精确键检查、一个 `reasonCode` 正则。`kaifan/` 界面组件不再直接 `import "@tauri-apps/api/core"`（今天有 6 个文件直接调用，见 01 · 1.5）。**已做（PR-7.1，030bc92）**：`ipc/invoke.ts` 是全前端唯一认得原生 core 的文件，`ipc/desktop.ts` 收界面组件直接用的 9 个命令；领域模块各带解码器、命令名留在各自 api 文件里，没有再起「每个命令一个客户端」那一层。
- **mockIpc 对齐**：缺 stub 的被调用命令 = 测试失败；从未被调用却 stub 了的 = 显式豁免名单，否则失败。golden 的「状态」字段承载豁免和理由。
- **12 个注册但从未调用的命令**在 P0 盘点后逐个处置：删（如被 `scan_tools_read_only_v2` 取代的旧扫描命令），或在 golden 里写明保留理由（如 `station_trust_state_v1` 可能是 API 完整性）。处置记录进 [ADR-0004](adr/0004-ipc-contract-fixtures.md) 附录。
- **不引入 tauri-specta / ts-rs**（理由见 [ADR-0004](adr/0004-ipc-contract-fixtures.md)：rc 版本与 `--locked --offline` 策略冲突；手写解码器承担着 `requestId` 回显、`reasonCode` 语义、`deny_unknown_fields` 对齐这些代码生成覆盖不了的运行时校验）。ts-rs 作为后续可选项记录在 10 · Q7。

## 6.10 前端结构

- `src/ipc/`（见 6.9）是唯一新增目录；领域文件夹（`account/`、`configuration/` 等）保留现有名字，不搞 FSD 式改名。**已做（PR-7.1，030bc92）。**
- `KaifanApp.tsx`：20 个 `useState`、12 个 `useRef`、12 个 effect 归拢为**一个 `useReducer`**（层叠语义不变：phase、panel、overlay 的互斥与叠加规则写进 reducer）；`deriveStage` 仍是唯一阶段投影。不引入 XState/Redux/Zustand。**实际只做了叠放那一部分（PR-7.2c，5764b03）**：连接站点、名片、三个面板、接入、登场、登场没打开成的记号这六个状态有「必须一起变」的规矩，归进 `kaifan/overlay.ts` 的纯 reducer，规矩写在里面并有直接的测试；`phase`（开机、首页两态，由开机动画放完触发）作为参数传给 `coverage()`，没进 reducer。其余 14 个 `useState` 和 12 个 ref、12 个 effect 是各管各的数据和计时，彼此没有这类规矩，并进一个 reducer 只是换写法，还要动那些靠 ref 防重入的 effect 时序，没做。
- `Join.tsx`（1692 行）拆三块：`joinScan`、`joinPricing`、`joinActivate` 三个 hook + 一个薄编排组件。**DOM 结构与 `data-testid` 不动**——现有测试和它们解耦的依据都在查询选择器上。**实际是三个 hook 加六个子组件**（PR-7.2a，f605d48）：`joinScan.ts`、`joinPricing.ts`、`joinActivate.ts`，子组件 `JoinPick`、`JoinApps`、`JoinAlong`、`JoinNotes`、`JoinFooter`、`JoinWork`；`Join.tsx` 剩 207 行。只拆 hook 的话 JSX 仍有 800 多行，所以组件也拆了。
- `account ↔ configuration` 环定方向：`configuration` 可以 import `account`（接入协议消费会话），反向禁止。**已做（PR-7.2b，bea6523）**：线路 ID 类型归 `account/lineId.ts`，`src/importDirection.test.ts` 守这条方向；死代码 `configuration/preview.ts` 顺手删了。
- CSS：`kaifan.css`（2899 行）拆成 `base / layout / components` 三份，类名一个不改；新增「全局类名 ≤ 3 字符」的棘轮（现存 88 个只减不增）。类名是测试的查询依据，改名是行为变更，不做。**实际按屏拆成 7 份、没按类型拆**（PR-7.3，9aeb4e4）：规则靠先后顺序覆盖，按类型重排会改层叠。`kaifan.css` 只剩按原顺序排的 `@import`，`kaifan/styles/{base,home,connect,join,ledger,settings,chrome}.css`，构建产物与拆前逐字节相同；棘轮在 `cssClassNames.test.ts`，基线实测 87 个。
- `dev/mockIpc.ts` 与 golden 对齐（6.9）；uxaudit 场景保持可用。

## 6.11 测试与守卫策略

**总原则：任何要删的文本守卫，先有对应的行为测试进 CI。** 顺序是「先加新的，再删旧的」，永远不出现空窗。

| 现守卫 | 替代 | 时机 |
|---|---|---|
| `run-rust-tests.py` 按完整模块路径点名测试 | 改按**唯一测试函数名**点名（脚本断言名单内无重名）；模块怎么搬都不红 CI | P0（PR-0.5） |
| `exit_restore.rs` G1–G5（退出接线断言 + 退出路径文件的逐字节清单） | **保留，但去邻接**（P3 落地时实测修正：这组守卫守的是退出接线，不是接入顺序）。接线断言只锚定单个函数体：`function_body` 按括号配对截取 `drain_desktop_runtimes`（不调 `restore_connection`）和 `quit_for_exit_restore`（只走 `blocking_normal_quit`），加上两条整文件存在性断言（更新器不碰 `begin_user_shutdown`、关窗路径传 `true`）。逐字节清单扩到 12 个文件，继续让「旧测试二进制冒充新代码」失败 | 已完成（P3） |
| `terminal_launch.rs` G6（函数相邻性断言） | 已删，换成 `handoff` 整表的行为测试：逐个工具断言打开入口走 `open_configured_adapter` 的统一分派 | 已完成（P3） |
| `proxy::tests::vendored_files_are_unmodified`（sha256 清单） | **保留**原样，留在 `src/proxy/mod.rs`（crate 拆分推迟） | — |
| `only_the_bridges_reach_into_the_vendored_code` | **保留**原样。即使将来拆 crate，编译器也只管得到 crate 级的依赖，「只许两个文件」仍要靠它 | — |
| `contracts/desktop-bootstrap/*.json` 的 `include_str!` fixtures | 保留原样（路径不动） | — |

- 新增：`check_module_boundaries.py`（6.2）；往返守卫（6.6，替代原计划的 `prepare 写 ⊆ Ownership` 守卫）；golden 对齐三件套（工具清单 6.3、IPC 命令 6.9、mockIpc）。
- 隔离棘轮（D4 之后）：测试代码直呼 `device_scope()` 的地方清零，用 `device_scope_at(root)`。
- CI 接线：python 守卫随 `run-rust-tests.py` 跑（ubuntu 也跑，原生 job 不加分钟）。

## 6.12 vendored proxy 的 crate 化与再同步

**P2 结论：推迟拆 crate。** 桥接要用的 4 个上游入口是 `pub(crate)`，拆出去得在新 crate 里自写一层门面；要守的两条规矩已经有测试；CI 和发布路径的改动本机验证不了。依据和重新评估的时机见 [ADR-0002](adr/0002-modular-monolith-single-crate.md) 的补记。下面前三条是重新启动时的做法，届时再加一条：新 crate 里放一个我们自己的门面文件，把这 4 个入口转成 `pub`。

- **workspace 定义在 `src-tauri/Cargo.toml`**：`members = [".", "crates/yeschoy-proxy"]`。`Cargo.lock` 留在 `src-tauri/`，发布门禁「检查 `src-tauri/Cargo.lock` 里 `yeschoy-desktop` 的版本」不用改；`build-local.mjs` 和交叉编译脚本传的 `--manifest-path src-tauri/Cargo.toml` 不用改。刻意**不**把 workspace 放仓库根（那会移动 lock 文件、牵动所有脚本）。
- crate 内：vendored 文件 + `VENDOR.md` + sha256 清单测试；对外只暴露桥接需要的最小 API。
- **CI/脚本联动**（都在 PR-2.4 一并改，见 07）：`ci.yml`/`wsl2-nightly.yml` 的 clippy 与 build 改 `--workspace`；`run-rust-tests.py` 加第二个 cargo 调用跑该 crate 的测试；相关 Python 单测同 PR 更新。
- **再同步**（S12，上游已从 `06082e18` 走到 v4.0.52）：单独一个 PR 更新 vendored 文件与清单，说明引上游 commit 区间；桥接的 golden fixtures（`transform_codex_chat` 等的输入输出对）保证行为可对比。P2 之后排期，不与搬家混在一个 PR。

## 6.13 何时升级为多 crate（方案 C 的触发条件）

满足**任一**条件即写 ADR 启动拆分，之前不拆：

1. 边界棘轮半年内被评审实际拦下的违规 ≥ 3 次（说明测试挡不住，需要编译器）。
2. 开发机增量编译超过 2 分钟，明显伤害日常迭代。
3. 出现真实的非 Tauri 消费者（CLI、无头版、服务化）。
4. 常驻贡献者超过 3 人。

拆分顺序：`platform` → `tools`（含注册表）→ 其余，布局参照 Yaak 的 `crates/` 与 `crates-tauri/`。GitButler 那种 60+ crate 的粒度永远不追（见 04 · 4.2）。

## 6.14 扩展机制

重构后的四类扩展，各自的**全部**改动面：

**新增一个工具**

1. 适配器文件：`prepare`，加一份 `impl ToolRecovery`（只填这个应用有的方法）；在 `recovery::rules` 的 `match` 里加一行（漏了编译不过）。
2. `tools/registry.rs` 的 `TOOLS` 加一行、`ToolId` 加一个变体——编译器立刻指出所有需要穷尽处理的地方（D2/D3 这类漏改从此不存在）。
3. 前端：`ACTIVATION_TOOL_IDS`/`appCatalog` 加条目（golden 测试会对齐）、i18n 双语、图标、`mockIpc` 场景。
4. 测试：适配器 fixture、往返守卫自动覆盖新工具（它遍历注册表）、still_ours 三态。
目标：Rust 侧适配器之外必改 1 个文件（registry），前端 4 处（[09](09-acceptance-criteria.md) M1/M3）。

**新增一类站点**：实现 6.8 的两个 trait + `neutral` 加翻译表；不碰 activation/bridges 的任何代码。

**新增一种上游协议**：`bridges/` 加一个 transform 模块（或复用 vendored proxy 的一个 provider），在管线里作为一步挂上；注册到 `ToolSpec.bridge` 的协议选择里。

**新增一个 IPC 命令**：领域函数 + `ipc/` 包装 + golden 加一行 + `src/ipc/` 客户端 + mockIpc + 双语文案。golden 测试保证四处不会漏。

## 6.15 自我批判

本方案可能错的地方，诚实列出：

1. **注册表可能长成上帝对象。** `ToolSpec` 现在规划了 8 个字段，每个「顺手」字段都在朝 LiteLLM 的 36 钩子基类滑。对策：字段必须对应一个已存在的重复点（6.4 的纪律）；到第 12 个字段或第 4 个必需 trait 项时强制 ADR 复审，宁可让 spec 保持贫血。
2. **所有权声明可能说谎。** `prepare ⊆ ownership` 守卫只能证明「没写没声明的键」，证明不了「声明都是真的」。声明过宽的实际影响是 `still_ours` 误判和 residue 误清理。对策：每个工具一组 still_ours fixture（覆盖「我们写的」「用户改过的」「别人的」三种输入）；声明清单在 PR 评审里逐键过。
3. **接入编排重构是全案风险最高的一步。** 把 22 个回滚分支归一到 `Footprint::release`，「等价」只能被测试逼近，不能被证明。P3 的实际对策：切成五个小段提交，每段先验证（fmt/clippy/全量测试 + `exit_restore` 守卫）再合；收回的两条新路径（`discard`、`release`）和铸令牌循环各配了行为测试；G1–G5 实测后发现守的是退出接线，保留并去邻接，没有删。P3 之后补了「后半段演练」：`configure.rs` 的 `tests` 用 Cursor++（无转发、不重启、不联网）加粘贴密钥的线路，手工造出 `Authenticated`，真走 `stage_or_discard → settle`，6 个测试覆盖成功、提交后取消回滚、提交前被外部改文件（凭据已发布、文件被拒）、发布后掉电由下一次接入还原、提交前取消、日志已记下后收回。为此加了三个接缝：`Context.app` 可空、测试用 `home_override`、`legacy::memory_keychain`（按线程生效的内存钥匙串，仅 `cfg(test)`）；`attempt` 的后半段拆成 `stage_or_discard` 与 `settle` 两个函数，顺序不变。回滚三处各做了一次变异检查（跳过凭据还原、跳过文件还原、跳过撤日志），测试都会变红。**演练不到的部分仍是残留风险**：鉴权与铸令牌（要真账户和站点）、应用发现与「应用正在运行」的判断、需要重启桌面应用的路径（`requires_reload`）、本机转发的起停与还原（Claude Code、Codex、OpenCode 等的桥）、Claude 登录态与 Codex 历史接管，以及 `run` 本身（要 Tauri handle）。
4. **导入扫描是君子协定。** 绕过它只要一行 `use`，编译器不拦。对策：棘轮 + 评审；真挡不住就触发 6.13 升级到编译器边界。这是这个方案已知最弱的一环。
5. **目录大挪移的收益可能被高估。** 注册表、计划、管线三笔大收益都不依赖挪目录。挪目录的价值是让 6.2 的矩阵可表达、让边界测试可写。对策：P2 只拆环 + 建目录骨架，物理搬运分散在 P3–P7 顺手做，**不做一次性大 PR**。
6. **P6 可能永远不做。** 第二类站点不出现，那两个 trait 就是纯成本。对策：P6 标可选，P5 的窄接口已经把最疼的依赖（桥接直捅 account_v2）收住。
7. **指标可能被作弊达成。** 「必改文件 ≤ 3」完全可以靠把逻辑塞进注册表来达成。对策：09 的指标成对出现（成本指标配安全指标：M1 配 M2/M7，行数配行为测试数）；每阶段 3 条用户路径手工 QA 兜底。
8. **文档会腐烂。** 本目录和 `CONTRIBUTING.md` 一样会过期。对策：README 的证据约定（与代码冲突以代码为准并顺手修文档）+ 每阶段更新 07 的状态列与 09 的实测值。

## 6.16 明确不做的事

- 不做运行时插件、用户可组合的协议转换（候选 E，claude-code-router 的教训：组合爆炸 + 静默失败 + 计费损失）。
- 不引入 IPC 代码生成框架（tauri-specta 还是 rc；见 ADR-0004）。
- 不换状态库（XState/Redux/Zustand），`useReducer` 够用。
- 不引入 Tailwind，不做 FSD 式目录改名。
- 不做多窗口、不加路由。
- **本轮不动任何磁盘格式**：`.sealed` 结构与 AAD、钥匙串服务名与分块、helper 命令行、转发端口与路径、站点令牌命名（见 01 · 1.6 的兼容面与 [08](08-risks.md)）。唯一例外是 PR-4.3 的 journal 多文件条目，且要求前向兼容。
- 不删 official/partner 渠道代码、不放开 `build.rs` 的来源限制（待 [10](10-open-questions.md) Q4 决策）。
