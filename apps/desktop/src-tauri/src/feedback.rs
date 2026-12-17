//! 反馈：优先经反馈中转直接提交成 GitHub issue，也保留在浏览器里打开预填页面的退路。
//!
//! - 应用内提交（[`feedback_submit`]）发往反馈中转，由中转持有 GitHub 令牌；渲染进程
//!   不决定请求地址，版本号和系统由原生侧填，日志里只记阶段、状态码和耗时，绝不记正文。
//! - 浏览器退路（[`feedback_open`]）地址写死在这里，网页内容不能借这个命令打开任意链接。

use std::time::{Duration, Instant};

use reqwest::header::CONTENT_TYPE;
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::net_route::{SendWithFallback, StationRoute};
use crate::ui_language;

const NEW_ISSUE: &str = "https://github.com/DaydreamZXG/yeschoy/issues/new";
const DEFAULT_ENDPOINT: &str = "https://feedback.yeschoy.com/feedback";
const CLIENT_HEADER: &str = "x-yeschoy-client";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// 与 `deploy/feedback-worker/src/index.js` 保持一致的上限（按 UTF-16 码元计，对齐 JS `.length`）。
const MAX_TITLE_UNITS: usize = 120;
const MAX_BODY_UNITS: usize = 4000;
const MAX_CONTACT_UNITS: usize = 120;
const MAX_DIAGNOSTICS_UNITS: usize = 12000;
const MAX_PAYLOAD_BYTES: usize = 32 * 1024;
const MAX_OS_UNITS: usize = 64;
const TRUNCATED_SUFFIX: &str = "\n...[truncated]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    Bug,
    Experience,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FeedbackSubmitRequest {
    pub(crate) schema_version: u8,
    pub(crate) request_id: String,
    pub(crate) kind: FeedbackKind,
    pub(crate) title: String,
    pub(crate) body: String,
    #[serde(default)]
    pub(crate) diagnostics: Option<String>,
    #[serde(default)]
    pub(crate) contact: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FeedbackSubmitResponse {
    pub(crate) schema_version: u8,
    pub(crate) request_id: String,
    pub(crate) issue_number: u64,
}

#[derive(Debug, Clone, Serialize)]
struct WorkerPayload {
    kind: FeedbackKind,
    title: String,
    body: String,
    version: String,
    os: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contact: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkerSuccessReply {
    ok: bool,
    number: u64,
}

fn feedback_endpoint() -> &'static str {
    option_env!("YESCHOY_FEEDBACK_ENDPOINT")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_ENDPOINT)
}

fn client_header_value() -> String {
    format!("desktop/{}", env!("CARGO_PKG_VERSION"))
}

fn os_label() -> String {
    let raw = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    truncate_utf16(&raw, MAX_OS_UNITS, "")
}

/// 去掉控制字符（保留换行和制表符，CRLF 统一为 LF），再掐头去尾。
fn clean(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{0000}'..='\u{0008}'
                    | '\u{000b}'
                    | '\u{000c}'
                    | '\u{000e}'..='\u{001f}'
                    | '\u{007f}'
            )
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn truncate_utf16(text: &str, max_units: usize, suffix: &str) -> String {
    if utf16_len(text) <= max_units {
        return text.to_owned();
    }
    let suffix_units = utf16_len(suffix);
    if max_units <= suffix_units {
        return String::new();
    }
    let budget = max_units - suffix_units;
    let mut used = 0;
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let units = ch.len_utf16();
        if used + units > budget {
            break;
        }
        used += units;
        end = idx + ch.len_utf8();
    }
    let head = text[..end].trim_end();
    if head.is_empty() {
        return String::new();
    }
    format!("{head}{suffix}")
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

fn serialize_payload(payload: &WorkerPayload) -> Result<Vec<u8>, String> {
    serde_json::to_vec(payload).map_err(|_| "feedback_invalid_request".to_owned())
}

fn build_worker_payload(request: &FeedbackSubmitRequest) -> Result<Vec<u8>, String> {
    if request.schema_version != 1 || !valid_request_id(&request.request_id) {
        return Err("feedback_invalid_request".into());
    }

    let title = clean(&request.title);
    if title.is_empty() {
        return Err("feedback_title_required".into());
    }
    if utf16_len(&title) > MAX_TITLE_UNITS {
        return Err("feedback_title_too_long".into());
    }

    let body = clean(&request.body);
    if body.is_empty() {
        return Err("feedback_body_required".into());
    }
    if utf16_len(&body) > MAX_BODY_UNITS {
        return Err("feedback_body_too_long".into());
    }

    let contact = request
        .contact
        .as_deref()
        .map(clean)
        .filter(|value| !value.is_empty());
    if let Some(ref value) = contact {
        if utf16_len(value) > MAX_CONTACT_UNITS {
            return Err("feedback_contact_too_long".into());
        }
    }

    let raw_diagnostics = request
        .diagnostics
        .as_deref()
        .map(clean)
        .filter(|value| !value.is_empty())
        .map(|value| truncate_utf16(&value, MAX_DIAGNOSTICS_UNITS, TRUNCATED_SUFFIX))
        .filter(|value| !value.is_empty());

    let mut payload = WorkerPayload {
        kind: request.kind,
        title,
        body,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        os: os_label(),
        diagnostics: raw_diagnostics.clone(),
        contact,
    };

    let bytes = serialize_payload(&payload)?;
    if bytes.len() <= MAX_PAYLOAD_BYTES {
        return Ok(bytes);
    }

    // 诊断信息过长导致整包超过 32 KB 时，按字节上限折半收窄诊断信息，尽量保住用户的正文。
    let Some(diag) = raw_diagnostics else {
        return Err("feedback_too_large".into());
    };
    payload.diagnostics = None;
    let base_bytes = serialize_payload(&payload)?;
    if base_bytes.len() > MAX_PAYLOAD_BYTES {
        return Err("feedback_too_large".into());
    }

    let mut low = 0usize;
    let mut high = utf16_len(&diag);
    let mut best = base_bytes;
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        let candidate = truncate_utf16(&diag, mid, TRUNCATED_SUFFIX);
        payload.diagnostics = (!candidate.is_empty()).then_some(candidate);
        let encoded = serialize_payload(&payload)?;
        if encoded.len() <= MAX_PAYLOAD_BYTES {
            best = encoded;
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    Ok(best)
}

fn map_status_error(status: reqwest::StatusCode) -> &'static str {
    match status.as_u16() {
        400 => "feedback_invalid_request",
        403 | 415 => "feedback_client_rejected",
        413 => "feedback_too_large",
        429 => "feedback_rate_limited",
        502 => "feedback_upstream_failed",
        503 => "feedback_service_unavailable",
        _ => "feedback_server_error",
    }
}

async fn submit_to(
    client: &reqwest::Client,
    endpoint: &str,
    request: FeedbackSubmitRequest,
) -> Result<FeedbackSubmitResponse, String> {
    let started = Instant::now();
    let kind_label = match request.kind {
        FeedbackKind::Bug => "bug",
        FeedbackKind::Experience => "experience",
    };
    let request_id = request.request_id.clone();
    let payload = build_worker_payload(&request)?;

    let response = client
        .post(endpoint)
        .header(CONTENT_TYPE, "application/json")
        .header(CLIENT_HEADER, client_header_value())
        .body(payload)
        .send_with_fallback()
        .await
        .map_err(|error| {
            let reason = if error.is_timeout() {
                "feedback_timeout"
            } else {
                "feedback_network_error"
            };
            log::warn!(
                "feedback stage=submit_failed kind={} reason={} elapsed_ms={}",
                kind_label,
                reason,
                started.elapsed().as_millis()
            );
            reason.to_owned()
        })?;

    let status = response.status();
    if status.as_u16() != 201 {
        let reason = map_status_error(status);
        log::warn!(
            "feedback stage=submit_rejected kind={} status={} reason={} elapsed_ms={}",
            kind_label,
            status.as_u16(),
            reason,
            started.elapsed().as_millis()
        );
        return Err(reason.to_owned());
    }

    let reply = response.json::<WorkerSuccessReply>().await.map_err(|_| {
        log::warn!(
            "feedback stage=submit_bad_reply kind={} elapsed_ms={}",
            kind_label,
            started.elapsed().as_millis()
        );
        "feedback_bad_response".to_owned()
    })?;
    if !reply.ok || reply.number == 0 {
        log::warn!(
            "feedback stage=submit_bad_reply kind={} elapsed_ms={}",
            kind_label,
            started.elapsed().as_millis()
        );
        return Err("feedback_bad_response".into());
    }

    log::info!(
        "feedback stage=submit_ok kind={} issue={} elapsed_ms={}",
        kind_label,
        reply.number,
        started.elapsed().as_millis()
    );
    Ok(FeedbackSubmitResponse {
        schema_version: 1,
        request_id,
        issue_number: reply.number,
    })
}

pub(crate) async fn feedback_submit(
    request: FeedbackSubmitRequest,
) -> Result<FeedbackSubmitResponse, String> {
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .station_route(CONNECT_TIMEOUT)
        .build()
        .map_err(|_| "feedback_network_error".to_owned())?;
    submit_to(&client, feedback_endpoint(), request).await
}

fn issue_url(kind: FeedbackKind, zh: bool) -> String {
    let pick = |zh_text: &'static str, en_text: &'static str| if zh { zh_text } else { en_text };
    let (title, label, body) = match kind {
        FeedbackKind::Bug => (
            pick("[Bug] ", "[Bug] "),
            "bug",
            pick(
                "### 发生了什么\n\n\n### 怎么复现\n1. \n2. \n\n### 本来应该怎样\n\n",
                "### What happened\n\n\n### Steps to reproduce\n1. \n2. \n\n### What you expected\n\n",
            ),
        ),
        FeedbackKind::Experience => (
            pick("[体验] ", "[UX] "),
            "enhancement",
            pick(
                "### 哪里用着不顺手\n\n\n### 希望怎么改\n\n",
                "### What felt awkward\n\n\n### How it could be better\n\n",
            ),
        ),
    };
    let environment = format!(
        "\n---\nYesChoy {} · {} {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let mut url = Url::parse(NEW_ISSUE).expect("constant feedback URL parses");
    url.query_pairs_mut()
        .append_pair("title", title)
        .append_pair("labels", label)
        .append_pair("body", &format!("{body}{environment}"));
    url.into()
}

pub(crate) fn feedback_open(kind: FeedbackKind) -> Result<(), String> {
    let zh = ui_language::current() == ui_language::Language::Zh;
    crate::platform::open_system_browser(&issue_url(kind, zh))
        .map_err(|()| "browser_unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Bytes,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    fn sample_request() -> FeedbackSubmitRequest {
        FeedbackSubmitRequest {
            schema_version: 1,
            request_id: "feedback-1".into(),
            kind: FeedbackKind::Bug,
            title: "连接站点后卡住".into(),
            body: "点击接入后进度条不动。".into(),
            diagnostics: Some("client 0.5.12\nproxy off".into()),
            contact: Some("wx: test".into()),
        }
    }

    #[test]
    fn feedback_only_ever_opens_the_project_issue_page() {
        for kind in [FeedbackKind::Bug, FeedbackKind::Experience] {
            for zh in [true, false] {
                let url = Url::parse(&issue_url(kind, zh)).unwrap();
                assert_eq!(url.scheme(), "https");
                assert_eq!(url.host_str(), Some("github.com"));
                assert_eq!(url.path(), "/DaydreamZXG/yeschoy/issues/new");
                let body = url
                    .query_pairs()
                    .find(|(key, _)| key == "body")
                    .map(|(_, value)| value.into_owned())
                    .unwrap();
                assert!(body.contains(env!("CARGO_PKG_VERSION")));
            }
        }
    }

    #[test]
    fn the_two_kinds_get_different_labels() {
        let label = |kind| {
            Url::parse(&issue_url(kind, true))
                .unwrap()
                .query_pairs()
                .find(|(key, _)| key == "labels")
                .map(|(_, value)| value.into_owned())
                .unwrap()
        };
        assert_eq!(label(FeedbackKind::Bug), "bug");
        assert_eq!(label(FeedbackKind::Experience), "enhancement");
    }

    #[test]
    fn unknown_kinds_are_rejected_by_the_decoder() {
        assert!(serde_json::from_str::<FeedbackKind>("\"bug\"").is_ok());
        assert!(serde_json::from_str::<FeedbackKind>("\"experience\"").is_ok());
        assert!(serde_json::from_str::<FeedbackKind>("\"https://evil\"").is_err());
    }

    #[test]
    fn default_endpoint_points_to_https_feedback_worker() {
        let url = Url::parse(feedback_endpoint()).unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.path(), "/feedback");
    }

    #[test]
    fn payload_omits_blank_optional_fields_and_cleans_control_chars() {
        let mut req = sample_request();
        req.title = "  标题\u{0007}  ".into();
        req.body = "第一行\r\n第二行\u{0000}\t缩进".into();
        req.diagnostics = Some("   ".into());
        req.contact = Some("\n\t".into());

        let bytes = build_worker_payload(&req).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["kind"], "bug");
        assert_eq!(value["title"], "标题");
        assert_eq!(value["body"], "第一行\n第二行\t缩进");
        assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
        assert!(value["os"].as_str().unwrap().contains(std::env::consts::OS));
        assert!(value.get("diagnostics").is_none());
        assert!(value.get("contact").is_none());
    }

    #[test]
    fn payload_rejects_missing_or_oversized_user_fields() {
        let mut req = sample_request();
        req.schema_version = 2;
        assert_eq!(
            build_worker_payload(&req).unwrap_err(),
            "feedback_invalid_request"
        );

        let mut req = sample_request();
        req.title = "   ".into();
        assert_eq!(
            build_worker_payload(&req).unwrap_err(),
            "feedback_title_required"
        );

        let mut req = sample_request();
        req.title = "字".repeat(MAX_TITLE_UNITS + 1);
        assert_eq!(
            build_worker_payload(&req).unwrap_err(),
            "feedback_title_too_long"
        );

        let mut req = sample_request();
        req.body = " ".into();
        assert_eq!(
            build_worker_payload(&req).unwrap_err(),
            "feedback_body_required"
        );

        let mut req = sample_request();
        req.body = "a".repeat(MAX_BODY_UNITS + 1);
        assert_eq!(
            build_worker_payload(&req).unwrap_err(),
            "feedback_body_too_long"
        );

        let mut req = sample_request();
        req.contact = Some("c".repeat(MAX_CONTACT_UNITS + 1));
        assert_eq!(
            build_worker_payload(&req).unwrap_err(),
            "feedback_contact_too_long"
        );
    }

    #[test]
    fn oversized_diagnostics_are_truncated_to_fit_worker_limits() {
        let mut req = sample_request();
        req.diagnostics = Some("诊".repeat(15_000));
        let bytes = build_worker_payload(&req).unwrap();
        assert!(bytes.len() <= MAX_PAYLOAD_BYTES);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let diag = value["diagnostics"].as_str().unwrap();
        assert!(utf16_len(diag) <= MAX_DIAGNOSTICS_UNITS);
        assert!(diag.ends_with(TRUNCATED_SUFFIX));
    }

    #[derive(Clone)]
    struct MockReply {
        status: StatusCode,
        body: Value,
    }

    struct Captured {
        client_header: Option<String>,
        content_type: Option<String>,
        body: Value,
    }

    async fn spawn_mock(reply: MockReply) -> (String, Arc<Mutex<Vec<Captured>>>) {
        let captured = Arc::new(Mutex::new(Vec::<Captured>::new()));
        let state = (reply, captured.clone());
        let app = Router::new()
            .route(
                "/feedback",
                post(
                    |State((reply, captured)): State<(MockReply, Arc<Mutex<Vec<Captured>>>)>,
                     headers: HeaderMap,
                     body: Bytes| async move {
                        let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                        captured.lock().unwrap().push(Captured {
                            client_header: headers
                                .get(CLIENT_HEADER)
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned),
                            content_type: headers
                                .get(CONTENT_TYPE)
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned),
                            body: parsed,
                        });
                        (reply.status, Json(reply.body))
                    },
                ),
            )
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/feedback"), captured)
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn submit_sends_worker_contract_and_returns_issue_number() {
        let (endpoint, captured) = spawn_mock(MockReply {
            status: StatusCode::CREATED,
            body: json!({
                "ok": true,
                "number": 42,
                "url": "https://github.com/yeschoy/yeschoy-feedback/issues/42"
            }),
        })
        .await;

        let reply = submit_to(&test_client(), &endpoint, sample_request())
            .await
            .unwrap();
        assert_eq!(
            reply,
            FeedbackSubmitResponse {
                schema_version: 1,
                request_id: "feedback-1".into(),
                issue_number: 42,
            }
        );

        let calls = captured.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].client_header.as_deref(),
            Some(client_header_value().as_str())
        );
        assert_eq!(calls[0].content_type.as_deref(), Some("application/json"));
        let obj = calls[0].body.as_object().unwrap();
        assert_eq!(obj["kind"], "bug");
        assert_eq!(obj["title"], "连接站点后卡住");
        assert_eq!(obj["body"], "点击接入后进度条不动。");
        assert_eq!(obj["diagnostics"], "client 0.5.12\nproxy off");
        assert_eq!(obj["contact"], "wx: test");
        assert_eq!(obj["version"], env!("CARGO_PKG_VERSION"));
        assert!(obj.get("requestId").is_none());
        assert!(obj.get("schemaVersion").is_none());
    }

    #[tokio::test]
    async fn submit_maps_worker_error_statuses_to_stable_reason_codes() {
        let cases = [
            (StatusCode::BAD_REQUEST, "feedback_invalid_request"),
            (StatusCode::FORBIDDEN, "feedback_client_rejected"),
            (StatusCode::PAYLOAD_TOO_LARGE, "feedback_too_large"),
            (StatusCode::TOO_MANY_REQUESTS, "feedback_rate_limited"),
            (StatusCode::BAD_GATEWAY, "feedback_upstream_failed"),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "feedback_service_unavailable",
            ),
            (StatusCode::INTERNAL_SERVER_ERROR, "feedback_server_error"),
        ];
        for (status, expected) in cases {
            let (endpoint, _) = spawn_mock(MockReply {
                status,
                body: json!({ "ok": false, "code": "err" }),
            })
            .await;
            let err = submit_to(&test_client(), &endpoint, sample_request())
                .await
                .unwrap_err();
            assert_eq!(err, expected, "status {status}");
        }
    }

    #[tokio::test]
    async fn submit_rejects_malformed_success_reply_and_reports_network_error() {
        let (endpoint, _) = spawn_mock(MockReply {
            status: StatusCode::CREATED,
            body: json!({ "ok": true, "number": 0 }),
        })
        .await;
        assert_eq!(
            submit_to(&test_client(), &endpoint, sample_request())
                .await
                .unwrap_err(),
            "feedback_bad_response"
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);
        assert_eq!(
            submit_to(
                &test_client(),
                &format!("http://127.0.0.1:{closed_port}/feedback"),
                sample_request(),
            )
            .await
            .unwrap_err(),
            "feedback_network_error"
        );
    }
}
