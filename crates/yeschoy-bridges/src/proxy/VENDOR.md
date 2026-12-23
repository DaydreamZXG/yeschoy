# vendored 自 cc-switch

来源：`github.com/farion1231/cc-switch`
提交：`4e9fb3075fa6bd495bbe9da040d85c5f4272f38b`（tag `v4.0.60`，2026-12-21）
取回日期：2026-12-23

## 规矩

`src/proxy/` 下除 `mod.rs` 与本文件外，**每个文件都与上游逐字节相同**。
`proxy::tests::vendored_files_are_unmodified` 守着这条：改一个字节测试就红。

野菜特有的行为**写在我们自己的文件里、包着调用**上游的公开入口，不要改这里。
上一次 vendoring（`23c12bd3` 之前）把逻辑打进了上游文件，于是每次同步都要
重打一遍补丁 —— 那正是这次要避免的。

## 边界

这个目录是一个独立的「协议转换」模块，项目里只有三个文件引用它
（`proxy::tests::only_the_bridges_reach_into_the_vendored_code` 与 `check_module_boundaries.py` 守着）：

- `codex_responses_bridge.rs`：Codex 的 Responses 格式 ↔ Chat 格式，以及
  ↔ Anthropic Messages 格式（转出去的请求在这里注入缓存断点）；
- `claude_bridge/chat.rs`：Claude 的 Anthropic 格式 ↔ Chat 格式；
- `claude_bridge/responses.rs`：Claude 的 Anthropic 格式 ↔ OpenAI Responses 格式。

其余代码要做协议转换，调用这两个文件里我们自己写的入口。

这样做是为了两件事：出处一目了然（来自 CC Switch 的就是这个目录，不多不少）；
将来换成自己的实现时，只需要改这两个文件。

## 怎么重新同步

取一个**已经发布的 tag**，不取当天的 main：上游几乎每天都在修，刚合进去的提交
还没经过它自己的一轮发布。

```bash
SHA=<上游某个 tag 对应的 commit>
curl -sSL "https://codeload.github.com/farion1231/cc-switch/tar.gz/$SHA" | tar -xz -C /tmp
cd crates/yeschoy-bridges/src/proxy
for f in $(find . -name '*.rs' ! -name mod.rs | sed 's|^\./||'); do
  cp "/tmp/cc-switch-$SHA/src-tauri/src/proxy/$f" "$f"
done
shasum -a 256 $(find . -name '*.rs' ! -name mod.rs | sed 's|^\./||' | sort)
# 把上面的 sha256 更新进下面的表和 mod.rs 的 VENDORED，改掉本文件开头的提交号，
# 再跑 cargo test -p yeschoy-bridges --lib
```

三个 `mod.rs`（本目录、`providers/`、`usage/`）是我们自己写的子集版，不要拿上游的覆盖。

同步后编译报缺模块，说明已 vendored 的文件开始引用上游别的文件（或上游把一个文件
拆成了几个）：把缺的那个也取来，在 `mod.rs` 里登记、在下面的表里加一行。报的是
`crate::provider::…` 里缺字段，就照上游的 `src/provider.rs` 把
`crates/yeschoy-bridges/src/provider.rs` 里那个结构体补齐。

同步后**必须跑全量测试**：上游这些文件自带单测，它们是行为对不对的判据。
我们自己的两座桥也有测试，上游改了语义它们会红 —— 那是要看一眼的地方，不是噪音。

## 已 vendored 的文件

| 文件 | sha256 |
| --- | --- |
| `cache_injector.rs` | `27b50945ead1840ba8ff941bfb9f9be2dd77d1f18aaeb9de36de99fb2c3388e8` |
| `error.rs` | `a1247f0f57119c2a32d7787662b47f48682af9435d16850bc5893bae255f047c` |
| `json_canonical.rs` | `c02077c1c330af29d41ee9b63e7d90424894f92d839e2d06a8bbdbb534b4b68b` |
| `providers/codex_chat_common.rs` | `34938fcb769ee044f7d46ee16e44ed8088fae7acf8f9dd08d1ca4e7c29193c19` |
| `providers/codex_chat_history.rs` | `4cd3ae069a8857c5073221f6d69d8e32b868677915d3771b226b12f744c6157a` |
| `providers/codex_chat_tool_history.rs` | `31ea22a5ecb5a450a307609884f63dcaac322c0b48b2275bcc52f9797b38f31c` |
| `providers/codex_compaction.rs` | `a3fee4ba21ec3b5ff85701744a80289c25e60162340716d8a88c393710dd81c1` |
| `providers/codex_responses_arguments.rs` | `a1f117571180471fe0303c1f8bab32050067b8b720057d52003e7af7eee1beee` |
| `providers/codex_responses_sse.rs` | `1cce4787a3cc723b04426c42f0bf9cb10d7362dadc167d82445dc66307a1b9e5` |
| `providers/inline_think.rs` | `6c9da28dea48980a0334016b801926842f031b3e3bc7e35ccd7dd61e71062617` |
| `providers/reasoning_bridge.rs` | `8607e9bd5bd48f404eda3755711614293b7851b457bbca5360fd5e1c745cfb30` |
| `providers/responses_late_arguments.rs` | `2f742e19c6504546bebc2c2136282cc97b5823baa4827e1a26f4bcc3cf952526` |
| `providers/streaming.rs` | `b730878b336b4780bba05435d7bee61623a00c237de3fb8fc1b755d1a624d5f1` |
| `providers/streaming_codex_anthropic.rs` | `d18396671a62e1e104b1ef87a2144d6624c72e1fd01f3ec71ea6e5f622f1bdd2` |
| `providers/streaming_codex_chat.rs` | `b1c6e0a67e770fd63e8ea7749060fc011b436c6d0d140f41fd5a74cb70e6f60b` |
| `providers/streaming_responses.rs` | `eb39a1a62d309f9d706c6e866f6cc8f86d6a8b00998888b3ce5a590d01629b05` |
| `providers/streaming_responses/tests.rs` | `803657a4affab76cd8e5954bd13d82cb9227377684b201618a3dff22565d7506` |
| `providers/transform.rs` | `fde8e5c01c6066430bfb3163543323510304a54765b0cef3083010d1d3eb0ee4` |
| `providers/transform_codex_anthropic.rs` | `b8e53542bec107599da3b195c41de5de864c8184d00eef5ab20f502032f37ba6` |
| `providers/transform_codex_chat.rs` | `219e39d0d13bf58c79e102f4d0a839637fde1ddb3ecdb530608c25b0695645ab` |
| `providers/transform_codex_chat/tests.rs` | `dffeeeedba6735c38d0c05f1596aff5f6ffa61200b0a62a6f8b93d793156ef44` |
| `providers/transform_codex_chat_gemini_schema.rs` | `0623918514645f59fb49c7cf46642bb896bd2fde93da9caaa8dcfdbc75d2a91c` |
| `providers/transform_codex_chat_moonshot_schema.rs` | `b4496d32a70ca312a5b47588064686d98b02d6b480fd34126ceb8a651a6ad5b2` |
| `providers/transform_responses.rs` | `3c329efd2758144106f66bf496c925bb0b24b5cb40757776bc8c24dfae77003e` |
| `providers/transform_responses/tests.rs` | `eb88daa89d9c10c99b35d92ed01cd4e81ed2001a320fba8462ed8464c1b6f3bc` |
| `sse.rs` | `b72af790534be0ed3793459cad60c28ea3c930b3d6758aa3cd3b88c79cb01cb1` |
| `thinking_optimizer.rs` | `8cd8af3a7d187be86d1b716ef4300ba684b781cd5c2d8ccee044f4be98bcd075` |
| `tool_media.rs` | `e0c66c3c2cd9e4e8c1fc2a15ab6eeb81b79ff22fc07be7568d9e3fb4bf41432e` |
| `types.rs` | `2e61061cf253ebab72759882b051a1f1ce692ceb953dd1417d227bfde3781310` |
| `usage/parser.rs` | `2e4494e2a5874af3908683eab3a1fdece6e25b8ca030559d3fc4a30c5bfa02b7` |

## 依赖

vendored 的文件带来了四个直接依赖。**四个的对应版本都已在本地 registry 缓存里**，
所以不产生新下载，`--offline` 出包不受影响：

| crate | 谁需要 | 备注 |
| --- | --- | --- |
| `thiserror = "2.0"` | `error.rs` | 2.0.18 本来就在 lock 里 |
| `bytes = "1.5"` | `providers/codex_responses_sse.rs` | 1.11.1 本来就在 lock 里 |
| `async-stream = "0.3"` | `providers/streaming.rs` | 0.3.6 不在 lock、但在缓存里 |
| `uuid = { "1.11", features = ["v4"] }` | `usage/parser.rs` | 1.22.0 本来就在 lock 里 |

**再 vendor 新文件时预期还会冒出依赖**。判断标准：先查
`~/.cargo/registry/cache/` 有没有，有就只改 lock、不动网络。

2026-12 同步到 `v4.0.52`、再到 `v4.0.57` 时文件从 12 个变成 24 个，没有带来新依赖，`Cargo.lock` 没动：
新文件用到的 `base64`、`sha2`、`tokio`、`log` 本来就在。

## 刻意没取的上游文件

- `proxy/usage/calculator.rs`、`proxy/usage/logger.rs` —— 成本计算与
  **把用量写进 cc-switch 自己的存储**。野菜的用量走服务端账单，不需要，
  也不该让它往别处写。`usage/mod.rs` 因此是我们写的子集版。
- `proxy/forwarder.rs`、`handlers.rs`、`server.rs`、`provider_router.rs` 这些运行时的
  部分 —— 它们连着上游自己的数据库、设置、托盘和账号登录。野菜的转发在
  `local_bridge`，这里只取**纯转换**：进来一段 JSON 或一条流，出去另一种格式，
  不碰文件、网络、进程和环境变量。再取新文件时守住这一条。

## 与 clippy 的关系

我们的 clippy 可能比上游 CI 用的那版严，于是 vendored 文件会挑出 lint
（已遇到：`transform_codex_chat.rs` 里的 `clippy::op_ref`）。

**一律在 `mod.rs` 的模块声明上 `#[allow(...)]`，绝不改文件。** 改一个 lint
看着无害，但它会让下次 `cp` 同步覆盖掉你的修改、或者制造一个假冲突 ——
本地分叉就是这么一行一行长出来的。

## 与 `cargo fmt` 的关系

两边都用 rustfmt 默认配置（双方都没有 `rustfmt.toml`），所以 `cargo fmt`
跑过之后 vendored 文件哈希不变，不会和守卫测试打架 —— 已实测。

**万一将来某个上游文件不是 rustfmt-clean 的**，`cargo fmt` 会改动它、守卫随即变红。
那时**不要**为了让测试通过就接受 fmt 的改动（那等于开始维护一份本地分叉），
应当把该文件排除在 fmt 之外，或向上游提 issue。

## 与系统代理的关系

上游 `error.rs` 自带的 `describe_reqwest_error_keeps_cause_and_drops_url` 连本机一个刚释放的端口，
期望连接被拒。`v4.0.60` 起它从 `crate::proxy::http_client::get_for_url` 取客户端；上游那个模块连着
它自己的代理设置，没取。`mod.rs` 里有一个只给测试用的同名入口，返回不走系统代理的直连客户端，
所以开着系统代理也不会被代理接走、回 502。**不改 `error.rs`。**

## 同步记录

| 取回日期 | 上游提交 | 我们这边跟着改了什么 |
| --- | --- | --- |
| 2026-09-20 | `06082e18`（main，2026-09-15） | 首次按「原样拷贝、包着调用」取回，12 个文件 |
| 2026-12-17 | `74136b06`（`v4.0.52`，2026-12-10） | 24 个文件。`responses_to_chat_completions_with_reasoning` 多了第三个参数（`codex_responses_bridge.rs` 传 `true`，行为照旧）；`resolve_reasoning_effort` 在请求没带 `thinking` 时把档位降到最低档（`claude_bridge/chat.rs` 的 DeepSeek `max` 改成只在上游解析出 `xhigh` 时才还原，测试跟着改） |
| 2026-12-17 | `3580f33c`（`v4.0.57`，2026-12-17） | 文件集合不变，11 个文件有更新，我们这边一行没改。带上了 `v4.0.52` 之后的修复，其中 #10650 把 Codex 的时间提醒留在历史原位、不再拼进 system —— 拼进去的话每来一条提醒，Anthropic 的缓存就从头断一次 |
| 2026-12-20 | `f9b7253b`（`v4.0.59`，2026-12-19） | 30 个文件（原 24 个中 4 个更新，新增 6 个纯转换文件：`streaming_responses.rs` + `tests.rs`、`transform_codex_chat_gemini_schema.rs`、`transform_codex_chat_moonshot_schema.rs`、`codex_responses_arguments.rs`、`responses_late_arguments.rs`），零新依赖。桥侧接入单调 `sequence_number` 盖章、Responses→Anthropic 上游流式状态机、Gemini/Moonshot 工具 Schema 适配、重复参数键去重、迟到参数与空身份 SSE 修复 |
| 2026-12-23 | `4e9fb307`（`v4.0.60`，2026-12-21） | 文件集合不变，6 个文件有更新（`error.rs`、`types.rs`、`providers/codex_compaction.rs`、`codex_responses_sse.rs`、`transform.rs`、`transform_responses.rs`），零新依赖。`error.rs` 的测试改用 `http_client::get_for_url`，`mod.rs` 补了只给测试用的直连入口。新增的 `drop_auto_tool_choice_without_tools`（#10850，Codex 本地压缩 `tools: []` + `tool_choice: "auto"` 被严格上游拒）上游只在原样转发第三方 Responses 时调用；我们的 `direct_responses` 照旧一个字节不碰，没接 |
