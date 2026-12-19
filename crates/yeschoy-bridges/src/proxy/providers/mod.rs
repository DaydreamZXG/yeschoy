//! 上游 cc-switch 的 provider 转换器，**逐字节原样 vendored**。
//!
//! 规矩见上一层的 `../VENDOR.md`：这里的文件一个字节都不改。

#[allow(dead_code)] // 上游完整 API；桌面端只用到其中一部分。
pub(crate) mod codex_chat_common;
#[allow(dead_code)]
pub(crate) mod codex_chat_history;
#[allow(dead_code)]
pub(crate) mod codex_chat_tool_history;
#[allow(dead_code)]
pub(crate) mod codex_compaction;
#[allow(dead_code)]
pub(crate) mod codex_responses_arguments;
#[allow(dead_code)]
pub(crate) mod codex_responses_sse;
#[allow(dead_code)]
pub(crate) mod inline_think;
#[allow(dead_code)]
pub(crate) mod reasoning_bridge;
#[allow(dead_code)]
pub(crate) mod responses_late_arguments;
// `unused_imports`：上游文件在它自己的 crate 里用得到这些，
// 在我们只取子集的上下文里用不到。**压警告，不改文件** ——
// 改了就等于开始维护一份本地分叉。
#[allow(dead_code, unused_imports)]
pub(crate) mod streaming;
#[allow(dead_code)]
pub(crate) mod streaming_codex_anthropic;
#[allow(dead_code)]
pub(crate) mod streaming_codex_chat;
#[allow(dead_code)]
pub(crate) mod streaming_responses;
#[allow(dead_code)]
pub(crate) mod transform;
#[allow(dead_code)]
pub(crate) mod transform_codex_anthropic;
// `clippy::op_ref`：我们的 clippy（1.95）比上游 CI 用的那版严，
// 在它的测试里挑出一处 `url == &data_url`。**压 lint，不改文件。**
#[allow(dead_code, clippy::op_ref)]
pub(crate) mod transform_codex_chat;
#[allow(dead_code)]
pub(crate) mod transform_codex_chat_gemini_schema;
#[allow(dead_code)]
pub(crate) mod transform_codex_chat_moonshot_schema;
#[allow(dead_code)]
pub(crate) mod transform_responses;

/// 子集版辅助函数，供 vendored 的 `transform_codex_chat_moonshot_schema.rs` 通过
/// `super::url_host_is_or_under` 调用（复用已有的 `reqwest::Url`，不引入新依赖）。
pub(super) fn url_host_is_or_under(base_url: &str, suffixes: &[&str]) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    suffixes.iter().any(|suffix| {
        host == *suffix
            || host
                .strip_suffix(suffix)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}
