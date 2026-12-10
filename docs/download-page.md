# yeschoy.app：落地页、下载页、一键连接页

整站是 `public/` 目录里的静态文件，放在中转站那台服务器的 nginx 上（`/var/www/yeschoy-app`，
配置见 [`deploy/yeschoy-app/nginx.conf`](../deploy/yeschoy-app/nginx.conf)）。

## 路径

| 路径 | 内容 |
| --- | --- |
| `/` | 落地页：九个角色、三步开始、能接的应用、下载、开源与隐私（[`public/index.html`](../public/index.html)） |
| `/download/` | 精简下载页，客户端和一键连接页的“下载”都指向这里 |
| `/desktop/connect` | 站点一键连接页（[`station-connect-embed.md`](./station-connect-embed.md)） |
| `/dl/windows`、`/dl/mac`、`/dl/linux`、`/dl/linux-deb` | 302 跳到最新正式版的安装包；优先 Gitee，缺少镜像时用 GitHub |
| `/api/latest` | 最新版的 `version`、`publishedAt`、`notes` 和各安装包的地址与 SHA-256 |
| `/download.js`、`/connect.js` | 给站点嵌入用的脚本（`pnpm build:download` / `pnpm build:connect`） |

页面样式和脚本在 `public/site/`：`landing.css`、`landing.js`，角色立绘是
`src/assets/roster/portrait` 缩到 480×720 的副本，应用图标从 `src/assets/icons` 复制。

## 下载地址怎么来

[`deploy/yeschoy-app/refresh-release.py`](../deploy/yeschoy-app/refresh-release.py) 每 10 分钟跑一次
（`/etc/cron.d/yeschoy-app`）：先读 `releases/latest/download/latest.json` 拿版本号，再读该版本的
`SHA256SUMS.txt` 拿安装包文件名和校验值。Gitee 附件可匿名下载、大小一致且 SHA-256 校验通过后，
才优先用 Gitee。Gitee 探测遇到超时、TLS 或连接错误、HTTP 429 或 5xx 会重试；仍失败时，保留与当前
安装包信息一致的已校验链接。没有匹配缓存，或 Gitee 返回其他错误、HTML、大小或校验值不符时，回退到 GitHub。校验结果缓存在
API 输出旁，版本、文件名、URL、大小和校验值都与缓存一致时不会重复下载。脚本写出 `/api/latest.json` 和 nginx 片段
`/etc/nginx/snippets/yeschoy-app-dl.conf`，变了才重载 nginx。不调 GitHub 或 Gitee API。读不到 GitHub 清单时
保留上一次的结果；尚无跳转时回到 GitHub Releases 页。发新版后不用改页面。

GitHub 正式发布成功后，发布工作流用 `GITEE_TOKEN` 镜像到
[`zeng-xiangguo/yeschoy`](https://gitee.com/zeng-xiangguo/yeschoy/releases)。
令牌需能推送代码并管理发行版；未配置令牌、镜像失败或附件超过 100 MB 时不会阻止 GitHub 发布。
Gitee 普通仓库的发行版附件计入 1 GB 的总附件配额。
补传已有版本时，在 GitHub Actions 手动运行 **Mirror YesChoy release to Gitee**，
`tag` 默认为 `latest`，也可指定 `v0.5.8` 等已发布的标签。不会重新打包或发布 GitHub Release。
Gitee 上已有同名同大小的附件会跳过；同名但大小不符时会报错，不会上传重复附件。

应用内自动更新与本站无关，社区版直接读 GitHub Release 的 `latest.json`。

## 部署

```bash
rsync -a --delete --exclude api/ public/ 服务器:/var/www/yeschoy-app/
# 首次：nginx.conf → /etc/nginx/conf.d/yeschoy-app.conf，refresh-release.py → /opt/yeschoy-app/，
# cron → /etc/cron.d/yeschoy-app，再手动跑一次 refresh-release.py
```
