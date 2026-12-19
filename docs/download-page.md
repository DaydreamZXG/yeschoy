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
| `/changelog/` | 更新日志：最近 10 个版本，最新一版展开（[`web/site/changelog/index.html`](../web/site/changelog/index.html)）；首页下载区另有最新一版的要点 |
| `/api/latest` | 最新版的 `version`、`publishedAt`、`notes` 和各安装包的地址与 SHA-256 |
| `/api/changelog` | 最近 10 个版本的正文，已清洗成纯文字块（`h1`/`h2`/`h3`/`p`/`quote`/`li`/`pre`，行内只有加粗和代码） |
| `/api/downloads` | 累计下载次数：`total`、分平台的 `platforms` 和 `updatedAt`；首页和下载页显示总数 |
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
[`kevincatcat/yeschoy`](https://gitee.com/kevincatcat/yeschoy/releases)。
令牌需能推送代码并管理发行版；未配置令牌、镜像失败或附件超过 100 MB 时不会阻止 GitHub 发布。
Gitee 普通仓库的发行版附件计入 1 GB 的总附件配额。
补传已有版本时，在 GitHub Actions 手动运行 **Mirror YesChoy release to Gitee**，
`tag` 默认为 `latest`，也可指定 `v0.5.8` 等已发布的标签。不会重新打包或发布 GitHub Release。
Gitee 上已有同名同大小的附件会跳过；同名但大小不符时会报错，不会上传重复附件。

应用内自动更新与本站无关，社区版直接读 GitHub Release 的 `latest.json`。

## 更新日志怎么来

同一个 `refresh-release.py` 顺带读 `https://github.com/DaydreamZXG/yeschoy/releases.atom`（公开订阅地址，不是 API），
取最近 10 个版本，也就是 GitHub Release 的正文（有 `docs/release-notes/v<版本>.md` 时是长文版，否则是 `notes` 那句话）。
正文 HTML 在服务器上收成只有文字的块，不留任何标签、属性和链接；页面再用 `textContent` 摆出来，
所以发布说明里写什么 HTML 都到不了页面上。只收 `releases/tag/vX.Y.Z` 形式、属于本仓库的条目。
读不到或一条能用的都没有时保留上一次的 `/api/changelog.json`，和下载跳转互不牵连（任一失败脚本都以 1 退出）。

## 下载次数怎么数

nginx 把 `/dl/*` 的请求另记一份 `/var/log/nginx/yeschoy_app_dl.log`（格式 `yeschoy_dl`：时间、方法、状态码、路径、UA，不记 IP）。
[`deploy/yeschoy-app/count-downloads.py`](../deploy/yeschoy-app/count-downloads.py) 每 10 分钟跑一次：
记住上次读到哪个文件的哪个位置，只读新增的完整行；logrotate 改名成 `.1` 后先把旧文件读完再读新文件。
每一次 GET 跳转都算一次下载，HEAD 和 UA 像爬虫的不算，`/dl/` 下不认识的平台也不算。
累计数存在 `/var/lib/yeschoy-app/downloads.json`（不公开）；这个文件坏了脚本直接报错，不会从 0 重新数。
对外只写 `/api/downloads.json`。

## 部署

```bash
rsync -a --delete --exclude api/ web/site/ 服务器:/var/www/yeschoy-app/
# 首次：nginx.conf → /etc/nginx/conf.d/yeschoy-app.conf，refresh-release.py、count-downloads.py → /opt/yeschoy-app/，
# cron → /etc/cron.d/yeschoy-app，再手动跑一次 refresh-release.py 和 count-downloads.py
```

启用下载计数那一次（`nginx -t && systemctl reload nginx` 之后）：

```bash
/opt/yeschoy-app/count-downloads.py
# 可选，只能做一次：从全站访问日志补上专用日志启用之前的下载（.gz 也行）。
# 只补专用日志第一条记录之前的，不会和已经数过的重复。
/opt/yeschoy-app/count-downloads.py --backfill /var/log/nginx/yeschoy_app_access.log*
```

`/etc/logrotate.d/nginx` 默认匹配 `/var/log/nginx/*.log`，新日志会一起轮转；要保留 `delaycompress`，
脚本轮转后要从未压缩的 `.1` 里把剩下的读完。
