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
| 窗口聚焦 / 重新可见 | `app/App.tsx` 的 `REFOCUS_MS` | 距上次 ≥ 30s |
| 站点离线时自动重试 | `app/App.tsx` 的 `retry` / `RETRY_MS` / `RETRY_MAX_MS` | 20s 起每轮翻倍（40s、80s……），封顶 5 分钟，连上后从头算；窗口隐藏时定时器到点也不试；定时器触发的重试带 `noRetry`，不再叠内部快速重试。网络恢复（`online`）或回到窗口时立刻试一次 |
| 打开账单页 | `app/App.tsx` 的 `LEDGER_FRESH_MS` | 已登录且账户 60s 内刷过就直接用 |
| 「检查」按钮 | `app/App.tsx` 的 `runCheckup` | 无（用户主动点） |

所有触发都走 `useAccountSession` 的 `refresh`：同一条线路上已经有一次 inspect 在跑时，后来的调用直接等它的结果，不再另起一遍扇出（single-flight）。手动点「重试」仍保留内部快速重试（`INITIAL_INSPECTION_RETRY_DELAYS_MS` = `[250, 750, 1500]ms`）。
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

应用更新（GitHub/Gitee，聚焦间隔 ≥5 分钟）、模型目录（编译期 URL，每次启动取一次）、应用安装镜像。

## 热点排序与建议

已做（`feat/cursor-changelog-tray` 分支）标「✅」，其余是待办建议。

1. **聚焦刷新 × 7~12 请求扇出**。✅ `REFOCUS_MS` 从 5s 提到 30s。
   - 待办：inspect 分层：余额（`/api/user/self`）随聚焦刷，`/api/pricing`、`/api/user/models`、`/api/status` 缓存 10~30 分钟，日志只在账单页打开时取。这要改 Rust 侧的 inspect，暂未动。
2. **离线轮询**。✅ 指数退避（20s→40s→80s…，封顶 5 分钟）；窗口隐藏时暂停；定时器驱动的重试不再走内部快速重试。
   - 待办：退避加随机抖动，避免站点恢复瞬间所有客户端同时回来。
3. **bootstrap 零缓存**：inspect 一次、读公告两次、登录轮询每次、接入都要。按 origin 在内存里缓存几分钟，契约报错时作废。（待办，Rust 侧）
4. **inspect 无 single-flight**。✅ 前端 hook 按线路合并在途 inspect。
5. **账单页每次打开必刷**。✅ 投影 60s 内刷过就直接用。
6. **接入时令牌翻页按分组重复**：一次接入只列一次，所有分组和回读复用结果。（待办）
7. **探测按模型扇出且计费**：可按「每分组一个代表模型」探测；同 origin+分组探测过的模型跳过（结果已持久化）；批量预算按请求数而不只按时间算。（待办）
8. **启动风暴**：inspect、公告（3 次 bootstrap）、更新检查、模型目录都落在头两秒。公告等第一次 inspect 完成后复用它的 bootstrap。（待办）
9. **模型目录随语言切换重取**。✅ `refreshModelCatalog` 移到只在启动时跑一次的 effect。这条不打站点，打的是目录服务。

本地桥一侧（不改变请求次数，只省本机开销）：✅ Codex 桥透传时只读 `model`，请求体原样发走；✅ Claude 桥直连 Anthropic 协议的站、且站点不要会话标记时，只替换顶层 `model` 那一段字节，其余原样发走，只有超限重试才整段解析。两座桥认不准（顶层不是对象、重复的 `model`、带转义的键名、坏 UTF-8 等）时都退回完整解析，结果与之前一致。

已经做得好的：公告（`features/news/useNotices.ts`：30 分钟间隔、隐藏时跳过、5 分钟聚焦门槛）、更新检查（5 分钟门槛）、会话刷新 single-flight、app-token 失败 300s 退避、用户流量零重发（唯一例外是 Claude 溢出重试一次）。
