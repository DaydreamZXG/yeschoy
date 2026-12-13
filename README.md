# YesChoy

**九位性格各异的 AI 同学，点一下就去你电脑里干活。**

不用背命令、不用改配置文件，也不用搞懂什么协议转发。填上你用的站点网址，挑一位顺眼的同学，点一下「派她上场」，她就把 Claude Code、Codex、OpenCode 这些应用全给你接好；不想用了，一键还原，什么都不留痕。

> 以前叫“野菜API 桌面助手”。装过旧版的人直接升级就行，登录和已经接好的应用都还在。

[English](#english)

## 认识一下这群同学

在 YesChoy 里，每个模型家族都有自己的脾气和擅长领域。戳一戳她们还会搭话，谁顺眼就叫谁值班：

| 同学 | 背后模型 | 擅长 | 一句话 |
| --- | --- | --- | --- |
| **橘子** | Claude | 写代码、长任务、讲得清楚 | 「别急，你把事说清楚，剩下的我来收尾。」 |
| **阿青** | GPT | 什么都会、写文案、查资料 | 「啥活都能接，稳着呢。」 |
| **小星** | Gemini | 看图、读长文、反应快 | 「眼睛借我，图和长文都交给我扫！」 |
| **小黑** | Grok | 消息快、敢说、联网 | 「就这？行吧，看我的。」 |
| **小鲸** | DeepSeek | 便宜、写代码、中文好 | 「便宜归便宜，活可一点不含糊！」 |
| **小千** | Qwen | 什么都会、中文好、会思考 | 「想不通的、查不到的，都丢给我！」 |
| **小月** | Kimi | 读超长文档、总结、写报告 | 「……两百万字？放桌角吧，我醒了就看。」 |
| **小谱** | GLM | 写代码、写文档、稳重 | 「放心交给我，这波奔着满分去。」 |
| **小豆** | Doubao | 聊天、快、接地气 | 「说句大白话：这事包我身上。」 |

站点里要是添了别的新模型，还会多出一位刚转学来的「转校生」照样能打。

## 三步就能用

1. **连上你的站点**：输入站点网址，浏览器点一下允许就能连上（也支持直接粘密钥，或直连主流 AI 厂商）。[野菜API](https://yeschoy.com) 是内置预设站点之一，任意兼容的站点都能连。站长想让自己的站也能一键接上，看[站长接入指南](docs/station-owners.md)。
2. **挑一位同学**：点开她的名片，能直接看到型号、价格方案和折扣，不藏着掖着。
3. **派她进应用**：选好你电脑上装的 AI 应用，点一下就接好并自动打开；想换人、想看今天花了多少、想一键还原，都在界面里点两下搞定。

支持 macOS 和 Windows，也提供 Linux x86_64 版（AppImage / deb）。

## 支持哪些应用

| 应用 | 形态 | 接入方式 |
| --- | --- | --- |
| Claude Code | 命令行 | 自动写入 `~/.claude/settings.json`，经本地转发连接 |
| Claude Desktop | 桌面应用 | 自动写入第三方推理配置，经本地转发连接 |
| Codex | 桌面应用 / 命令行 | 自动写入 `~/.codex/config.toml`，经本地转发连接；不支持 Responses 的模型自动在本地转协议 |
| WorkBuddy | 桌面应用 | 自动写入 `~/.workbuddy/models.json`，打开即生效 |
| DeepSeek Harness | 桌面应用 | 自动写入 `~/.dsh/profiles/desktop`，密钥存入 DSH 凭据文件 |
| Pi | 命令行 | 自动写入 `~/.pi/agent/models.json` |
| OpenCode | 命令行 | 自动写入 `~/.config/opencode/opencode.json`，经本地转发连接，密钥留在系统密码库 |
| Cline | 命令行 + 编辑器扩展 | 只改 `~/.cline/data/settings/providers.json` 里自己那一项，密钥留在系统密码库 |
| Hermes Agent | 命令行 | 只换 `~/.hermes/config.yaml` 的 `model:` 一块，注释和其它设置原样保留 |
| OpenClaw | 命令行 | 只改 `~/.openclaw/openclaw.json` 里自己那一家和主型号，密钥留在系统密码库 |
| ZCode | 桌面应用 | 只改 `~/.zcode/v2/provider_config.json` 里 YesChoy 自己那几家供应商，存好就生效 |
| Cursor++ | Cursor 增强（需自己安装） | 只在 `~/.ccursor/providers.json` 里加自己的供应商；不安装它，也不改 Cursor |

DSH web（命令行 + 浏览器）已经停止新接入：DeepSeek Harness 改成了桌面应用。以前接过的仍然显示在首页，可以一键还原。

## 放心，不乱动你的电脑

- **你没点确认，一个字都不写。** 看名片、挑方案都是只读的，点了接入才动文件。
- **改之前先留底，随时一键还原。** 原配置加密存在本机（另留一份仅本人可读的应急副本）。「改回原样」只撤掉 YesChoy 写的那几项，你自己改过的设置和聊天记录全留着。
- **写完立刻核对。** 读回来不对就整套回滚，绝不留改了一半的配置。
- **密钥尽量不落明文。** 账号登录和密钥存在系统密码库（macOS 钥匙串 / Windows 凭据管理器）；只有应用本身只认自己配置文件时（Codex、WorkBuddy、DeepSeek Harness、ZCode、Cursor++）才会写入对应配置，这类文件别放进网盘同步目录。
- **不偷跑收费请求。** 接入检查只看配置和本地通道，不替你乱花钱。

## 下载

- [YesChoy 下载页（yeschoy.app）](https://yeschoy.app/download)（自动识别系统；安装包优先从 Gitee 镜像下载，没有镜像时走 GitHub）
- [GitHub Releases](https://github.com/DaydreamZXG/yeschoy/releases)

客户端内会自动检查更新：读取 GitHub Releases 上的 `latest.json`，签名校验通过才安装。自己编译时如果没有注入更新公钥，自动更新会关闭（见 [`docs/OPEN_SOURCE.md`](docs/OPEN_SOURCE.md)）。下载页源码与部署说明见 [`docs/download-page.md`](docs/download-page.md)。

## 开发

需要 Node.js 22、pnpm 10 和 Rust 1.95（见 `rust-toolchain.toml`）。

```bash
pnpm install
pnpm dev             # 启动开发版
pnpm build           # 打包

pnpm typecheck
pnpm test:unit       # 前端测试（vitest）
pnpm build:renderer  # Rust 编译要用 dist/，先跑一次
cargo test --workspace --lib   # Rust 测试（CI 的跑法：python3 scripts/ci/run-rust-tests.py）
```

目录大致如下：

- `apps/desktop/ui/`：界面（React + TypeScript），按 `app/`、`features/`、`domain/`、`platform/`、`shared/`、`styles/` 分层，文案在 `apps/desktop/ui/platform/i18n/locales/`
- `apps/desktop/src-tauri/`：Tauri 应用壳与全部 IPC 命令（`commands/`）
- `crates/`：11 个不依赖 Tauri 的 Rust 领域 crate，其中包括：
  - `crates/yeschoy-registry/`：13 个接入应用的唯一注册表
  - `crates/yeschoy-tools/src/tool_adapters/`：基于 `ToolAdapter` trait 的应用适配器与本机检测
  - `crates/yeschoy-recovery/`：原配置的加密保存、三方合并还原与启动跟随
  - `crates/yeschoy-bridges/src/proxy/`：Responses / Claude ↔ Chat 协议转换，原样拷贝自 CC Switch，不要改
- `contracts/`：跨语言契约（IPC 命令清单、应用注册表快照、内置型号目录 `model-catalog.json`、型号查找向量）
- `web/`：yeschoy.app 静态站（`web/site/`）与站点嵌入脚本（`web/connect/`、`web/download/`）

代码地图见 [ARCHITECTURE.md](ARCHITECTURE.md)，提交流程见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 社区与隐私

- 提问与 Bug：[SUPPORT.md](./SUPPORT.md)
- 隐私说明：[PRIVACY.md](./PRIVACY.md)
- 安全披露：[SECURITY.md](./SECURITY.md)
- 站长接入指南（new-api、sub2api 补丁）：[`docs/station-owners.md`](docs/station-owners.md)
- 开源发布清单（含 secret scanning、社区 Release 步骤）：[`docs/OPEN_SOURCE.md`](docs/OPEN_SOURCE.md)

## 致谢与许可

以 [MIT 许可](LICENSE) 发布。致谢 [CC Switch](https://github.com/farion1231/cc-switch)（MIT）· 哪些代码来自它，见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

---

## English

**Nine AI classmates with real personalities — one click to put them to work in your apps.**

Skip the terminal commands, config files, and protocol headaches. Enter your station's web address, pick whichever classmate fits the job, and hit go: YesChoy wires up Claude Code, Codex, OpenCode, and more for you — and restores everything back with one click whenever you want.

> Formerly the 野菜API desktop assistant. Upgrading keeps your sign-in and connected apps intact.

### Meet the Cast

- **Juzi (Claude)** — Coding, long tasks, clear explanations. *"No rush. Tell me what you want, I'll handle the rest."*
- **Aqing (GPT)** — All-rounder, writing, lookups. *"Whatever it is, I've got it covered."*
- **Xiaoxing (Gemini)** — Vision, long reads, fast replies. *"Drop the screenshots and wall-of-text on me, I read fast!"*
- **Xiaohei (Grok)** — Fresh news, blunt answers, web-connected. *"That's it? Fine, watch this."*
- **Xiaojing (DeepSeek)** — Budget-friendly, strong coding & Chinese. *"Cheap? Sure. Sloppy? Never!"*
- **Xiaoqian (Qwen)** — All-rounder, Chinese, reasoning. *"Weird questions, tricky lookups — toss them all here!"*
- **Xiaoyue (Kimi)** — Massive docs, summaries, reports. *"…Two million words? Drop it on my desk, I'll read when I wake up."*
- **Xiaopu (GLM)** — Coding, docs, methodical. *"Leave it to me. Aiming for a clean 100."*
- **Xiaodou (Doubao)** — Chatty, quick, down-to-earth. *"Straight up: consider it handled."*

### How It Works

1. **Connect your station** — Enter any OpenAI-compatible station URL and authorize in the browser (or paste an API key / connect a provider directly). [Yeschoy (野菜API)](https://yeschoy.com) is included as a preset. Running a station? See the [station owner guide](docs/station-owners.md).
2. **Pick a classmate** — Check models, pricing plans, and discounts right on her card.
3. **Send her in** — Choose an app on your machine and click once. Runs on macOS and Windows, with a Linux x86_64 build (AppImage / deb). Supported apps: Claude Code, Claude Desktop, Codex, WorkBuddy, DeepSeek Harness, Pi, OpenCode, Cline, Hermes Agent, OpenClaw, ZCode, and Cursor++. DSH web no longer takes new connections; existing ones can still be restored.

### Safe by Default

- Nothing is written until you confirm.
- Original settings are backed up (encrypted, locally) before every write. Restoring only undoes what YesChoy touched and keeps your own edits.
- Every write is verified on read-back and rolled back as a whole if anything mismatches.
- Credentials stay in the system keychain; a key is written to an app's config only when that app cannot read it anywhere else (Codex, WorkBuddy, DeepSeek Harness, ZCode, Cursor++ — keep those out of synced cloud folders).

### Download

- [YesChoy download page (yeschoy.app)](https://yeschoy.app/download) (OS-aware; installers come from the Gitee mirror when available, otherwise GitHub)
- [GitHub Releases](https://github.com/DaydreamZXG/yeschoy/releases)

See [`docs/download-page.md`](docs/download-page.md) for hosting notes. In-app updates read `latest.json` from GitHub Releases and install only signature-verified packages; self-built copies without the updater public key have auto-update turned off (see `docs/OPEN_SOURCE.md`).

### Build

`pnpm install && pnpm dev`. Tests: `pnpm test:unit`; for Rust, run `pnpm build:renderer` once, then `cargo test --workspace --lib` (or `python3 scripts/ci/run-rust-tests.py`, the exact CI run) from the repo root. Code map: [ARCHITECTURE.md](ARCHITECTURE.md). Contribution guide: [CONTRIBUTING.md](CONTRIBUTING.md).

Community docs: [station owner guide](docs/station-owners.md), [SUPPORT.md](./SUPPORT.md), [PRIVACY.md](./PRIVACY.md), [SECURITY.md](./SECURITY.md), [`docs/OPEN_SOURCE.md`](docs/OPEN_SOURCE.md).

Released under the [MIT License](LICENSE). Thanks to [CC Switch](https://github.com/farion1231/cc-switch) (MIT) — see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for exactly which code comes from it.
