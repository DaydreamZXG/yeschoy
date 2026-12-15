# 开源发布准备清单

品牌与官方/开源隔离约定见 [`BRANDING.md`](./BRANDING.md)。

## 构建方式

社区版是唯一的发行版。

| 构建 | 怎么来 | 更新源 | 安装包镜像 | 远程模型目录 |
|---|---|---|---|---|
| 社区版（默认） | 正式包由 `.github/workflows/release.yml` 调 `deploy/self-update/build-local.mjs <平台> community` 构建；自己编译用 `pnpm build` | GitHub Releases 的 `latest.json`。正式包把 `src-tauri/community-updater.pub` 注入为 `YESCHOY_COMMUNITY_UPDATER_PUBKEY`；自己编译时没提供这个变量，自动更新就关闭，界面提示去 GitHub 下载 | 默认关闭；构建时设了 `YESCHOY_APP_MIRROR_HOST`（可选 `YESCHOY_APP_MIRROR_ADDR`）才启用。`release.yml` 不设 | `YESCHOY_MODEL_CATALOG_URLS`（兼容 `YESCHOY_MODEL_CATALOG_URL`）。`release.yml` 只在官方仓库默认注入 Gitee → GitHub → ergou 多源回退 |
| 旧官方 / 合作方包（已停止发行） | `build-local.mjs <平台> official\|partner` | 只用于桥接：设 `YESCHOY_BRIDGE_TO_COMMUNITY=1` 时按社区版编译、用旧通道密钥签名，让老用户最后一次从旧通道升级到社区版；不设时编入 `src-tauri/update-channels.json` 里的旧更新源 | 同上 | 同上 |

可选的构建期变量：`YESCHOY_GITHUB_REPO`（默认 `DaydreamZXG/yeschoy`）。

## 仓库变量（可选，只做一次）

1. 远程模型目录：官方仓库的 `release.yml` 默认使用 Gitee Raw → GitHub Raw → ergou；可用仓库变量 `YESCHOY_MODEL_CATALOG_URLS` 覆盖整个列表（逗号分隔的 HTTPS URL），旧变量 `YESCHOY_MODEL_CATALOG_URL` 可覆盖最后一个地址。fork 的发布工作流不注入官方地址。本地 `build-local.mjs` 接受同样的环境变量：优先用 URL 列表，否则用旧变量；都为空时只用内置目录。**其他站点不要填官方地址**，请发布自己的 HTTPS 目录。
   - 客户端行为：启动时按顺序从每个地址取得 JSON 及其 `.sha256`（若构建期编入了签名公钥则同时验 `.minisig`）；下载失败、校验不符、schema 不合法或 `verifiedAt` 不比当前新时尝试下一个地址。网络查询总时限 18 秒；全失败保留当前目录（缓存或内置）。
   - 发布：`node scripts/ops/publish-model-catalog.mjs --to /srv/yeschoy-download/public/apps`（在下载服务器上执行），发布前把 `catalog.json` 的 `verifiedAt` 改成新日期。不带签名参数时只写目录和 `.sha256`，并在 stderr 提醒「未签名」。
   - 目录签名（可选，官方仓库建议开）：`.sha256` 和目录放在同一台主机上，只能挡截断，挡不住有人换掉整台主机上的文件；签名的私钥不放在那台主机上，才能挡住。
     1. 生成密钥对：`minisign -G -p model-catalog.pub -s model-catalog.key`。客户端只认 Ed25519 密钥（公钥以 `RW` 开头）：minisign 0.11 默认就是，更新的版本默认生成别的算法，要加 `-E`。私钥离线保管，不要放进仓库或下载主机。
     2. 把 `model-catalog.pub` 第二行（公钥，不是密钥）设成仓库变量 `YESCHOY_MODEL_CATALOG_PUBKEY`，和上面的 URL 变量一样只有官方仓库会读。本地 `build-local.mjs` 读同名环境变量，格式不对会直接中止。
     3. 发布时加参数：`node scripts/ops/publish-model-catalog.mjs --to <目录> --sign-key <私钥文件> --pubkey <同一个公钥>`（需要本机有 `minisign` 命令；密码在终端里输入）。脚本先签、再用 `--pubkey` 验一遍，通过了才把目录、`.sha256`、`.minisig` 一起换上，签不上或验不过就什么都不发。
     4. **先发布带签名的目录，再发带公钥的新版本。** 老版本不看 `.minisig`，不受影响；编入了公钥的版本遇到没有签名的目录会拒绝，继续用内置目录。
     5. 没设公钥变量，客户端就只核对 sha256，行为和以前完全一样。公钥是编进程序的，换钥匙得发新版本：旧版本只认旧钥，遇到新钥签的目录会拒绝并继续用内置目录（不会出错，只是收不到目录更新）。
     6. 已经缓存在本机的目录读取时不重新验签（本机数据目录在用户自己的信任边界内）；从没有公钥的版本升级上来时，旧缓存继续有效，直到拉到下一份更新的、已签名的目录。
2. 安装包镜像：要用的话，把 `YESCHOY_APP_MIRROR_HOST`、`YESCHOY_APP_MIRROR_ADDR` 作为 env 加到 `release.yml` 的打包步骤里（值从仓库变量读取）。不加也能用，只是没有镜像。

旧流程用过的仓库变量 `DEPLOY_HOST` 已经没有任何 workflow 读取。

## 发布模型目录

- `contracts/model-catalog.json` 合入 `main` 后会触发 **Publish YesChoy model catalog**。工作流验证目录并将 JSON 和 SHA-256 一起提交到专用 `model-catalog` 分支；变更内容时必须提高 `verifiedAt`。也可在 `main` 上手动运行，内容不变时复用已发布提交。
- [GitHub Raw 正式源](https://raw.githubusercontent.com/DaydreamZXG/yeschoy/model-catalog/model-catalog.json)与 [Gitee Raw 国内镜像](https://gitee.com/zeng-xiangguo/yeschoy/raw/model-catalog/model-catalog.json)均在原地址加 `.sha256` 读取校验文件。镜像使用 `yeschoy-release` 下的 `GITEE_TOKEN`，只更新 Gitee 的 `model-catalog` 分支；失败会告警，可手动重跑，不影响 GitHub 发布。
- 旧客户端仍访问 ergou；过渡期在下载服务器按上面的手动步骤同步同一版目录。该工作流不改安装包或应用内更新源。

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

1. 先合并只改版本号的 PR：`package.json`、`src-tauri/Cargo.toml`、仓库根的 `Cargo.lock`、`src-tauri/tauri.conf.json` 四处一致。
2. 确认上文 Secret scanning / Push protection 已打开。
3. 在 Actions 里运行 **YesChoy Release**：先用 `dry-run`；通过后用同一版本号跑 `publish`，并在 `yeschoy-release` 环境里批准。
4. **验证**：匿名浏览器打开 Release 页可下载；`releases/latest/download/latest.json` 里是新版本；用干净机器安装后能完成一次「选应用 → 预览 → 取消」。
5. **模型目录热更新**与发版无关，另做；不要和发版绑在一起。
