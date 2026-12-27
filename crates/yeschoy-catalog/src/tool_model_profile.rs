//! Exact-ID reference metadata. Not an account allowlist or route capability probe.
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::sync::{OnceLock, RwLock};

/// Safe fallback for Claude Code model IDs whose capabilities are not in the
/// bundled registry. The outbound model ID is always left unchanged.
pub const CLAUDE_BEHAVES_AS: &str = "claude-sonnet-4-6";

/// Return a Claude-native model family accepted by the desktop client's
/// fail-all validator. New point releases in an already supported native role
/// must not fall back to the opaque gateway alias: Claude Desktop rejects the
/// whole configured model set before it sends a request in that case.
fn native_claude_capability_family(id: &str) -> Option<&str> {
    let candidate = id.strip_prefix("anthropic/").unwrap_or(id);
    let tail = candidate.strip_prefix("claude-")?;
    let supported_role = ["sonnet-", "opus-", "haiku-", "fable-", "mythos-"]
        .iter()
        .any(|role| {
            tail.strip_prefix(role).is_some_and(|version| {
                !version.is_empty()
                    && version.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'-' | b'_' | b'.')
                    })
            })
        });
    supported_role.then_some(candidate)
}

/// Whether the exact model is an Anthropic-native Claude model, as opposed to
/// a third-party model merely projected onto a Claude capability family.
/// Anthropic-only request features must be gated on this, never on the family.
pub fn is_native_claude(id: &str) -> bool {
    native_claude_capability_family(id).is_some()
}

/// Project a real gateway model onto the closest Claude client capability
/// family. This affects only native client controls (effort/thinking); the
/// loopback bridge still resolves and forwards the exact real model ID.
pub(crate) fn claude_capability_family(id: &str) -> Option<&str> {
    native_claude_capability_family(id)
        .or(match id {
            // Five effort levels, with thinking always enabled.
            "gpt-6-astra" => Some("claude-opus-5"),

            // Five effort levels plus an explicit off state.
            "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna" | "gpt-5.6" => Some("claude-sonnet-5"),

            // These models have low..xhigh but no max. Claude's UI may expose max
            // for this closest family; the bridge clamps it back to xhigh.
            "gpt-5.4-mini" | "gpt-5.3-codex" | "gpt-5.2" => Some("claude-opus-5"),

            // DeepSeek supports off/low/high/max. Sonnet 4.6 is the closest native
            // four-level UI; medium is translated to high by the bridge.
            "deepseek-v4-flash" | "deepseek-v4-pro" => Some("claude-sonnet-4-6"),
            _ => None,
        })
        .or_else(|| catalog_capability_family(id))
}

/// Catalog-driven fallback for models absent from the hardcoded table above
/// (new point releases like deepseek-v4.1-* or qwen3.8-*). The closest native
/// family is derived from the declared reasoning-level shape, so the desktop
/// client's effort control keeps working without a code change per release.
/// Models without a reasoning declaration stay unknown (PRD 6.5: never guess).
fn catalog_capability_family(id: &str) -> Option<&'static str> {
    let model = profile(id).or_else(|| id.strip_prefix("anthropic/").and_then(profile))?;
    if model.reasoning_levels.is_empty() {
        return None;
    }
    if model.reasoning_mode.as_deref() == Some("deepseek") {
        // off/low/high/max four-level UI; the bridge translates medium to high.
        return Some("claude-sonnet-4-6");
    }
    if model.reasoning_levels.iter().any(|level| level == "none") {
        // Five effort levels plus an explicit off state.
        return Some("claude-sonnet-5");
    }
    // Five effort levels, thinking always enabled; unsupported levels (e.g.
    // max for a low..xhigh model) are clamped back by the bridge.
    Some("claude-opus-5")
}

pub fn claude_code_behaves_as(id: &str) -> &str {
    claude_capability_family(id).unwrap_or(CLAUDE_BEHAVES_AS)
}

/// Claude Desktop currently accepts custom gateway models only when their
/// route names look like Anthropic models. Keep the real account model in the
/// visible label and resolve this deterministic, opaque local alias in the
/// loopback bridge before forwarding upstream.
pub fn claude_gateway_route_id(model_id: &str) -> String {
    match claude_capability_family(model_id) {
        // Claude Desktop removes a trailing numeric `-v...` suffix before its
        // capability lookup. A decimal SHA-256 suffix keeps routes distinct
        // without leaking the real upstream model ID, while the normalized
        // family unlocks the app's native effort control.
        Some(family) => decimal_route(family, model_id),
        // Do not invent capabilities for an unknown account model. It remains
        // usable through an opaque safe route, without a misleading selector.
        //
        // The borrowed `sonnet` role is **only** there to satisfy Claude
        // Desktop's naming rule -- upstream `is_claude_safe_model_id`
        // requires the tail after `claude-` to begin with a known role. The
        // `-router-` segment that follows cannot match any real model, so the
        // app's capability lookup still misses and no effort selector appears.
        //
        // Decimal, never hex: the app rejects anything matching its
        // third-party family pattern, and `abab` is in that pattern while
        // being four valid hex digits -- a hex digest would fail roughly one
        // model in a thousand, at random.
        None => decimal_route(CLAUDE_SAFE_OPAQUE_FAMILY, model_id),
    }
}

fn decimal_route(stem: &str, model_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"yeschoy:claude-desktop-route:v1\0");
    hasher.update(model_id.as_bytes());
    let digest = hasher.finalize();
    let mut route = String::with_capacity(stem.len() + 2 + digest.len() * 3);
    route.push_str(stem);
    route.push_str("-v");
    for byte in digest {
        write!(&mut route, "{byte:03}").expect("writing to a String cannot fail");
    }
    route
}

/// The role-prefixed stem of the opaque route. Borrowed purely to satisfy the
/// naming rule; `-router` keeps it from colliding with any real model.
const CLAUDE_SAFE_OPAQUE_FAMILY: &str = "claude-sonnet-router";

pub fn legacy_claude_gateway_route_id(model_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"yeschoy:claude-desktop-route:v1\0");
    hasher.update(model_id.as_bytes());
    let digest = hasher.finalize();
    let mut route = String::with_capacity(32 + digest.len() * 2);
    route.push_str("anthropic/claude-router-");
    for byte in digest {
        write!(&mut route, "{byte:02x}").expect("writing to a String cannot fail");
    }
    route
}

/// Existing profiles used an opaque alias. Accept it during the update
/// transition so installing a fixed assistant never breaks an active Claude
/// Desktop connection before the user next reapplies the managed profile.
///
/// **Recognised, no longer minted.** `claude_gateway_route_id` now mints
/// `claude-sonnet-router-v<96 digits>` instead, because this shape's tail
/// (`router-...`) does not begin with a known role and so fails the naming
/// rule Claude Desktop's own check may tighten to. Changing what this function
/// returns would strand every profile already carrying the old alias, since
/// `claude_gateway_route_matches` resolves them by recomputing it.
/// The prefix carried by the opaque alias form only -- see
/// `is_claude_gateway_route`, which must also recognise the other one.
pub const CLAUDE_GATEWAY_ROUTE_PREFIX: &str = "anthropic/claude-router-";

/// Whether a requested id is one of our own Claude Desktop route aliases.
///
/// The alias is a hash we invent so Claude Desktop's profile can name a model
/// without carrying the real id. It means nothing upstream, so a request still
/// wearing one has failed to resolve here and must not be forwarded.
///
/// `claude_gateway_route_id` mints two shapes and this has to know both:
///
///   `<family>-v<96 decimal digits>`        when the model maps to a Claude
///                                          capability family (32 digest bytes
///                                          written as three digits each)
///   `claude-sonnet-router-v<96 digits>`    the opaque fallback, when it does not
///
/// It must also still recognise `anthropic/claude-router-<64 hex>`, which
/// earlier versions minted and existing profiles still carry.
///
/// Matching on structure rather than a name list keeps this correct when the
/// family table grows. Neither shape can collide with a real upstream id: no
/// model carries a 96-digit tail.
pub fn is_claude_gateway_route(requested: &str) -> bool {
    let (requested, _) = split_one_m_context_marker(requested);
    if let Some(hex) = requested.strip_prefix(CLAUDE_GATEWAY_ROUTE_PREFIX) {
        return hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    requested.rsplit_once("-v").is_some_and(|(_, digits)| {
        digits.len() == 96 && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

pub fn claude_gateway_route_matches(model_id: &str, requested: &str) -> bool {
    // Claude's picker may append a context marker. It is not part of the
    // upstream ID; normalize only for an exact, already-enrolled route lookup.
    let (requested, _) = split_one_m_context_marker(requested);
    claude_gateway_route_id(model_id) == requested
        // 型号后来认出了能力族（比如目录查找不再分大小写），旧档案里还是通用路由。
        || decimal_route(CLAUDE_SAFE_OPAQUE_FAMILY, model_id) == requested
        || legacy_claude_gateway_route_id(model_id) == requested
}

pub fn split_one_m_context_marker(model: &str) -> (&str, bool) {
    let trimmed = model.trim();
    let marker = b"[1m]";
    let bytes = trimmed.as_bytes();
    if bytes.len() >= marker.len()
        && bytes[bytes.len() - marker.len()..].eq_ignore_ascii_case(marker)
    {
        return (trimmed[..trimmed.len() - marker.len()].trim_end(), true);
    }
    (trimmed, false)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProfile {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    pub default_reasoning: Option<String>,
    pub reasoning_mode: Option<String>,
    pub input: Option<Vec<String>>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// 工具调用（function calling）声明。None = 目录未声明（不猜，PRD 6.5）；
    /// 路由别名（如 ark-code-latest）能力随背后模型变化，保持不填。
    pub tool_use: Option<bool>,
}

/// GPT 系型号一律按这个上下文窗口写给各个应用，不看目录里的原值。
///
/// 图片按 base64 内联在请求里，几乎不占 token，应用按 token 算的「什么时候压缩」
/// 迟迟等不到；窗口给大一点、压缩阈值统一，各应用行为一致，也和 CC Switch 写给
/// Codex 的数一样。
pub const GPT_CONTEXT_WINDOW: u64 = 1_000_000;
/// 自动压缩阈值的下限。
pub const AUTO_COMPACT_FLOOR: u64 = 272_000;

/// 写给各应用的自动压缩阈值：窗口的 3/4，但不低于 [`AUTO_COMPACT_FLOOR`]。
///
/// 阈值必须小于窗口，否则还没压缩就先超限了；窗口本身不超过下限的型号
/// 两头顾不全，返回 `None`，交给应用自己的默认值。
pub const fn auto_compact_threshold(window: u64) -> Option<u64> {
    if window <= AUTO_COMPACT_FLOOR {
        return None;
    }
    let three_quarters = window / 4 * 3;
    Some(if three_quarters > AUTO_COMPACT_FLOOR {
        three_quarters
    } else {
        AUTO_COMPACT_FLOOR
    })
}

/// GPT 系型号统一窗口下的压缩阈值（Codex 的 `model_auto_compact_token_limit`）。
pub const GPT_AUTO_COMPACT_TOKEN_LIMIT: u64 = match auto_compact_threshold(GPT_CONTEXT_WINDOW) {
    Some(limit) => limit,
    None => panic!("GPT_CONTEXT_WINDOW must exceed AUTO_COMPACT_FLOOR"),
};

/// 型号名去掉厂商命名空间后以 `gpt-` 开头（不分大小写）。
pub fn is_gpt_model(id: &str) -> bool {
    let bare = id.trim().rsplit('/').next().unwrap_or_default();
    bare.get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("gpt-"))
}

impl ModelProfile {
    /// 写给应用的上下文窗口：GPT 系一律 [`GPT_CONTEXT_WINDOW`]，其余照目录。
    pub fn effective_context_window(&self) -> Option<u64> {
        if is_gpt_model(&self.id) {
            Some(GPT_CONTEXT_WINDOW)
        } else {
            self.context_window
        }
    }

    /// 按 [`auto_compact_threshold`] 算的压缩阈值；目录里没有窗口的不猜。
    pub fn auto_compact_threshold(&self) -> Option<u64> {
        self.effective_context_window()
            .and_then(auto_compact_threshold)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Catalog {
    pub schema_version: u32,
    pub verified_at: String,
    pub models: Vec<ModelProfile>,
    #[serde(skip)]
    pub verified_payload: Option<Value>,
}

/// The reviewed catalog compiled into the binary. Always valid: malformed
/// bundled metadata is a build/test defect, never user input.
pub(crate) fn bundled() -> &'static Catalog {
    static BUNDLED: OnceLock<Catalog> = OnceLock::new();
    BUNDLED.get_or_init(|| {
        serde_json::from_str(include_str!("../../../contracts/model-catalog.json"))
            .expect("validated bundled model profiles")
    })
}

/// The catalog every lookup reads.
///
/// This used to be the bundled copy and nothing else, which quietly decided a
/// lot: `auto_compact_window` asks this table for a model's context window, and
/// a model it has never heard of gets no `autoCompactWindow` at all — so Claude
/// Code never compacts and the conversation grows until the relay rejects it.
/// A model added after the release could therefore only be fixed by another
/// release, because the renderer's remote-catalog refresh swapped a map that
/// lives on the other side of the IPC boundary and never reached here.
///
/// So the active catalog is swappable. A refresh that passed integrity, schema
/// and freshness checks is leaked once and installed; at most one leak per
/// refresh, and a refresh happens once per launch.
static ACTIVE: OnceLock<RwLock<&'static Catalog>> = OnceLock::new();

/// Starts as the bundled copy; `model_catalog::adopt_cached` swaps in a cached
/// revision at startup, before the first lookup.
fn active() -> &'static RwLock<&'static Catalog> {
    ACTIVE.get_or_init(|| RwLock::new(bundled()))
}

/// Adopt a catalog that has already been verified. Callers must not pass
/// unvalidated remote data — `model_catalog` owns that check.
pub(crate) fn install(catalog: Catalog) {
    let leaked: &'static Catalog = Box::leak(Box::new(catalog));
    if let Ok(mut guard) = active().write() {
        *guard = leaked;
    }
}

pub(crate) fn active_catalog() -> &'static Catalog {
    active()
        .read()
        .map(|catalog| *catalog)
        .unwrap_or_else(|_| bundled())
}

/// 站点后台填的型号名大小写随人（`DeepSeek-V4.1-Flash-1017`），目录里一律小写：
/// 精确命中优先，否则不分大小写再找一次。Claude 自家的型号名照官方写法精确匹配，不猜。
pub fn profile(id: &str) -> Option<&'static ModelProfile> {
    let native = id
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("claude-"));
    find_profile(id, !native)
}

/// 写给 Codex 的型号目录只拿来显示档位和上下文，Claude 自家型号也不分大小写。
pub fn profile_any_case(id: &str) -> Option<&'static ModelProfile> {
    find_profile(id, true)
}

/// 常见中转站/聚合网关会在真实模型 ID 前加上厂商命名空间。
const KNOWN_VENDOR_PREFIXES: [&str; 13] = [
    "openai/",
    "anthropic/",
    "deepseek/",
    "google/",
    "xai/",
    "x-ai/",
    "qwen/",
    "alibaba/",
    "zhipu/",
    "zai/",
    "moonshot/",
    "volcengine/",
    "bytedance/",
];

const OPENAI_FALLBACK_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const GPT6_FALLBACK_EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];
const DEEPSEEK_FALLBACK_EFFORTS: [&str; 4] = ["none", "low", "high", "max"];
const CLAUDE_FALLBACK_EFFORTS: [&str; 4] = ["low", "medium", "high", "max"];
const GROK_FALLBACK_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const STANDARD_FALLBACK_EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];

fn strip_known_vendor_prefix(id: &str) -> &str {
    for prefix in KNOWN_VENDOR_PREFIXES {
        if id
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            return &id[prefix.len()..];
        }
    }
    id
}

/// 剥掉末尾常见日期戳（`-YYYY-MM-DD`、`-YYYYMMDD`、`-MMDD`），仅在精确查表未命中时尝试。
fn strip_trailing_date_stamp(id: &str) -> Option<&str> {
    let bytes = id.as_bytes();
    if bytes.len() > 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        return Some(&id[..bytes.len() - 11]);
    }
    if bytes.len() > 9
        && bytes[bytes.len() - 9] == b'-'
        && &bytes[bytes.len() - 8..bytes.len() - 6] == b"20"
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        return Some(&id[..bytes.len() - 9]);
    }
    if bytes.len() > 5
        && bytes[bytes.len() - 5] == b'-'
        && bytes[bytes.len() - 4..].iter().all(u8::is_ascii_digit)
    {
        let month = (bytes[bytes.len() - 4] - b'0') * 10 + (bytes[bytes.len() - 3] - b'0');
        let day = (bytes[bytes.len() - 2] - b'0') * 10 + (bytes[bytes.len() - 1] - b'0');
        if (1..=12).contains(&month) && (1..=31).contains(&day) {
            return Some(&id[..bytes.len() - 5]);
        }
    }
    None
}

/// 先精确/大小写无关查目录；未命中时再尝试去掉已知厂商前缀和末尾日期戳。
/// 适用于 Codex / OpenCode / OpenClaw 写模型目录与转发桥参数翻译，不改变
/// `capability_profile` 的共享查找向量语义。
pub fn resolve_profile_with_aliases(id: &str) -> Option<&'static ModelProfile> {
    if let Some(found) = profile_any_case(id) {
        return Some(found);
    }
    let bare = strip_known_vendor_prefix(id);
    if bare != id {
        if let Some(found) = profile_any_case(bare) {
            return Some(found);
        }
    }
    if let Some(trimmed) = strip_trailing_date_stamp(id) {
        if let Some(found) = profile_any_case(trimmed) {
            return Some(found);
        }
    }
    if bare != id {
        if let Some(trimmed) = strip_trailing_date_stamp(bare) {
            if let Some(found) = profile_any_case(trimmed) {
                return Some(found);
            }
        }
    }
    None
}

fn leading_major_version(text: &str) -> Option<u32> {
    text.split(['.', '-', '_']).next()?.parse::<u32>().ok()
}

fn is_non_chat_variant(bare: &str) -> bool {
    bare.split(['-', '_', '.'])
        .any(|part| matches!(part, "image" | "imagine" | "embedding" | "tts" | "whisper"))
}

fn is_deepseek_reasoning_alias(id: &str) -> bool {
    let bare = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    let Some(rest) = bare.strip_prefix("deepseek-") else {
        return false;
    };
    rest.starts_with("flash")
        || rest.starts_with("pro")
        || rest.starts_with("v4")
        || rest.starts_with("reasoner")
        || matches!(rest.as_bytes(), [b'r', b'0'..=b'9', ..])
}

/// 目录里尚未收录的新版本/中转站别名：对明确支持推理的主流家族给出安全默认档位
/// 及推荐默认值；完全未知或非推理模型返回空，避免乱发 `reasoning_effort` 触发上游 400。
pub fn fallback_reasoning_levels(id: &str) -> (&'static [&'static str], Option<&'static str>) {
    let bare = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    if is_non_chat_variant(&bare) {
        return (&[], None);
    }
    // OpenAI GPT-5+ / o1..o9（排除 -pro，因为 pro 档位规则不同）；GPT-6 起站点多一档 ultra。
    let gpt_major = bare.strip_prefix("gpt-").and_then(leading_major_version);
    if !bare.split('-').any(|part| part == "pro") {
        if gpt_major.is_some_and(|major| major >= 6) {
            return (&GPT6_FALLBACK_EFFORTS, Some("medium"));
        }
        if matches!(bare.as_bytes(), [b'o', b'1'..=b'9', ..])
            || gpt_major.is_some_and(|major| major >= 5)
        {
            return (&OPENAI_FALLBACK_EFFORTS, Some("medium"));
        }
    }
    // DeepSeek V4 / Flash / Pro / Reasoner / R1+
    if is_deepseek_reasoning_alias(&bare) {
        return (&DEEPSEEK_FALLBACK_EFFORTS, Some("high"));
    }
    // Claude 4+ / 5+（要求明确主版本号，避免给模糊的 claude-future / 老版 claude-3 瞎猜）
    if let Some(rest) = bare.strip_prefix("claude-") {
        let version_tail = ["sonnet-", "opus-", "haiku-", "fable-", "mythos-"]
            .iter()
            .find_map(|role| rest.strip_prefix(role))
            .unwrap_or(rest);
        if leading_major_version(version_tail).is_some_and(|major| major >= 4) {
            return (&CLAUDE_FALLBACK_EFFORTS, Some("high"));
        }
    }
    // Gemini 2.5+ / 3+
    if let Some(rest) = bare.strip_prefix("gemini-") {
        if rest.starts_with("2.5") || leading_major_version(rest).is_some_and(|major| major >= 3) {
            return (&STANDARD_FALLBACK_EFFORTS, Some("high"));
        }
    }
    // Grok 4+
    if let Some(rest) = bare.strip_prefix("grok-") {
        if leading_major_version(rest).is_some_and(|major| major >= 4) {
            return (&GROK_FALLBACK_EFFORTS, Some("high"));
        }
    }
    // Qwen 3+ / QwQ
    if bare.starts_with("qwq")
        || bare
            .strip_prefix("qwen-")
            .or_else(|| bare.strip_prefix("qwen"))
            .and_then(leading_major_version)
            .is_some_and(|major| major >= 3)
    {
        return (&STANDARD_FALLBACK_EFFORTS, Some("high"));
    }
    // GLM 5+
    if bare
        .strip_prefix("glm-")
        .or_else(|| bare.strip_prefix("glm"))
        .and_then(leading_major_version)
        .is_some_and(|major| major >= 5)
    {
        return (&STANDARD_FALLBACK_EFFORTS, Some("high"));
    }
    // Kimi K2.5+ / K3+
    if let Some(rest) = bare.strip_prefix("kimi-k") {
        if rest.starts_with("2.5") || leading_major_version(rest).is_some_and(|major| major >= 3) {
            return (&STANDARD_FALLBACK_EFFORTS, Some("high"));
        }
    }
    (&[], None)
}

/// 接入时写的默认思考档位：GPT 一律 `xhigh`，其余型号取支持档位里比最高档
/// 低一档的（最高档只有一档时就用它自己）。
///
/// 旧规则是「medium 优先，其次 high」，高能力型号默认只拿到中档思考。Codex
/// 的型号目录和 ZCode 的默认型号选择都从这一个入口取，别再各写一份。
pub fn preferred_default_effort(id: &str) -> Option<&'static str> {
    let levels: Vec<&'static str> = match resolve_profile_with_aliases(id) {
        Some(profile) => profile
            .reasoning_levels
            .iter()
            .map(String::as_str)
            .collect(),
        None => fallback_reasoning_levels(id).0.to_vec(),
    };
    if levels.is_empty() {
        return None;
    }
    if is_gpt_model(id) && levels.contains(&"xhigh") {
        return Some("xhigh");
    }
    // 「比最高档低一档」只在会思考的档位里排：none/minimal 是不思考，不能当默认。
    let floor = effort_rank("low")?;
    let mut ranked = levels
        .iter()
        .copied()
        .filter(|level| effort_rank(level).is_some_and(|rank| rank >= floor))
        .collect::<Vec<_>>();
    ranked.sort_by_key(|level| effort_rank(level).unwrap_or(0));
    match ranked.len() {
        0 => levels
            .iter()
            .rev()
            .copied()
            .find(|level| !matches!(*level, "none" | "minimal" | "off" | "disabled"))
            .or_else(|| levels.last().copied()),
        1 => ranked.first().copied(),
        _ => ranked.get(ranked.len() - 2).copied(),
    }
}
fn find_profile(id: &str, any_case: bool) -> Option<&'static ModelProfile> {
    // Copy the &'static out before releasing the guard so the search itself
    // holds no lock.
    let catalog: &'static Catalog = *active().read().ok()?;
    catalog.models.iter().find(|p| p.id == id).or_else(|| {
        any_case
            .then(|| {
                catalog
                    .models
                    .iter()
                    .find(|p| p.id.eq_ignore_ascii_case(id))
            })
            .flatten()
    })
}

/// 档位后缀，长的排在前面，否则 `-xhigh` 会被 `-high` 先吃掉。
/// 与 `src/model-profiles/profile.ts` 的 `EFFORT_SUFFIXES` 逐项对应。
const EFFORT_SUFFIXES: [&str; 7] = [
    "-max", "-xhigh", "-high", "-medium", "-low", "-minimal", "-none",
];

/// 只有这几族会在 id 里钉死档位。命名空间前缀保持不透明，只看最后一段
/// —— 与中转的 `lastModelPathSegment` 以及 TS 侧的同名正则一致。
fn effort_suffixed_family(bare: &str) -> bool {
    if bare.starts_with("claude-") || bare.starts_with("gemini-") {
        return true;
    }
    if let Some(rest) = bare.strip_prefix("gpt-") {
        return rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    }
    if let Some(rest) = bare.strip_prefix('o') {
        return rest
            .chars()
            .next()
            .is_some_and(|c| ('1'..='9').contains(&c));
    }
    false
}

/// 拆出「基础型号 + 被钉死的档位」。查不出来就返回 None。
/// 后缀不分大小写（站点后台填的 `-HIGH` 也算），与 TS 侧一致；返回的档位是小写常量。
fn split_effort_suffix(id: &str) -> Option<(&str, &'static str)> {
    let suffix = EFFORT_SUFFIXES.iter().find(|s| {
        // `get` 在切到多字节字符中间时返回 None，不会 panic。
        id.len()
            .checked_sub(s.len())
            .and_then(|start| id.get(start..))
            .is_some_and(|tail| tail.eq_ignore_ascii_case(s))
    })?;
    let base = &id[..id.len() - suffix.len()];
    let bare = base.rsplit('/').next().unwrap_or(base).to_ascii_lowercase();
    effort_suffixed_family(&bare).then_some((base, &suffix[1..]))
}

/// 查能力时用这个，而不是 `profile`。
///
/// 线上跑的是 `gemini-3.7-flash-high` 这种把档位钉进 id 的名字，目录里存的却是
/// 基础型号 `gemini-3.7-flash`。渲染层早就会拆后缀了（`profile.ts` 的
/// `resolveProfile`），Rust 侧一直没有 —— 于是同一个模型，选择器上能力徽章齐全，
/// 到了 `auto_compact_window` 却查不到窗口，`autoCompactWindow` 不写，Claude Code
/// 永不压缩，对话一路涨到中转报上下文超限。又是 IPC 两边只修了一边。
///
/// 只用于**档位改变不了答案**的那些字段：上下文窗口、工具调用、1M 支持。
/// 推理档位本身不能走这里 —— 基础型号的整条阶梯对一个钉死档位的 id 是错的，
/// 所以 `profile` 保持精确匹配语义不变。
pub fn capability_profile(id: &str) -> Option<&'static ModelProfile> {
    // 精确命中优先：将来目录直接收了带后缀的完整型号名，它说了算。
    profile(id).or_else(|| split_effort_suffix(id).and_then(|(base, _)| profile(base)))
}

pub fn display_name(id: &str) -> &str {
    profile(id).map_or(id, |p| p.display_name.as_str())
}

/// Advertise long context from the real model's exact metadata, never the
/// Claude family used to expose effort controls. Unknown models stay unknown.
/// An explicit Anthropic namespace is the same native model, not a new family.
pub fn supports_one_m_context(id: &str) -> bool {
    capability_profile(id)
        .or_else(|| {
            id.strip_prefix("anthropic/")
                .filter(|native| native.starts_with("claude-"))
                .and_then(capability_profile)
        })
        .and_then(|model| model.context_window)
        .is_some_and(|tokens| tokens >= 1_000_000)
}

pub fn is_deepseek(id: &str) -> bool {
    resolve_profile_with_aliases(id)
        .is_some_and(|p| p.reasoning_mode.as_deref() == Some("deepseek"))
        || is_deepseek_reasoning_alias(id)
}

/// Chat Completions 工具循环中要求在 assistant `tool_calls` 消息上保留
/// `reasoning_content` 的模型家族。其余严格上游（如 Mistral）收到该未知字段会 422。
pub fn preserves_chat_reasoning_content(id: &str) -> bool {
    if is_deepseek(id) {
        return true;
    }
    let bare = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    bare.starts_with("kimi") || bare.starts_with("moonshot") || bare.starts_with("mimo")
}

fn resolved_reasoning_levels(id: &str) -> Option<(Vec<&'static str>, Option<&'static str>)> {
    if let Some(model) = resolve_profile_with_aliases(id) {
        return Some((
            model.reasoning_levels.iter().map(String::as_str).collect(),
            model.default_reasoning.as_deref(),
        ));
    }
    let (levels, default) = fallback_reasoning_levels(id);
    if !levels.is_empty() {
        return Some((levels.to_vec(), default));
    }
    None
}

pub fn model_supports_reasoning(id: &str) -> bool {
    resolved_reasoning_levels(id).is_some_and(|(levels, _)| !levels.is_empty())
}

pub fn model_supports_effort_none(id: &str) -> bool {
    model_supports_effort(id, "none")
}

pub fn model_supports_effort(id: &str, effort: &str) -> bool {
    resolved_reasoning_levels(id).is_some_and(|(levels, _)| levels.contains(&effort))
}

#[allow(dead_code)] // 供 vendored 转换器使用；桌面直连路径不再需要。
pub(crate) fn supports_reasoning_level(id: &str, effort: &str) -> bool {
    model_supports_effort(id, effort)
}

fn effort_rank(effort: &str) -> Option<usize> {
    [
        "none",
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ]
    .iter()
    .position(|candidate| *candidate == effort)
}

fn clamp_against_levels(id: &str, supported: &[&str], effort: &str) -> Option<String> {
    if supported.contains(&effort) {
        return Some(effort.to_owned());
    }
    if supported.is_empty() || effort == "none" {
        return None;
    }
    if is_deepseek(id) {
        return match effort {
            "minimal" => Some("low".into()),
            "medium" | "xhigh" => Some("high".into()),
            "ultra" => Some("max".into()),
            _ => None,
        };
    }
    let requested = effort_rank(effort)?;
    // 要了思考就不能退成关掉：只有 none 和 high 的型号，low 要给 high。
    supported
        .iter()
        .copied()
        .filter(|candidate| *candidate != "none")
        .filter_map(|candidate| effort_rank(candidate).map(|rank| (rank, candidate)))
        .filter(|(rank, _)| *rank <= requested)
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, candidate)| candidate.to_owned())
        .or_else(|| {
            supported
                .iter()
                .copied()
                .filter(|candidate| *candidate != "none")
                .filter_map(|candidate| effort_rank(candidate).map(|rank| (rank, candidate)))
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, candidate)| candidate.to_owned())
        })
        // 只有 adaptive 这类不分高低的档位时，开思考就用它。
        .or_else(|| {
            supported
                .iter()
                .copied()
                .find(|candidate| *candidate != "none")
                .map(str::to_owned)
        })
}

/// 将请求中的思考档位夹紧到模型实际支持的档位，`persistent` 排在 `ultra` 之后。
/// 已知非推理或未知模型返回 `None`。
pub fn clamp_effort_for_model(id: &str, effort: &str) -> Option<String> {
    let (supported, _) = resolved_reasoning_levels(id)?;
    clamp_against_levels(id, &supported, effort)
}

/// Convert a client-visible effort to one that the exact real model supports.
/// Unknown models remain untouched because the account metadata is the only
/// authority for them; known models are never sent an unsupported level.
pub(crate) fn normalize_supported_effort(id: &str, effort: &str) -> Option<String> {
    let Some((supported, _)) = resolved_reasoning_levels(id) else {
        return Some(effort.to_owned());
    };
    clamp_against_levels(id, &supported, effort)
}

/// Explicit semantic effort is not a request to choose the strongest setting.
pub fn apply_chat_effort(body: &mut Value, id: &str, effort: &str) {
    let Some(effort) = normalize_supported_effort(id, effort) else {
        if let Some(object) = body.as_object_mut() {
            object.remove("reasoning_effort");
        }
        return;
    };
    if is_deepseek(id) {
        if effort == "none" {
            body["thinking"] = json!({"type":"disabled"});
            if let Some(object) = body.as_object_mut() {
                object.remove("reasoning_effort");
            }
        } else {
            body["thinking"] = json!({"type":"enabled"});
            body["reasoning_effort"] = json!(effort);
        }
    } else {
        body["reasoning_effort"] = json!(effort);
    }
}

/// Adapt documented nested custom-provider efforts and DeepSeek's
/// off toggle. Unknown models and unrelated payload fields remain untouched.
/// Returns `true` only when the payload actually changed, avoiding unnecessary
/// re-serialization (and key reordering) on the passthrough byte path.
pub fn normalize_chat_reasoning(body: &mut Value) -> bool {
    let Some(id) = body["model"].as_str().map(str::to_owned) else {
        return false;
    };
    if resolved_reasoning_levels(&id).is_none() {
        return false;
    }
    let nested = body.get("reasoning").and_then(Value::as_object);
    let nested_effort = nested.and_then(|r| {
        if r.get("enabled").and_then(Value::as_bool) == Some(false) {
            Some("none")
        } else {
            r.get("effort").and_then(Value::as_str)
        }
    });
    // A stale effort can remain after a native UI turns thinking off. The
    // explicit independent toggle wins, just as it does on the vendor API.
    let disabled = (is_deepseek(&id)
        && body.pointer("/thinking/type").and_then(Value::as_str) == Some("disabled"))
        || nested
            .and_then(|r| r.get("enabled"))
            .and_then(Value::as_bool)
            == Some(false);
    let effort = disabled
        .then_some("none")
        .or(body["reasoning_effort"].as_str().or(nested_effort))
        .map(str::to_owned);
    let Some(effort) = effort else {
        return false;
    };
    let prev_reasoning = body.get("reasoning").cloned();
    let prev_effort = body.get("reasoning_effort").cloned();
    let prev_thinking = body.get("thinking").cloned();
    if nested_effort.is_some() {
        if let Some(reasoning) = body["reasoning"].as_object_mut() {
            reasoning.remove("enabled");
            reasoning.remove("effort");
            if reasoning.is_empty() {
                body.as_object_mut().unwrap().remove("reasoning");
            }
        }
    }
    apply_chat_effort(body, &id, &effort);
    body.get("reasoning") != prev_reasoning.as_ref()
        || body.get("reasoning_effort") != prev_effort.as_ref()
        || body.get("thinking") != prev_thinking.as_ref()
}

#[derive(Clone, Copy)]
pub enum ModelConsumer {
    Pi,
    Dsh,
}

pub(crate) fn native_chat_model(id: &str, consumer: ModelConsumer) -> Value {
    let mut model = json!({"id":id, "name":display_name(id)});
    let Some(p) = profile(id) else {
        return model;
    };
    if let Some(input) = &p.input {
        model["input"] = json!(input);
    }
    if let Some(context) = p.effective_context_window() {
        model["contextWindow"] = json!(context);
    }
    // maxTokens is also the per-request budget in Pi and DSH, so it is never
    // written from the catalog: doing so would change what the user's next
    // request is allowed to spend. `native_chat_catalog` carries the user's own
    // value across instead, with one narrow floor — see MIN_OUTPUT_BUDGET.
    if p.reasoning_levels.is_empty() {
        return model;
    }
    let dsh = matches!(consumer, ModelConsumer::Dsh);
    let mut levels = serde_json::Map::new();
    for (level, wire) in [
        ("off", "none"),
        ("minimal", "minimal"),
        ("low", "low"),
        ("medium", "medium"),
        ("high", "high"),
        ("xhigh", "xhigh"),
        ("max", "max"),
    ] {
        let supported = p.reasoning_levels.iter().any(|v| v == wire);
        if supported {
            levels.insert(level.into(), json!(wire));
        } else if !dsh {
            levels.insert(level.into(), Value::Null);
        }
    }
    if dsh {
        model["reasoningEfforts"] = Value::Object(levels);
    } else {
        model["reasoning"] = json!(true);
        model["thinkingLevelMap"] = Value::Object(levels);
        model["compat"] = json!({"supportsReasoningEffort":true});
    }
    model
}

/// `native_chat_catalog` 合并时会留着旧条目里的上下文长度和思考设置。目录更新后
/// 重算之前先把这些按目录写的项拿掉，新目录没有的（比如去掉了思考档位）才会跟着消失。
pub fn without_profile_fields(models: &Value, consumer: ModelConsumer) -> Value {
    let owned: &[&str] = match consumer {
        ModelConsumer::Pi => &["input", "contextWindow", "reasoning", "thinkingLevelMap"],
        ModelConsumer::Dsh => &["input", "contextWindow", "reasoningEfforts"],
    };
    let mut models = models.clone();
    for model in models.as_array_mut().into_iter().flatten() {
        let Some(model) = model.as_object_mut() else {
            continue;
        };
        for key in owned {
            model.remove(*key);
        }
        if let Some(compat) = model.get_mut("compat").and_then(Value::as_object_mut) {
            compat.remove("supportsReasoningEffort");
            if compat.is_empty() {
                model.remove("compat");
            }
        }
    }
    models
}

/// A budget too small for a tool call to finish.
///
/// Pi documents `maxTokens` as a real output ceiling, not display metadata, and
/// DSH uses the same key. Under a few hundred tokens a function call cannot emit
/// its arguments JSON, so the model is cut off mid-object, the app rejects the
/// malformed call, and the user is billed for the truncated attempt regardless.
/// That is not a budget, it is a broken config — almost always a small value
/// carried in from whichever provider the user had set up before us.
///
/// 1024 is chosen to be large enough for an arguments payload plus a short
/// answer, and small enough that it cannot meaningfully change anyone's spend:
/// `maxTokens` is a cap, not a target, so a model that was already finishing
/// well inside its old ceiling generates exactly as much as before.
const MIN_OUTPUT_BUDGET: u64 = 1024;

/// Regenerating a catalog must not erase a user's per-model token caps or
/// compatibility settings and thereby raise their next request's budget.
///
/// The one exception is [`MIN_OUTPUT_BUDGET`]. Preserving a cap is protecting
/// the user's money; preserving a cap that truncates every tool call is just
/// carrying someone else's mistake forward, and the user has no way to know
/// that is why their agent keeps failing.
pub fn native_chat_catalog(
    existing: Option<&Value>,
    ids: &[String],
    consumer: ModelConsumer,
) -> Value {
    let models = ids
        .iter()
        .map(|id| {
            let mut previous = existing
                .and_then(Value::as_array)
                .and_then(|items| items.iter().find(|entry| entry["id"].as_str() == Some(id)))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            // These model-level fields override the provider's loopback route.
            // They belong to the connection being replaced, not user preferences.
            if matches!(consumer, ModelConsumer::Pi) {
                for key in ["api", "baseUrl", "headers"] {
                    previous.remove(key);
                }
            }
            if matches!(consumer, ModelConsumer::Pi) {
                if let Some(params) = previous
                    .get_mut("samplingParams")
                    .and_then(Value::as_object_mut)
                {
                    // Pi merges this bag after its native request fields. Keep
                    // sampling/budget/reasoning defaults, not transport overrides.
                    for key in ["model", "stream"] {
                        params.remove(key);
                    }
                }
            }
            let generated = native_chat_model(id, consumer);
            for (key, value) in generated.as_object().unwrap() {
                if key == "contextWindow" && previous.contains_key(key) {
                    continue;
                }
                if key == "compat" {
                    let mut compat = value.as_object().cloned().unwrap_or_default();
                    if let Some(old) = previous.get(key).and_then(Value::as_object) {
                        compat.extend(old.clone());
                    }
                    previous.insert(key.clone(), Value::Object(compat));
                } else {
                    previous.insert(key.clone(), value.clone());
                }
            }
            // Only an existing, numeric, sub-floor cap is touched. An absent
            // key stays absent so the app applies its own default (Pi's is
            // 16384), and a value we cannot parse is left exactly as the user
            // wrote it.
            if previous
                .get("maxTokens")
                .and_then(Value::as_u64)
                .is_some_and(|budget| budget < MIN_OUTPUT_BUDGET)
            {
                previous.insert("maxTokens".into(), json!(MIN_OUTPUT_BUDGET));
            }
            Value::Object(previous)
        })
        .collect();
    Value::Array(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 和 `src/model-profiles/lookupVectors.test.ts` 跑同一份向量：两侧查能力的结果
    /// 一致；已知不一致的几条在向量文件里分别写了两边的答案和原因。
    #[test]
    fn capability_lookup_follows_the_shared_vectors() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../contracts/model-lookup.vectors.json"))
                .expect("vectors are valid JSON");
        assert_eq!(vectors["schemaVersion"], 1);
        let cases = vectors["cases"].as_array().expect("cases");
        assert!(!cases.is_empty());
        for case in cases {
            let id = case["id"].as_str().expect("id");
            let expected = match (case.get("expect"), case.get("rust")) {
                (Some(both), None) => both,
                (None, Some(rust)) => {
                    assert!(case["why"].as_str().is_some_and(|why| !why.is_empty()));
                    rust
                }
                _ => panic!("{id:?}: give either expect, or rust + ts + why"),
            };
            assert_eq!(
                capability_profile(id).map(|profile| profile.id.as_str()),
                expected.as_str(),
                "{id:?}"
            );
        }
    }

    #[test]
    fn effort_suffix_is_split_in_any_case_without_cutting_a_multibyte_char() {
        assert_eq!(
            split_effort_suffix("Gemini-3.7-Flash-HIGH"),
            Some(("Gemini-3.7-Flash", "high"))
        );
        assert_eq!(
            split_effort_suffix("GPT-5.5-XHigh"),
            Some(("GPT-5.5", "xhigh"))
        );
        assert_eq!(split_effort_suffix("gemini-3.7-flash-é"), None);
        assert_eq!(split_effort_suffix("-high"), None);
        assert_eq!(split_effort_suffix(""), None);
    }

    #[test]
    fn site_model_names_in_any_case_get_the_catalog_capabilities() {
        let upper = "DeepSeek-V4.1-Flash-1017";
        assert!(profile(upper).is_some());
        assert_eq!(claude_capability_family(upper), Some("claude-sonnet-4-6"));
        assert_eq!(
            display_name(upper),
            display_name("deepseek-v4.1-flash-1017")
        );
        assert!(claude_gateway_route_id(upper).starts_with("claude-sonnet-4-6-v"));
        let old_opaque = decimal_route(CLAUDE_SAFE_OPAQUE_FAMILY, upper);
        assert!(claude_gateway_route_matches(upper, &old_opaque));
        assert!(!claude_gateway_route_matches(
            "deepseek-v4.1-flash-1017",
            &old_opaque
        ));
    }

    #[test]
    fn a_budget_too_small_for_a_tool_call_is_lifted_to_the_floor() {
        // A stale cap carried in from whatever provider the user had before us.
        // Pi and DSH both treat maxTokens as a real output ceiling, so at 8 every
        // function call is cut off inside its arguments JSON — and billed anyway.
        for consumer in [ModelConsumer::Pi, ModelConsumer::Dsh] {
            let stale = json!([{"id":"deepseek-v4.1-flash","maxTokens":8}]);
            let merged =
                native_chat_catalog(Some(&stale), &["deepseek-v4.1-flash".into()], consumer);
            assert_eq!(merged[0]["maxTokens"], MIN_OUTPUT_BUDGET);
        }
    }

    #[test]
    fn a_workable_budget_is_still_never_raised() {
        // The rule this floor is an exception to: maxTokens is the per-request
        // budget, so carrying the user's own value across is what keeps a catalog
        // rewrite from spending their money.
        for consumer in [ModelConsumer::Pi, ModelConsumer::Dsh] {
            for budget in [MIN_OUTPUT_BUDGET, 4096, 128_000] {
                let existing = json!([{"id":"deepseek-v4.1-flash","maxTokens":budget}]);
                let merged =
                    native_chat_catalog(Some(&existing), &["deepseek-v4.1-flash".into()], consumer);
                assert_eq!(merged[0]["maxTokens"], budget, "{budget}");
            }
            // Absent stays absent: the app's own default applies (Pi's is 16384),
            // and inventing a number here would be guessing at the user's budget.
            let merged = native_chat_catalog(None, &["deepseek-v4.1-flash".into()], consumer);
            assert!(merged[0].get("maxTokens").is_none());
            // Unparsable is left exactly as the user wrote it.
            let odd = json!([{"id":"deepseek-v4.1-flash","maxTokens":"8"}]);
            let merged = native_chat_catalog(Some(&odd), &["deepseek-v4.1-flash".into()], consumer);
            assert_eq!(merged[0]["maxTokens"], "8");
        }
    }

    #[test]
    fn every_catalog_model_declares_a_usable_output_budget() {
        // WorkBuddy is the one adapter that writes this value straight from the
        // catalog (`maxOutputTokens`), so the catalog itself is where a too-small
        // budget would have to be caught. Guarding it here covers that adapter
        // and any future one without either needing its own test.
        #[derive(Deserialize)]
        struct Catalog {
            models: Vec<ModelProfile>,
        }
        let catalog: Catalog =
            serde_json::from_str(include_str!("../../../contracts/model-catalog.json")).unwrap();
        assert!(!catalog.models.is_empty());
        // xAI documents no numeric text-output cap for these two ("No text
        // output limit" / the model card omits one). Leaving the field off
        // keeps the chip blank and stops WorkBuddy from inventing a ceiling.
        // Every other entry still has to declare a usable budget.
        let undeclared_output = ["grok-4.6", "grok-4.7"];
        for model in &catalog.models {
            if undeclared_output.contains(&model.id.as_str()) {
                assert!(
                    model.max_output_tokens.is_none(),
                    "{} must not invent maxOutputTokens",
                    model.id
                );
                continue;
            }
            let declared = model.max_output_tokens.unwrap_or_else(|| {
                panic!("{} declares no maxOutputTokens", model.id);
            });
            assert!(
                declared >= MIN_OUTPUT_BUDGET,
                "{} declares {declared}, below the tool-call floor",
                model.id
            );
        }
    }

    #[test]
    fn context_regression_capabilities_come_from_real_model_metadata() {
        for id in [
            "claude-sonnet-4-6",
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-fable-5",
            "claude-fable-5-1",
            "claude-mythos-5",
            "claude-mythos-5-1",
        ] {
            assert_eq!(profile(id).unwrap().context_window, Some(1_000_000), "{id}");
            assert!(supports_one_m_context(id), "{id}");
            assert!(supports_one_m_context(&format!("anthropic/{id}")), "{id}");
        }
        for id in [
            "gpt-6-astra",
            "gpt-5.6",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "deepseek-v4-flash",
            "deepseek-v4-pro",
        ] {
            assert!(supports_one_m_context(id), "{id}");
        }
        // A known effort family does not establish the real context capacity.
        assert_eq!(
            claude_capability_family("gpt-5.4-mini"),
            Some("claude-opus-5")
        );
        for id in [
            "gpt-5.4-mini",
            "gpt-5.3-codex",
            "claude-haiku-4-5",
            "claude-sonnet-4-5",
            "claude-opus-future",
            "future-model",
            "claude-fable-5[1m]",
            "anthropic/gpt-6-astra",
            "other/claude-fable-5",
            "CLAUDE-FABLE-5",
        ] {
            assert!(!supports_one_m_context(id), "{id}");
        }
    }

    #[test]
    fn gpt_models_get_the_unified_context_window_and_others_keep_the_catalog_value() {
        for id in ["gpt-5.4", "gpt-5.3-codex-spark", "gpt-5.5"] {
            let profile = capability_profile(id).unwrap();
            assert_ne!(profile.context_window, None, "{id}");
            assert_eq!(
                profile.effective_context_window(),
                Some(GPT_CONTEXT_WINDOW),
                "{id}"
            );
        }
        for id in ["claude-fable-5", "deepseek-v4-flash"] {
            let profile = capability_profile(id).unwrap();
            assert_eq!(
                profile.effective_context_window(),
                profile.context_window,
                "{id}"
            );
        }
        assert!(is_gpt_model("GPT-5.4"));
        assert!(is_gpt_model("openai/gpt-5.5"));
        assert!(!is_gpt_model("chatgpt-4o"));
        assert!(!is_gpt_model("gpt"));
        assert!(!is_gpt_model("claude-fable-5"));
        // 1M 选项是能力声明，仍按目录原值：GPT 统一窗口不让它冒出来。
        assert!(!supports_one_m_context("gpt-5.4"));
        assert_eq!(GPT_AUTO_COMPACT_TOKEN_LIMIT, 750_000);
    }

    #[test]
    fn the_auto_compact_threshold_is_three_quarters_but_never_below_272k_or_past_the_window() {
        assert_eq!(auto_compact_threshold(1_000_000), Some(750_000));
        assert_eq!(auto_compact_threshold(1_048_576), Some(786_432));
        assert_eq!(auto_compact_threshold(400_000), Some(300_000));
        // 0.75 落到 272k 以下时抬到 272k，仍然小于窗口。
        assert_eq!(auto_compact_threshold(300_000), Some(272_000));
        assert_eq!(auto_compact_threshold(272_001), Some(272_000));
        // 窗口不超过 272k 的，阈值没法既不低于 272k 又小于窗口：不定。
        assert_eq!(auto_compact_threshold(272_000), None);
        assert_eq!(auto_compact_threshold(128_000), None);
        for window in [
            272_001, 300_000, 362_666, 362_667, 400_000, 1_000_000, 2_000_000,
        ] {
            let limit = auto_compact_threshold(window).unwrap();
            assert!(limit >= AUTO_COMPACT_FLOOR && limit < window, "{window}");
        }
    }

    #[test]
    fn context_regression_native_consumers_share_capacity_without_raising_user_caps() {
        for consumer in [ModelConsumer::Pi, ModelConsumer::Dsh] {
            let ids = vec![
                "claude-fable-5".into(),
                "deepseek-v4-flash".into(),
                "future-model".into(),
            ];
            let generated = native_chat_catalog(None, &ids, consumer);
            assert_eq!(generated[0]["contextWindow"], 1_000_000);
            assert_eq!(generated[1]["contextWindow"], 1_048_576);
            assert!(generated[2].get("contextWindow").is_none());
            assert!(generated[0].get("maxTokens").is_none());
            let existing = json!([{
                "id":"claude-fable-5", "contextWindow":200000, "maxTokens":4096,
                "customUserOption":"keep"
            }]);
            let merged = native_chat_catalog(Some(&existing), &ids, consumer);
            assert_eq!(merged[0]["contextWindow"], 200000);
            assert_eq!(merged[0]["maxTokens"], 4096);
            assert_eq!(merged[0]["customUserOption"], "keep");
        }
    }

    /// 上游的 `is_claude_safe_model_id`，逐条照搬（`claude_desktop_config.rs`）。
    ///
    /// 这是上游长期盯着 Claude Desktop 行为得出的规则，比我们反编译到的
    /// 那个 `Jo()` 更严格 —— `Jo` 只要名字里含 `claude` 或 `anthropic` 就放行，
    /// 所以旧的 `anthropic/claude-router-<hex>` 其实是**碰巧**过的。
    /// 按上游的严格版铸名，等于不再依赖那个巧合。
    fn upstream_is_claude_safe_model_id(model: &str) -> bool {
        let normalized = model.trim().to_ascii_lowercase();
        if normalized.contains("[1m]") {
            return false;
        }
        let Some(tail) = normalized
            .strip_prefix("anthropic/claude-")
            .or_else(|| normalized.strip_prefix("claude-"))
        else {
            return false;
        };
        // 角色前缀后必须还有实际标识，拒绝 `claude-sonnet-` 这类退化值。
        ["sonnet-", "opus-", "haiku-", "fable-"]
            .iter()
            .any(|prefix| {
                tail.strip_prefix(prefix)
                    .is_some_and(|rest| !rest.is_empty())
            })
    }

    /// 我们铸出去的每一个名字都必须过上游那条规则。
    ///
    /// 两种形状都要覆盖：有能力家族的（`claude-sonnet-5-v…`）和兜底的
    /// （`claude-sonnet-router-v…`）。后者以前是 `anthropic/claude-router-<hex>`，
    /// 不以角色前缀开头，过不了这条规则。
    #[test]
    fn every_minted_route_satisfies_the_upstream_naming_rule() {
        for model in [
            "claude-sonnet-5",
            "claude-fable-5",
            "claude-opus-4-8",
            "gpt-6-astra",
            "gpt-5.6-sol",
            "deepseek-v4-flash",
            // 家族表外的，走兜底那支
            "future-model",
            "kimi-k3",
            "glm-5.3",
            "minimax-m3",
            "qwen3.8-max",
            "gemini-3.8-flash",
        ] {
            let route = claude_gateway_route_id(model);
            assert!(
                upstream_is_claude_safe_model_id(&route),
                "{model} 铸出的 {route} 过不了上游规则"
            );
            // 结构识别也必须认得，否则桥会把它当成真实模型转发出去。
            assert!(is_claude_gateway_route(&route), "{route}");
        }
    }

    /// 兜底铸名绝不能用十六进制。
    ///
    /// Claude Desktop 用一串第三方家族正则判定「这不是 Anthropic 模型」，
    /// 其中 `abab` 四个字符全是合法十六进制 —— 用 hex 摘要的话，约每一千个
    /// 模型就有一个会随机撞上并被拒。十进制不可能命中其中任何一条。
    #[test]
    fn the_opaque_route_tail_is_decimal_so_it_cannot_look_like_another_vendor() {
        let route = claude_gateway_route_id("future-model");
        let (_, tail) = route.rsplit_once("-v").expect("兜底铸名带 -v 后缀");
        assert_eq!(tail.len(), 96);
        assert!(tail.bytes().all(|byte| byte.is_ascii_digit()), "{tail}");
        assert!(!route.contains("abab"), "{route}");
    }

    #[test]
    fn context_regression_marker_parsing_is_terminal_and_exact_route_only() {
        let id = "claude-fable-5";
        let route = claude_gateway_route_id(id);
        for suffix in ["[1m]", " [1M] ", "\t[1m]\n"] {
            assert!(claude_gateway_route_matches(
                id,
                &format!("{route}{suffix}")
            ));
        }
        for requested in [
            format!("{route}[1m][1m]"),
            format!("{route}[1m]/extra"),
            format!("{route}[2m]"),
            format!("{route}[1m]suffix"),
            format!("{route}x[1m]"),
            "unknown[1m]".into(),
            "模型[1m]".into(),
            "[1m]".into(),
            "💭".into(),
            String::new(),
        ] {
            assert!(!claude_gateway_route_matches(id, &requested), "{requested}");
        }
        assert!(!claude_gateway_route_matches(
            "gpt-6-astra",
            &format!("{route}[1m]")
        ));
    }

    fn desktop_normalized_family(route: &str) -> &str {
        let route = route
            .strip_prefix("anthropic/")
            .unwrap_or(route)
            .split('[')
            .next()
            .unwrap_or(route);
        let Some((family, version)) = route.rsplit_once("-v") else {
            return route;
        };
        if !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()) {
            family
        } else {
            route
        }
    }

    #[test]
    fn ru056_claude_clients_receive_per_model_capability_families() {
        for (model, family) in [
            ("gpt-6-astra", "claude-opus-5"),
            ("gpt-5.6-sol", "claude-sonnet-5"),
            ("gpt-5.4-mini", "claude-opus-5"),
            ("deepseek-v4-flash", "claude-sonnet-4-6"),
            ("claude-opus-4-8", "claude-opus-4-8"),
            ("claude-fable-5", "claude-fable-5"),
            ("claude-fable-5-1", "claude-fable-5-1"),
            ("claude-mythos-5", "claude-mythos-5"),
            ("anthropic/claude-sonnet-5", "claude-sonnet-5"),
        ] {
            assert_eq!(claude_capability_family(model), Some(family));
            assert_eq!(claude_code_behaves_as(model), family);
            let route = claude_gateway_route_id(model);
            assert_eq!(desktop_normalized_family(&route), family);
            assert!(route
                .rsplit_once("-v")
                .is_some_and(|(_, suffix)| !suffix.is_empty()
                    && suffix.bytes().all(|byte| byte.is_ascii_digit())));
            if !model.starts_with("claude-") {
                assert!(!route.contains(model));
            }
        }
        for invalid in [
            "claude-router-deadbeef",
            "claude-fable-",
            "claude-fable-5[1m]",
            "claude-fable-5/other",
            "CLAUDE-FABLE-5",
        ] {
            assert_eq!(claude_capability_family(invalid), None, "{invalid}");
        }
        assert_eq!(claude_capability_family("future-model"), None);
        assert_eq!(claude_code_behaves_as("future-model"), CLAUDE_BEHAVES_AS);
        assert!(claude_gateway_route_id("future-model").starts_with("claude-sonnet-router-v"));
        // 老 profile 里的不可铸形状仍然必须被认出来，否则升级即断连。
        assert!(claude_gateway_route_matches(
            "future-model",
            &legacy_claude_gateway_route_id("future-model")
        ));
        assert_ne!(
            claude_gateway_route_id("gpt-6-astra"),
            claude_gateway_route_id("gpt-5.6-sol")
        );
        let legacy = legacy_claude_gateway_route_id("deepseek-v4-flash");
        assert!(claude_gateway_route_matches("deepseek-v4-flash", &legacy));
        assert!(claude_gateway_route_matches(
            "deepseek-v4-flash",
            &claude_gateway_route_id("deepseek-v4-flash")
        ));
        assert!(!claude_gateway_route_matches(
            "deepseek-v4-pro",
            &claude_gateway_route_id("deepseek-v4-flash")
        ));
        let fable_route = claude_gateway_route_id("claude-fable-5");
        assert!(fable_route.starts_with("claude-fable-5-v"));
        assert!(!fable_route.starts_with("anthropic/claude-router-"));
        assert!(claude_gateway_route_matches("claude-fable-5", &fable_route));
        assert!(claude_gateway_route_matches(
            "claude-fable-5",
            &legacy_claude_gateway_route_id("claude-fable-5")
        ));
    }

    #[test]
    fn ru056_effort_projection_never_forwards_an_unsupported_known_level() {
        assert_eq!(
            normalize_supported_effort("gpt-5.4-mini", "max").as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            normalize_supported_effort("deepseek-v4-flash", "medium").as_deref(),
            Some("high")
        );
        assert_eq!(
            normalize_supported_effort("deepseek-v4-flash", "xhigh").as_deref(),
            Some("high")
        );
        assert_eq!(
            normalize_supported_effort("deepseek-v4-flash", "minimal").as_deref(),
            Some("low")
        );
        assert_eq!(normalize_supported_effort("gpt-6-astra", "none"), None);
        assert_eq!(
            normalize_supported_effort("future-model", "ultra").as_deref(),
            Some("ultra")
        );

        let mut body = json!({"reasoning_effort":"low"});
        apply_chat_effort(&mut body, "gpt-5.4-mini", "max");
        assert_eq!(body["reasoning_effort"], "xhigh");
        apply_chat_effort(&mut body, "gpt-6-astra", "none");
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn ru043_reapply_clears_model_route_overrides_without_losing_budgets() {
        for consumer in [ModelConsumer::Pi] {
            for id in ["gpt-6-astra", "deepseek-v4-flash", "future-model"] {
                let old = json!([{
                    "id":id, "api":"old-protocol", "baseUrl":"https://old.invalid/v1",
                    "headers":{"Authorization":"synthetic-old-key"},
                    "maxTokens":2048, "contextWindow":65536,
                    "compat":{"supportsDeveloperRole":false},
                    "samplingParams":{"model":"stale-model","stream":false,
                        "reasoning_effort":"high","thinking":{"type":"disabled"},
                        "reasoning":{"effort":"high"},"max_tokens":1024,"temperature":0.2}
                }]);
                let merged = native_chat_catalog(Some(&old), &[id.into()], consumer);
                let model = &merged[0];
                for key in ["api", "baseUrl", "headers"] {
                    assert!(
                        model.get(key).is_none(),
                        "{key} must inherit the selected provider"
                    );
                }
                assert_eq!(model["maxTokens"], 2048);
                assert_eq!(model["contextWindow"], 65536);
                assert_eq!(model["compat"]["supportsDeveloperRole"], false);
                if matches!(consumer, ModelConsumer::Pi) {
                    let params = &model["samplingParams"];
                    assert!(params.get("model").is_none());
                    assert!(params.get("stream").is_none());
                    assert_eq!(params["max_tokens"], 1024);
                    assert_eq!(params["temperature"], 0.2);
                    for key in ["reasoning_effort", "thinking", "reasoning"] {
                        assert_eq!(params[key], old[0]["samplingParams"][key]);
                    }
                }
                assert_eq!(
                    native_chat_catalog(Some(&merged), &[id.into()], consumer),
                    merged
                );
            }
        }
    }

    #[test]
    fn ru043_unknown_chat_fields_and_reasoning_defaults_are_untouched() {
        for mut body in [
            json!({"model":"new-model","reasoning":{"effort":"ultra","future":true}}),
            json!({"model":"gpt-6-astra","messages":[],"max_tokens":1024}),
        ] {
            let before = body.clone();
            assert!(!normalize_chat_reasoning(&mut body));
            assert_eq!(body, before);
        }
        let mut nested = json!({"model":"gpt-5.6-sol","reasoning":{"enabled":false,"future":true},"reasoning_effort":"high","messages":[]});
        assert!(normalize_chat_reasoning(&mut nested));
        assert_eq!(nested["reasoning_effort"], "none");
        assert_eq!(nested["reasoning"], json!({"future":true}));
        let mut disabled = json!({"model":"deepseek-v4-flash","thinking":{"type":"disabled"},"reasoning_effort":"high","messages":[]});
        assert!(normalize_chat_reasoning(&mut disabled));
        assert_eq!(disabled["thinking"]["type"], "disabled");
        assert!(disabled.get("reasoning_effort").is_none());
        let mut off = json!({"model":"deepseek-v4-flash","reasoning_effort":"none"});
        assert!(normalize_chat_reasoning(&mut off));
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());
        let mut medium = json!({"model":"deepseek-v4-flash","reasoning_effort":"medium"});
        assert!(normalize_chat_reasoning(&mut medium));
        assert_ne!(medium["reasoning_effort"], "medium");
        assert_eq!(
            normalize_supported_effort("hy4-preview", "low").as_deref(),
            Some("high")
        );
        assert_eq!(
            normalize_supported_effort("minimax-m3", "low").as_deref(),
            Some("adaptive")
        );
    }
    #[test]
    fn ru043_registry_exact_ids_and_capabilities() {
        let p = profile("gpt-6-astra").unwrap();
        assert_eq!(p.display_name, "GPT-6 Astra");
        assert_eq!(
            p.reasoning_levels,
            ["low", "medium", "high", "xhigh", "max", "ultra"]
        );
        // 工具调用声明：核实过的模型为 Some(true)，路由别名不猜保持 None。
        assert_eq!(p.tool_use, Some(true));
        assert!(profile("ark-code-latest").unwrap().tool_use.is_none());
        assert!(profile("org/gpt-6-astra").is_none());
        assert!(profile("gpt-6-astra-custom").is_none());
        assert_eq!(display_name("unknown/model"), "unknown/model");
        let catalog: Value =
            serde_json::from_str(include_str!("../../../contracts/model-catalog.json")).unwrap();
        let mut ids = std::collections::HashSet::new();
        for model in catalog["models"].as_array().unwrap() {
            let id = model["id"].as_str().unwrap();
            assert!(ids.insert(id));
            assert!(!model["sources"].as_array().unwrap().is_empty());
            if let Some(tool_use) = model["toolUse"].as_bool() {
                assert!(tool_use, "{id}: toolUse 只允许 true（核实）或缺失（不猜）");
            }
            let p = profile(id).unwrap();
            if let Some(default) = &p.default_reasoning {
                assert!(p.reasoning_levels.contains(default));
            }
        }
    }

    #[test]
    fn ru044_catalog_driven_capability_family_covers_new_releases() {
        // 硬编码表未收录的新点版本，由目录声明的 levels 形状推导最近原生族。
        assert_eq!(
            claude_capability_family("deepseek-v4.1-flash"),
            Some("claude-sonnet-4-6")
        );
        // 未收录进目录的点版本不猜能力（PRD 6.5），保持未知。
        assert_eq!(claude_capability_family("deepseek-v4.1-pro"), None);
        assert_eq!(
            claude_capability_family("qwen3.8-max"),
            Some("claude-opus-5")
        );
        // 未声明思考能力的模型仍保持未知（不猜，PRD 6.5）。
        assert_eq!(claude_capability_family("ark-code-latest"), None);
        // 硬编码表优先于目录回退。
        assert_eq!(
            claude_capability_family("deepseek-v4-flash"),
            Some("claude-sonnet-4-6")
        );
    }

    #[test]
    fn ru043_native_model_metadata_uses_vendor_contracts() {
        let pi = native_chat_model("gpt-6-astra", ModelConsumer::Pi);
        assert_eq!(pi["thinkingLevelMap"]["max"], "max");
        assert!(pi["thinkingLevelMap"]["off"].is_null());
        assert_eq!(pi["input"], json!(["text", "image"]));
        assert!(pi.get("maxTokens").is_none());
        let dsh = native_chat_model("deepseek-v4-flash", ModelConsumer::Dsh);
        assert_eq!(
            dsh["reasoningEfforts"],
            json!({"off":"none","low":"low","high":"high","max":"max"})
        );
        assert!(dsh.get("thinkingLevelMap").is_none());
        assert_eq!(
            native_chat_model("future-model", ModelConsumer::Pi),
            json!({"id":"future-model","name":"future-model"})
        );
        for consumer in [ModelConsumer::Pi, ModelConsumer::Dsh] {
            let previous = json!([{"id":"gpt-6-astra","name":"old","maxTokens":4096,"contextWindow":65536,"compat":{"custom":true},"futureField":42}]);
            let merged = native_chat_catalog(Some(&previous), &["gpt-6-astra".into()], consumer);
            assert_eq!(merged[0]["name"], "GPT-6 Astra");
            assert_eq!(merged[0]["maxTokens"], 4096);
            assert_eq!(merged[0]["contextWindow"], 65536);
            assert_eq!(merged[0]["compat"]["custom"], true);
            assert_eq!(merged[0]["futureField"], 42);
            assert_eq!(
                native_chat_catalog(Some(&merged), &["gpt-6-astra".into()], consumer),
                merged
            );
        }
    }

    #[test]
    fn alias_normalization_and_family_reasoning_fallback_stay_conservative() {
        // 前缀 + 日期戳归一后能命中真实目录条目
        assert_eq!(
            resolve_profile_with_aliases("deepseek/deepseek-flash-20260501").map(|p| p.id.as_str()),
            Some("deepseek-flash")
        );
        assert_eq!(
            resolve_profile_with_aliases("anthropic/claude-sonnet-4-6-20260501")
                .map(|p| p.id.as_str()),
            Some("claude-sonnet-4-6")
        );
        // 未知命名空间不会被瞎剥离
        assert!(resolve_profile_with_aliases("org/deepseek-flash").is_none());

        // 已知推理家族的未来版本拿到安全默认档位；GPT-6 起多一档 ultra，GPT-5 和 o 系没有。
        for gpt6 in ["gpt-6.9-nova", "openai/gpt-7-sol", "gpt-6-luna-future"] {
            assert_eq!(
                fallback_reasoning_levels(gpt6),
                (
                    &["low", "medium", "high", "xhigh", "max", "ultra"][..],
                    Some("medium")
                ),
                "{gpt6}"
            );
        }
        for older in ["gpt-5.9-future", "o9-future"] {
            assert_eq!(
                fallback_reasoning_levels(older),
                (
                    &["low", "medium", "high", "xhigh", "max"][..],
                    Some("medium")
                ),
                "{older}"
            );
        }
        assert_eq!(fallback_reasoning_levels("gpt-6-pro"), (&[][..], None));
        assert_eq!(
            fallback_reasoning_levels("claude-sonnet-5-preview"),
            (&["low", "medium", "high", "max"][..], Some("high"))
        );
        assert_eq!(
            fallback_reasoning_levels("google/gemini-3.9-pro"),
            (&["none", "low", "medium", "high"][..], Some("high"))
        );
        assert_eq!(
            fallback_reasoning_levels("xai/grok-4.9"),
            (&["low", "medium", "high", "xhigh"][..], Some("high"))
        );
        assert_eq!(
            fallback_reasoning_levels("qwen3.9-max"),
            (&["none", "low", "medium", "high"][..], Some("high"))
        );
        assert_eq!(
            fallback_reasoning_levels("glm-5.9"),
            (&["none", "low", "medium", "high"][..], Some("high"))
        );
        assert_eq!(
            fallback_reasoning_levels("kimi-k3.5"),
            (&["none", "low", "medium", "high"][..], Some("high"))
        );
        assert_eq!(
            fallback_reasoning_levels("deepseek-v4.9-flash"),
            (&["none", "low", "high", "max"][..], Some("high"))
        );

        // 未知 DeepSeek 推理别名在转发桥里也按 DeepSeek thinking 规则翻译
        let mut off = json!({"model": "deepseek-v4.9-flash"});
        apply_chat_effort(&mut off, "deepseek-v4.9-flash", "none");
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());

        // 老旧/非推理/生图/完全未知模型保持空，不触发上游 400
        for model in [
            "unknown/model",
            "gpt-4-future",
            "gpt-5-pro",
            "gpt-image-future",
            "gemini-3-image-preview",
            "grok-4-imagine",
            "deepseek-v2-lite",
            "claude-3-haiku",
            "anthropic/claude-future",
            "glm-4-air",
            "qwen2.5-72b",
        ] {
            assert_eq!(fallback_reasoning_levels(model), (&[][..], None), "{model}");
        }
    }

    #[test]
    fn reasoning_content_alias_clamp_and_idempotent_chat_normalization() {
        // DeepSeek / Kimi / Moonshot / MiMo 需要保留 reasoning_content；其余严格模型不保留。
        for keep in [
            "deepseek-v4-pro",
            "deepseek/deepseek-r1",
            "kimi-k3",
            "moonshotai/kimi-k2.5",
            "moonshot-v1-32k",
            "xiaomi/mimo-v2-pro",
        ] {
            assert!(preserves_chat_reasoning_content(keep), "{keep}");
        }
        for drop in [
            "gpt-5.4",
            "gemini-3.1-pro",
            "mistral-large-latest",
            "claude-sonnet-4-6",
        ] {
            assert!(!preserves_chat_reasoning_content(drop), "{drop}");
        }

        // GPT-6 登记了 ultra，原样保留；没登记的型号向下夹紧到它支持的最高档而非丢失。
        assert_eq!(
            clamp_effort_for_model("gpt-6-astra", "max").as_deref(),
            Some("max")
        );
        assert_eq!(
            clamp_effort_for_model("gpt-6-astra", "ultra").as_deref(),
            Some("ultra")
        );
        assert_eq!(
            clamp_effort_for_model("gpt-5.6", "ultra").as_deref(),
            Some("max")
        );
        assert_eq!(
            clamp_effort_for_model("gpt-5.3-codex", "max").as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            clamp_effort_for_model("gpt-5.3-codex", "ultra").as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            clamp_effort_for_model("openai/gpt-6-astra-2026-04-01", "max").as_deref(),
            Some("max")
        );

        // 已规范化的请求不再返回 true，避免 opencode_bridge 无意义重序列化破坏键序。
        let mut already_clean = json!({
            "model": "gpt-5.4",
            "reasoning_effort": "high",
            "messages": [{"role": "user", "content": "hi"}]
        });
        assert!(!normalize_chat_reasoning(&mut already_clean));

        // 带厂商前缀或日期戳的模型也能触发规范化。
        let mut prefixed = json!({
            "model": "deepseek/deepseek-v4-pro",
            "reasoning_effort": "medium",
            "messages": []
        });
        assert!(normalize_chat_reasoning(&mut prefixed));
        assert_eq!(prefixed["thinking"]["type"], "enabled");
        assert_eq!(prefixed["reasoning_effort"], "high");
        // 第二次调用已幂等，返回 false。
        assert!(!normalize_chat_reasoning(&mut prefixed));
    }

    #[test]
    fn preferred_default_is_xhigh_for_gpt_and_one_below_the_top_for_the_rest() {
        // GPT：不管最高有几档，默认都落在 xhigh。
        assert_eq!(preferred_default_effort("gpt-6.2-astra"), Some("xhigh"));
        assert_eq!(preferred_default_effort("gpt-6-sol"), Some("xhigh"));
        assert_eq!(preferred_default_effort("gpt-5.4-mini"), Some("xhigh"));
        // 没有 xhigh 的 GPT 往下夹，而不是夹断。
        assert_eq!(preferred_default_effort("gpt-5"), Some("medium"));
        // 目录里没有的新 GPT 走兜底档位，同样是 xhigh。
        assert_eq!(preferred_default_effort("gpt-9-nova"), Some("xhigh"));
        // 其余型号：比最高档低一档。
        assert_eq!(preferred_default_effort("claude-fable-5"), Some("xhigh"));
        assert_eq!(
            preferred_default_effort("deepseek-v4.1-flash"),
            Some("high")
        );
        assert_eq!(preferred_default_effort("gemini-4-carbon"), Some("medium"));
        assert_eq!(preferred_default_effort("grok-4.6"), Some("high"));
        // Kimi 别名兜底档为 none / low / medium / high；MiniMax 才是 none / adaptive。
        assert_eq!(preferred_default_effort("kimi-k3.5"), Some("medium"));
        assert_eq!(preferred_default_effort("minimax-m3"), Some("adaptive"));
        // 完全不认识的型号不给默认。
        assert_eq!(preferred_default_effort("unknown/model"), None);
    }
}
