//! Model reference catalog: fetch, verify, cache, and hand to both sides.
//!
//! The catalog carries display names and capabilities — context window,
//! reasoning levels, tool use. Two things read it, and until now they read
//! different copies:
//!
//!   * the renderer's picker, through `src/model-profiles/profile.ts`
//!   * `tool_model_profile`, which `auto_compact_window` asks for a model's
//!     context window when writing Claude Code's `autoCompactWindow`
//!
//! The refresh lived entirely in the renderer and fetched with the webview's
//! own `fetch`. The app's CSP is `connect-src 'self' ipc: http://ipc.localhost`,
//! which does not include the download host, so that request could never leave
//! the process — `refreshModelCatalog()` always returned `fetch_failed`. Fixing
//! the URL (an earlier round did) changed nothing, because the URL was not the
//! only thing in the way.
//!
//! Even had it worked, `applyModelCatalogOverride` swaps a map on the renderer
//! side; it never crossed the IPC boundary, so auto-compact would still have
//! been stuck on whatever shipped in the binary.
//!
//! So the fetch happens here, next to the installer's mirror fetch which uses
//! the same host and already works. Everything else about the contract is
//! unchanged and deliberately strict: sha256, schema, and strictly-newer
//! `verifiedAt` must all pass, and any failure keeps the bundled catalog.
//! The transport is hardened too (D10): no redirects, the response must still
//! come from the compile-time catalog host, and route selection follows the
//! same system-proxy-aware path as station traffic.
//!
//! The sha256 file lives on the same host as the catalog, so whoever can
//! replace one can replace both: it catches truncation, not tampering. When the
//! build embeds `YESCHOY_MODEL_CATALOG_PUBKEY` the catalog must also carry a
//! minisign signature (`<url>.minisig`) from the matching key, which never
//! sits on the download host. Without that variable the signature step is
//! skipped, so a build can only be as strict as the pipeline that made it.
use crate::tool_model_profile::{self, Catalog};
use minisign_verify::{PublicKey, Signature};
use reqwest::{redirect::Policy, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;
use yeschoy_net::{SendWithFallback, StationRoute};

// 远程模型目录：官方包在构建期注入地址；公开构建默认只用内置目录。
const CATALOG_URL: Option<&str> = option_env!("YESCHOY_MODEL_CATALOG_URL");
const CATALOG_URLS: Option<&str> = option_env!("YESCHOY_MODEL_CATALOG_URLS");
// minisign 公钥（base64，即 .pub 文件第二行）。发布流水线给了才强制验签，见文件头。
const CATALOG_PUBKEY: Option<&str> = option_env!("YESCHOY_MODEL_CATALOG_PUBKEY");
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(18);
const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_SHA_BYTES: usize = 256;
// .minisig 四行文本，正常不到 400 字节。
const MAX_SIGNATURE_BYTES: usize = 1024;

/// Accepted input modalities, mirroring the renderer's validator.
const INPUT_MODALITIES: [&str; 2] = ["text", "image"];

fn cache_path() -> Option<PathBuf> {
    // 测试只认编进程序的那份目录：开发机上缓存过的远程目录会让查能力的结果
    // 随机器变，刷新路径也不该往真实的数据目录里写。
    if cfg!(test) {
        return None;
    }
    Some(
        yeschoy_platform::legacy::data_root(&yeschoy_platform::platform::user_home()?)
            .join("model-catalog.json"),
    )
}

/// Validate an untrusted payload against the catalog schema.
///
/// Mirrors `parseRemoteCatalog` in `remoteCatalog.ts` field for field. Anything
/// off returns `None` and the caller keeps what it already had — unknown or
/// malformed metadata never reaches a lookup.
pub(crate) fn validate(payload: &Value, bundled_schema_version: u32) -> Option<()> {
    let object = payload.as_object()?;
    if object.get("schemaVersion")?.as_u64()? != u64::from(bundled_schema_version) {
        return None;
    }
    let verified_at = object.get("verifiedAt")?.as_str()?;
    if !is_iso_date(verified_at) {
        return None;
    }
    let models = object.get("models")?.as_array()?;
    if models.is_empty() {
        return None;
    }
    let mut seen = std::collections::BTreeSet::new();
    for model in models {
        let entry = model.as_object()?;
        let id = entry.get("id")?.as_str()?;
        if id.is_empty() || !seen.insert(id) {
            return None;
        }
        if entry.get("displayName")?.as_str()?.is_empty() {
            return None;
        }
        for key in ["contextWindow", "maxOutputTokens"] {
            if let Some(value) = entry.get(key) {
                if value.as_u64().is_none_or(|n| n == 0) {
                    return None;
                }
            }
        }
        if let Some(input) = entry.get("input") {
            let items = input.as_array()?;
            if items.is_empty()
                || !items.iter().all(|item| {
                    item.as_str()
                        .is_some_and(|text| INPUT_MODALITIES.contains(&text))
                })
                || !items.iter().any(|item| item.as_str() == Some("text"))
            {
                return None;
            }
        }
        if let Some(levels) = entry.get("reasoningLevels") {
            if !levels
                .as_array()?
                .iter()
                .all(|level| level.as_str().is_some_and(|text| !text.is_empty()))
            {
                return None;
            }
        }
        for key in ["defaultReasoning", "reasoningMode"] {
            if let Some(value) = entry.get(key) {
                if value.as_str().is_none_or(str::is_empty) {
                    return None;
                }
            }
        }
        if let Some(tool_use) = entry.get("toolUse") {
            if !tool_use.is_boolean() {
                return None;
            }
        }
        // Every capability claim has to cite where it came from.
        let sources = entry.get("sources")?.as_array()?;
        if sources.is_empty() || !sources.iter().all(is_http_url) {
            return None;
        }
    }
    Some(())
}

fn is_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|i| bytes[*i].is_ascii_digit())
}

fn is_http_url(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.starts_with("https://") || text.starts_with("http://"))
}

/// A verified payload is newer only when its date strictly exceeds the one we
/// already trust. Equal dates are not adopted: re-adopting the same revision
/// would churn the cache for nothing, and a rolled-back date must never win.
fn is_newer(candidate: &str, current: &str) -> bool {
    candidate > current
}

/// Parse and fully verify a payload, without touching the network.
fn accept(text: &str, current_verified_at: &str) -> Option<Catalog> {
    let value: Value = serde_json::from_str(text).ok()?;
    let bundled = tool_model_profile::bundled();
    validate(&value, bundled.schema_version)?;
    let verified_at = value.get("verifiedAt")?.as_str()?;
    if !is_newer(verified_at, current_verified_at) {
        return None;
    }
    let mut catalog = Catalog::deserialize(&value).ok()?;
    catalog.verified_payload = Some(value);
    Some(catalog)
}

/// A cached revision that still verifies and still beats the bundled one.
///
/// The cache is re-validated on every load rather than trusted because it sat
/// on disk, where anything could have edited it.
fn cached() -> Option<Catalog> {
    let text = std::fs::read_to_string(cache_path()?).ok()?;
    if text.len() > MAX_CATALOG_BYTES {
        return None;
    }
    accept(&text, &tool_model_profile::bundled().verified_at)
}

/// 启动时调一次，赶在第一次查表之前：缓存还校验得过就换上它，否则一直用编进程序的那份。
/// 读盘放在这里而不是 `tool_model_profile` 第一次查表时：查表那边不碰磁盘，也不用知道
/// 目录从哪来。
pub fn adopt_cached() {
    if let Some(catalog) = cached() {
        tool_model_profile::install(catalog);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProjection {
    request_id: String,
    schema_version: u8,
    status: &'static str,
    reason_code: &'static str,
    verified_at: String,
    model_count: usize,
    /// The verified payload, so the renderer adopts exactly what the native
    /// side adopted instead of fetching a second time and possibly a second
    /// revision.
    catalog: Option<Value>,
}

fn current_projection(
    request_id: String,
    reason_code: &'static str,
    active: &Catalog,
) -> CatalogProjection {
    CatalogProjection {
        request_id,
        schema_version: 1,
        status: if active.verified_payload.is_some() {
            "cached"
        } else {
            "bundled"
        },
        reason_code,
        verified_at: active.verified_at.clone(),
        model_count: active.models.len(),
        catalog: active.verified_payload.clone(),
    }
}

fn catalog_urls(multiple: Option<&str>, legacy: Option<&str>) -> Vec<Url> {
    multiple
        .filter(|value| !value.trim().is_empty())
        .or(legacy)
        .unwrap_or_default()
        .split(',')
        .filter_map(|value| Url::parse(value.trim()).ok())
        .filter(|url| url.scheme() == "https")
        .collect()
}

async fn text(client: &Client, url: &str, limit: usize, expected_host: &str) -> Option<String> {
    let response = client
        .get(url)
        .header("accept", "application/json, text/plain")
        .header("accept-encoding", "identity")
        .timeout(FETCH_TIMEOUT)
        .send_with_fallback()
        .await
        .ok()?;
    // 重定向在客户端层面已经禁掉；这里再核对响应确实来自编译期给定的主机，
    // 便宜的纵深防御。
    if response.status() != reqwest::StatusCode::OK
        || response.url().host_str() != Some(expected_host)
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return None;
    }
    let body = response.text().await.ok()?;
    (!body.is_empty() && body.len() <= limit).then_some(body)
}

/// 已发布的哈希文件是权威方：它第一列（sha256sum 格式）必须和正文算出来的摘要
/// 完全一致。等值比较取代原来的 `starts_with` 前缀比较，方向显式、语义更紧。
fn published_hash_matches(published_file: &str, digest: &str) -> bool {
    published_file
        .split_whitespace()
        .next()
        .is_some_and(|published| published.eq_ignore_ascii_case(digest))
}

/// 变量设成空串（发布流程里仓库变量没填时就是这样）等于没配，不能当成「配了一把空钥匙」。
fn configured_key(raw: Option<&'static str>) -> Option<&'static str> {
    raw.map(str::trim).filter(|key| !key.is_empty())
}

/// `body` 的 minisign 签名是不是 `public_key` 签的。钥匙或签名文件读不懂一律算不通过。
///
/// `allow_legacy` 关着：只收 minisign 默认的预哈希签名（`ED`），不收老式的直接签名（`Ed`）。
fn signature_verifies(body: &[u8], signature_file: &str, public_key: &str) -> bool {
    let (Ok(key), Ok(signature)) = (
        PublicKey::from_base64(public_key),
        Signature::decode(signature_file),
    ) else {
        return false;
    };
    key.verify(body, &signature, false).is_ok()
}

/// 拉目录正文并核对来源。拿到就返回正文，没拿到或没通过就返回原因码。
///
/// 核对分两道：哈希文件挡传输中的截断和串页；签名（配了公钥时）挡「下载主机被换成了
/// 别人的」，因为私钥不在那台主机上。正文、哈希、签名三者要对上同一份字节。
async fn fetch_verified(
    client: &Client,
    catalog_url: &str,
    expected_host: &str,
    public_key: Option<&str>,
) -> Result<String, &'static str> {
    let body = text(client, catalog_url, MAX_CATALOG_BYTES, expected_host)
        .await
        .ok_or("fetch_failed")?;
    let published = text(
        client,
        &format!("{catalog_url}.sha256"),
        MAX_SHA_BYTES,
        expected_host,
    )
    .await
    .ok_or("hash_unavailable")?;
    let digest = format!("{:x}", Sha256::digest(body.as_bytes()));
    if !published_hash_matches(&published, &digest) {
        return Err("hash_mismatch");
    }
    if let Some(public_key) = public_key {
        let signature = text(
            client,
            &format!("{catalog_url}.minisig"),
            MAX_SIGNATURE_BYTES,
            expected_host,
        )
        .await
        .ok_or("signature_unavailable")?;
        if !signature_verifies(body.as_bytes(), &signature, public_key) {
            return Err("signature_invalid");
        }
    }
    Ok(body)
}

async fn fetch_catalog(
    client: &Client,
    url: &Url,
    current: &str,
    public_key: Option<&str>,
) -> Result<(String, Catalog), &'static str> {
    let expected_host = url.host_str().ok_or("fetch_failed")?;
    let body = fetch_verified(client, url.as_str(), expected_host, public_key).await?;
    let Some(catalog) = accept(&body, current) else {
        let readable = serde_json::from_str::<Value>(&body)
            .ok()
            .is_some_and(|value| {
                validate(&value, tool_model_profile::bundled().schema_version).is_some()
            });
        return Err(if readable {
            "not_newer"
        } else {
            "invalid_payload"
        });
    };
    Ok((body, catalog))
}

async fn fetch_first_catalog(
    client: &Client,
    urls: &[Url],
    current: &str,
    public_key: Option<&str>,
    timeout: Duration,
) -> Result<(String, Catalog), &'static str> {
    tokio::time::timeout(timeout, async {
        let mut reason = "fetch_failed";
        for url in urls {
            match fetch_catalog(client, url, current, public_key).await {
                Ok(revision) => return Ok(revision),
                Err(error) => reason = error,
            }
        }
        Err(reason)
    })
    .await
    .unwrap_or(Err("fetch_failed"))
}

impl CatalogProjection {
    /// 这次拉到了更新的一版，并且已经换上。
    pub fn installed(&self) -> bool {
        self.status == "updated"
    }
}

/// `catalog_refresh` 的拉取和校验。命令本身在 `lib.rs`：换上新目录之后还要改写
/// 已接好的应用，那是上层 `connection_recovery` 的事，目录这一层不认识它。
pub async fn refresh(request_id: String) -> Result<CatalogProjection, String> {
    if request_id.is_empty()
        || request_id.len() > 100
        || !request_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("invalid_request".into());
    }
    let no_update = |request_id, reason| {
        Ok(current_projection(
            request_id,
            reason,
            tool_model_profile::active_catalog(),
        ))
    };
    let Ok(client) = Client::builder()
        .station_route(FETCH_TIMEOUT)
        .https_only(true)
        .redirect(Policy::none())
        .referer(false)
        .build()
    else {
        return no_update(request_id, "fetch_failed");
    };
    let urls = catalog_urls(CATALOG_URLS, CATALOG_URL);
    let current = &tool_model_profile::active_catalog().verified_at;
    let (body, catalog) = match fetch_first_catalog(
        &client,
        &urls,
        current,
        configured_key(CATALOG_PUBKEY),
        REFRESH_TIMEOUT,
    )
    .await
    {
        Ok(revision) => revision,
        Err(reason) => return no_update(request_id, reason),
    };
    if !is_newer(
        &catalog.verified_at,
        &tool_model_profile::active_catalog().verified_at,
    ) {
        return no_update(request_id, "not_newer");
    }
    let verified_at = catalog.verified_at.clone();
    let model_count = catalog.models.len();
    // Cache before installing: a write failure must not leave this run using a
    // revision the next run cannot reproduce.
    if let Some(path) = cache_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temporary = path.with_extension("json.tmp");
        if std::fs::write(&temporary, body.as_bytes()).is_ok() {
            let _ = std::fs::rename(&temporary, &path);
        }
    }
    let payload = catalog.verified_payload.clone();
    tool_model_profile::install(catalog);
    Ok(CatalogProjection {
        request_id,
        schema_version: 1,
        status: "updated",
        reason_code: "updated",
        verified_at,
        model_count,
        catalog: payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn revision(verified_at: &str) -> Value {
        json!({
            "schemaVersion": tool_model_profile::bundled().schema_version,
            "verifiedAt": verified_at,
            "models": [{
                "id": "brand-new-model",
                "displayName": "Brand New Model",
                "reasoningLevels": ["low", "high"],
                "input": ["text", "image"],
                "contextWindow": 1_048_576u64,
                "maxOutputTokens": 128_000u64,
                "toolUse": true,
                "sources": ["https://example.com/brand-new-model"]
            }]
        })
    }

    fn schema_version() -> u32 {
        tool_model_profile::bundled().schema_version
    }

    #[test]
    fn a_well_formed_revision_validates() {
        assert!(validate(&revision("2099-01-01"), schema_version()).is_some());
    }

    /// Each of these is a way an untrusted payload could put something the
    /// picker would render, or the context window a compaction decision rests
    /// on, beyond what the reviewed schema allows.
    #[test]
    fn malformed_revisions_are_refused() {
        let cases: Vec<(&str, Value)> = vec![
            ("wrong schema version", {
                let mut v = revision("2099-01-01");
                v["schemaVersion"] = json!(schema_version() + 1);
                v
            }),
            ("date that is not a date", {
                let mut v = revision("2099-01-01");
                v["verifiedAt"] = json!("not-a-date");
                v
            }),
            ("no models at all", {
                let mut v = revision("2099-01-01");
                v["models"] = json!([]);
                v
            }),
            ("duplicate ids", {
                let mut v = revision("2099-01-01");
                let entry = v["models"][0].clone();
                v["models"] = json!([entry.clone(), entry]);
                v
            }),
            ("empty display name", {
                let mut v = revision("2099-01-01");
                v["models"][0]["displayName"] = json!("");
                v
            }),
            // A zero window would be read as a real number and produce a
            // nonsensical compaction threshold rather than "unknown".
            ("zero context window", {
                let mut v = revision("2099-01-01");
                v["models"][0]["contextWindow"] = json!(0);
                v
            }),
            ("unknown input modality", {
                let mut v = revision("2099-01-01");
                v["models"][0]["input"] = json!(["text", "haptic"]);
                v
            }),
            ("input without text", {
                let mut v = revision("2099-01-01");
                v["models"][0]["input"] = json!(["image"]);
                v
            }),
            ("tool use that is not a boolean", {
                let mut v = revision("2099-01-01");
                v["models"][0]["toolUse"] = json!("yes");
                v
            }),
            ("no sources", {
                let mut v = revision("2099-01-01");
                v["models"][0]["sources"] = json!([]);
                v
            }),
            ("a source that is not a URL", {
                let mut v = revision("2099-01-01");
                v["models"][0]["sources"] = json!(["ask-me"]);
                v
            }),
        ];
        for (name, payload) in cases {
            assert!(
                validate(&payload, schema_version()).is_none(),
                "should have been refused: {name}"
            );
        }
    }

    #[test]
    fn only_a_strictly_newer_revision_is_adopted() {
        assert!(is_newer("2026-09-20", "2026-09-19"));
        // Re-adopting the same revision would churn the cache for nothing.
        assert!(!is_newer("2026-09-19", "2026-09-19"));
        // A rolled-back date must never win.
        assert!(!is_newer("2026-09-18", "2026-09-19"));
    }

    #[test]
    fn accept_refuses_stale_and_unreadable_payloads() {
        let newer = revision("2099-01-01").to_string();
        assert!(accept(&newer, "2026-01-01").is_some());
        assert!(accept(&newer, "2099-01-01").is_none());
        assert!(accept(&newer, "2100-01-01").is_none());
        assert!(accept("not json at all", "2026-01-01").is_none());
        assert!(accept("{}", "2026-01-01").is_none());
    }

    /// The reason this module exists.
    ///
    /// `auto_compact_window` looks a model up in this catalog and writes
    /// Claude Code's `autoCompactWindow` from its context window. A model the
    /// catalog has never heard of gets no window, so Claude Code never
    /// compacts and the conversation grows until the relay rejects it — and
    /// the catalog could only change by shipping a new binary. An accepted
    /// revision has to carry that number for a model the build never knew.
    #[test]
    fn an_accepted_revision_supplies_a_window_for_a_model_the_build_never_knew() {
        assert!(
            tool_model_profile::bundled()
                .models
                .iter()
                .all(|m| m.id != "brand-new-model"),
            "fixture must name a model absent from the bundled catalog"
        );
        let adopted = accept(&revision("2099-01-01").to_string(), "2026-01-01")
            .expect("a newer, well-formed revision is adopted");
        let model = adopted
            .models
            .iter()
            .find(|m| m.id == "brand-new-model")
            .expect("the new model survives deserialization");
        assert_eq!(model.context_window, Some(1_048_576));
        assert_eq!(model.display_name, "Brand New Model");
        assert_eq!(model.tool_use, Some(true));
    }

    /// `lib.rs` 只在换上了新目录时才去改写已接好的应用：拉不到、校验不过、不比现在新，
    /// 都不能触发。
    #[test]
    fn only_an_updated_projection_counts_as_installed() {
        for reason in [
            "fetch_failed",
            "hash_unavailable",
            "hash_mismatch",
            "signature_unavailable",
            "signature_invalid",
            "not_newer",
            "invalid_payload",
        ] {
            assert!(
                !current_projection("r".into(), reason, tool_model_profile::bundled()).installed()
            );
        }
        let updated = CatalogProjection {
            request_id: "r".into(),
            schema_version: 1,
            status: "updated",
            reason_code: "updated",
            verified_at: "2099-01-01".into(),
            model_count: 1,
            catalog: None,
        };
        assert!(updated.installed());
    }

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn server(reply: String) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut connection, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = connection.read(&mut request).await.unwrap();
            connection.write_all(reply.as_bytes()).await.unwrap();
        });
        (url, handle)
    }

    fn fetch_client() -> Client {
        // 和生产同款的不跟随重定向；no_proxy 是测试约定，系统代理会让本地桩失败。
        Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .build()
            .unwrap()
    }

    #[test]
    fn published_hash_must_equal_the_computed_digest() {
        let digest = "a".repeat(64);
        assert!(published_hash_matches(&digest, &digest));
        assert!(published_hash_matches(
            &format!("{digest}  catalog.json"),
            &digest
        ));
        assert!(published_hash_matches(&digest.to_uppercase(), &digest));
        // 截断或篡改过的哈希文件绝不能过关。
        assert!(!published_hash_matches(&digest[..32], &digest));
        assert!(!published_hash_matches("", &digest));
        assert!(!published_hash_matches(&"b".repeat(64), &digest));
    }

    // minisign-verify 自带的测试向量（真实 minisign 产物），签的正文是 b"test"。
    const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const PREHASHED_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==\n";
    const LEGACY_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\ntrusted comment: timestamp:1555779966\tfile:test\nQtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==\n";

    #[test]
    fn a_genuine_signature_verifies_only_the_bytes_it_signed() {
        assert!(signature_verifies(b"test", PREHASHED_SIGNATURE, KEY));
        // 改一个字节、多一个换行，都不是当初签的那份。
        assert!(!signature_verifies(b"Test", PREHASHED_SIGNATURE, KEY));
        assert!(!signature_verifies(b"test\n", PREHASHED_SIGNATURE, KEY));
        assert!(!signature_verifies(b"", PREHASHED_SIGNATURE, KEY));
    }

    #[test]
    fn a_signature_from_another_key_or_a_broken_file_never_verifies() {
        // 钥匙里的公钥部分改一位：key id 还对得上，必须靠真正的 Ed25519 校验挡住。
        let other_key = KEY.replace("TaLn73Y7", "TaLn73Y8");
        assert_ne!(other_key, KEY);
        assert!(
            PublicKey::from_base64(&other_key).is_ok(),
            "must still decode"
        );
        assert!(!signature_verifies(
            b"test",
            PREHASHED_SIGNATURE,
            &other_key
        ));
        // key id 都不一样。
        let other_id = KEY.replace("CGA9i53m", "CGA9j53m");
        assert_ne!(other_id, KEY);
        assert!(!signature_verifies(b"test", PREHASHED_SIGNATURE, &other_id));
        // 签名里的 Ed25519 部分被改过。
        let forged = PREHASHED_SIGNATURE.replace("z7SrlQgX", "z7SrlQgY");
        assert_ne!(forged, PREHASHED_SIGNATURE);
        assert!(Signature::decode(&forged).is_ok(), "must still decode");
        assert!(!signature_verifies(b"test", &forged, KEY));
        // 读不懂的钥匙和签名。
        assert!(!signature_verifies(
            b"test",
            PREHASHED_SIGNATURE,
            "not a key"
        ));
        assert!(!signature_verifies(b"test", PREHASHED_SIGNATURE, ""));
        assert!(!signature_verifies(b"test", "", KEY));
        assert!(!signature_verifies(b"test", "untrusted comment: x\n", KEY));
    }

    /// 老式（`Ed`，非预哈希）签名是 minisign 的 `-l` 选项才会产出的，发布流水线用不到。
    #[test]
    fn a_legacy_algorithm_signature_is_refused() {
        assert!(!signature_verifies(b"test", LEGACY_SIGNATURE, KEY));
    }

    #[test]
    fn an_empty_key_setting_means_unsigned_not_an_empty_key() {
        assert_eq!(configured_key(None), None);
        assert_eq!(configured_key(Some("")), None);
        assert_eq!(configured_key(Some("  \n")), None);
        assert_eq!(configured_key(Some(" abc\n")), Some("abc"));
    }

    /// 按路径应答的本地桩，目录、哈希、签名三个请求都能答。
    async fn routes(files: Vec<(&'static str, String)>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            while let Ok((mut connection, _)) = listener.accept().await {
                let files = files.clone();
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let length = connection.read(&mut request).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&request[..length]).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("/");
                    let reply = match files.iter().find(|(served, _)| *served == path) {
                        Some((_, body)) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                    };
                    let _ = connection.write_all(reply.as_bytes()).await;
                });
            }
        });
        (url, handle)
    }

    fn digest_of(body: &str) -> String {
        format!(
            "{:x}  model-catalog.json\n",
            Sha256::digest(body.as_bytes())
        )
    }

    async fn fetch_from(
        files: Vec<(&'static str, String)>,
        public_key: Option<&str>,
    ) -> Result<String, &'static str> {
        let (url, server) = routes(files).await;
        let result = fetch_verified(
            &fetch_client(),
            &format!("{url}/model-catalog.json"),
            "127.0.0.1",
            public_key,
        )
        .await;
        server.abort();
        result
    }

    fn served(body: &str, signature: Option<&str>) -> Vec<(&'static str, String)> {
        let mut files = vec![
            ("/model-catalog.json", body.to_owned()),
            ("/model-catalog.json.sha256", digest_of(body)),
        ];
        if let Some(signature) = signature {
            files.push(("/model-catalog.json.minisig", signature.to_owned()));
        }
        files
    }

    #[tokio::test]
    async fn a_signed_catalog_is_adopted_when_a_key_is_embedded() {
        let files = served("test", Some(PREHASHED_SIGNATURE));
        assert_eq!(fetch_from(files, Some(KEY)).await.as_deref(), Ok("test"));
    }

    /// 没编入公钥：保持只看哈希的老行为，哪怕发布端根本没放签名文件。
    #[tokio::test]
    async fn without_an_embedded_key_the_signature_is_not_asked_for() {
        assert_eq!(
            fetch_from(served("test", None), None).await.as_deref(),
            Ok("test")
        );
    }

    #[tokio::test]
    async fn an_embedded_key_makes_a_missing_signature_fatal() {
        assert_eq!(
            fetch_from(served("test", None), Some(KEY)).await,
            Err("signature_unavailable")
        );
    }

    /// 下载主机被换掉的场景：攻击者能同时改正文和哈希，但拿不出对应的签名。
    #[tokio::test]
    async fn a_replaced_body_with_a_matching_hash_still_fails_the_signature() {
        let files = served("tesT", Some(PREHASHED_SIGNATURE));
        assert_eq!(fetch_from(files, Some(KEY)).await, Err("signature_invalid"));
    }

    #[tokio::test]
    async fn a_hash_mismatch_is_reported_before_the_signature_is_considered() {
        let mut files = served("test", Some(PREHASHED_SIGNATURE));
        files[1].1 = format!("{}\n", "0".repeat(64));
        assert_eq!(fetch_from(files, Some(KEY)).await, Err("hash_mismatch"));
    }

    #[tokio::test]
    async fn a_missing_hash_or_body_is_reported_as_such() {
        let mut files = served("test", Some(PREHASHED_SIGNATURE));
        files.remove(1);
        assert_eq!(fetch_from(files, Some(KEY)).await, Err("hash_unavailable"));
        assert_eq!(fetch_from(Vec::new(), Some(KEY)).await, Err("fetch_failed"));
    }

    /// 重定向目标是一台能正常应答的服务器：如果客户端重新允许跟随重定向，
    /// 这里会拿到 200 的响应体，测试就会红。
    #[tokio::test]
    async fn fetch_refuses_a_redirect_even_to_a_working_server() {
        let (target_url, target) = server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into(),
        )
        .await;
        let (url, redirector) = server(format!(
            "HTTP/1.1 302 Found\r\nLocation: {target_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
        .await;
        let host = reqwest::Url::parse(&url)
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();
        assert!(text(&fetch_client(), &url, MAX_CATALOG_BYTES, &host)
            .await
            .is_none());
        redirector.await.unwrap();
        target.abort();
        assert!(
            target.await.unwrap_err().is_cancelled(),
            "redirect target must stay untouched"
        );
    }

    #[tokio::test]
    async fn fetch_refuses_a_response_from_an_unexpected_host() {
        let (url, server) = server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into(),
        )
        .await;
        assert!(text(
            &fetch_client(),
            &url,
            MAX_CATALOG_BYTES,
            "catalog.example.com"
        )
        .await
        .is_none());
        server.await.unwrap();
    }

    #[test]
    fn catalog_url_list_preserves_order_and_supports_legacy_builds() {
        let legacy_url = "https://legacy.example/catalog.json";
        let legacy = Some(legacy_url);
        let urls = catalog_urls(
            Some(
                " https://gitee.example/catalog.json, http://invalid.example ,https://github.example/catalog.json",
            ),
            legacy,
        );
        assert_eq!(
            urls.iter().map(Url::as_str).collect::<Vec<_>>(),
            [
                "https://gitee.example/catalog.json",
                "https://github.example/catalog.json"
            ]
        );
        assert_eq!(catalog_urls(None, legacy)[0].as_str(), legacy_url);
        assert_eq!(catalog_urls(Some(" "), legacy), catalog_urls(None, legacy));
        assert!(catalog_urls(None, None).is_empty());
    }

    #[test]
    fn no_update_returns_the_active_cached_payload() {
        let body = revision("2099-01-01");
        let bundled = tool_model_profile::bundled();
        let cached = accept(&body.to_string(), &bundled.verified_at).unwrap();
        let projection = current_projection("test".into(), "not_newer", &cached);
        assert_eq!(projection.status, "cached");
        assert_eq!(projection.reason_code, "not_newer");
        assert_eq!(projection.verified_at, "2099-01-01");
        assert_eq!(projection.model_count, 1);
        assert_eq!(projection.catalog, Some(body));

        let projection = current_projection("test".into(), "fetch_failed", bundled);
        assert_eq!(projection.status, "bundled");
        assert!(projection.catalog.is_none());
    }

    async fn multi_source_server() -> (Url, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut connection, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let Ok(n) = connection.read(&mut request).await else {
                        return;
                    };
                    let path = std::str::from_utf8(&request[..n])
                        .ok()
                        .and_then(|raw| raw.lines().next())
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if path.starts_with("/slow") {
                        std::future::pending::<()>().await;
                    }
                    let (name, checksum) = path
                        .strip_suffix(".sha256")
                        .map_or((path, false), |p| (p, true));
                    let body = match name {
                        "/stale.json" => revision("2099-01-01").to_string(),
                        "/bad-schema.json" => "{}".to_owned(),
                        "/bad-hash.json" | "/valid.json" => revision("2099-02-01").to_string(),
                        "/later.json" => revision("2099-03-01").to_string(),
                        _ => {
                            let _ = connection
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                            return;
                        }
                    };
                    let response_body = if !checksum {
                        body
                    } else {
                        let digest = if name == "/bad-hash.json" {
                            "0".repeat(64)
                        } else {
                            format!("{:x}", Sha256::digest(body.as_bytes()))
                        };
                        format!("{digest}  model-catalog.json\n")
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response_body.len(),
                        response_body
                    );
                    let _ = connection.write_all(reply.as_bytes()).await;
                });
            }
        });
        (url, handle)
    }

    #[tokio::test]
    async fn catalog_fetch_tries_next_source_on_failure_and_stops_at_first_new_revision() {
        let (base, server) = multi_source_server().await;
        let urls = [
            "/missing.json",
            "/stale.json",
            "/bad-schema.json",
            "/bad-hash.json",
            "/valid.json",
            "/later.json",
        ]
        .map(|path| base.join(path).unwrap());
        let client = fetch_client();
        let (_, catalog) = fetch_first_catalog(&client, &urls, "2099-01-01", None, FETCH_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(catalog.verified_at, "2099-02-01");
        assert!(matches!(
            fetch_first_catalog(&client, &urls[..4], "2099-01-01", None, FETCH_TIMEOUT).await,
            Err("hash_mismatch")
        ));
        server.abort();
    }

    #[tokio::test]
    async fn catalog_fetch_bounds_the_entire_refresh() {
        let (base, server) = multi_source_server().await;
        let urls = [
            base.join("/slow.json").unwrap(),
            base.join("/valid.json").unwrap(),
        ];
        let client = fetch_client();
        assert!(matches!(
            fetch_first_catalog(
                &client,
                &urls,
                "2099-01-01",
                None,
                Duration::from_millis(50)
            )
            .await,
            Err("fetch_failed")
        ));
        server.abort();
    }
}
