# 野菜中转站接口清单与调用频率预算

整理自代码通读（2026-01，版本 0.5.8，按开源分层后的目录核对过）。目标：看清应用对中转站的请求压力，防止误伤站点。前端在 `apps/desktop/ui/`，站点请求在 `crates/yeschoy-station/`；文中给的是文件和符号名，行号会漂移，找代码请搜符号。

## 总览：一次账户刷新 = 7~12 个站请求

`account_inspect`（领域实现在 `crates/yeschoy-station/src/account_v2.rs`）是频率最高的操作。一次完整 inspect（new-api 契约）：

1. `GET /api/desktop/v2/bootstrap`（每次必取，**无缓存**）
2. 必要时 `POST /api/desktop/v2/sessions/refresh`（access token 临期 30s 才刷）
3. 并行 6 个：`/api/user/self`、`/api/log/self/stat`、`/api/user/models`、`/api/pricing`（全量价格表，重）、`/api/status`、`/api/log/self?p=1&page_size=100&type=2`
4. 用量日志第 1 页满 100 行且未满 30 天时，并行补第 2~5 页

inspect 的触发点（前端）：

| 触发 | 位置 | 节流 |
|---|---|---|
| 启动时静默刷一次 | `domain/account/useAccountSession.ts` | 仅一次 |
| 窗口聚焦 / 重新可见 | `app/App.tsx` 的 `REFOCUS_MS` | 距上次 > 5s |
| 站点离线时轮询 | `app/App.tsx` 的 `retry` / `RETRY_MS` | 每 20s，**窗口隐藏也不停**；且每次 refresh 内部还会按 `INITIAL_INSPECTION_RETRY_DELAYS_MS`（`[250, 750, 1500]ms`）重试至多 4 次 inspect |
| 打开账单页 | `app/App.tsx` 的 `ledgerRead` | 无 |
| 「检查」按钮 | `app/App.tsx` 的 `runCheckup` | 无 |

## 分类清单

### 账户与会话

| 端点 | 触发 | 备注 |
|---|---|---|
| `GET /api/desktop/v2/bootstrap` | 几乎每个账户命令都要：inspect、登录轮询每次、公告（一次读公告取 2 遍）、打开钱包、接入、还原、loopback 检查 | **全应用最热的端点，零缓存** |
| `POST /api/desktop/v2/sessions/refresh` | token 临期 | 有 single-flight |
| `POST /api/desktop/v2/device-authorizations` + `/token` 轮询 | 用户点登录；轮询间隔由服务端 `pollAfterSeconds` 决定（下限 1s），遵守 `slow_down` / `retry_after` | 行为良好 |
| `DELETE /api/desktop/v2/sessions/current` | 退出登录 | 一次 |
| `POST /api/desktop/v2/connect-codes/exchange` | 网页发起连接、用户确认后 | 一次 |
| `POST /api/oauth/token` | 内置站 loopback OAuth | 一次 |
| `POST <app_tokens>`（中立契约站） | 每次 inspect 末尾，已有凭据则跳过；失败后 300s 不重试 | 行为良好 |

### 令牌（仅接入 / 还原时）

| 端点 | 触发 | 风险 |
|---|---|---|
| `GET /api/token/?p=N&size=100` | **每个计费分组一次完整翻页**（最多 20 页），串行；create 没回 id 时再列一遍 | 分组多、key 多的账号一次接入几十次请求 |
| `POST /api/token/` | 分组没有可复用 key 时 | 创建新 key |
| `POST /api/token/{id}/key` | 每分组一次 | 取回明文 |
| `DELETE /api/token/{id}` | 回滚并行、清理串行 | 一次一个 |

`/api/token/search` 已**故意弃用**（站方限 10 次/分钟）。

### 接入探测（真实计费！）

只对 codex_desktop / claude_code / claude_desktop 且非云端预设时跑：

- `POST /v1/responses`（max_output_tokens=16）：Codex 每个绑定模型一次
- `POST /v1/chat/completions`（max_tokens=16）：首个探测被明确拒绝时兜底
- `POST /v1/messages`（max_tokens=16）：Claude 每模型一次

每模型最多 3 次尝试（间隔 300ms，单次 8s），并发 2，整批预算 30s。**成功的探测产生约 16 个输出 token，是计费的**（结果记录在 probe_marks）。N 个模型最坏 6N 次真实补全。

### 站点探测

`GET /api/status`（4s 超时）：连接页输入站点时、点「检查」时。前端对超时还会自己重试一次。

### 本地桥转发的用户流量

Claude 桥 `/v1/messages`（溢出时**重试一次**，这是唯一例外）、Codex 桥 `/v1/responses` 或 `/v1/chat/completions`、OpenCode 系 `/v1/chat/completions`。全部不重试、不跟随重定向。`/v1/models` 和 `count_tokens` 都在本地回答，不到站点。

### 不打站点的远端请求

应用更新（GitHub/Gitee，聚焦间隔 ≥5 分钟）、模型目录（编译期 URL，启动一次，**但语言切换会重取**）、应用安装镜像。

## 热点排序与建议

1. **聚焦刷新（5s 节流）× 7~12 请求扇出**。用户来回切窗口，每分钟能打出几十次 `/api/pricing` 和日志读。
   - `REFOCUS_MS` 提到 60~120s；
   - inspect 分层：余额（`/api/user/self`）随聚焦刷，`/api/pricing`、`/api/user/models`、`/api/status` 缓存 10~30 分钟，日志只在账单页打开时取。
2. **离线轮询隐藏窗口也不停 + 内部 4 次重试**。站点 5xx 时每个开着的客户端每 ~22s 打约 4 次 bootstrap，故障期间全员锤站。
   - 指数退避加抖动（20s→40s→80s，封顶 5~10 分钟）；
   - `visibilityState === "hidden"` 时暂停；
   - 定时器驱动的重试不再走内部快速重试。
3. **bootstrap 零缓存**：inspect 一次、读公告两次、登录轮询每次、接入都要。按 origin 在内存里缓存几分钟，契约报错时作废。
4. **inspect 无 single-flight**：聚焦、账单页、检查按钮、重试定时器可以叠在一起各跑一遍完整扇出。在 hook 或 Rust 侧按线路合并同一个在途 inspect。
5. **账单页每次打开必刷**：投影新于 30~60s 就直接用。
6. **接入时令牌翻页按分组重复**：一次接入只列一次，所有分组和回读复用结果。
7. **探测按模型扇出且计费**：可按「每分组一个代表模型」探测；同 origin+分组探测过的模型跳过（结果已持久化）；批量预算按请求数而不只按时间算。
8. **启动风暴**：inspect、公告（3 次 bootstrap）、更新检查、模型目录都落在头两秒。公告等第一次 inspect 完成后复用它的 bootstrap。
9. **模型目录随语言切换重取**（`app/App.tsx` 里调 `refreshModelCatalog` 的 effect 依赖 `t`）：每进程取一次即可。这条不打站点，打的是目录服务。

已经做得好的：公告（`features/news/useNotices.ts`：30 分钟间隔、隐藏时跳过、5 分钟聚焦门槛）、更新检查（5 分钟门槛）、会话刷新 single-flight、app-token 失败 300s 退避、用户流量零重发（唯一例外是 Claude 溢出重试一次）。
