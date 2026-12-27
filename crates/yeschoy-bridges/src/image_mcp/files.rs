//! 生图 MCP 的本地文件读写与远端图片下载：路径安全校验、魔数识别、原子落盘与防 SSRF。

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{Client, Url};
use uuid::Uuid;

pub(crate) const MAX_REFERENCE_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
pub(crate) const MAX_DOWNLOAD_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(crate) struct LoadedImage {
    pub(crate) file_name: String,
    pub(crate) mime_type: &'static str,
    pub(crate) bytes: Vec<u8>,
}

/// 按文件头魔数识别图片格式，不盲信扩展名。
pub(crate) fn sniff_image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(("image/png", "png"));
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    None
}

fn allowed_system_symlink(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(path.to_str(), Some("/var" | "/tmp" | "/etc"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

fn check_no_parent_traversal(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("path must be absolute".to_owned());
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("path must not contain '..'".to_owned());
    }
    Ok(())
}

/// 校验已有祖先目录不含符号链接（macOS `/var`、`/tmp` 系统链接除外），目标若存在也不得是符号链接。
fn check_safe_ancestors(target: &Path) -> Result<(), String> {
    check_no_parent_traversal(target)?;
    let mut prefix = PathBuf::new();
    for component in target.components() {
        prefix.push(component);
        if prefix == target {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(&prefix) {
            if meta.file_type().is_symlink() && !allowed_system_symlink(&prefix) {
                return Err("path crosses a symbolic link".to_owned());
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err("target path is not a regular file".to_owned());
        }
    }
    Ok(())
}

pub(crate) fn read_reference_image(raw_path: &str) -> Result<LoadedImage, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("reference image path is empty".to_owned());
    }
    let candidate = PathBuf::from(trimmed);
    let path = if candidate.is_absolute() {
        candidate
    } else {
        std::env::current_dir()
            .map_err(|_| "cannot resolve current working directory".to_owned())?
            .join(candidate)
    };
    check_safe_ancestors(&path)?;
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| format!("reference image not found: {}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err("reference image must be a regular file".to_owned());
    }
    if meta.len() == 0 || meta.len() > MAX_REFERENCE_IMAGE_BYTES {
        return Err("reference image size exceeds 20 MiB limit or is empty".to_owned());
    }
    let bytes = fs::read(&path).map_err(|_| "failed to read reference image".to_owned())?;
    let (mime_type, ext) = sniff_image_type(&bytes)
        .ok_or_else(|| "reference file is not a supported PNG/JPEG/WEBP/GIF image".to_owned())?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && !name.contains(['"', '\r', '\n', '\\', '/']))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("reference.{ext}"));
    Ok(LoadedImage {
        file_name,
        mime_type,
        bytes,
    })
}

pub(crate) fn default_output_dir() -> PathBuf {
    if let Some(home) = yeschoy_platform::platform::user_home() {
        return home.join("Pictures").join("YesChoy-Images");
    }
    std::env::temp_dir().join("yeschoy-images")
}

/// 生成第 `index` 张图的落盘路径（`total > 1` 时自动加序号，避免相互覆盖）。
pub(crate) fn resolve_output_path(
    requested: Option<&str>,
    ext: &str,
    index: usize,
    total: usize,
) -> Result<PathBuf, String> {
    let base = match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let candidate = PathBuf::from(raw);
            let absolute = if candidate.is_absolute() {
                candidate
            } else {
                std::env::current_dir()
                    .map_err(|_| "cannot resolve current working directory".to_owned())?
                    .join(candidate)
            };
            check_no_parent_traversal(&absolute)?;
            if absolute.is_dir() || raw.ends_with('/') || raw.ends_with('\\') {
                absolute.join(unique_filename(ext))
            } else {
                absolute
            }
        }
        None => default_output_dir().join(unique_filename(ext)),
    };

    let final_path = if total <= 1 {
        base
    } else {
        let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
        let suffix_ext = base
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(ext);
        let parent = base.parent().unwrap_or_else(|| Path::new("/"));
        parent.join(format!("{stem}-{}.{suffix_ext}", index + 1))
    };

    check_safe_ancestors(&final_path)?;
    Ok(final_path)
}

fn unique_filename(ext: &str) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let short = Uuid::new_v4().simple().to_string();
    format!("yc-{millis}-{}.{ext}", &short[..8])
}

/// 原子写盘：先写同目录临时文件、落盘，再重命名替换，防止生成半张残图。
pub(crate) fn write_image_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    check_safe_ancestors(target)?;
    let parent = target
        .parent()
        .ok_or_else(|| "output path has no parent directory".to_owned())?;
    fs::create_dir_all(parent).map_err(|_| "failed to create output directory".to_owned())?;
    check_safe_ancestors(target)?;

    let tmp_name = format!(".yc-img-{}.tmp", Uuid::new_v4().simple());
    let tmp_path = parent.join(tmp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("failed to write image file".to_owned());
    }
    if fs::rename(&tmp_path, target).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("failed to move image file into place".to_owned());
    }
    Ok(())
}

/// 校验远端图片 URL：生产只允许 HTTPS 且拒绝内网/环回 IP（防 SSRF）；单测允许本地 mock 环回。
pub(crate) fn validate_download_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "invalid image download URL".to_owned())?;
    match url.scheme() {
        "https" => {}
        #[cfg(test)]
        "http" if matches!(url.host_str(), Some("127.0.0.1" | "localhost")) => {}
        _ => return Err("refused non-HTTPS image download URL".to_owned()),
    }
    if !cfg!(test) {
        if let Some(host) = url.host_str() {
            if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
                return Err("refused localhost image download URL".to_owned());
            }
            let stripped = host.trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = stripped.parse::<std::net::IpAddr>() {
                let forbidden = match ip {
                    std::net::IpAddr::V4(v4) => {
                        v4.is_loopback()
                            || v4.is_private()
                            || v4.is_link_local()
                            || v4.is_unspecified()
                            || v4.is_broadcast()
                            || v4.is_multicast()
                    }
                    std::net::IpAddr::V6(v6) => {
                        let first = v6.segments()[0];
                        let is_ula = (first & 0xfe00) == 0xfc00;
                        let is_ll = (first & 0xffc0) == 0xfe80;
                        let mapped_bad = v6.to_ipv4_mapped().is_some_and(|v4| {
                            v4.is_loopback()
                                || v4.is_private()
                                || v4.is_link_local()
                                || v4.is_unspecified()
                        });
                        v6.is_loopback() || v6.is_unspecified() || is_ula || is_ll || mapped_bad
                    }
                };
                if forbidden {
                    return Err("refused private IP image download URL".to_owned());
                }
            }
        }
    }
    Ok(url)
}

pub(crate) async fn download_image_bytes(
    client: &Client,
    raw_url: &str,
) -> Result<Vec<u8>, String> {
    let url = validate_download_url(raw_url)?;
    let mut response = client
        .get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|_| "failed to download generated image".to_owned())?;
    if !response.status().is_success() {
        return Err(format!(
            "image download failed with HTTP {}",
            response.status().as_u16()
        ));
    }
    if let Some(len) = response.content_length() {
        if len > MAX_DOWNLOAD_IMAGE_BYTES as u64 {
            return Err("downloaded image exceeds 32 MiB limit".to_owned());
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "failed while reading downloaded image stream".to_owned())?
    {
        if out.len().saturating_add(chunk.len()) > MAX_DOWNLOAD_IMAGE_BYTES {
            return Err("downloaded image exceeds 32 MiB limit".to_owned());
        }
        out.extend_from_slice(&chunk);
    }
    if out.is_empty() {
        return Err("downloaded image was empty".to_owned());
    }
    Ok(out)
}

/// 清洗上游错误提示：截断长度、去控制字符，防止把密钥或超长 HTML 透给 Agent。
pub(crate) fn sanitize_upstream_message(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| !ch.is_control() || *ch == ' ')
        .take(280)
        .collect();
    if cleaned.contains("sk-") {
        "upstream rejected request (details redacted)".to_owned()
    } else {
        cleaned.trim().to_owned()
    }
}
