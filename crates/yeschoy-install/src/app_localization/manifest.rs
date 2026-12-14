//! Remote localization pack manifest, Gitee-first / GitHub-fallback downloader,
//! SHA-256 verification, local cache reuse, and safe zip dictionary extraction.
//!
//! No translation dictionaries are embedded in the YesChoy binary. Packs are
//! fetched on demand into `<data_root>/cache/l10n/<tool_id>/` and verified
//! against the manifest's SHA-256 and exact byte size before reading.

use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::watch;

use super::asar::hex_lower;

/// Primary Gitee release mirror (accessible in mainland China without VPN).
pub(super) const GITEE_BASE_URL: &str =
    "https://gitee.com/zeng-xiangguo/yeschoy/releases/download/l10n-packs";
/// Secondary GitHub release mirror (fallback when Gitee is unreachable).
pub(super) const GITHUB_BASE_URL: &str =
    "https://github.com/DaydreamZXG/yeschoy/releases/download/l10n-packs";
/// Optional build-time override base URL (e.g. private mirror).
pub(super) const OVERRIDE_BASE_URL: Option<&str> = option_env!("YESCHOY_L10N_BASE_URL");

const MAX_MANIFEST_BYTES: usize = 512 * 1024;
pub(super) const MAX_PACK_BYTES: u64 = 25 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 128;
const MAX_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PackSource {
    Gitee,
    Github,
    Cache,
}

impl PackSource {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Gitee => "gitee",
            Self::Github => "github",
            Self::Cache => "cache",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PackManifest {
    pub schema_version: u8,
    pub generated_at: String,
    pub packs: Vec<PackEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PackEntry {
    pub tool_id: String,
    pub locale: String,
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
    pub source_repo: String,
    pub source_release: String,
    pub license: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CachedPackMeta {
    pub schema_version: u8,
    pub entry: PackEntry,
}

pub(super) struct ResolvedPack {
    pub entry: PackEntry,
    pub zip_path: PathBuf,
    pub source: PackSource,
}

pub(super) fn supported_tool(tool_id: &str) -> bool {
    matches!(tool_id, "claude_desktop" | "codex_desktop")
}

pub(super) fn valid_locale(locale: &str) -> bool {
    matches!(locale, "zh-CN")
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_filename(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.ends_with(".zip")
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn valid_timestamp(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_short_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && value.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

pub(super) fn parse_manifest(bytes: &[u8]) -> Result<PackManifest, &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_MANIFEST_BYTES {
        return Err("invalid_manifest");
    }
    let manifest: PackManifest = serde_json::from_slice(bytes).map_err(|_| "invalid_manifest")?;
    if manifest.schema_version != 1
        || !valid_timestamp(&manifest.generated_at)
        || manifest.packs.is_empty()
        || manifest.packs.len() > 16
    {
        return Err("invalid_manifest");
    }
    let mut seen = std::collections::HashSet::new();
    for entry in &manifest.packs {
        if !supported_tool(&entry.tool_id)
            || !valid_locale(&entry.locale)
            || !valid_version(&entry.version)
            || !valid_filename(&entry.filename)
            || !valid_sha256(&entry.sha256)
            || !(1..=MAX_PACK_BYTES).contains(&entry.size)
            || !valid_short_text(&entry.source_repo)
            || !valid_version(&entry.source_release)
            || !valid_short_text(&entry.license)
            || !seen.insert((entry.tool_id.as_str(), entry.locale.as_str()))
        {
            return Err("invalid_manifest");
        }
    }
    Ok(manifest)
}

pub(super) fn allowed_download_url(url: &Url, extra_host: Option<&str>) -> bool {
    let scheme_ok = if cfg!(test) {
        matches!(url.scheme(), "https" | "http")
    } else {
        url.scheme() == "https"
    };
    if !scheme_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.path().contains("..")
        || url.path().contains('\\')
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if cfg!(test) && (host == "127.0.0.1" || host == "localhost") {
        return true;
    }
    if extra_host.is_some_and(|allowed| host.eq_ignore_ascii_case(allowed)) {
        return true;
    }
    host == "gitee.com"
        || host.ends_with(".gitee.com")
        || host.ends_with(".giteeusercontent.com")
        || host == "github.com"
        || host == "objects.githubusercontent.com"
        || host == "release-assets.githubusercontent.com"
        || host == "raw.githubusercontent.com"
}

pub(super) fn build_client() -> Result<Client, &'static str> {
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30))
        .user_agent(concat!("YesChoy-Desktop/", env!("CARGO_PKG_VERSION")));
    if !cfg!(test) {
        builder = builder.https_only(true);
    }
    builder.build().map_err(|_| "network_unavailable")
}

pub(super) fn default_routes() -> Vec<(PackSource, String)> {
    let mut routes = Vec::new();
    if let Some(custom) = OVERRIDE_BASE_URL.filter(|url| !url.is_empty()) {
        let trimmed = custom.trim_end_matches('/');
        let source = if trimmed.contains("gitee.com") {
            PackSource::Gitee
        } else {
            PackSource::Github
        };
        routes.push((source, trimmed.to_owned()));
    }
    routes.push((PackSource::Gitee, GITEE_BASE_URL.to_owned()));
    routes.push((PackSource::Github, GITHUB_BASE_URL.to_owned()));
    routes
}

fn host_of(base_url: &str) -> Option<String> {
    Url::parse(base_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
}

async fn get_following_allowed_redirects(
    client: &Client,
    start_url: &str,
    extra_host: Option<&str>,
    accept: &str,
) -> Result<reqwest::Response, &'static str> {
    let mut current = Url::parse(start_url).map_err(|_| "invalid_source")?;
    for _ in 0..=MAX_REDIRECTS {
        if !allowed_download_url(&current, extra_host) {
            return Err("invalid_source");
        }
        let response = client
            .get(current.clone())
            .header("accept", accept)
            .header("accept-encoding", "identity")
            .send()
            .await
            .map_err(|_| "network_unavailable")?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("invalid_source")?;
            current = current.join(location).map_err(|_| "invalid_source")?;
            continue;
        }
        if response.status() != StatusCode::OK {
            return Err("source_unavailable");
        }
        return Ok(response);
    }
    Err("invalid_source")
}

pub(super) async fn fetch_manifest_from_routes(
    client: &Client,
    routes: &[(PackSource, String)],
) -> Result<(PackManifest, PackSource, String), &'static str> {
    let mut last_error = "network_unavailable";
    for (source, base) in routes {
        let extra_host = host_of(base);
        let url = format!("{}/manifest.json", base.trim_end_matches('/'));
        match fetch_manifest_at(client, &url, extra_host.as_deref()).await {
            Ok(manifest) => {
                log::info!(
                    "l10n_manifest stage=fetched source={} packs={}",
                    source.as_str(),
                    manifest.packs.len()
                );
                return Ok((manifest, *source, base.clone()));
            }
            Err(err) => {
                log::warn!(
                    "l10n_manifest stage=route_failed source={} reason={err}",
                    source.as_str()
                );
                last_error = err;
            }
        }
    }
    Err(last_error)
}

async fn fetch_manifest_at(
    client: &Client,
    url: &str,
    extra_host: Option<&str>,
) -> Result<PackManifest, &'static str> {
    let mut response =
        get_following_allowed_redirects(client, url, extra_host, "application/json").await?;
    if response
        .content_length()
        .is_some_and(|len| len > MAX_MANIFEST_BYTES as u64)
    {
        return Err("invalid_manifest");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "network_unavailable")? {
        if chunk.len() > MAX_MANIFEST_BYTES.saturating_sub(bytes.len()) {
            return Err("invalid_manifest");
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_manifest(&bytes)
}

pub(super) fn file_sha256(path: &Path) -> Result<String, &'static str> {
    let mut file = fs::File::open(path).map_err(|_| "cache_unavailable")?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|_| "cache_unavailable")?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub(super) fn read_cached_pack(cache_root: &Path, tool_id: &str) -> Option<ResolvedPack> {
    let tool_dir = cache_root.join(tool_id);
    let meta_bytes = fs::read(tool_dir.join("latest.json")).ok()?;
    let meta: CachedPackMeta = serde_json::from_slice(&meta_bytes).ok()?;
    if meta.schema_version != 1
        || meta.entry.tool_id != tool_id
        || !valid_sha256(&meta.entry.sha256)
    {
        return None;
    }
    let zip_path = tool_dir.join(format!("{}.zip", meta.entry.sha256));
    let actual_size = fs::metadata(&zip_path).ok()?.len();
    if actual_size != meta.entry.size || file_sha256(&zip_path).ok()? != meta.entry.sha256 {
        return None;
    }
    Some(ResolvedPack {
        entry: meta.entry,
        zip_path,
        source: PackSource::Cache,
    })
}

fn write_cached_meta(tool_dir: &Path, entry: &PackEntry) -> Result<(), &'static str> {
    let meta = CachedPackMeta {
        schema_version: 1,
        entry: entry.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&meta).map_err(|_| "cache_unavailable")?;
    let tmp = tool_dir.join("latest.json.tmp");
    fs::write(&tmp, &bytes).map_err(|_| "cache_unavailable")?;
    fs::rename(&tmp, tool_dir.join("latest.json")).map_err(|_| "cache_unavailable")?;
    Ok(())
}

/// Fetches a verified localization pack zip, preferring Gitee then GitHub,
/// reusing the verified local cache whenever the SHA-256 already matches.
pub(super) async fn resolve_pack<F>(
    client: &Client,
    routes: &[(PackSource, String)],
    cache_root: &Path,
    tool_id: &str,
    locale: &str,
    cancel: &watch::Receiver<bool>,
    mut on_progress: F,
) -> Result<ResolvedPack, &'static str>
where
    F: FnMut(PackSource, u64, u64),
{
    if *cancel.borrow() {
        return Err("cancelled");
    }
    let remote = fetch_manifest_from_routes(client, routes).await;
    let (entry, preferred_source, preferred_base) = match remote {
        Ok((manifest, source, base)) => {
            let entry = manifest
                .packs
                .into_iter()
                .find(|p| p.tool_id == tool_id && p.locale == locale)
                .ok_or("pack_not_found")?;
            (entry, source, base)
        }
        Err(err) => {
            // Offline fallback: if a previously verified pack is already cached locally, use it.
            if let Some(cached) =
                read_cached_pack(cache_root, tool_id).filter(|item| item.entry.locale == locale)
            {
                on_progress(PackSource::Cache, cached.entry.size, cached.entry.size);
                return Ok(cached);
            }
            return Err(err);
        }
    };

    let tool_dir = cache_root.join(tool_id);
    fs::create_dir_all(&tool_dir).map_err(|_| "cache_unavailable")?;
    let final_path = tool_dir.join(format!("{}.zip", entry.sha256));
    if final_path.is_file()
        && fs::metadata(&final_path).is_ok_and(|m| m.len() == entry.size)
        && file_sha256(&final_path).is_ok_and(|digest| digest == entry.sha256)
    {
        let _ = write_cached_meta(&tool_dir, &entry);
        on_progress(PackSource::Cache, entry.size, entry.size);
        return Ok(ResolvedPack {
            entry,
            zip_path: final_path,
            source: PackSource::Cache,
        });
    }

    // Try the route that returned the manifest first, then any remaining routes.
    let mut download_routes = vec![(preferred_source, preferred_base.clone())];
    for (source, base) in routes {
        if *base != preferred_base {
            download_routes.push((*source, base.clone()));
        }
    }

    let mut last_error = "network_unavailable";
    for (source, base) in download_routes {
        if *cancel.borrow() {
            return Err("cancelled");
        }
        let extra_host = host_of(&base);
        let url = format!("{}/{}", base.trim_end_matches('/'), entry.filename);
        match download_and_verify(
            client,
            &url,
            extra_host.as_deref(),
            &entry,
            &tool_dir,
            &final_path,
            source,
            cancel,
            &mut on_progress,
        )
        .await
        {
            Ok(()) => {
                write_cached_meta(&tool_dir, &entry)?;
                return Ok(ResolvedPack {
                    entry,
                    zip_path: final_path,
                    source,
                });
            }
            Err("cancelled") => return Err("cancelled"),
            Err(err @ "cache_unavailable") => return Err(err),
            Err(err) => {
                log::warn!(
                    "l10n_pack stage=download_failed source={} reason={err}",
                    source.as_str()
                );
                last_error = err;
            }
        }
    }
    Err(last_error)
}

#[expect(
    clippy::too_many_arguments,
    reason = "download verification step passes independent caller parameters"
)]
async fn download_and_verify<F>(
    client: &Client,
    url: &str,
    extra_host: Option<&str>,
    entry: &PackEntry,
    tool_dir: &Path,
    final_path: &Path,
    source: PackSource,
    cancel: &watch::Receiver<bool>,
    on_progress: &mut F,
) -> Result<(), &'static str>
where
    F: FnMut(PackSource, u64, u64),
{
    let mut response =
        get_following_allowed_redirects(client, url, extra_host, "application/octet-stream")
            .await?;
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type.starts_with("text/html") {
        return Err("invalid_download");
    }
    if let Some(len) = response.content_length() {
        if len == 0 || len > MAX_PACK_BYTES || len != entry.size {
            return Err("invalid_download");
        }
    }

    let tmp_path = tool_dir.join(format!("{}.part", entry.sha256));
    let mut output = fs::File::create(&tmp_path).map_err(|_| "cache_unavailable")?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    on_progress(source, 0, entry.size);

    let result = async {
        while let Some(chunk) = response.chunk().await.map_err(|_| "network_unavailable")? {
            if *cancel.borrow() {
                return Err("cancelled");
            }
            let next = received
                .checked_add(chunk.len() as u64)
                .ok_or("invalid_download")?;
            if next > entry.size || next > MAX_PACK_BYTES {
                return Err("invalid_download");
            }
            output.write_all(&chunk).map_err(|_| "cache_unavailable")?;
            hasher.update(&chunk);
            received = next;
            on_progress(source, received, entry.size);
        }
        output.sync_all().map_err(|_| "cache_unavailable")?;
        if received != entry.size {
            return Err("download_incomplete");
        }
        let digest = hex_lower(&hasher.finalize());
        if digest != entry.sha256 {
            return Err("sha256_mismatch");
        }
        Ok(())
    }
    .await;

    drop(output);
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    fs::rename(&tmp_path, final_path).map_err(|_| {
        let _ = fs::remove_file(&tmp_path);
        "cache_unavailable"
    })
}

/// Safely extracts only plain UTF-8 data files (`.json`, `.strings`) from a
/// verified localization zip pack into memory. Rejects scripts, symlinks,
/// path traversal, and zip bombs.
pub(super) fn read_pack_files(zip_path: &Path) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
    let file = fs::File::open(zip_path).map_err(|_| "invalid_pack")?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| "invalid_pack")?;
    if archive.is_empty() || archive.len() > MAX_ZIP_ENTRIES {
        return Err("invalid_pack");
    }
    let mut total: u64 = 0;
    let mut files = BTreeMap::new();
    for index in 0..archive.len() {
        let mut item = archive.by_index(index).map_err(|_| "invalid_pack")?;
        if item.is_dir() {
            continue;
        }
        if item.is_symlink() {
            return Err("invalid_pack");
        }
        let name = item.name().to_owned();
        if name.is_empty()
            || name.starts_with('/')
            || name.contains('\\')
            || name
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
        {
            return Err("invalid_pack");
        }
        // Only data files are permitted in a language pack — never scripts or executables.
        if !(name.ends_with(".json") || name.ends_with(".strings")) {
            return Err("invalid_pack");
        }
        let mut buf = Vec::new();
        let mut limited = (&mut item).take(MAX_UNCOMPRESSED_BYTES.saturating_sub(total) + 1);
        limited.read_to_end(&mut buf).map_err(|_| "invalid_pack")?;
        total = total.saturating_add(buf.len() as u64);
        if total > MAX_UNCOMPRESSED_BYTES {
            return Err("invalid_pack");
        }
        files.insert(name, buf);
    }
    if files.is_empty() {
        return Err("invalid_pack");
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_localization::asar::sha256_hex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn make_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, bytes) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    async fn serve_files(files: BTreeMap<String, (u16, &'static str, Vec<u8>)>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let files = files.clone();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    while !req.ends_with(b"\r\n\r\n") && req.len() < 8192 {
                        let mut b = [0u8; 1];
                        if socket.read_exact(&mut b).await.is_err() {
                            return;
                        }
                        req.push(b[0]);
                    }
                    let line = std::str::from_utf8(&req)
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or("");
                    let path = line.split_whitespace().nth(1).unwrap_or("/");
                    let (status, ctype, body) = files.get(path).cloned().unwrap_or((
                        404,
                        "text/plain",
                        b"not found".to_vec(),
                    ));
                    let header = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn manifest_validator_rejects_bad_entries_and_unknown_fields() {
        let valid = serde_json::json!({
            "schemaVersion": 1,
            "generatedAt": "2026-12-15T00:00:00Z",
            "packs": [{
                "toolId": "claude_desktop",
                "locale": "zh-CN",
                "version": "1.4.32",
                "filename": "claude-desktop-zh-CN-1.4.32.zip",
                "sha256": "a".repeat(64),
                "size": 1024,
                "sourceRepo": "javaht/claude-desktop-zh-cn",
                "sourceRelease": "1.4.32",
                "license": "MIT"
            }]
        });
        assert!(parse_manifest(&serde_json::to_vec(&valid).unwrap()).is_ok());

        for (field, bad) in [
            ("toolId", serde_json::json!("unknown_tool")),
            ("locale", serde_json::json!("ja-JP")),
            ("filename", serde_json::json!("../evil.zip")),
            ("filename", serde_json::json!("script.sh")),
            ("sha256", serde_json::json!("ABCD")),
            ("size", serde_json::json!(0)),
            ("extra", serde_json::json!(true)),
        ] {
            let mut value = valid.clone();
            value["packs"][0][field] = bad;
            assert!(
                parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn pack_reader_only_allows_json_and_strings_and_blocks_scripts() {
        let dir = yeschoy_tools::common::temporary_working_directory("l10n-zip").unwrap();
        let good_path = dir.join("good.zip");
        fs::write(
            &good_path,
            make_test_zip(&[
                ("pack.json", br#"{"schemaVersion":1}"#),
                ("Localizable-zh-CN.strings", b"\"Quit\" = \"Quit\";"),
            ]),
        )
        .unwrap();
        let files = read_pack_files(&good_path).unwrap();
        assert_eq!(files.len(), 2);

        let evil_path = dir.join("evil.zip");
        fs::write(&evil_path, make_test_zip(&[("run.py", b"print(1)")])).unwrap();
        assert_eq!(read_pack_files(&evil_path), Err("invalid_pack"));

        let traversal_path = dir.join("traversal.zip");
        fs::write(&traversal_path, make_test_zip(&[("../x.json", b"{}")])).unwrap();
        assert_eq!(read_pack_files(&traversal_path), Err("invalid_pack"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gitee_failure_falls_back_to_github_and_reuses_verified_cache() {
        let pack_bytes = make_test_zip(&[
            (
                "pack.json",
                br#"{"schemaVersion":1,"toolId":"claude_desktop"}"#,
            ),
            ("frontend-zh-CN.json", r#"{"hello":"你好"}"#.as_bytes()),
        ]);
        let pack_sha = sha256_hex(&pack_bytes);
        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "generatedAt": "2026-12-15T00:00:00Z",
            "packs": [{
                "toolId": "claude_desktop",
                "locale": "zh-CN",
                "version": "1.4.32",
                "filename": "claude-desktop-zh-CN-1.4.32.zip",
                "sha256": pack_sha,
                "size": pack_bytes.len(),
                "sourceRepo": "javaht/claude-desktop-zh-cn",
                "sourceRelease": "1.4.32",
                "license": "MIT"
            }]
        }))
        .unwrap();

        let broken_gitee = serve_files(BTreeMap::new()).await;
        let mut github_files = BTreeMap::new();
        github_files.insert(
            "/manifest.json".into(),
            (200, "application/json", manifest_bytes),
        );
        github_files.insert(
            "/claude-desktop-zh-CN-1.4.32.zip".into(),
            (200, "application/zip", pack_bytes),
        );
        let working_github = serve_files(github_files).await;

        let cache = yeschoy_tools::common::temporary_working_directory("l10n-cache").unwrap();
        let client = Client::builder().no_proxy().build().unwrap();
        let routes = vec![
            (PackSource::Gitee, broken_gitee),
            (PackSource::Github, working_github),
        ];
        let (_tx, rx) = watch::channel(false);

        let first = resolve_pack(
            &client,
            &routes,
            &cache,
            "claude_desktop",
            "zh-CN",
            &rx,
            |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(first.source, PackSource::Github);
        assert_eq!(first.entry.version, "1.4.32");

        // Second call with identical manifest hash hits verified local cache immediately.
        let second = resolve_pack(
            &client,
            &routes,
            &cache,
            "claude_desktop",
            "zh-CN",
            &rx,
            |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(second.source, PackSource::Cache);

        // Even when all remote routes are down, cached pack remains usable offline.
        let offline_routes = vec![(PackSource::Gitee, "http://127.0.0.1:1".into())];
        let offline = resolve_pack(
            &client,
            &offline_routes,
            &cache,
            "claude_desktop",
            "zh-CN",
            &rx,
            |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(offline.source, PackSource::Cache);

        let _ = fs::remove_dir_all(&cache);
    }

    #[tokio::test]
    async fn download_rejects_sha256_tampering() {
        let pack_bytes = make_test_zip(&[("frontend-zh-CN.json", b"{}")]);
        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "generatedAt": "2026-12-15T00:00:00Z",
            "packs": [{
                "toolId": "claude_desktop",
                "locale": "zh-CN",
                "version": "1.4.32",
                "filename": "claude-desktop-zh-CN-1.4.32.zip",
                "sha256": "f".repeat(64),
                "size": pack_bytes.len(),
                "sourceRepo": "javaht/claude-desktop-zh-cn",
                "sourceRelease": "1.4.32",
                "license": "MIT"
            }]
        }))
        .unwrap();

        let mut files = BTreeMap::new();
        files.insert(
            "/manifest.json".into(),
            (200, "application/json", manifest_bytes),
        );
        files.insert(
            "/claude-desktop-zh-CN-1.4.32.zip".into(),
            (200, "application/zip", pack_bytes),
        );
        let server = serve_files(files).await;
        let cache = yeschoy_tools::common::temporary_working_directory("l10n-tamper").unwrap();
        let client = Client::builder().no_proxy().build().unwrap();
        let (_tx, rx) = watch::channel(false);

        let err = resolve_pack(
            &client,
            &[(PackSource::Gitee, server)],
            &cache,
            "claude_desktop",
            "zh-CN",
            &rx,
            |_, _, _| {},
        )
        .await
        .err();
        assert_eq!(err, Some("sha256_mismatch"));
        let _ = fs::remove_dir_all(&cache);
    }
}
