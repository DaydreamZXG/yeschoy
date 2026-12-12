# 开源发布准备清单

品牌与官方/开源隔离约定见 [`BRANDING.md`](./BRANDING.md)。

## 构建方式

社区版是唯一的发行版。

| 构建 | 怎么来 | 更新源 | 安装包镜像 | 远程模型目录 |
|---|---|---|---|---|
| 社区版（默认） | 正式包由 `.github/workflows/release.yml` 调 `deploy/self-update/build-local.mjs <平台> community` 构建；自己编译用 `pnpm build` | GitHub Releases 的 `latest.json`。正式包把 `src-tauri/community-updater.pub` 注入为 `YESCHOY_COMMUNITY_UPDATER_PUBKEY`；自己编译时没提供这个变量，自动更新就关闭，界面提示去 GitHub 下载 | 默认关闭；构建时设了 `YESCHOY_APP_MIRROR_HOST`（可选 `YESCHOY_APP_MIRROR_ADDR`）才启用。`release.yml` 不设 | 构建时设了 `YESCHOY_MODEL_CATALOG_URL` 才启用，否则只用内置目录。`release.yml` 只在官方仓库读取同名仓库变量 |
| 旧官方 / 合作方包（已停止发行） | `build-local.mjs <平台> official\|partner` | 只用于桥接：设 `YESCHOY_BRIDGE_TO_COMMUNITY=1` 时按社区版编译、用旧通道密钥签名，让老用户最后一次从旧通道升级到社区版；不设时编入 `src-tauri/update-channels.json` 里的旧更新源 | 同上 | 同上 |

可选的构建期变量：`YESCHOY_GITHUB_REPO`（默认 `DaydreamZXG/yeschoy`）。

## 仓库变量（可选，只做一次）

1. 远程模型目录：在 GitHub 仓库 Settings → Secrets and variables → Actions → **Variables** 里新建 `YESCHOY_MODEL_CATALOG_URL`，官方仓库填 `https://ergou.qzz.io/apps/model-catalog.json`。`release.yml` 的 windows、macos、linux 打包步骤只在官方仓库（`DaydreamZXG/yeschoy`）读取它；fork 或变量为空时不编入地址，客户端只用内置目录。**其他站点不要填 ergou 的地址**，要用远程目录请换成自己的 https 地址并自己发布。本地 `build-local.mjs` 同样读这个环境变量（必须 https://，空值不编入）。
   - 客户端行为：启动时拉取 `<地址>` 和 `<地址>.sha256`，sha256 不符、schema 不合法、`verifiedAt` 不比当前新、网络失败时都保留当前目录（缓存或内置），不会变空。
   - 发布：`node scripts/ops/publish-model-catalog.mjs --to /srv/yeschoy-download/public/apps`（在下载服务器上执行），发布前把 `catalog.json` 的 `verifiedAt` 改成新日期。
2. 安装包镜像：要用的话，把 `YESCHOY_APP_MIRROR_HOST`、`YESCHOY_APP_MIRROR_ADDR` 作为 env 加到 `release.yml` 的打包步骤里（值从仓库变量读取）。不加也能用，只是没有镜像。

旧流程用过的仓库变量 `DEPLOY_HOST` 已经没有任何 workflow 读取。

## 站点接入

- 任何 HTTPS 中转站都能接入。站点第一次出现时，桌面端会弹窗请用户确认，确认过的站点保存在应用数据目录的 `trusted-stations.json`。
- 站点没有部署桌面接口时，用户可以粘贴 sk- 令牌：桌面端会验证令牌并列出可用模型。
- 站点想做到一键登录，按 `docs/patch/new-api-desktop-connect/` 或 `docs/patch/sub2api-desktop-connect/` 打补丁即可。给站长看的完整说明见 [`station-owners.md`](./station-owners.md)。

## 清理 git 历史（不在真实仓库上执行）

真实仓库不改写历史。开源时建议另建一个新的公开仓库，用全新历史：

```bash
scripts/oss/clean-history.sh ../yeschoy-oss main
# 人工检查 ../yeschoy-oss，确认干净后再自己 push 到新的公开仓库
```

脚本只导出文件快照，删除内部目录，扫描内部地址和密钥形态（只列出位置），然后生成单个初始提交。它**不会推送**。

## 历史里出现过的密钥

| 密钥 | 位置 | 时间 | 处理 |
|---|---|---|---|
| Context7 API key `ctx7sk-4ddd****` | `deplink.html`（来自上游 CC Switch #286） | 2025-11-25 引入，2026-09-29 删除（219a8c50） | 这是上游项目的 key，不是我们的，已经随 CC Switch 公开。用全新历史开源就不会带上它。如果想负责任一点，可以通知上游作废。 |
| ccswitch 深链示例里的 `sk-…` | `deplink.html` | 同上 | 示例值，同上 |
| 测试夹具里的 `sk-…`、`AKIA…`、JWT 形态字符串 | `src-tauri/src/**` 的测试 | — | 都是假值 |

## 合作方商标图（partners）

历史树里曾有 `assets/partners/logos` / `banners`（多来自上游 CC Switch 展示用物料）。产品代码**不引用**这些路径。

**策略（本仓库已落地）：**

1. 公开树只保留 `assets/partners/README.md`，说明不附带商标二进制。
2. 官方/合作方发行若需展示物料，放在已获授权的**私有发行资源**里，不要提交回本公开仓库。
3. 用 `scripts/oss/clean-history.sh` 导出新历史时，会删除上述 logos/banners 目录。

## GitHub Secret scanning / Push protection（仓库设置，需维护者点一次）

本仓库若对社区可见，请在 GitHub 打开防护（文档步骤；合并代码**不会**自动打开）：

1. 打开 <https://github.com/DaydreamZXG/yeschoy/settings/security_analysis>
2. 启用 **Secret scanning**
3. 启用 **Push protection**（阻止把已知密钥形态推进仓库）
4. （建议）启用 **Dependabot alerts** / security updates

当前工作树里的 `sk-` / `AKIA` / JWT 形态字符串应只出现在测试夹具且为假值；若 scanning 报警，先当真实密钥轮换，再改夹具为明显假值。

## Git 历史说明（不改写真实仓库）

真实 `DaydreamZXG/yeschoy` **不强制** `git filter-repo`。开源对外「干净起点」推荐：

```bash
scripts/oss/clean-history.sh ../yeschoy-oss main
# 人工检查 ../yeschoy-oss 后，再决定是否 push 到新公开仓库或替换默认分支
```

历史中曾出现的 Context7 / 示例密钥见上文「历史里出现过的密钥」。启用 secret scanning 后，即使旧提交仍在，推送新提交时的密钥会被挡住。

## 发版

发版由 `.github/workflows/release.yml` 完成，各步骤和所需密钥见 [`deploy/self-update/README.md`](../deploy/self-update/README.md)。顺序：

1. 先合并只改版本号的 PR：`package.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tauri.conf.json` 四处一致。
2. 确认上文 Secret scanning / Push protection 已打开。
3. 在 Actions 里运行 **YesChoy Release**：先用 `dry-run`；通过后用同一版本号跑 `publish`，并在 `yeschoy-release` 环境里批准。
4. **验证**：匿名浏览器打开 Release 页可下载；`releases/latest/download/latest.json` 里是新版本；用干净机器安装后能完成一次「选应用 → 预览 → 取消」。
5. **模型目录热更新**与发版无关，另做；不要和发版绑在一起。
