//! 上游 cc-switch 的协议转换层，**逐字节原样 vendored**。
//!
//! 取自 `github.com/farion1231/cc-switch`，见同目录 `VENDOR.md` 里记录的 commit。
//!
//! # 这个目录的规矩
//!
//! **除本文件外，`src/proxy/` 下的每个文件都必须与上游逐字节相同。**
//! 它们由 `vendored_files_are_unmodified` 守着（`VENDOR.md` 里有 sha256）。
//! 需要 YesChoy 特有的行为时，写在我们自己的文件里、**包着调用**上游的公开入口，
//! 不要改这里 —— 上次 vendoring 就是把逻辑打进了上游文件，于是每次同步
//! 都要重打一遍补丁。保持原样，再同步就是 `cp`。
//!
//! 模块路径刻意与上游一致（`crate::proxy::…`），这样上游文件里的
//! `use crate::proxy::…` 不用改一个字。

#[allow(dead_code)] // 上游完整 API；桌面端只用到其中一部分。
pub(crate) mod cache_injector;
#[allow(dead_code)]
pub(crate) mod error;
#[allow(dead_code)]
pub(crate) mod json_canonical;
#[allow(dead_code)]
pub(crate) mod providers;
#[allow(dead_code)]
pub(crate) mod sse;
#[allow(dead_code)]
pub(crate) mod thinking_optimizer;
#[allow(dead_code)]
pub(crate) mod tool_media;
#[allow(dead_code)]
pub(crate) mod types;
#[allow(dead_code)]
pub(crate) mod usage;

/// 上游 `error.rs` 的测试从 `http_client` 取客户端。上游那份连着它自己的代理设置，
/// 不取；这里只给测试一个同名入口：直连、不走系统代理，连本机的端口才真会被拒。
#[cfg(test)]
pub(crate) mod http_client {
    pub fn get_for_url(_url: &str) -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("a client without a proxy always builds")
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    /// 这块代码只开三扇门，按协议边界隔离：Codex 的 `codex_responses_bridge.rs`，
    /// 以及 Claude 的 `claude_bridge/chat.rs` 与 `claude_bridge/responses.rs`。
    /// 别的文件要用协议转换，走这几个文件里我们自己写的入口。
    #[test]
    fn only_the_bridges_reach_into_the_vendored_code() {
        fn visit(root: &std::path::Path, dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name != "proxy") {
                        visit(root, &path, found);
                    }
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && std::fs::read_to_string(&path).unwrap().lines().any(|line| {
                        !line.trim_start().starts_with("//") && line.contains("proxy::")
                    })
                {
                    let relative = path.strip_prefix(root).unwrap();
                    found.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        // 只扫本 crate：`proxy` 是私有模块，别的 crate 本来就引用不到。
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = Vec::new();
        visit(&root, &root, &mut found);
        found.sort();
        assert_eq!(
            found,
            [
                "claude_bridge/chat.rs",
                "claude_bridge/responses.rs",
                "codex_responses_bridge.rs",
            ]
        );
    }

    /// 每个 vendored 文件与它的 sha256，与 `VENDOR.md` 里那张表同源。
    ///
    /// 新 vendor 一个文件就在这里加一行，并同步更新 `VENDOR.md`。
    const VENDORED: &[(&str, &str, &str)] = &[
        (
            "cache_injector.rs",
            include_str!("cache_injector.rs"),
            "27b50945ead1840ba8ff941bfb9f9be2dd77d1f18aaeb9de36de99fb2c3388e8",
        ),
        (
            "error.rs",
            include_str!("error.rs"),
            "a1247f0f57119c2a32d7787662b47f48682af9435d16850bc5893bae255f047c",
        ),
        (
            "json_canonical.rs",
            include_str!("json_canonical.rs"),
            "c02077c1c330af29d41ee9b63e7d90424894f92d839e2d06a8bbdbb534b4b68b",
        ),
        (
            "providers/codex_chat_common.rs",
            include_str!("providers/codex_chat_common.rs"),
            "34938fcb769ee044f7d46ee16e44ed8088fae7acf8f9dd08d1ca4e7c29193c19",
        ),
        (
            "providers/codex_chat_history.rs",
            include_str!("providers/codex_chat_history.rs"),
            "4cd3ae069a8857c5073221f6d69d8e32b868677915d3771b226b12f744c6157a",
        ),
        (
            "providers/codex_chat_tool_history.rs",
            include_str!("providers/codex_chat_tool_history.rs"),
            "31ea22a5ecb5a450a307609884f63dcaac322c0b48b2275bcc52f9797b38f31c",
        ),
        (
            "providers/codex_compaction.rs",
            include_str!("providers/codex_compaction.rs"),
            "a3fee4ba21ec3b5ff85701744a80289c25e60162340716d8a88c393710dd81c1",
        ),
        (
            "providers/codex_responses_arguments.rs",
            include_str!("providers/codex_responses_arguments.rs"),
            "a1f117571180471fe0303c1f8bab32050067b8b720057d52003e7af7eee1beee",
        ),
        (
            "providers/codex_responses_sse.rs",
            include_str!("providers/codex_responses_sse.rs"),
            "1cce4787a3cc723b04426c42f0bf9cb10d7362dadc167d82445dc66307a1b9e5",
        ),
        (
            "providers/inline_think.rs",
            include_str!("providers/inline_think.rs"),
            "6c9da28dea48980a0334016b801926842f031b3e3bc7e35ccd7dd61e71062617",
        ),
        (
            "providers/reasoning_bridge.rs",
            include_str!("providers/reasoning_bridge.rs"),
            "8607e9bd5bd48f404eda3755711614293b7851b457bbca5360fd5e1c745cfb30",
        ),
        (
            "providers/responses_late_arguments.rs",
            include_str!("providers/responses_late_arguments.rs"),
            "2f742e19c6504546bebc2c2136282cc97b5823baa4827e1a26f4bcc3cf952526",
        ),
        (
            "providers/streaming.rs",
            include_str!("providers/streaming.rs"),
            "b730878b336b4780bba05435d7bee61623a00c237de3fb8fc1b755d1a624d5f1",
        ),
        (
            "providers/streaming_codex_anthropic.rs",
            include_str!("providers/streaming_codex_anthropic.rs"),
            "d18396671a62e1e104b1ef87a2144d6624c72e1fd01f3ec71ea6e5f622f1bdd2",
        ),
        (
            "providers/streaming_codex_chat.rs",
            include_str!("providers/streaming_codex_chat.rs"),
            "b1c6e0a67e770fd63e8ea7749060fc011b436c6d0d140f41fd5a74cb70e6f60b",
        ),
        (
            "providers/streaming_responses.rs",
            include_str!("providers/streaming_responses.rs"),
            "eb39a1a62d309f9d706c6e866f6cc8f86d6a8b00998888b3ce5a590d01629b05",
        ),
        (
            "providers/streaming_responses/tests.rs",
            include_str!("providers/streaming_responses/tests.rs"),
            "803657a4affab76cd8e5954bd13d82cb9227377684b201618a3dff22565d7506",
        ),
        (
            "providers/transform.rs",
            include_str!("providers/transform.rs"),
            "fde8e5c01c6066430bfb3163543323510304a54765b0cef3083010d1d3eb0ee4",
        ),
        (
            "providers/transform_codex_anthropic.rs",
            include_str!("providers/transform_codex_anthropic.rs"),
            "b8e53542bec107599da3b195c41de5de864c8184d00eef5ab20f502032f37ba6",
        ),
        (
            "providers/transform_codex_chat.rs",
            include_str!("providers/transform_codex_chat.rs"),
            "219e39d0d13bf58c79e102f4d0a839637fde1ddb3ecdb530608c25b0695645ab",
        ),
        (
            "providers/transform_codex_chat/tests.rs",
            include_str!("providers/transform_codex_chat/tests.rs"),
            "dffeeeedba6735c38d0c05f1596aff5f6ffa61200b0a62a6f8b93d793156ef44",
        ),
        (
            "providers/transform_codex_chat_gemini_schema.rs",
            include_str!("providers/transform_codex_chat_gemini_schema.rs"),
            "0623918514645f59fb49c7cf46642bb896bd2fde93da9caaa8dcfdbc75d2a91c",
        ),
        (
            "providers/transform_codex_chat_moonshot_schema.rs",
            include_str!("providers/transform_codex_chat_moonshot_schema.rs"),
            "b4496d32a70ca312a5b47588064686d98b02d6b480fd34126ceb8a651a6ad5b2",
        ),
        (
            "providers/transform_responses.rs",
            include_str!("providers/transform_responses.rs"),
            "3c329efd2758144106f66bf496c925bb0b24b5cb40757776bc8c24dfae77003e",
        ),
        (
            "providers/transform_responses/tests.rs",
            include_str!("providers/transform_responses/tests.rs"),
            "eb88daa89d9c10c99b35d92ed01cd4e81ed2001a320fba8462ed8464c1b6f3bc",
        ),
        (
            "sse.rs",
            include_str!("sse.rs"),
            "b72af790534be0ed3793459cad60c28ea3c930b3d6758aa3cd3b88c79cb01cb1",
        ),
        (
            "thinking_optimizer.rs",
            include_str!("thinking_optimizer.rs"),
            "8cd8af3a7d187be86d1b716ef4300ba684b781cd5c2d8ccee044f4be98bcd075",
        ),
        (
            "tool_media.rs",
            include_str!("tool_media.rs"),
            "e0c66c3c2cd9e4e8c1fc2a15ab6eeb81b79ff22fc07be7568d9e3fb4bf41432e",
        ),
        (
            "types.rs",
            include_str!("types.rs"),
            "2e61061cf253ebab72759882b051a1f1ce692ceb953dd1417d227bfde3781310",
        ),
        (
            "usage/parser.rs",
            include_str!("usage/parser.rs"),
            "2e4494e2a5874af3908683eab3a1fdece6e25b8ca030559d3fc4a30c5bfa02b7",
        ),
    ];

    /// vendored 文件必须与上游逐字节相同。
    ///
    /// 这条守的是整个策略：只要没人手改这些文件，重新同步就是 `cp`，
    /// 协议转换的边角由上游去磨。一旦有人往里塞 YesChoy 的逻辑，下一次同步
    /// 就会静默覆盖掉它 —— 与其那时才发现，不如现在就红。
    ///
    /// 要加 YesChoy 行为：写在我们自己的文件里，包着调用上游的公开入口。
    #[test]
    fn vendored_files_are_unmodified() {
        for (name, contents, expected) in VENDORED {
            // 归一化换行再算：Windows 检出默认 autocrlf，文件会是 CRLF，
            // 否则同一份内容在两个平台上得出两个哈希。
            let normalized = contents.replace("\r\n", "\n");
            let digest = Sha256::digest(normalized.as_bytes());
            assert_eq!(
                format!("{digest:x}"),
                *expected,
                "{name} 与上游不一致 —— 要么有人手改了它（请改我们自己的文件），\
                 要么刚同步过上游而忘了更新 VENDOR.md 与这张表"
            );
        }
    }
}
