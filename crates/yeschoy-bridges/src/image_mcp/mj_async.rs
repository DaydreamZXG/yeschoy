//! new-api / Midjourney Proxy 异步生图驱动。
//!
//! 路由规则对齐 new-api 的 Midjourney 中继：
//! - 提交文生图/垫图：`POST {origin}{prefix}/submit/imagine`（支持 `base64Array` 传参考图）
//! - 触发按钮动作（U1-U4 / V1-V4 / Reroll）：`POST {origin}{prefix}/submit/action`
//! - 轮询任务状态：`GET {origin}{prefix}/task/{id}/fetch`
//!
//! 不变量：
//! - 提交请求走 `SendWithFallback`（连接建立后绝不重发，防止重复扣费）；
//! - 轮询超时时返回 `Pending { task_id }`，由 Agent 调 `get_image_task` 续查，绝不重新提交。

use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::net_route::SendWithFallback;

use super::files::{sanitize_upstream_message, LoadedImage};

const SUBMIT_TIMEOUT: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const DEFAULT_WAIT_SECS: u64 = 110;
pub(crate) const MAX_WAIT_SECS: u64 = 180;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MjButton {
    pub(crate) custom_id: String,
    pub(crate) label: String,
    pub(crate) emoji: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MjPollOutcome {
    Completed {
        task_id: String,
        image_url: String,
        buttons: Vec<MjButton>,
    },
    Pending {
        task_id: String,
        status: String,
        progress: String,
    },
}

#[derive(Debug)]
struct TaskSnapshot {
    status: String,
    progress: String,
    image_url: Option<String>,
    fail_reason: Option<String>,
    buttons: Vec<MjButton>,
}

/// 按型号名推断 new-api 的 Midjourney 路由前缀（`/mj`、`/mj-fast`、`/mj-turbo`、`/mj-relax`）。
pub(crate) fn mode_prefix(model_id: &str) -> &'static str {
    let lower = model_id
        .rsplit_once('/')
        .map_or(model_id, |(_, tail)| tail)
        .trim()
        .to_ascii_lowercase();
    if lower.contains("turbo") {
        "/mj-turbo"
    } else if lower.contains("relax") {
        "/mj-relax"
    } else if lower.contains("fast") {
        "/mj-fast"
    } else {
        "/mj"
    }
}

pub(crate) fn bot_type(model_id: &str) -> &'static str {
    if model_id.to_ascii_lowercase().contains("niji") {
        "NIJI_JOURNEY"
    } else {
        "MID_JOURNEY"
    }
}

fn validate_task_id(task_id: &str) -> Result<&str, String> {
    let trimmed = task_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("invalid Midjourney task_id".to_owned());
    }
    Ok(trimmed)
}

fn compose_prompt(prompt: &str, aspect_ratio: Option<&str>) -> String {
    let trimmed = prompt.trim();
    match aspect_ratio.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ar)
            if !trimmed.contains("--ar ")
                && ar.bytes().all(|b| b.is_ascii_digit() || b == b':') =>
        {
            format!("{trimmed} --ar {ar}")
        }
        _ => trimmed.to_owned(),
    }
}

pub(crate) async fn submit_imagine(
    client: &Client,
    origin: &str,
    api_key: &str,
    model_id: &str,
    prompt: &str,
    aspect_ratio: Option<&str>,
    reference_images: &[LoadedImage],
) -> Result<String, String> {
    let prefix = mode_prefix(model_id);
    let url = format!("{}{prefix}/submit/imagine", origin.trim_end_matches('/'));
    let base64_array: Vec<String> = reference_images
        .iter()
        .map(|img| {
            format!(
                "data:{};base64,{}",
                img.mime_type,
                STANDARD.encode(&img.bytes)
            )
        })
        .collect();
    let body = json!({
        "botType": bot_type(model_id),
        "prompt": compose_prompt(prompt, aspect_ratio),
        "base64Array": base64_array,
    });
    let response = client
        .post(&url)
        .timeout(SUBMIT_TIMEOUT)
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send_with_fallback()
        .await
        .map_err(|_| "failed to reach station Midjourney submit endpoint".to_owned())?;
    parse_submit_response(response).await
}

pub(crate) async fn submit_action(
    client: &Client,
    origin: &str,
    api_key: &str,
    model_id: &str,
    task_id: &str,
    custom_id: &str,
) -> Result<String, String> {
    let task_id = validate_task_id(task_id)?;
    let custom_id = custom_id.trim();
    if custom_id.is_empty() || custom_id.len() > 256 || custom_id.chars().any(char::is_control) {
        return Err("invalid Midjourney custom_id".to_owned());
    }
    let prefix = mode_prefix(model_id);
    let url = format!("{}{prefix}/submit/action", origin.trim_end_matches('/'));
    let body = json!({
        "taskId": task_id,
        "customId": custom_id,
    });
    let response = client
        .post(&url)
        .timeout(SUBMIT_TIMEOUT)
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send_with_fallback()
        .await
        .map_err(|_| "failed to reach station Midjourney action endpoint".to_owned())?;
    parse_submit_response(response).await
}

async fn parse_submit_response(response: reqwest::Response) -> Result<String, String> {
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|_| "failed to read Midjourney submit response".to_owned())?;
    let doc: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        let detail = doc
            .get("description")
            .or_else(|| doc.pointer("/error/message"))
            .or_else(|| doc.get("message"))
            .and_then(Value::as_str)
            .map(sanitize_upstream_message)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(format!("Midjourney submit failed: {detail}"));
    }
    // new-api / midjourney-proxy 约定：code == 1（已提交）或 22（已排队）均为成功。
    if let Some(code) = doc.get("code").and_then(Value::as_i64) {
        if !matches!(code, 1 | 22) {
            let detail = doc
                .get("description")
                .and_then(Value::as_str)
                .map(sanitize_upstream_message)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("code {code}"));
            return Err(format!("Midjourney rejected task: {detail}"));
        }
    }
    let id = doc
        .get("result")
        .or_else(|| doc.get("task_id"))
        .or_else(|| doc.get("id"))
        .and_then(|value| match value {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .ok_or_else(|| "Midjourney submit response missing task id".to_owned())?;
    validate_task_id(&id)?;
    Ok(id)
}

async fn fetch_task(
    client: &Client,
    origin: &str,
    api_key: &str,
    model_id: &str,
    task_id: &str,
) -> Result<TaskSnapshot, String> {
    let task_id = validate_task_id(task_id)?;
    let prefix = mode_prefix(model_id);
    let url = format!(
        "{}{prefix}/task/{task_id}/fetch",
        origin.trim_end_matches('/')
    );
    let response = client
        .get(&url)
        .timeout(FETCH_TIMEOUT)
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .send_with_fallback()
        .await
        .map_err(|_| "failed to poll Midjourney task".to_owned())?;
    if !response.status().is_success() {
        return Err(format!(
            "Midjourney task fetch returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let doc: Value = response
        .json()
        .await
        .map_err(|_| "Midjourney task fetch returned invalid JSON".to_owned())?;

    let status = doc
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("IN_PROGRESS")
        .to_ascii_uppercase();
    let progress = doc
        .get("progress")
        .and_then(Value::as_str)
        .unwrap_or("0%")
        .to_owned();
    let image_url = doc
        .get("imageUrl")
        .or_else(|| doc.get("image_url"))
        .or_else(|| doc.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let fail_reason = doc
        .get("failReason")
        .or_else(|| doc.get("fail_reason"))
        .or_else(|| doc.get("error"))
        .and_then(Value::as_str)
        .map(sanitize_upstream_message)
        .filter(|s| !s.is_empty());
    let buttons = doc
        .get("buttons")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let custom_id = item.get("customId")?.as_str()?.trim().to_owned();
                    if custom_id.is_empty() {
                        return None;
                    }
                    let label = item
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let emoji = item
                        .get("emoji")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    Some(MjButton {
                        custom_id,
                        label,
                        emoji,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(TaskSnapshot {
        status,
        progress,
        image_url,
        fail_reason,
        buttons,
    })
}

fn parse_progress_percent(progress: &str) -> u64 {
    progress
        .trim()
        .trim_end_matches('%')
        .parse::<u64>()
        .unwrap_or(0)
        .min(100)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn poll_until_done<F>(
    client: &Client,
    origin: &str,
    api_key: &str,
    model_id: &str,
    task_id: &str,
    wait_timeout: Duration,
    base_interval: Duration,
    mut on_progress: F,
) -> Result<MjPollOutcome, String>
where
    F: FnMut(u64, &str),
{
    let task_id = validate_task_id(task_id)?.to_owned();
    let deadline = Instant::now() + wait_timeout;
    let mut attempt: u32 = 0;
    let mut transient_errors: u32 = 0;
    let mut last_status = "SUBMITTED".to_owned();
    let mut last_progress = "0%".to_owned();

    loop {
        match fetch_task(client, origin, api_key, model_id, &task_id).await {
            Ok(snapshot) => {
                transient_errors = 0;
                last_status = snapshot.status.clone();
                last_progress = snapshot.progress.clone();
                let pct = parse_progress_percent(&snapshot.progress);
                on_progress(pct, &snapshot.status);

                match snapshot.status.as_str() {
                    "SUCCESS" | "COMPLETED" | "SUCCEEDED" => {
                        let image_url = snapshot.image_url.ok_or_else(|| {
                            "Midjourney task succeeded without an image URL".to_owned()
                        })?;
                        return Ok(MjPollOutcome::Completed {
                            task_id,
                            image_url,
                            buttons: snapshot.buttons,
                        });
                    }
                    "FAILURE" | "FAILED" | "ERROR" => {
                        let reason = snapshot
                            .fail_reason
                            .unwrap_or_else(|| "Midjourney task failed".to_owned());
                        return Err(reason);
                    }
                    _ => {}
                }
            }
            Err(err) => {
                transient_errors += 1;
                if transient_errors >= 3 || Instant::now() >= deadline {
                    return Err(err);
                }
            }
        }

        if Instant::now() >= deadline {
            return Ok(MjPollOutcome::Pending {
                task_id,
                status: last_status,
                progress: last_progress,
            });
        }

        let step = match attempt {
            0..=2 => base_interval,
            3..=6 => base_interval.saturating_mul(2),
            _ => base_interval.saturating_mul(3),
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(step.min(remaining)).await;
        attempt = attempt.saturating_add(1);
    }
}
