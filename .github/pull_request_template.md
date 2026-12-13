## Summary / 概述

<!-- Briefly describe what this PR does and why. / 简要描述这个 PR 做了什么以及为什么。 -->

## Related Issue / 关联 Issue

<!-- Link the related issue. Use "Fixes #123" to auto-close it when merged. -->
<!-- 关联相关 Issue。使用 "Fixes #123" 可在合并时自动关闭。 -->

Fixes #

## Screenshots / 截图

<!-- If applicable, add before/after screenshots. / 如有需要，请添加修改前后的截图。 -->

| Before / 修改前 | After / 修改后 |
|-----------------|---------------|
|                 |               |

## Checklist / 检查清单

- [ ] `pnpm typecheck` and `pnpm test:unit` pass / 通过类型检查和前端单测
- [ ] `pnpm format:check` passes / 通过代码格式检查
- [ ] Rust changed: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `python3 scripts/ci/run-rust-tests.py` pass / 修改了 Rust 代码：fmt、clippy（`-D warnings`）和 Rust 测试通过
- [ ] User-facing text changed: updated both `zh.json` and `en.json` / 修改了用户可见文本：已同时更新 `zh.json` 和 `en.json`
- [ ] New Tauri command: added to `generate_handler!`, `contracts/ipc-commands.golden.json` and `src/dev/mockIpc.ts` / 新增原生命令：已加进这三处
