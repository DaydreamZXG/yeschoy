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

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    /// 这块代码只有两个门，一个应用家族一个：Codex 的
    /// `codex_responses_bridge.rs`、Claude 的 `claude_bridge/chat.rs`。别的文件
    /// 要用协议转换，走这两个文件里我们自己写的入口。这样将来把这块换成自己写
    /// 的实现时，要改的只有这两个文件。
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
            "8d532978c78921146ff3b68e5e096f023fa964ed434dd8c354dec8acf759df49",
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
            "1a6102b612ee1fc871e0fcf4ed75d43794267e2b6c7fbe4441c917d30014add5",
        ),
        (
            "providers/codex_responses_sse.rs",
            include_str!("providers/codex_responses_sse.rs"),
            "8010bb6320e13170c5a5ac1a6bbcfb5f81aa950db0ffdac8ac728d9407e1ecc0",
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
            "providers/transform.rs",
            include_str!("providers/transform.rs"),
            "53cb7051c227421deceed7b3e1cf7b6ddf942954f9a8c1356203dcb67e473ca8",
        ),
        (
            "providers/transform_codex_anthropic.rs",
            include_str!("providers/transform_codex_anthropic.rs"),
            "b8e53542bec107599da3b195c41de5de864c8184d00eef5ab20f502032f37ba6",
        ),
        (
            "providers/transform_codex_chat.rs",
            include_str!("providers/transform_codex_chat.rs"),
            "296219082086b62a89ed1bb58779565fa7875d67a1f681e3954d11b26a410e31",
        ),
        (
            "providers/transform_codex_chat/tests.rs",
            include_str!("providers/transform_codex_chat/tests.rs"),
            "dffeeeedba6735c38d0c05f1596aff5f6ffa61200b0a62a6f8b93d793156ef44",
        ),
        (
            "providers/transform_responses.rs",
            include_str!("providers/transform_responses.rs"),
            "4ddde52122457cd3bb123056c37dc2deb72c3f495f2024b0fdb1d2b16437c33f",
        ),
        (
            "providers/transform_responses/tests.rs",
            include_str!("providers/transform_responses/tests.rs"),
            "eb88daa89d9c10c99b35d92ed01cd4e81ed2001a320fba8462ed8464c1b6f3bc",
        ),
        (
            "sse.rs",
            include_str!("sse.rs"),
            "e811d69ffeff3efb9954a23d22932a4cc6972f39c6b294f077b8dd1ab59399a3",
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
            "7676969e332b1a90bd4bca1cabf3043f78ef96e9ffa6e39a58714f2cb5130383",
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
