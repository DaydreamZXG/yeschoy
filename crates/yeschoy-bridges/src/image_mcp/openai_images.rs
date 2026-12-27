//! OpenAI Images API 驱动：`POST /v1/images/generations` 与 `POST /v1/images/edits`。
//!
//! - 连接建立后绝不重发（经 `yeschoy_net::SendWithFallback`），避免按次计费重复扣款；
//! - `edits` 用纯 Rust 拼装标准 RFC 7578 `multipart/form-data`，零新增依赖；
//! - 同时兼容 `b64_json` 与 `url` 两种返回格式。

use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header, Client};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::net_route::SendWithFallback;

use super::files::{
    download_image_bytes, sanitize_upstream_message, sniff_image_type, LoadedImage,
};

const OPENAI_IMAGE_TIMEOUT: Duration = Duration::from_secs(180);

pub(crate) struct OpenAiGenerateRequest<'a> {
    pub(crate) model: &'a str,
    pub(crate) prompt: &'a str,
    pub(crate) size: Option<&'a str>,
    pub(crate) quality: Option<&'a str>,
    pub(crate) n: Option<u8>,
    pub(crate) background: Option<&'a str>,
    pub(crate) output_format: Option<&'a str>,
}

pub(crate) struct OpenAiEditRequest<'a> {
    pub(crate) model: &'a str,
    pub(crate) prompt: &'a str,
    pub(crate) images: &'a [LoadedImage],
    pub(crate) mask: Option<&'a LoadedImage>,
    pub(crate) size: Option<&'a str>,
    pub(crate) quality: Option<&'a str>,
    pub(crate) n: Option<u8>,
}

#[derive(Debug)]
pub(crate) struct GeneratedImageItem {
    pub(crate) bytes: Vec<u8>,
    pub(crate) mime_type: &'static str,
    pub(crate) ext: &'static str,
    pub(crate) revised_prompt: Option<String>,
}

pub(crate) async fn generate(
    client: &Client,
    origin: &str,
    api_key: &str,
    req: &OpenAiGenerateRequest<'_>,
) -> Result<Vec<GeneratedImageItem>, String> {
    let mut payload = Map::new();
    payload.insert("model".into(), Value::String(req.model.to_owned()));
    payload.insert("prompt".into(), Value::String(req.prompt.to_owned()));
    if let Some(size) = req.size.filter(|s| !s.trim().is_empty()) {
        payload.insert("size".into(), Value::String(size.trim().to_owned()));
    }
    if let Some(quality) = req.quality.filter(|s| !s.trim().is_empty()) {
        payload.insert("quality".into(), Value::String(quality.trim().to_owned()));
    }
    if let Some(n) = req.n {
        payload.insert("n".into(), Value::Number(n.clamp(1, 4).into()));
    }
    if let Some(background) = req.background.filter(|s| !s.trim().is_empty()) {
        payload.insert(
            "background".into(),
            Value::String(background.trim().to_owned()),
        );
    }
    if let Some(output_format) = req.output_format.filter(|s| !s.trim().is_empty()) {
        payload.insert(
            "output_format".into(),
            Value::String(output_format.trim().to_owned()),
        );
    }

    let url = format!("{}/v1/images/generations", origin.trim_end_matches('/'));
    let response = client
        .post(&url)
        .timeout(OPENAI_IMAGE_TIMEOUT)
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&Value::Object(payload))
        .send_with_fallback()
        .await
        .map_err(|_| "failed to reach station image generation endpoint".to_owned())?;

    decode_images_response(client, origin, response).await
}

pub(crate) async fn edit(
    client: &Client,
    origin: &str,
    api_key: &str,
    req: &OpenAiEditRequest<'_>,
) -> Result<Vec<GeneratedImageItem>, String> {
    if req.images.is_empty() {
        return Err("at least one reference image is required".to_owned());
    }
    let (content_type, body) = build_multipart_edit_body(req);
    let url = format!("{}/v1/images/edits", origin.trim_end_matches('/'));
    let response = client
        .post(&url)
        .timeout(OPENAI_IMAGE_TIMEOUT)
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .header(header::CONTENT_TYPE, content_type)
        .body(body)
        .send_with_fallback()
        .await
        .map_err(|_| "failed to reach station image edit endpoint".to_owned())?;

    decode_images_response(client, origin, response).await
}

fn push_text_part(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn push_file_part(body: &mut Vec<u8>, boundary: &str, name: &str, image: &LoadedImage) {
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{}\"\r\n",
            image.file_name
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {}\r\n\r\n", image.mime_type).as_bytes());
    body.extend_from_slice(&image.bytes);
    body.extend_from_slice(b"\r\n");
}

pub(crate) fn build_multipart_edit_body(req: &OpenAiEditRequest<'_>) -> (String, Vec<u8>) {
    let boundary = format!("----YesChoyBoundary{}", Uuid::new_v4().simple());
    let mut body = Vec::new();
    push_text_part(&mut body, &boundary, "model", req.model);
    push_text_part(&mut body, &boundary, "prompt", req.prompt);
    if let Some(size) = req.size.filter(|s| !s.trim().is_empty()) {
        push_text_part(&mut body, &boundary, "size", size.trim());
    }
    if let Some(quality) = req.quality.filter(|s| !s.trim().is_empty()) {
        push_text_part(&mut body, &boundary, "quality", quality.trim());
    }
    if let Some(n) = req.n {
        let clamped = n.clamp(1, 4).to_string();
        push_text_part(&mut body, &boundary, "n", &clamped);
    }
    let image_field = if req.images.len() == 1 {
        "image"
    } else {
        "image[]"
    };
    for image in req.images {
        push_file_part(&mut body, &boundary, image_field, image);
    }
    if let Some(mask) = req.mask {
        push_file_part(&mut body, &boundary, "mask", mask);
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn decode_base64_or_data_uri(raw: &str) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    let payload = if let Some(rest) = trimmed.strip_prefix("data:") {
        let (_, encoded) = rest
            .split_once(";base64,")
            .ok_or_else(|| "unsupported data URI in image response".to_owned())?;
        encoded
    } else {
        trimmed
    };
    let compact: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return Err("empty base64 image payload from station".to_owned());
    }
    STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| "failed to decode base64 image from station".to_owned())
}

fn resolve_item_url(origin: &str, raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if trimmed.starts_with('/') {
        format!("{}{}", origin.trim_end_matches('/'), trimmed)
    } else {
        trimmed.to_owned()
    }
}

async fn decode_images_response(
    client: &Client,
    origin: &str,
    response: reqwest::Response,
) -> Result<Vec<GeneratedImageItem>, String> {
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|_| "failed to read image API response".to_owned())?;
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .map(sanitize_upstream_message)
            })
            .filter(|msg| !msg.is_empty())
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(format!("station image API error: {detail}"));
    }
    let doc: Value = serde_json::from_str(&text)
        .map_err(|_| "station image API returned invalid JSON".to_owned())?;
    let items = doc
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "station image API response missing 'data' array".to_owned())?;
    if items.is_empty() {
        return Err("station image API returned zero images".to_owned());
    }

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let revised_prompt = item
            .get("revised_prompt")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let b64 = item
            .get("b64_json")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let url = item
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let bytes = if let Some(b64) = b64 {
            decode_base64_or_data_uri(b64)?
        } else if let Some(url) = url {
            if url.starts_with("data:") {
                decode_base64_or_data_uri(url)?
            } else {
                let resolved = resolve_item_url(origin, url);
                download_image_bytes(client, &resolved).await?
            }
        } else {
            return Err("image item had neither 'b64_json' nor 'url'".to_owned());
        };
        let (mime_type, ext) = sniff_image_type(&bytes).unwrap_or(("image/png", "png"));
        out.push(GeneratedImageItem {
            bytes,
            mime_type,
            ext,
            revised_prompt,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_base64_accepts_plain_and_data_uri_with_whitespace() {
        let sample = b"\x89PNG\r\n\x1a\nhello";
        let b64 = STANDARD.encode(sample);
        assert_eq!(decode_base64_or_data_uri(&b64).unwrap(), sample);
        let data_uri = format!("data:image/png;base64, {}\n ", b64);
        assert_eq!(decode_base64_or_data_uri(&data_uri).unwrap(), sample);
    }

    #[test]
    fn resolve_item_url_expands_station_relative_paths() {
        assert_eq!(
            resolve_item_url("https://relay.example.com/", "/v1/files/a.png"),
            "https://relay.example.com/v1/files/a.png"
        );
        assert_eq!(
            resolve_item_url("https://relay.example.com", "https://cdn.example.com/b.png"),
            "https://cdn.example.com/b.png"
        );
    }
}
