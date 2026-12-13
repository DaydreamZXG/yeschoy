# 03 问题与技术债

每一条都写明：现象、证据、影响和去向（对应 [07](07-migration-roadmap.md) 的阶段）。严重度：**高**＝可能丢数据或泄露密钥；**中**＝会出功能错误，或明显拖慢维护；**低**＝体验或卫生问题。

## 3.1 已核实的缺陷（建议在 P0 修掉）

> 状态（P3 之后）：D1–D8、D11、D12 已修（D1 见下）；D9 代码已改、待真机验证（P5）；D10 传输层已修（见下），内容签名待 10 决定。P1 之后：S1 的六份工具列表改为从注册表派生，D2、D3、D7 改用注册表；D6 的「注册表声明环境变量」没做，理由见 D6。下面各条保留研究时的原文和行号，处理情况另起一行写。

<a id="d1"></a>
### D1【高】Windows 启动时可能删除安装目录（作者提交 `581f7fa` 中的代码）

- **现象。** `storage.rs:55-58` 的 `legacy_log_dir()` 在 Windows 上返回 `%LOCALAPPDATA%\YesChoy`。`gather_scattered_at` 在 `storage.rs:117-121` 对它执行 `remove_dir_all`，而且每次启动都会执行（`lib.rs:158`）。
- **证据。**
  - 旧日志实际放在 `%LOCALAPPDATA%\YesChoy\logs`：`git diff -- src-tauri/src/logging.rs` 里删掉的旧代码是 `.join("YesChoy").join("logs")`；卸载钩子 `installer-hooks.nsh:386-387` 也只删 `\YesChoy\logs`，再对 `\YesChoy` 做非递归的 `RmDir`。
  - `installer-hooks.nsh:118-122` 把 `$LOCALAPPDATA\YesChoy` 列为「现在的安装位置（Tauri 生成的安装包）」。Tauri NSIS 按当前用户安装时，默认目录就是 `%LOCALAPPDATA%\<productName>`。
- **影响。** 用户如果是用 Tauri 生成的安装包装的，启动时会删掉安装目录里能删的文件。正在运行的 exe 被系统锁住，删不掉，所以部分删除已经发生，`remove_dir_all` 才返回错误。下次启动还会再删一次。
- **建议。** 改成 `PathBuf::from(local).join("YesChoy").join("logs")`。同时检查 `data_purge.rs` 对这个目录的处理。补一个 Windows 路径的单元测试。这是作者的工作（研究时未提交，现为 `581f7fa`），由作者本人修改。
- **处理（P3 之后）。** Windows 分支改为拼到 `…\YesChoy\logs`，路径构造抽成 `windows_legacy_log_dir`（`#[cfg(any(target_os = "windows", test))]`），配单元测试断言清理目标是 `logs` 而不是安装目录本身。`data_purge.rs` 查过：它删 `%LOCALAPPDATA%\YesChoy` 是「彻底卸载」的刻意行为（用户点了卸载，且受 `named_for_us` 守卫），不用改。Windows 分支本身本机编译不了，靠 CI 的 Windows 任务做类型检查。

### D2【低】Windows 还原失败对话框把未知工具都叫成「DSH web」

- **证据。** `lib.rs:590-592` 的 `match tool.as_str()` 只列了 8 个工具，其余走 `_ => "DSH web"`。
- **影响。** workbuddy、dsh_desktop、cursorpp、zcode 还原失败时，对话框显示的名字是错的。这正是「工具 ID 是字符串、允许 `_ =>`」的直接后果。
- **去向。** P0 先改成从 `TARGETS` 取显示名；P1 改用注册表。
- **处理（P1）。** 对话框改用 `tool_registry::display_name`；认不出的 ID 显示原文，不猜成别的应用。这段代码只在 Windows 上编译，同样的写法在 `tool_registry` 的测试里跑一遍，替它做类型检查。

### D3【中】`open_connection.rs:402` 的 `_ => unreachable!()`

- **影响。** 新增工具时，如果前面的过滤漏放了它，命令会直接 panic，不会返回错误码。
- **去向。** P0 改成返回稳定的错误码；P1 改成对枚举的穷尽匹配。
- **处理（P1）。** `open_connection` 先用 `ToolId::from_slug` 拒绝认不出的 ID，再对 `ToolId` 穷尽匹配，没有 `_ =>`。新增变体不补分支就编译不过。

### D4【中】测试会写真实 HOME 下的 `device-id`

- **证据。** `device_scope()`（`tool_activation.rs:1174`）用 `tool_adapters::user_home()` 加 `legacy::data_root` 读写 `<data_root>/device-id`。`tool_activation.rs:5494-5501` 的测试直接调用了它。
- **影响。** 违反了 `AGENTS.md` 第 9 节的规定：测试绝不碰真实 HOME。
- **去向。** P0：拆出 `device_scope_at(root)` 给测试用。

### D5【中】Linux 上打不开系统浏览器

- **证据。** `account_v2.rs:947-950` 在非 macOS、非 Windows 平台上直接返回 `Err(())`。
- **影响。** Linux 社区包里，反馈、钱包、站点连接页、厂商取密钥页都打不开。
- **去向。** P0：用 `xdg-open` 实现；P2 把函数挪到平台层。

<a id="d6"></a>
### D6【中】检测 `OPENCODE_CONFIG` 时读不到登录 shell 里的值

- **证据。** `opencode.rs:183` 用 `shell_environment::is_set_anywhere("OPENCODE_CONFIG")` 拒绝接入。但 `is_set_anywhere`（`shell_environment.rs:125-131`）只看 `RESOLVED` 和本进程环境，而 `RESOLVED` 只收录 `WANTED`（`shell_environment.rs:40-56`）里的 15 个变量，其中没有 `OPENCODE_CONFIG`。
- **影响。** 从 Dock 或开始菜单启动的 YesChoy 不继承 shell 环境。用户在 `.zshrc` 里设置的 `OPENCODE_CONFIG` 检测不到，接入会写进 OpenCode 根本不读的文件，却显示成功。
- **去向。** P0：把变量加进 `WANTED` 和 `CLEARED_BEFORE_PROBE`；P1 改成由注册表声明每个工具需要的环境变量。
- **处理（P1，没做）。** 变量名归适配器所有：`cline::RELOCATING_VARIABLES`、`hermes::HOME_VARIABLE`、`opencode::CONFIG_VARIABLE`、`openclaw::PATH_VARIABLES` 都是适配器自己导出的常量，`shell_environment` 的测试逐个核对它们在 `WANTED` 和 `CLEARED_BEFORE_PROBE` 里。放进注册表只是把适配器的知识再抄一份，违背 `tool_registry.rs` 开头「怎么写配置归适配器」的约定。剩下的缺口是：新适配器如果读新变量，要自己补这样一条测试；`CODEX_HOME`、`DSH_HOME`、`PI_CODING_AGENT_DIR` 目前也没有对应的测试。这一条已写进 `docs/adding-a-tool.md`。P3 定适配器契约（06 · 6.4）时再看能不能统一核对。

### D7【中】`credential-helper` 给从不调用它的工具也返回站点密钥

- **证据。** `helper_serves`（`tool_credentials.rs:128-130`）只排除了 cline、hermes、openclaw。按源码搜索，真正把 helper 写进配置的只有 `claude_code`（`claude_code.rs:281-283`）、`pi`（`pi.rs:181`）和 `codex_desktop`（`codex_desktop.rs:241`）。另外 7 个工具从不调用 helper：claude_desktop、opencode、dsh_web、workbuddy、dsh_desktop、cursorpp、zcode。
- **影响。** 本机任何进程都可以运行 `<exe> credential-helper opencode`，拿到 opencode 那条凭据记录里的站点密钥，而 opencode 的配置文件里本来只有本地令牌。这是多余的暴露面，违背 `AGENTS.md` 第 6 节第 7 条「密钥尽量只放钥匙串」的本意。
- **去向。** 先查清楚旧版本有没有往这些工具的配置里写过 helper 命令，`connection_recovery.rs` 里的旧格式识别可以作参考。确认没有后再收窄。P1 改成注册表里的 `helper: bool` 字段。
- **处理（PR-0.7）。** `legacy_clean` 认得的旧格式里，只有 claude_code、pi、codex_desktop 用过 helper 命令（dsh_web 旧版用的是环境变量 `YESCHOY_DSH_API_KEY`）。公开仓库的历史只到 0.5.1 快照，更早的版本无法逐个核对，这是剩下的风险。`helper_serves` 已改为只放行这三个应用。
- **处理（PR-1.3）。** 名单改成注册表的 `helper_served` 字段，`helper_serves` 只读这个字段。0.5.1 快照（`b8d9283`）里写 helper 命令的也只有这三个应用。新增的回归测试拿已发布版本写出的真实配置（Claude Code 直连和网关两种、Pi 的 macOS 和 Windows 路径、Codex 的 `config.toml`）解析 helper 参数，断言受理的应用正好是 `helper_served` 的那几个；把 OpenCode 临时标成 `true`，测试会变红。

### D8【低】Unix 上 `atomic_write` 在 rename 之后没有 fsync 父目录

- **证据。** `common.rs:352-355` 的 `replace` 在非 Windows 平台上只调用了 `fs::rename`。Windows 分支用的是 `MOVEFILE_WRITE_THROUGH`。
- **影响。** 断电时，rename 本身可能丢失，配置文件会回到旧内容。概率低，但这里是整个项目「事务写入」承诺的最后一环。
- **去向。** P0：rename 之后打开父目录并调用 `sync_all`。

### D9【低】Claude 转发的 `/v1/models` 不校验本地令牌

- **影响。** 本机任何进程都能读到型号列表。泄露面小，但和其他端点的行为不一致。
- **去向。** P5 统一的转发管线会对所有端点做鉴权。
- **处理（P5，3847f00）。** Claude 桥 `GET /v1/models` 与 `/v1/messages` 同一道门（`x-api-key` 或 Bearer 本地令牌皆可），拒绝时返回 Anthropic 形状的 401，并记 `claude_bridge stage=model_discovery_unauthorized`。三桥契约测试里的「模型清单只给持有本地令牌的人」守着，去掉检查会变红。**状态：代码已改，没有关闭。** 真实 Claude Desktop 在 macOS 和 Windows 上的手工验证没有做（08 · R3）；静态检索 4.29.0 只能说明它发现模型时会带凭据，见 09 · 9.5。Codex 桥没有这个端点；OpenCode 桥一直先过门禁再分派。

### D10【中】远程模型目录的信任链弱，却能触发改写第三方配置

- **证据。** 远程目录只用同一主机上的 `.sha256` 校验。拉取用普通 reqwest，不走 `net_route`，会跟随重定向。之后通过 `refresh_model_profiles` 改写已接入应用的配置（见 02 · 2.6）。
- **影响。** 拿到目录主机控制权的人，可以修改所有用户的第三方配置。好在改写受 `FileTransaction` 和「只改我们写的键」约束，范围有限。
- **去向。** 先在 [10](10-open-questions.md) 决定信任模型，比如用 minisign 签名，复用更新器的公钥体系。
- **处理。**（Q3 起步加固，已修传输层）拉取改走 `net_route`（`station_route` + `send_with_fallback`，和站点流量同一套线路选择），客户端 `https_only` + `Policy::none()` 不跟随重定向，并逐次核对响应仍来自编译期 `CATALOG_URL` 的主机；哈希比对从前缀比较改成「发布值必须等于计算值」的等值比较（`published_hash_matches`）。三个新测试钉住：重定向（目标服务器可用也拒）、异主机响应、哈希等值。内容信任模型在 P8 加了可选的 minisign 签名校验（`fetch_verified`、`signature_verifies`、构建变量 `YESCHOY_MODEL_CATALOG_PUBKEY`、`publish-model-catalog.mjs --sign-key`）：编入公钥才强制，只收 Ed25519 的预哈希签名；缓存读取时不重新验签。10 个新 Rust 测试用 `minisign-verify` 自带的真实签名向量，覆盖「正文与哈希一起被换仍过不了签名」「缺签名」「老式签名」「错钥匙」，做过 3 处变异检查；发布脚本另有 6 个 vitest（用桩 minisign）。**状态：代码已改，没有关闭。** 真实密钥、下载主机上的 `.minisig`、仓库变量都还没有，生产构建在那之前仍只靠 sha256（见 10 · Q3）。

### D11【低】前端站点来源校验和 Rust 不一致

- **证据。** `connect/stationConnectPage.ts` 里的来源检查缺少 Rust 侧 `connect_origin_is_acceptable` 的拒绝主机检查。
- **影响。** 网页端会放行 Rust 端会拒绝的地址。Rust 侧仍会拦住，所以只影响提示的准确性。
- **去向。** P2 用共享的测试向量（JSON）同时驱动两侧的测试。

### D12【低】CI 和脚本里的过期引用

- `scripts/qa/station-connect-t8-security-regression.sh` 断言 README 引用了 `VENDOR.md`，实际没有，脚本会失败。
- `labeler.yml` 里的路径还是 CC Switch 的。
- actionlint 的 glob 已经过时。

## 3.2 结构性技术债

### S1【中→高】工具知识散落，没有单一来源

- **证据。**
  - 完整的 13 项工具列表，Rust 里手写了 6 份，彼此之间没有一致性测试：`tool_adapters/mod.rs:78`（`TARGETS`）、`tool_activation.rs:3300`（`CONNECTION_TOOLS`）、`tool_credentials.rs:7`（`ALLOWED_TOOLS`）、`connection_recovery.rs:149`（`allowed()`）、`exit_restore.rs:65`（`TOOLS`）、`account_v2.rs:2818`。
  - 前端另有 `ACTIVATION_TOOL_IDS` 和 `WORKBENCH_APPS` 两份。
  - 工具 ID 有三套词汇：`TARGETS`、`tool_discovery_core` 的 `TOOL_SPECS`、`config_reveal`（后者随 `open_config_folder` 在 P8 删除）。macOS bundle id 写了 3 处。
  - 每新增一个工具，Rust 里一定要改的地方约 30 处，分布在 8 个文件；算上视情况才改的，约 50 处，分布在 15 个文件。`docs/adding-a-tool.md` 自己估计要改约 22 个文件。
- **影响。** 新增 ZCode 改了 27 个文本文件（02 · 2.8）。漏改一处不会编译失败，只会在运行时出错，D2 和 D3 就是例子。
- **根因。** 工具 ID 是 `&str`，不是封闭枚举。没有描述表，每个功能都在自己的 `match` 里重新列一遍工具。
- **处理（P1）。** 新增 `tool_registry.rs`：`ToolId` 枚举加 `TOOLS` 描述表，`contracts/tool-registry.golden.json` 是它的快照，前端测试拿快照核对自己的名单。六份列表、3 处 bundle id、`token_code`/`token_label`、可执行文件名、展示名都只在注册表里写一次。按工具 `match` 的分派还在：生产代码里的 slug 字面量从 644 降到 428，主要在 `tool_activation`、`connection_recovery`、安装目录和桌面应用检测里，归 P3/P4（见 [09 · 9.5](09-acceptance-criteria.md#p1-measurements)）。

### S2【高】接入编排是一个 929 行的函数

- **证据。** 见 02 · 2.3。`tool_activation.rs` 共 5678 行，生产代码 3894 行，承担大约 20 种职责：扫描、校验、令牌签发、令牌命名、设备作用域、计费分组、探测、适配器分派、转发启动、应用拉起、连接管理、取消、进度事件等。
- **影响。**
  - 回滚逻辑分散在 22 个分支里，漏掉一个就会泄漏一把站点令牌，或者留下半截配置。
  - 没有测试覆盖整条事务。
  - 改动只能靠 `exit_restore.rs` 的源码文本守卫来保证顺序。

### S3【中】适配器没有统一契约

- **证据。**
  - `prepare` 有三种签名风格。
  - `config_error` 有 12 份完全相同的拷贝，`resume_if_configured` 有 7 份拷贝。
  - `ycg-` 本地令牌格式检查（`starts_with("ycg-") && len == 68`）复制了 9 次，`opencode.rs:187` 是其中一处。
- **影响。** 新适配器只能照着最近的一个抄，差异会越抄越多。

### S4【中】还原引擎和工具规则耦合

- **证据。**
  - `connection_recovery.rs` 共 3527 行。通用部分包括加密日志、三方合并和格式编解码。工具专属的规则约有 50 条，散在 21 个位置。
  - 还原钩子靠嗅探文件内容判断是哪个工具，`restore_bytes` 不接收工具 ID。
  - 一些常量从适配器复制成了字面量，例如 `"野菜API"`（`connection_recovery.rs:1718` 附近）。
  - JSONC 和 YAML 写回后注释会丢失。
  - 多个文件的还原不是原子的。
- **影响。** 新增工具必须修改还原引擎。适配器改了常量，还原侧可能还在认旧值。
- **处理（P4）。** `tool_adapters/recovery.rs` 的 `ToolRecovery`：14 个方法、53 处实现，都在各适配器文件里，引擎经按 `ToolId` 穷尽匹配的 `rules()` 问它们；`restore_bytes` 带工具 ID，不再嗅探。引擎生产代码里应用名为 0；`connection_recovery.rs` 生产 1753 → 773 行，另拆出 `merge.rs`（355）、`follow.rs`（198）。`"野菜API"` 等常量归适配器的具名常量。**没做**：`Ownership` 数据声明（第三份清单，会说谎）、新版本号的多文件 journal 条目（`Record` 本来就是一条覆盖全部文件，且还原先定计划、重试幂等）。**没解决**：JSONC/YAML 写回丢注释（按计划不在本轮）；多文件还原仍是逐个写、不是瞬间原子，靠记录保留 + 幂等重试收敛。往返守卫 `every_tool_restores_what_prepare_wrote_and_keeps_what_the_user_added` 兜底。见 ADR-0005、07 · 7.5。

### S5【中】30 个模块处在同一个依赖环里

- **证据。** 见 02 · 2.9。
- **影响。**
  - 改任何一个环里的模块，都可能波及另外 29 个。
  - 无法给某一层单独写测试或替换实现。
  - 想把站点相关代码做成可选，或者把核心逻辑拆成不依赖 Tauri 的 crate，目前都做不到。
- **根因。** 主要是通用函数放错了位置（见 02 · 2.9 的表），其次是 `tool_activation` 和 `open_connection` 互相调用。

### S6【中】转发层大量重复

- **证据。** 见 02 · 2.4。
- **影响。** 新增一个转发客户端约要改 10 到 11 处，新增一种上游协议约要改 8 到 9 处（报告估计）。验证事件的语义在不同转发之间不一致。

### S7【中】站点逻辑渗进核心

- **证据。**
  - 没有站点抽象，只有 `TokenApi` 这个 trait 和它的测试替身 `FakeTokens`。
  - `key_session` 是 `account_v2` 的子模块，把密钥直接存在会话记录里。
  - `account_v2/neutral.rs` 把 desktop-connect-v1 的数据翻译成 New API 的形状。
  - 接入、转发、凭据和安装都直接依赖账户和站点代码。
- **影响。** 想支持新类型的站点，或者想提供不带站点功能的纯直连版，都得改核心。

### S8【中】IPC 契约没有共享来源

- **证据。**
  - 注册了 46 个命令（`lib.rs:244-291`），前端调用了 34 个。
  - 12 个注册了但从未调用：`check_line_connectivity_read_only`、`open_config_folder`、`read_public_service_catalog`、`scan_desktop_apps_read_only`、`scan_tools_read_only`、`scan_tools_read_only_v2`、`set_window_appearance`、3 个 `station_connect_loopback` 命令、`station_trust_state_v1`、`station_trust_forget_v1`。
  - `mockIpc.ts` 缺 8 个实际被调用的命令，又为 4 个从未调用的命令写了假实现。
  - 没有代码生成；解码器全部手写，工具函数重复（见 01 · 1.5）。`reasonCode` 的正则在各处写法不一致。
- **影响。** 改一个响应字段，要同时改 Rust 结构体、TS 解码器、mock 和测试，没有任何机制提醒你漏了哪一处。暴露在外却没人用的命令也是攻击面。
- **处理（P0、P7）。** P0 加了 IPC golden 三件套（12 个未调用命令全部先豁免，见 ADR-0004 附录）。P8 删了其中 6 个（`scan_tools_read_only_v2` 连同 `tool_discovery_v2.rs`、`open_config_folder` 连同 `config_reveal.rs`、`read_public_service_catalog` 连同 `service_catalog.rs` 与 `service_catalog_core.rs`、`set_window_appearance`、`station_trust_state_v1`、`station_trust_forget_v1`），注册命令 46 → 40；剩 6 个仍豁免，各自的理由在 golden 的 `reason` 里。P7 的 PR-7.1（030bc92）加了前端 `src/ipc/`：`invoke.ts` 是全前端唯一认得原生 core 的文件（此前 18 个），requestId、对象谓词、键相等检查、reasonCode 正则各只剩一份，`ipc/boundary.test.ts` 守着。解码器仍在各领域模块里，没有统一搬走。

### S9【中】前端巨型组件

- **证据。**
  - `Join.tsx` 共 1692 行，混合了扫描、计价、安装加接入的长流程，JSX 就有 816 行。
  - `KaifanApp.tsx` 有 20 个 `useState`、12 个 `useRef`、12 个 effect。
  - 界面组件直接调用 `invoke`（见 01 · 1.5）。
  - `account/` 和 `configuration/` 互相依赖；`preview.ts` 是死代码。
  - `kaifan.css` 共 2899 行，其中有 88 个不超过 3 个字符的全局类名。
  - 有 3 套假后端；React Query 只用了一处。
- **影响。** 改接入界面时很难确定影响范围；样式冲突只能靠肉眼发现。
- **处理（P7）。** `Join.tsx` 1692 → 207 行（三个 hook 加六个子组件，f605d48）；界面组件不再直接调 `invoke`（030bc92）；`account` 不再 import `configuration`，线路 ID 归 `account/lineId.ts`，死代码 `preview.ts` 删除（bea6523）；`kaifan.css` 按屏拆成 7 份，产物字节相同，短类名实测 87 个、清单只减不增（9aeb4e4）；`KaifanApp` 里有「必须一起变」规矩的六个叠放状态归进 `overlay.ts` 的 reducer（5764b03），其余 14 个 `useState` 各管各的，没合并。**没处理**：3 套假后端、React Query 只用一处。`Stage.tsx`（741 行）、`Settings.tsx`（677 行）没动，目前没有缺陷指向它们。

### S10【中】测试和 CI 本身在阻碍重构

- **证据。**
  - `run-rust-tests.py` 按完整模块路径点名测试，挪动模块就会让 CI 变红。
  - `exit_restore.rs` 的守卫 G1 到 G5（其中一条要求 8 个文件逐字节相等）和 `terminal_launch` 的 G6，钉死了文件路径和函数相邻关系。
  - PR 阶段不在 Linux 上编译原生代码；发布门禁不跑 clippy 和 Rust 测试。
  - 开发用 Rust 1.95，发布用 1.94.0。
- **影响。** 这些守卫保护的是重要的安全不变量，但它们检查的是代码文本，不是行为。任何结构调整都要先拆守卫，而拆守卫本身就有风险。

### S11【低→中】文档与治理

- **证据。**
  - 已知的文档和代码不一致超过 15 处（`AGENTS.md` 第 13 节列了大部分）。
  - `AGENTS.md` 被 `.gitignore` 忽略了。
  - 没有架构文档和 ADR。
  - 改品牌名约要动 30 个文件。
  - 社区版仍保留 official/partner 渠道的代码。
  - CODEOWNERS 只有一人；`tools/station-connect-mock` 不在 CI 里。
  - ~~有未使用的 JS 依赖~~（P8 已删）：`sonner`、`@tauri-apps/plugin-dialog`、`plugin-log`、`plugin-process`、`plugin-updater`，以及 `pnpm-workspace.yaml` 里 `onlyBuiltDependencies` 的 `@tailwindcss/oxide`（仓库没有 Tailwind）。
  - `tsconfig` 排除了 `connect/` 和 `download/`，这两个目录不做类型检查。
- **影响。** 新人和 AI 代理只能靠通读代码来建立认识，而且容易被过期文档误导。

### S12【中】vendored proxy 落后上游

- **证据。** `proxy/` 固定在 CC Switch 的 `06082e18`（2026-09-15）。上游已经发布到 v4.0.52，调研报告估计每个 vendored 文件此后都有 12 到 30 个修复（报告估计，未逐条复核）。
- **影响。** 上游修好的协议转换问题，YesChoy 用户还会遇到。
- **去向。** 再同步（PR-2.6）单独排期。原计划先拆 crate，P2 推迟了拆分（ADR-0002 补记），再同步不必等它。

### S13【低】OSS 分叉构建受限

- **证据。** `build.rs:4-11` 只接受两个固定的授权页来源。
- **影响。** 社区分叉想换成自己的来源，必须修改源码。是否放开见 [10](10-open-questions.md)。

## 3.3 优先级矩阵

| 编号 | 严重度 | 修复成本 | 阻塞后续重构 | 建议阶段 |
|---|---|---|---|---|
| D1 | 高 | 很低 | 否 | **立即**（作者处理） |
| D2-D8 | 低～中 | 低 | 否 | P0 |
| D9 | 低 | 中 | 否 | P5（代码已改，真机验证待做） |
| D10 | 中 | 中 | 否 | 传输层已修；签名待决（10） |
| D11、D12 | 低 | 低 | 否 | P0/P2 |
| S1 工具知识 | 中→高 | 中 | **是**（S2 到 S4 都依赖它） | P1 |
| S5 依赖环 | 中 | 中 | **是**（S7 和 crate 拆分依赖它） | P2 |
| S10 测试阻碍 | 中 | 中 | **是** | 与每个阶段同步处理 |
| S2、S3 接入与适配器 | 高 | 高 | 否 | P3 |
| S4 还原 | 中 | 高 | 否 | P4 |
| S6 转发 | 中 | 中 | 否 | P5 |
| S7 站点 | 中 | 高 | 否 | P6（可选） |
| S8 IPC | 中 | 低～中 | 否 | P0 清单测试，P7 客户端层（均已做） |
| S9 前端 | 中 | 中 | 否 | P7（已做，见 S9 处理行） |
| S11 文档 | 低→中 | 低 | 否 | P0 起持续 |
| S12 proxy 落后 | 中 | 中 | 否 | P2 之后 |

## 3.4 根因小结

这些问题有几个共同的成因：

1. **快速迭代，复制最近的写法。** 82 个提交里频繁新增工具和站点功能，作者和自动化代理（devin）每次都照着最近的实现复制一份。
2. **缺少能让编译器帮忙的结构。** 工具 ID 是字符串，没有注册表，也没有 trait。
3. **安全守卫守的是代码文本。** 安全优先的文化留下了宝贵的不变量，但守卫检查的是代码文本，所以代码越安全，就越难挪动。

重构的核心因此不是「换一种架构风格」，而是三件事：

- 把**工具知识**收进一张表。
- 把**通用工具函数**放回底层。
- 把**文本守卫**换成**行为或结构测试**。
