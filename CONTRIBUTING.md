# Contributing to YesChoy AI Desktop

> [中文版本](#贡献指南)

Thank you for your interest in contributing to [YesChoy AI Desktop](https://github.com/DaydreamZXG/yeschoy)! Please read our [Code of Conduct](./CODE_OF_CONDUCT.md) before participating.

## How to Contribute

There are many ways to contribute:

- **Report bugs** — Found something broken? [Open an issue](https://github.com/DaydreamZXG/yeschoy/issues/new).
- **Suggest features** — Have an idea? [Open an issue](https://github.com/DaydreamZXG/yeschoy/issues/new) and describe the use case.
- **Improve docs** — Spot a typo or missing info? Open an issue or send a PR.
- **Contribute code** — Fix bugs or implement features via pull requests.
- **Translate** — Help improve translations (English and Simplified Chinese).

> **Security vulnerabilities**: Please do NOT use public issues. See our [Security Policy](./SECURITY.md) instead.

## Development Setup

[ARCHITECTURE.md](./ARCHITECTURE.md) is a short map of the code and the rules it must keep. To add support for a new app, follow [`docs/adding-a-tool.md`](docs/adding-a-tool.md).

### Prerequisites

- Node.js 22+ and pnpm 10+
- Rust 1.95+ and Cargo (see `rust-toolchain.toml`). Release builds use Rust 1.94.0, so the code must compile there too.
- [Tauri 2.0 prerequisites](https://v2.tauri.app/start/prerequisites/)

> **pnpm version**: the exact version is pinned via the `packageManager` field
> in `package.json` (and used by CI, which sets pnpm up through Corepack).
> With Corepack enabled locally (`corepack enable`), your pnpm shim switches
> to the pinned version automatically.

### Quick Start

```bash
# Install dependencies
pnpm install

# Start development server with hot reload
pnpm dev
```

### Useful Commands

Run them from the repository root; some tests read files relative to it.

| Command | Description |
|---------|-------------|
| `pnpm dev` | Start dev server (hot reload) |
| `pnpm build` | Production build |
| `pnpm typecheck` | TypeScript type checking |
| `pnpm test:unit` | Run unit tests |
| `pnpm exec vitest run <file>` | Run one test file |
| `pnpm format` | Format code under `apps/desktop/ui/` (Prettier) |
| `pnpm format:check` | Check formatting of code under `apps/desktop/ui/` |
| `pnpm build:renderer` | Build the renderer into `dist/` (the Rust build needs it) |
| `pnpm gen:registry` | Regenerate `apps/desktop/ui/domain/configuration/toolRegistry.generated.ts` from `contracts/tool-registry.golden.json` |
| `pnpm verify:catalog` | Validate `contracts/model-catalog.json` |

For Rust backend (run `pnpm build:renderer` once first):

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 scripts/ci/run-rust-tests.py      # the same test run as CI
cargo test -p <crate> --lib <filter>      # one crate/module while iterating (e.g. yeschoy-tools, yeschoy-desktop)
```

## Code Style

- **Frontend**: Prettier with default settings, strict TypeScript (`pnpm typecheck`). The project has no ESLint. Respect the layer direction `app → features → domain → platform` (`shared → platform`, no cross-feature imports), guarded by `apps/desktop/ui/importDirection.test.ts`.
- **Backend**: `cargo fmt` for formatting, `cargo clippy` with `-D warnings` for linting. Domain crates under `crates/yeschoy-*` must never depend on `tauri`.
- **Tauri commands**: command names follow `<domain>_<object>_<action>` (for example `account_authorization_begin`), with no `_v1`/`_v2` suffix; the payload's `schemaVersion` carries the wire version. Commands live in `apps/desktop/src-tauri/src/commands/` and only fetch Tauri state, call the domain function and return its result; domain crates never use `tauri::`. Request and response structs use `#[serde(rename_all = "camelCase", deny_unknown_fields)]`. A new command must be registered in `generate_handler!` (`apps/desktop/src-tauri/src/commands/mod.rs`), listed in `contracts/ipc-commands.golden.json`, and stubbed in `apps/desktop/ui/dev/mockIpc.ts`; the IPC contract tests fail otherwise.

Run all checks before submitting:

```bash
pnpm typecheck && pnpm format:check && pnpm test:unit
pnpm build:renderer
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 scripts/ci/run-rust-tests.py
```

## Pull Request Guidelines

1. **Open an issue first** for new features — PRs for features that are not a good fit may be closed.
2. **Fork and branch** — Create a feature branch from `main` (e.g., `feat/my-feature` or `fix/issue-123`).
3. **Keep PRs focused** — One feature or fix per PR. Avoid unrelated changes.
4. **Follow the PR template** — Fill in the summary, related issue, and checklist.
5. **Target `main`** — That is the default development branch for this repository.

### PR Checklist

- [ ] `pnpm typecheck` and `pnpm test:unit` pass
- [ ] `pnpm format:check` passes
- [ ] `cargo fmt --all --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings` and `python3 scripts/ci/run-rust-tests.py` pass (if Rust code changed)
- [ ] Updated both `zh.json` and `en.json` if user-facing text changed

### Commit Convention

We use [Conventional Commits](https://www.conventionalcommits.org/):

```
feat(adapter): add support for a new app
fix(recovery): restore only assistant-written keys
docs(readme): point downloads to GitHub Releases
ci: add format check workflow
chore(deps): update dependencies
```

## AI-Assisted Contributions

We welcome AI-assisted contributions, but **the responsibility stays with you**. AI tools lower the cost of writing code — they do not lower the cost of reviewing it. Maintainers are not obligated to clean up AI-generated output.

By submitting a PR, you agree to the following:

1. **You have read and understood your code.** You must be able to explain any line in your PR. If you cannot, it is not ready for review.
2. **You have tested it yourself.** Every change must be verified locally — not just "it looks right." Do not submit code for platforms or features you cannot test.
3. **PRs must be small and focused.** One issue, one PR. Large, sprawling, multi-topic PRs will be closed.
4. **Open an issue first.** Drive-by PRs with no prior discussion — especially AI-generated ones — may be closed without review.
5. **Maintainers may close without explanation.** PRs that appear to be unreviewed AI output — hallucinated fixes, unnecessary refactors, bulk changes with no context — may be closed at the maintainer's discretion.

**In short**: AI is a tool, not a substitute for understanding. Use it to help you contribute better, not to shift work onto maintainers.

## Internationalization (i18n)

Locale files live under `apps/desktop/ui/platform/i18n/locales/`. There are two languages: `zh` (the default) and `en`. Screen text lives under the `screens.*` namespace. When modifying user-facing text:

1. Update both `apps/desktop/ui/platform/i18n/locales/zh.json` and `apps/desktop/ui/platform/i18n/locales/en.json`. `apps/desktop/ui/platform/i18n/i18n.test.ts` requires the same keys and matching `{{placeholders}}` in both files, and no Chinese in `en.json`.
2. Use `t("…")` from `useTranslation()` for all UI text.
3. Never hardcode user-facing strings. `apps/desktop/ui/platform/i18n/noInlineChinese.test.ts` rejects Chinese text in non-test source files under `apps/desktop/ui/` (comments are fine).

## Questions?

- [Open an issue](https://github.com/DaydreamZXG/yeschoy/issues/new)
- [GitHub Discussions](https://github.com/DaydreamZXG/yeschoy/discussions) (if enabled)

---

# 贡献指南

> [English Version](#contributing-to-yeschoy-ai-desktop)

感谢你对 [YesChoy](https://github.com/DaydreamZXG/yeschoy) 的贡献兴趣！参与之前请阅读我们的[行为准则](./CODE_OF_CONDUCT.md)。

## 如何贡献

你可以通过多种方式参与贡献：

- **报告 Bug** — 发现问题？[提交 Issue](https://github.com/DaydreamZXG/yeschoy/issues/new)。
- **建议功能** — 有想法？[提交 Issue](https://github.com/DaydreamZXG/yeschoy/issues/new) 并说明使用场景。
- **改进文档** — 发现错误或缺失？开 Issue 或直接发 PR。
- **贡献代码** — 通过 Pull Request 修复 Bug 或实现新功能。
- **翻译** — 帮助改进英文和简体中文的翻译。

> **安全漏洞**：请不要使用公开 Issue 报告。请参阅我们的[安全策略](./SECURITY.md)。

## 开发环境搭建

[ARCHITECTURE.md](./ARCHITECTURE.md) 是一份短的代码地图，也列了不能破的规矩。要新增一个可接入的应用，按 [`docs/adding-a-tool.md`](docs/adding-a-tool.md) 的清单改。

### 前提条件

- Node.js 22+ 和 pnpm 10+
- Rust 1.95+ 和 Cargo（见 `rust-toolchain.toml`）。发布构建用的是 Rust 1.94.0，代码也必须能在它上面编译。
- [Tauri 2.0 开发环境](https://v2.tauri.app/start/prerequisites/)

> **pnpm 版本**：确切版本由 `package.json` 的 `packageManager` 字段固定
> （CI 通过 Corepack 按此字段安装）。本地启用 Corepack（`corepack enable`）
> 后，pnpm shim 会自动切到该版本。

### 快速开始

```bash
# 安装依赖
pnpm install

# 启动开发服务器（热重载）
pnpm dev
```

### 常用命令

请在仓库根目录执行，有的测试按根目录读文件。

| 命令 | 说明 |
|------|------|
| `pnpm dev` | 启动开发服务器（热重载） |
| `pnpm build` | 构建生产版本 |
| `pnpm typecheck` | TypeScript 类型检查 |
| `pnpm test:unit` | 运行单元测试 |
| `pnpm exec vitest run <文件>` | 只跑一个测试文件 |
| `pnpm format` | 格式化 `apps/desktop/ui/` 下的代码（Prettier） |
| `pnpm format:check` | 检查 `apps/desktop/ui/` 下的代码格式 |
| `pnpm build:renderer` | 把界面构建到 `dist/`（Rust 编译需要它） |
| `pnpm gen:registry` | 从 `contracts/tool-registry.golden.json` 重新生成前端应用注册表 |
| `pnpm verify:catalog` | 校验 `contracts/model-catalog.json` |

Rust 后端命令（先跑一次 `pnpm build:renderer`）：

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 scripts/ci/run-rust-tests.py      # 和 CI 一样的跑法
cargo test -p <crate> --lib <过滤词>      # 开发时只跑单个 crate/模块（如 yeschoy-tools、yeschoy-desktop）
```

## 代码规范

- **前端**：Prettier 默认配置格式化，严格 TypeScript（`pnpm typecheck`）。项目没有 ESLint。遵守 `app → features → domain → platform`（`shared → platform`、feature 间不互引）的依赖方向，由 `apps/desktop/ui/importDirection.test.ts` 守卫。
- **后端**：`cargo fmt` 格式化，`cargo clippy` 以 `-D warnings` 检查。`crates/yeschoy-*` 下的领域 crate 不许依赖 `tauri`。
- **Tauri 命令**：命令名一律 `<领域>_<对象>_<动作>`（如 `account_authorization_begin`），不带 `_v1`、`_v2` 后缀，线上格式的版本由载荷里的 `schemaVersion` 承担。命令都在 `apps/desktop/src-tauri/src/commands/`，只取 Tauri state、调领域函数、原样返回；领域 crate 不写 `tauri::`。请求和响应结构体用 `#[serde(rename_all = "camelCase", deny_unknown_fields)]`。新命令必须注册进 `generate_handler!`（`apps/desktop/src-tauri/src/commands/mod.rs`），写进 `contracts/ipc-commands.golden.json`，并在 `apps/desktop/ui/dev/mockIpc.ts` 里补假实现，否则 IPC 契约测试会失败。

提交前运行所有检查：

```bash
pnpm typecheck && pnpm format:check && pnpm test:unit
pnpm build:renderer
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 scripts/ci/run-rust-tests.py
```

## Pull Request 指南

1. **先开 Issue 讨论** — 新功能请先开 Issue，不适合项目方向的 PR 可能会被关闭。
2. **Fork 并创建分支** — 从 `main` 创建功能分支（如 `feat/my-feature` 或 `fix/issue-123`）。
3. **保持 PR 专注** — 每个 PR 只做一件事，避免无关改动。
4. **遵循 PR 模板** — 填写概述、关联 Issue 和检查清单。
5. **PR 目标分支为 `main`** — 这是本仓库的默认开发分支。

### PR 检查清单

- [ ] `pnpm typecheck` 和 `pnpm test:unit` 通过
- [ ] `pnpm format:check` 通过
- [ ] `cargo fmt --all --check`、`cargo clippy --locked --workspace --all-targets -- -D warnings` 和 `python3 scripts/ci/run-rust-tests.py` 通过（如修改了 Rust 代码）
- [ ] 如修改了用户可见文本，已同时更新 `zh.json` 和 `en.json`

### 提交信息规范

我们使用 [Conventional Commits](https://www.conventionalcommits.org/)：

```
feat(adapter): add support for a new app
fix(recovery): restore only assistant-written keys
docs(readme): point downloads to GitHub Releases
ci: add format check workflow
chore(deps): update dependencies
```

## AI 辅助贡献

我们欢迎 AI 辅助的贡献，但**责任始终在你身上**。AI 工具降低了写代码的成本，但并没有降低 review 的成本。维护者没有义务替你清理 AI 的产出。

提交 PR 即表示你同意以下规则：

1. **你已阅读并理解了你的代码。** 你必须能解释 PR 中的每一行。如果做不到，说明还没准备好提交 review。
2. **你已亲自测试过。** 每个改动都必须在本地验证——而不是"看起来对"。不要提交你自己无法测试的平台或功能的代码。
3. **PR 必须小而聚焦。** 一个 Issue 对应一个 PR。大而散、跨多个主题的 PR 会被直接关闭。
4. **先开 Issue 讨论。** 没有事先讨论的"路过式 PR"——尤其是 AI 生成的——可能会被直接关闭。
5. **维护者可以直接关闭。** 看起来是未经审阅的 AI 产出的 PR——虚构的修复、不必要的重构、缺乏上下文的批量改动——维护者可自行决定关闭。

**一句话总结**：AI 是工具，不是理解力的替代品。用它来帮助你更好地贡献，而不是把工作转移给维护者。

## 国际化（i18n）

语言文件在 `apps/desktop/ui/platform/i18n/locales/`，只有两种语言：`zh`（默认）和 `en`，各屏文案位于 `screens.*` 命名空间。修改用户可见文本时：

1. 同时更新 `apps/desktop/ui/platform/i18n/locales/zh.json` 和 `apps/desktop/ui/platform/i18n/locales/en.json`。`apps/desktop/ui/platform/i18n/i18n.test.ts` 要求两边的键和 `{{占位符}}` 一一对应，并且 `en.json` 里不能有中文。
2. 所有界面文字都用 `useTranslation()` 的 `t("…")`。
3. 不要硬编码用户可见的字符串。`apps/desktop/ui/platform/i18n/noInlineChinese.test.ts` 不允许 `apps/desktop/ui/` 下的非测试源码出现中文（注释里可以写）。

## 有疑问？

- [提问 / 开 Issue](https://github.com/DaydreamZXG/yeschoy/issues/new)
- [GitHub 讨论区](https://github.com/DaydreamZXG/yeschoy/discussions)（若已开启）
