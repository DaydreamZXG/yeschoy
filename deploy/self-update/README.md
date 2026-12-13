# 构建与发布脚本

> 本目录现在的用途：给 `.github/workflows/release.yml` 打社区版安装包。社区版是唯一的发行版。后面两节「历史方案存档」记录的是已经停用的流程，只供追溯，不要照着发版。

## 现行发布流程（`release.yml`）

在 GitHub Actions 里手动运行 **YesChoy Release**，填三个参数：`version`（必须等于 `package.json`、`apps/desktop/src-tauri/Cargo.toml`、`apps/desktop/src-tauri/Cargo.lock`、`apps/desktop/src-tauri/tauri.conf.json` 里的版本）、`mode`（先 `dry-run`，再 `publish`）、`notes`（1–600 字）。

1. **gate**（ubuntu-24.04）：`publish` 只能从 `main` 运行；四处版本一致，并且严格大于最新的 GitHub release；依次跑 `pnpm typecheck`、`pnpm test:unit`、`deploy/yeschoy-app` 和 `scripts/ci` 两组 Python unittest、`cargo fmt --check`。
2. **renderer**：`pnpm build:renderer`，把 `dist/` 交给后面三个打包任务。
3. **windows**（ubuntu-24.04）：`scripts/ci/setup-windows-cross.sh` 装好 cargo-xwin、Zig 和 NSIS，再用 `build-local.mjs windows community <输出目录>` 交叉编译。没有 Authenticode 签名。
4. **macos**（macos-15）：临时钥匙串导入 Developer ID 证书；`build-local.mjs macos community`；`notarize-local.mjs` 公证 App 和 DMG（`scripts/ci/notarize-wait.sh` 轮询结果）；最后 `build-local.mjs macos-finalize`。
5. **linux**（ubuntu-22.04，glibc 较老，打出来的包在新发行版上也能跑）：`build-local.mjs linux community` 打 AppImage 和 deb。
6. **release**：`community-release.mjs` 用 `apps/desktop/src-tauri/community-updater.pub` 逐个验签，写出 `latest.json` 和 `SHA256SUMS.txt`。`publish` 模式下要先在 `yeschoy-release` 环境审批，然后 `gh release create v<版本> --latest`，再跑 `scripts/ci/mirror-gitee-release.py` 镜像到 Gitee。镜像这一步失败不会挡住 GitHub 发布。

三个打包任务都从 `yeschoy-signing` 环境取密钥：`UPDATER_KEY_COMMUNITY`（社区版更新签名私钥）。macOS 另外需要 `APPLE_DEVELOPER_ID_P12`、`APPLE_DEVELOPER_ID_P12_PASSWORD`、`KEYCHAIN_PASSWORD`，以及公证用的 `APPLE_API_KEY_P8`、`APPLE_API_KEY_ID`、`APPLE_API_ISSUER_ID`（或者 `APPLE_ID`、`APPLE_APP_PASSWORD`、`APPLE_TEAM_ID`）。镜像 Gitee 用 `GITEE_TOKEN`，没配置就跳过。缺了哪一项，对应任务在第一步就会失败，并列出缺失的名字。

下载站 yeschoy.app 不用手动改：服务器上的 `deploy/yeschoy-app/refresh-release.py` 每 10 分钟读一次最新 release，见 [`docs/download-page.md`](../../docs/download-page.md)。

## 本地构建

```sh
node deploy/self-update/build-local.mjs <windows|macos|macos-finalize|linux> community /绝对路径/release/internal/<本次目录>
```

- 输出目录必须在仓库的 `release/internal/` 下（已被 gitignore）；脚本不会覆盖已有的安装包。
- 固定用 Rust 1.94.0（开发和 CI 用 1.95）。社区版构建会注入 `apps/desktop/src-tauri/community-updater.pub` 作为更新公钥。
- 可选环境变量：`YESCHOY_MODEL_CATALOG_URL`（远程模型目录，必须是 https）、`YESCHOY_MODEL_CATALOG_PUBKEY`（目录的 minisign 公钥，设了客户端就要求目录带签名）、`YESCHOY_CARGO_XWIN`、`YESCHOY_NSIS_HOME`、`YESCHOY_ZIG`。
- `official`、`partner` 两个旧版别仍然被接受，只用于桥接：设 `YESCHOY_BRIDGE_TO_COMMUNITY=1` 时按社区版编译，但用旧通道的密钥签名，让旧版用户最后一次从旧通道升级到社区版。

## 本目录的文件

| 文件 | 现行流程用不用 |
|---|---|
| `build-local.mjs` | 用。三个平台的打包入口 |
| `notarize-local.mjs` | 用。macOS 公证、生成 DMG、校验 |
| `community-release.mjs` | 用。验签，生成 `latest.json` 和 `SHA256SUMS.txt` |
| `local-signing.mjs` | 用。`build-local.mjs` 调它给更新构件签名；`scripts/ci/restore-updater-key.sh` 和 `verify-updater-key.sh` 依赖它的密钥目录 |
| `llvm-rc` | 用。Windows 资源编译的包装脚本 |
| `prepare-candidate.mjs`、`publish.py`、`publish_variant.py`、`probe_variant_release.py`、`activate-origin.py` | 不用。旧双通道发布在下载服务器上用的工具，`release.yml` 不调用 |

---

# 历史方案存档一：0.4.16 起的本地构建与双通道发布（已停用）

> 下面记录的是 official/partner 双通道、ergou 下载服务器和 SSH 上传的旧流程。当时的 `yeschoy-release.yml` 已经删除；2026-10-20 开源整理时，下载服务器运维文件（`download-origin/`、`vendor-sync/`、部署回执）和依赖它们的 `test_variant_release.py`、`probe_public_release.py` 已移到私有运维仓库。

当时使用用户确认的本地打包流程，不依赖 GitHub Actions 额度或 Secret。主版与朋友版第一次必须手动安装各自的 0.4.16 或更新版本；0.4.15 及更早版本的共用更新地址无法区分版别，永久返回 HTTP 204。

| 版别 | 登录确认页 | 更新清单 | 官网下载清单 |
| --- | --- | --- | --- |
| official 主版 | `https://yeschoy.com` | `https://ergou.qzz.io/updates/official/stable.json` | `https://ergou.qzz.io/releases/yeschoy-official.json` |
| partner 朋友版 | `https://ai.yeschoy.io` | `https://ergou.qzz.io/updates/partner/stable.json` | `https://ergou.qzz.io/releases/yeschoy-partner.json` |

官网按钮应使用以下永久地址；后续版本发布会在服务器原子切换实际文件，网页无需再修改版本号：

- 主版 Windows：`https://ergou.qzz.io/releases/official/yeschoy-windows-x86_64-installer.exe`
- 主版 macOS：`https://ergou.qzz.io/releases/official/yeschoy-macos-universal-installer.dmg`
- 朋友版 Windows：`https://ergou.qzz.io/releases/partner/yeschoy-windows-x86_64-installer.exe`
- 朋友版 macOS：`https://ergou.qzz.io/releases/partner/yeschoy-macos-universal-installer.dmg`

版别由构建时登录确认页配置决定，不读取用户会话、IPC 或网址参数。账户/API/线路配置没有因为分通道而更换。两版各有独立的 Tauri 公钥；注册表见 `apps/desktop/src-tauri/update-channels.json`。这是更新通道隔离，不是同时安装两个独立应用：两版仍使用同一应用标识和安装目录。

## 当时的本地流程

1. 同步 `package.json`、Cargo 与 Tauri 版本，生成一次 renderer 生产构建。使用 Rust 1.94.0、已缓存的 cargo-xwin/NSIS 和 Xcode；Windows 资源由 Zig RC 当次编译，不能复用上一版资源。
2. `node deploy/self-update/local-signing.mjs init official`（或 `partner`）只在首次生成密钥。密钥位于用户配置目录的 `yeschoy-release/updater-v2`，另有同机 `updater-v2-backup`。目录 0700、文件 0600；**这是无口令私钥的本地权限保护，不是加密备份，也不是异地备份**。不要删除、重新生成、提交或上传私钥。
3. `node deploy/self-update/build-local.mjs windows official /绝对路径/release/internal/本次目录`；另一版换 `partner`。两版顺序构建，避免共享缓存混入不同登录域名。Windows 沿用中文自定义 NSIS；本次没有 Authenticode 证书，不能声称通过微软代码签名。Tauri 更新签名仍必须通过。
4. Mac 使用同脚本的 `macos` 阶段，之后 `notarize-local.mjs /本次目录/macos official submit-app`。分阶段执行 `status-app`、`app-to-dmg`、`status-dmg`、`verify-dmg`；只有 Apple 返回 Accepted 并验证 staple/Gatekeeper 后才能执行 `build-local.mjs macos-finalize ...`。另一版同理。生成双架构 DMG 与 updater `.app.tar.gz`，两者分别签名。
5. 将每版三个精确构件（EXE、DMG、App tar.gz）和各自 `.sig` 汇总到私有 candidate 目录。先用 `publish_variant.py` 对本地临时 public 根目录进行一次真实验签提升；再上传到服务器私有 incoming 目录。不要上传整个工作目录或密钥目录。
6. 部署 Caddy 双通道路由前备份原配置并验证；只重启 `yeschoy-download-origin`，不更改共享入口、第三方下载或旧版本构件。旧 stable/beta 路由即使残留文件也固定 204。
7. 服务器使用独立 minisign 重新验签。发布器内部持有 `/opt/yeschoy-download/publish.lock`，每版分开调用：

```sh
python3 publish_variant.py publish --root /srv/yeschoy-download/public \
  --variant official --lock /opt/yeschoy-download/publish.lock \
  --candidate /opt/yeschoy-download/incoming/本次目录/candidate \
  --version 0.4.16 --notes /opt/yeschoy-download/incoming/本次目录/release-notes.txt \
  --channel-config /opt/yeschoy-download/incoming/本次目录/update-channels.json
```

构件固定存放于 `/updates/releases/{variant}/{version}/`，同一路径不可换字节。发布器同时把上述永久下载名原子指向已验签的对应安装包；受保护回滚会恢复上一版永久下载。清单依次原子替换，健康状态最后更新；两份清单不是跨文件数据库事务。私有发布水位阻止重复发布/降级，包括撤回后重放。

8. `probe_variant_release.py --version 0.4.16 --channel-config apps/desktop/src-tauri/update-channels.json --candidate /本次候选目录 --minisign /minisign路径` 验证两版公网清单、完整构件 SHA-256、真实签名、Range、健康状态和旧通道 204。探针没有安装或启动用户应用，不能代替真实设备端到端更新验收。

## 回滚和单通道停用

```sh
python3 publish_variant.py rollback --root /srv/yeschoy-download/public \
  --variant official --lock /opt/yeschoy-download/publish.lock --expected-sha256 本次发布收据的manifestSha256
python3 publish_variant.py disable --root /srv/yeschoy-download/public \
  --variant partner --lock /opt/yeschoy-download/publish.lock --expected-sha256 当前朋友版清单SHA256
```

回滚要求当前更新和官网清单都仍等于本次发布收据，拒绝覆盖后来发布。停用只撤下指定更新清单，不影响该版手动下载。两种操作都保留另一版、第三方目录、不可变安装包和版本水位。

测试：当时用 `deploy/self-update/test_variant_release.py`，已随运维文件移出公开仓库。

边界：现有 `vendor-sync` 定时器仅把第三方构件同步到私有暂存区，现有公开第三方目录保留。本次不调用旧的第三方人工发布器；其健康协议仍要求 `updatesPublished: false`，后续再次提升第三方构件前需要迁移到共享锁和保留双通道字段的协议，不能用旧发布器覆盖当前健康状态。

## 当时的 GitHub Actions 发布（`yeschoy-release.yml`，已删除）

与上面的本地流程等价，复用同一批脚本：Windows 在 Linux 上用 cargo-xwin + Zig RC + makensis 3.12（`scripts/ci/setup-windows-cross.sh`）执行 `build-local.mjs windows`；Mac 在 macos-14 上执行 `build-local.mjs macos` → `notarize-local.mjs`（通过 `scripts/ci/notarize-wait.sh` 轮询）→ `macos-finalize`；`prepare-candidate.mjs` 汇总 12 个文件，并对以线上清单为种子的临时根目录试发布两版。`mode=dry-run` 到此为止；`mode=publish` 在 `yeschoy-release` 环境审批后经 SSH 上传到 `incoming/` 并调用服务器上 root 所有的 `/opt/yeschoy-download/bin/yeschoy-publish`，最后运行 `probe_variant_release.py`。

Environment `yeschoy-signing`：`UPDATER_KEY_OFFICIAL`、`UPDATER_KEY_PARTNER`（各自私钥文件的 base64）、`APPLE_DEVELOPER_ID_P12`、`APPLE_DEVELOPER_ID_P12_PASSWORD`、`KEYCHAIN_PASSWORD`，以及公证用 `APPLE_API_KEY_P8`、`APPLE_API_KEY_ID`、`APPLE_API_ISSUER_ID`（或 `APPLE_ID`、`APPLE_APP_PASSWORD`、`APPLE_TEAM_ID`）。Environment `yeschoy-release`（需审批）：`DEPLOY_SSH_KEY`、`DEPLOY_KNOWN_HOSTS`，变量 `DEPLOY_USER`。缺少任何一项时对应任务会在第一步失败并列出缺失的名字。

`build-local.mjs` 新增可选环境变量 `YESCHOY_CARGO_XWIN`、`YESCHOY_NSIS_HOME`（与已有的 `YESCHOY_ZIG` 一样，不设置时仍使用本机默认路径）。

---

# 历史方案存档二：0.4.15 单通道 GitHub 工作流（已停用）

以下是旧流程记录；共用清单已经退役，不能用它发布 0.4.16+ 双通道。旧 `publish.py` 的文件工具函数由新发布器复用，但旧 CLI 不是当前发布入口。

这条链路只发布 YesChoy 自身，不读取或修改模型、账户、线路、第三方安装目录或用户配置。候选构建与公网发布是两个独立动作：候选任务成功不会自动更新任何用户。

## 信任边界

- 客户端只内置 Tauri updater 公钥；更新私钥仅保存在 GitHub Actions Secret。
- Windows 公开安装包必须具有有效且未过期的 Authenticode 签名；macOS App 与 DMG 必须通过 Developer ID、公证和 stapler 校验。
- updater 的 macOS、Windows 构件还必须具有客户端内置公钥可验证的 Tauri/minisign 签名。
- `ergou.qzz.io` 只保存公开安装包、更新构件、签名文本和清单，不保存任何签名私钥。

## 第一步：生成私有候选构件

在 GitHub Actions 手动运行 `Yeschoy Signed Update Candidate`，输入与 `package.json`、`apps/desktop/src-tauri/tauri.conf.json`、`apps/desktop/src-tauri/Cargo.toml` 完全一致的稳定版本号。任务会完成依赖审计、前后端测试、Windows 原生签名以及 macOS 签名/公证，并生成保留 14 天的私有 artifact。

所需 Secrets：

- `TAURI_SIGNING_PRIVATE_KEY`、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
- `WINDOWS_CERTIFICATE`（PFX 的 base64）、`WINDOWS_CERTIFICATE_PASSWORD`、`WINDOWS_TIMESTAMP_URL`
- `APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`KEYCHAIN_PASSWORD`
- `APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID`

任何 Secret 缺失、原生签名无效、公证失败或测试失败都会使候选任务失败，且不会发布。

## 第二步：人工提升为稳定版

候选安装包完成真实 Windows/macOS 验收后，手动运行 `Promote Yeschoy Stable Release`：

1. 输入同一版本号和候选 workflow run ID；
2. 填写 1–600 字公开更新说明；
3. 输入 `PUBLISH <版本号>`；
4. 通过 `yeschoy-production` Environment 的审批（建议启用 required reviewers）。

提升任务只接受来自同一仓库、同一提交、成功完成的候选任务；它重新检查精确文件集合、SHA-256 和两个 updater 签名。随后通过固定 SSH host key 把文件送入服务器独立暂存目录，在排他锁内复制版本化构件，并依次原子替换：

- `/releases/yeschoy.json`：官网 Windows/macOS 下载清单，含 URL、大小和 SHA-256；
- `/updates/stable.json`：Tauri 稳定更新清单，含三个目标和 updater 签名；
- `/health.json`：只在前两者成功后标记更新已发布。

所需 Environment Secrets：

- `DOWNLOAD_ORIGIN_USER`：仅允许安全用户名字符；
- `DOWNLOAD_ORIGIN_SSH_KEY`：发布专用 SSH 私钥；
- `DOWNLOAD_ORIGIN_HOST_KEY`：预先核验的下载服务器（仓库变量 `DEPLOY_HOST`）known_hosts 行。

不得在工作流中使用账户密码，也不得用 `ssh-keyscan` 临时信任未知主机。

## 原子发布器

服务器端等价命令如下；生产流程由工作流生成，不应手工拼接未校验文件：

```sh
python3 publish.py publish \
  --root /srv/yeschoy-download/public \
  --version 0.4.15 \
  --notes /opt/yeschoy-download/incoming/RUN/release-notes.txt \
  --platform darwin-aarch64=/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-macos-universal.app.tar.gz,/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-macos-universal.app.tar.gz.sig \
  --platform darwin-x86_64=/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-macos-universal.app.tar.gz,/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-macos-universal.app.tar.gz.sig \
  --platform windows-x86_64=/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-windows-x86_64.nsis.zip,/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-windows-x86_64.nsis.zip.sig \
  --installer macos-universal=/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-macos-universal-installer.dmg \
  --installer windows-x86_64=/opt/yeschoy-download/incoming/RUN/yeschoy-0.4.15-windows-x86_64-installer.exe
```

同版本重放、降级、路径穿越、符号链接、空文件、不完整目标、重复目标和已有异字节对象全部失败关闭。版本化构件不可覆盖。

## 自动回滚与紧急停用

提升后的公网探针若失败，工作流会用发布收据中的当前/上一版清单哈希执行 compare-and-swap 回滚；如果期间已有另一项发布改动清单，回滚会拒绝覆盖它。历史清单保存在各自 `history/` 目录，版本化构件不会删除。

推广使用 `probe_public_release.py` 同时验证健康状态、更新清单、官网安装清单和清单引用的每个公网构件。构件必须通过 HTTPS 一字节 Range 请求并返回可信的 `Content-Range`；官网安装包的总大小还必须与清单完全一致。清单存在但文件 404、路由错误或大小不符都会使推广失败并触发上述精确回滚。

需要紧急关闭自动更新频道时可运行：

```sh
python3 publish.py disable --root /srv/yeschoy-download/public
```

该命令只撤下 `/updates/stable.json` 并更新健康状态，不撤下官网安装包清单，也不影响第三方应用目录。没有稳定清单时 Caddy 返回空 HTTP 204，旧客户端仍可继续使用。

0.4.13 及更早版本没有更新器，因此仍需手工安装第一个支持自动更新的版本；服务器清单无法跨过这一次性引导边界。
