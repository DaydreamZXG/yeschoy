# YesChoy 反馈中转（Cloudflare Worker）

客户端把用户写的反馈发到这个 Worker，Worker 替它在 GitHub 上开一个 issue。
用户不需要 GitHub 账号，也不用离开客户端。

为什么要有这一层：开 issue 要 GitHub 令牌。令牌放进客户端，任何人都能从安装包里
取出来；放在 Worker 里，客户端只知道一个网址。

> 现状：客户端已接入本 Worker（默认发往 `https://feedback.yeschoy.com/feedback`，
> 构建时可用 `YESCHOY_FEEDBACK_ENDPOINT` 覆盖），并在界面里保留了去 GitHub 公开提 issue 的退路。

## 部署（第一次，约 10 分钟）

要准备的：一个 Cloudflare 账号、Node 22、能管理目标仓库的 GitHub 账号。

### 1. 建一个专门收反馈的仓库

建议新建一个**私有**仓库（比如 `yeschoy-feedback`），不要用客户端的代码仓库：

- 应用里提交是匿名的，用户可能把密钥、账号、站点地址写进正文。下面的清理只挡得住
  常见的密钥写法，放在私有仓库里，漏了也不会公开。
- 匿名入口难免有重复的、刷的内容，不该进公开仓库的 issue 列表。
- 令牌只碰得到这个仓库。

代价：用户看不到自己那条反馈的进展；确认是真问题后要手动在公开仓库里重开一条
（GitHub 不允许把私有仓库的 issue 转到公开仓库）。

在新仓库里建一个标签 `from-app`（`bug` 和 `enhancement` 是 GitHub 自带的）。

### 2. 建一个只能管 issue 的 GitHub 令牌

GitHub 右上角头像 → Settings → Developer settings → Personal access tokens →
Fine-grained tokens → Generate new token：

- **Repository access**：Only select repositories，只选上一步那个仓库。
- **Permissions → Repository permissions → Issues**：Read and write。别的都不给。
- **Expiration**：选一个期限，到期前记得换（见下面「换令牌」）。

生成后把 `github_pat_…` 复制下来，只显示这一次。

### 3. 登录 Cloudflare

在本目录（`deploy/feedback-worker/`）下执行，会打开浏览器让你授权：

```bash
npx wrangler login
```

限流用到的配置要求 Wrangler 4.36.0 或更新，`npx wrangler --version` 可以看版本。

### 4. 改配置

打开 `wrangler.toml`，把 `GITHUB_REPO` 填成第 1 步的仓库（`所有者/仓库名`）。
不填的话接口一律回 `503 not_configured`。

### 5. 部署，再把令牌存进去

```bash
npx wrangler deploy
npx wrangler secret put GITHUB_TOKEN   # 提示输入时粘贴第 2 步的令牌
```

`deploy` 结束时会打印网址，形如 `https://yeschoy-feedback.<你的子域>.workers.dev`。
令牌只存在 Cloudflare 那边，不在仓库里，也不在 `wrangler.toml` 里。

### 6. 绑自己的域名（正式用建议做）

`*.workers.dev` 在国内多数网络下打不开。域名已经托管在同一个 Cloudflare 账号下
的话，取消 `wrangler.toml` 最后三行的注释、把域名改成你的，再 `npx wrangler deploy`
一次。也可以在控制台里点：Worker → Settings → Domains & Routes → Add → Custom Domain。

### 7. 试一下

```bash
curl -sS https://<你的网址>/health
# {"ok":true}

curl -sS -X POST https://<你的网址>/feedback \
  -H 'content-type: application/json' \
  -H 'x-yeschoy-client: desktop/0.5.12' \
  -d '{"kind":"bug","title":"部署测试","body":"这是一条测试，可以直接关掉。","version":"0.5.12","os":"macos aarch64"}'
# {"ok":true,"number":123,"url":"https://github.com/…/issues/123"}
```

去仓库里看那个 issue 在不在，看完关掉。

## 接口

`POST /feedback`，JSON，必须带请求头 `x-yeschoy-client: desktop/<版本号>`。

| 字段 | 必填 | 上限 | 说明 |
| --- | --- | --- | --- |
| `kind` | 是 | | `bug` 或 `experience` |
| `title` | 是 | 120 字 | |
| `body` | 是 | 4000 字 | |
| `version` | 是 | | 客户端版本号，如 `0.5.12` |
| `os` | 是 | 64 字 | 如 `windows x86_64` |
| `diagnostics` | 否 | 12000 字 | 客户端的诊断信息，会折叠着放在 issue 里 |
| `contact` | 否 | 120 字 | 用户留的联系方式，会写进 issue |

整个请求体不超过 32 KB，表里没有的字段一律拒收。

| 回复 | 含义 |
| --- | --- |
| `201 {"ok":true,"number":…,"url":"…"}` | 开好了 |
| `400 invalid_request` | 字段不对 |
| `403 client_required` / `415 json_required` / `413 too_large` | 请求头或大小不对 |
| `429 rate_limited` | 提交太快（同一个来源每分钟 3 次，全部来源每分钟 20 次） |
| `502 github_failed` | GitHub 那边没开成（令牌过期、仓库名写错、被 GitHub 限流） |
| `503 not_configured` | 没存令牌或仓库名格式不对 |

写进 issue 之前会做三件事：像密钥的串换成 `<key>`；`@某人` 不会真的提醒到人；
诊断信息包在代码块里。

## 日常

- **看日志**：`npx wrangler tail`。只记 GitHub 返回的状态码，不记请求内容。
- **换令牌**：按第 2 步重新生成，再执行一次 `npx wrangler secret put GITHUB_TOKEN`，
  然后在 GitHub 上删掉旧的。令牌泄露了也是这样处理。
- **改限流**：改 `wrangler.toml` 里两处 `limit`，重新 `npx wrangler deploy`。
  限流是按 Cloudflare 的每个机房分别计的近似值，不是精确上限。
- **停用**：在 GitHub 上删掉令牌，接口立刻回 `502`；或者在 Cloudflare 控制台删掉这个 Worker。

## 本地改代码

```bash
node --test deploy/feedback-worker/test/      # 在仓库根目录跑，不需要联网
```

想在本机起一个真的：在本目录建 `.dev.vars`（已被 gitignore），写一行
`GITHUB_TOKEN=github_pat_…`，然后 `npx wrangler dev`。这样提交的反馈会真的开出 issue。
