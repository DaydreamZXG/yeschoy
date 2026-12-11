# Cursor 支持调研（2026 年 1 月）

结论先说：**官方 Cursor 做不了「一键接入 + 本机转发」**，因为 Cursor 的自定义端点请求是从它自己的云服务器发出的，不经过用户本机。可选的路线按风险从低到高是：

1. **引导式手动配置**（推荐）：YesChoy 帮用户签一把限定分组的中转 key，把「地址 + key + 模型名」展示出来，用户自己粘进 Cursor 设置。不写 Cursor 的任何文件。
2. **自动写库**：替用户改 Cursor 的配置数据库。技术上可行，但那是未文档化的内部格式，体积约 2 GB，密钥用 Electron safeStorage 加密，需要新写一整套「SQLite 行级事务 + 钥匙串解密 + 行级还原」，风险中高。
3. **继续推荐 Cursor++**（已支持，`cursorpp`）：第三方补丁，在 Cursor 扩展宿主里拦流量，天然绕开云端路由的限制。

## 为什么本机转发（127.0.0.1 桥）不可行

- Cursor 官方帮助页明确写着：自定义 API key「随每个请求发送到我们的后端，因为所有请求都经过我们的服务器做最终的提示词组装」。
- Cursor 员工在论坛确认：BYOK 请求全部走 Cursor 服务器，localhost / 内网地址不可用，必须是公网可达的 HTTPS 端点。
- 实测域名是 `api2.cursor.sh`。

这意味着 YesChoy 其他应用用的「本地桥 + 本地令牌」模式在 Cursor 上完全不成立：base URL 只能填中转站的公网地址，key 必须是能对外的限定 key（和 workbuddy / cursorpp / zcode 同款模式）。同时用户的对话内容会经过 Cursor（xAI）的服务器，Zero Data Retention 不覆盖 BYOK。

## 设置存在哪里（要写库的话）

配置在 `<用户数据目录>/User/globalStorage/state.vscdb`（macOS 实机验证约 2 GB，WAL 模式）：

- macOS：`~/Library/Application Support/Cursor/`
- Windows：`%APPDATA%\Cursor\`
- Linux：`~/.config/Cursor/`

关键行（`ItemTable`，`key TEXT UNIQUE, value BLOB`）：

| key | 内容 |
|---|---|
| `src.vs.platform.reactivestorage.browser.reactiveStorageServiceImpl.persistentStorage.applicationUser` | 一个约 40 KB 的 JSON：`openAIBaseUrl`、`useOpenAIKey`、`azureState.useAzure`、`availableAPIKeyModels`、`availableDefaultModels2`（用户自加模型，`isUserAdded` / `serverModelName` / `clientDisplayName` / `supportsAgent` / `supportsCmdK`）、`aiSettings.*`、`featureModelConfigs.*` |
| `secret://cursorAuth/openAIKey` | OpenAI key，Electron safeStorage 加密（macOS：钥匙串条目 "Cursor Safe Storage"，AES-128-CBC + PBKDF2 "saltysalt" 1003 轮；Windows：DPAPI 保护 `Local State` 里的 `os_crypt.encrypted_key`；Linux：libsecret） |
| `cursorAuth/openAIKey`（无 `secret://` 前缀） | 旧版本的明文 key —— 格式已经变过一次，说明这个格式不稳定 |

另外两个硬约束：

- **Cursor 必须完全退出再写**。运行中的 Cursor 会用内存里的状态覆盖数据库（Fireworks 的 `nexus cursor` 工具就是这么要求的，它是这条路线的现成商业先例）。
- 我们的 `FileTransaction` / `connection_recovery` 都不适用：快照上限 2 MiB，而这个库约 2 GB；还原需要做成「行级三方合并」。

## 功能与协议限制

- **只有 Chat 和 Agent 用自定义 key**。Tab 补全、Apply、Auto 路由、云端/后台 Agent、Automations、CLI（`cursor-agent`）、API/SDK 全部不走自定义端点。
- **协议只有 OpenAI Chat Completions**（base URL 以 `/v1` 结尾，Cursor 自己拼 `/chat/completions`）。没有 Anthropic base URL 覆盖，Claude 模型必须经中转的 OpenAI 兼容端点提供。
- **模型名有坑**：以 `claude-` 开头的自定义模型可能被路由进 Cursor 的 Anthropic 通道报「Model name is not valid」；中转站最好提供不带 `claude-` 前缀的别名。
- **Override 是全局的**：开了「Override OpenAI Base URL」期间，Cursor 自带模型和用户自己的 Anthropic key 都会不可用，直到还原。
- **要付费版**：BYOK 需要 Pro（或新计划的 Premium 及以上）；Teams/Enterprise 的 BYOK 还要按 token 付 Token Rate。
- Cursor 近期被 SpaceX 收购、产品和计划变动快，格式和策略都可能再变。

## 如果要走「自动写库」（第 2 条），在 YesChoy 里要动什么

- 新工具 ID `cursor`（第 14 个），`token_code` 建议 `cu`（现有：cc cd cx pi oc ds wb dd cl hm cw cp zc，需确认不撞历史 key 名）。
- 新 `tool_adapters/cursor.rs`：定位 `state.vscdb`、确认 Cursor 已退出、`BEGIN IMMEDIATE` 改三行、读回校验。模板参考 `codex_history_takeover.rs`（已用 rusqlite 做可逆行编辑）。
- 新的行级事务与还原（`FileChange` 加 SQLite 变体或仿 codex-history 的 sidecar manifest），明文应急副本同步支持。
- 新的 safeStorage 解密模块（macOS 会弹「允许访问钥匙串」的提示；Linux 的 libsecret 依赖可能撞 `--locked --offline` 规则，可只支持 macOS/Windows）。
- 其余照 `docs/adding-a-tool.md` 清单：activation 各钩子、前端目录/i18n/mock、README。

## 待用户拍板的问题

1. 做哪一档：引导式（推荐）/ 自动写库 / 只做 Cursor++。
2. 能接受「key 和对话内容经过 Cursor 云、且中转站要被 Cursor 云访问到」吗？
3. 能接受「接入期间 Cursor 自带模型和用户自己的 Anthropic key 停用」吗？
4. 自动写库的话：接受 macOS 钥匙串授权弹窗吗？Linux 怎么办？
5. 中转站要不要为 Cursor 提供不带 `claude-` 前缀的模型别名？
