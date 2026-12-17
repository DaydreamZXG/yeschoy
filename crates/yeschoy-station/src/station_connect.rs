//! Station deep-link connect protocol (`yeschoy://connect`) — parse, validation,
//! OS/runtime delivery, and HTTPS code exchange (T3).
//! This module is intentionally separate from the compile-time authorization-page
//! allowlist in `account_v2` / `oauth_pkce`.

use reqwest::Url;
use serde::Serialize;

use crate::account_v2::{
    account_project_line_after_connect, install_station_connect_session,
    line_id_for_station_connect_origin, station_connect_projection_failure_reason, AccountV2State,
};
use crate::events::{self, EventSink};
use crate::origin_rules::connect_origin_is_acceptable;
use crate::platform::open_system_browser;
use crate::station_connect_exchange::{exchange_connect_code, station_connect_exchange_enabled};

pub(crate) const STATION_CONNECT_PROGRESS_EVENT: &str = "yeschoy://station-connect-progress";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StationConnectProgressEvent {
    phase: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_code: Option<String>,
    recoverable: bool,
}

pub(crate) fn station_connect_progress_event(
    phase: &'static str,
    origin: Option<String>,
    line_id: Option<String>,
    reason_code: Option<String>,
    recoverable: bool,
) -> StationConnectProgressEvent {
    StationConnectProgressEvent {
        phase,
        origin,
        line_id,
        reason_code,
        recoverable,
    }
}

pub(crate) const CONNECT_SCHEME: &str = "yeschoy";
pub(crate) const CONNECT_HOST: &str = "connect";

/// Fixed path station operators host for the one-button connect page (see docs).
pub(crate) const STATION_CONNECT_PAGE_PATH: &str = "/desktop/connect";

/// Minimum length for a one-time connect `code` (bytes, UTF-8).
pub(crate) const CONNECT_CODE_MIN_LEN: usize = 32;
/// Maximum length for a one-time connect `code` (bytes, UTF-8).
pub(crate) const CONNECT_CODE_MAX_LEN: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StationConnectParseError {
    InvalidDeepLinkUrl,
    WrongScheme,
    WrongHost,
    UnexpectedQueryParameter,
    DuplicateQueryParameter,
    MissingOrigin,
    MissingCode,
    InvalidOrigin,
    InvalidCode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StationConnectRequest {
    /// Canonical HTTPS origin (`https://host`, lowercase host, no path/query).
    pub(crate) origin: String,
    pub(crate) code: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum StationConnectHandleOutcome {
    /// Parsed and validated; exchange runs asynchronously when enabled.
    Accepted(StationConnectRequest),
    /// Not a `yeschoy://` URL (other argv or schemes are ignored).
    IgnoredNotConnectScheme,
    /// Looked like station connect but failed validation.
    Rejected(StationConnectParseError),
}

/// Single entry point for cold-start argv, hot-start deep-link events, and tests.
pub(crate) fn handle_connect_url(raw: &str) -> StationConnectHandleOutcome {
    if !raw.starts_with("yeschoy://") {
        return StationConnectHandleOutcome::IgnoredNotConnectScheme;
    }
    match parse_station_connect_url(raw) {
        Ok(request) => {
            log::info!("station_connect stage=validated origin={}", request.origin);
            StationConnectHandleOutcome::Accepted(request)
        }
        Err(error) => {
            log::warn!("station_connect stage=parse_rejected error={error:?}");
            StationConnectHandleOutcome::Rejected(error)
        }
    }
}

/// 把收到的 `yeschoy://connect` 网址逐个处理。已信任的站点交给 `exchange` 去兑换
/// 连接码（应用壳在后台任务里跑 [`run_station_connect_exchange`]）；第一次见到的
/// 站点先暂存、发事件问用户。
pub fn deliver_connect_urls<S: AsRef<str>>(
    events: &dyn EventSink,
    urls: &[S],
    exchange: &dyn Fn(StationConnectRequest),
) {
    for url in urls {
        match handle_connect_url(url.as_ref()) {
            StationConnectHandleOutcome::Accepted(request) => {
                if crate::station_trust::is_trusted(&request.origin) {
                    exchange(request);
                } else {
                    // 第一次见到的站点：先问用户，不静默兑换连接码。
                    log::info!(
                        "station_connect stage=confirm_required origin={}",
                        request.origin
                    );
                    let origin = request.origin.clone();
                    crate::station_trust::hold(request);
                    emit_station_connect_progress(
                        events,
                        StationConnectProgressEvent {
                            phase: "confirm_required",
                            origin: Some(origin),
                            line_id: None,
                            reason_code: None,
                            recoverable: true,
                        },
                    );
                }
            }
            StationConnectHandleOutcome::IgnoredNotConnectScheme => {}
            StationConnectHandleOutcome::Rejected(error) => {
                log::warn!("station_connect stage=delivery_rejected error={error:?}");
                emit_station_connect_progress(
                    events,
                    StationConnectProgressEvent {
                        phase: "rejected",
                        origin: None,
                        line_id: None,
                        reason_code: Some(parse_error_reason_code(error).to_owned()),
                        recoverable: true,
                    },
                );
            }
        }
    }
}

pub(crate) fn emit_station_connect_progress(
    events: &dyn EventSink,
    event: StationConnectProgressEvent,
) {
    if events::emit(events, STATION_CONNECT_PROGRESS_EVENT, &event).is_err() {
        log::warn!("station_connect stage=emit_progress_failed");
    }
}

fn parse_error_reason_code(error: StationConnectParseError) -> &'static str {
    match error {
        StationConnectParseError::InvalidOrigin => "connect_origin_not_acceptable",
        StationConnectParseError::InvalidCode => "connect_code_invalid",
        StationConnectParseError::MissingOrigin
        | StationConnectParseError::MissingCode
        | StationConnectParseError::DuplicateQueryParameter
        | StationConnectParseError::UnexpectedQueryParameter => "connect_deep_link_invalid",
        StationConnectParseError::WrongScheme
        | StationConnectParseError::WrongHost
        | StationConnectParseError::InvalidDeepLinkUrl => "connect_deep_link_malformed",
    }
}

fn exchange_error_is_recoverable(
    error: crate::station_connect_exchange::StationConnectExchangeError,
) -> bool {
    use crate::station_connect_exchange::StationConnectExchangeError;
    !matches!(
        error,
        StationConnectExchangeError::Contract | StationConnectExchangeError::Storage
    )
}

fn install_failure_reason_is_recoverable(reason: &str) -> bool {
    reason != "connect_auth_contract"
}

pub async fn run_station_connect_exchange(
    events: &dyn EventSink,
    state: &AccountV2State,
    request: StationConnectRequest,
) {
    let origin = request.origin.clone();
    emit_station_connect_progress(
        events,
        StationConnectProgressEvent {
            phase: "connecting",
            origin: Some(origin.clone()),
            line_id: None,
            reason_code: None,
            recoverable: false,
        },
    );
    if !station_connect_exchange_enabled() {
        log::warn!(
            "station_connect stage=exchange_skipped origin={} reason=disabled",
            request.origin
        );
        emit_station_connect_progress(
            events,
            StationConnectProgressEvent {
                phase: "failed",
                origin: Some(origin),
                line_id: None,
                reason_code: Some("connect_exchange_disabled".to_owned()),
                recoverable: true,
            },
        );
        return;
    }
    log::info!(
        "station_connect stage=exchange_started origin={}",
        request.origin
    );
    match exchange_connect_code(&request.origin, &request.code).await {
        Ok(bundle) => {
            let line_id = line_id_for_station_connect_origin(&request.origin);
            match install_station_connect_session(state, &line_id, bundle) {
                Ok(()) => {
                    log::info!(
                        "station_connect stage=exchange_installed origin={} line_id={}",
                        request.origin,
                        line_id
                    );
                    match account_project_line_after_connect(state, &line_id).await {
                        Ok(projection) if projection.is_signed_in() => {
                            emit_station_connect_progress(
                                events,
                                StationConnectProgressEvent {
                                    phase: "signed_in",
                                    origin: Some(origin),
                                    line_id: Some(line_id),
                                    reason_code: None,
                                    recoverable: false,
                                },
                            );
                        }
                        Ok(projection) => {
                            log::warn!(
                                "station_connect stage=inspect_unexpected status={} reason={}",
                                projection.is_signed_in(),
                                projection.reason_code()
                            );
                            emit_station_connect_progress(
                                events,
                                StationConnectProgressEvent {
                                    phase: "failed",
                                    origin: Some(origin),
                                    line_id: Some(line_id),
                                    reason_code: Some(projection.reason_code().to_owned()),
                                    recoverable: true,
                                },
                            );
                        }
                        Err(failure) => {
                            let (reason_code, recoverable) =
                                station_connect_projection_failure_reason(failure);
                            log::warn!(
                                "station_connect stage=inspect_failed origin={} reason={}",
                                request.origin,
                                reason_code
                            );
                            emit_station_connect_progress(
                                events,
                                StationConnectProgressEvent {
                                    phase: "failed",
                                    origin: Some(origin),
                                    line_id: Some(line_id),
                                    reason_code: Some(reason_code.to_owned()),
                                    recoverable,
                                },
                            );
                        }
                    }
                }
                Err(reason) => {
                    log::warn!(
                        "station_connect stage=exchange_store_failed origin={} reason={}",
                        request.origin,
                        reason
                    );
                    emit_station_connect_progress(
                        events,
                        StationConnectProgressEvent {
                            phase: "failed",
                            origin: Some(origin),
                            line_id: None,
                            reason_code: Some(reason.to_owned()),
                            recoverable: install_failure_reason_is_recoverable(reason),
                        },
                    );
                }
            }
        }
        Err(error) => {
            log::warn!(
                "station_connect stage=exchange_failed origin={} reason={}",
                request.origin,
                error.reason_code()
            );
            emit_station_connect_progress(
                events,
                StationConnectProgressEvent {
                    phase: "failed",
                    origin: Some(origin),
                    line_id: None,
                    reason_code: Some(error.reason_code().to_owned()),
                    recoverable: exchange_error_is_recoverable(error),
                },
            );
        }
    }
}

/// 界面就绪后会要一次：把冷启动时暂存、还没问过用户的站点重发一遍。
pub fn resend_pending_confirmations(events: &dyn EventSink) {
    for origin in crate::station_trust::pending_origins() {
        emit_station_connect_progress(
            events,
            StationConnectProgressEvent {
                phase: "confirm_required",
                origin: Some(origin),
                line_id: None,
                reason_code: None,
                recoverable: true,
            },
        );
    }
}

/// 用户在确认框里的选择：`accept=true` 记住该站点并继续兑换连接码。
pub async fn station_origin_confirm(
    events: &dyn EventSink,
    state: &AccountV2State,
    origin: String,
    accept: bool,
) -> Result<(), String> {
    let canonical = connect_origin_is_acceptable(&origin)
        .ok_or_else(|| "connect_origin_not_acceptable".to_string())?;
    let pending = crate::station_trust::take(&canonical);
    if !accept {
        emit_station_connect_progress(
            events,
            StationConnectProgressEvent {
                phase: "failed",
                origin: Some(canonical),
                line_id: None,
                reason_code: Some("connect_origin_declined".to_owned()),
                recoverable: false,
            },
        );
        return Ok(());
    }
    crate::station_trust::trust(&canonical).map_err(str::to_owned)?;
    match pending {
        Some(request) => {
            run_station_connect_exchange(events, state, request).await;
            Ok(())
        }
        None => Err("connect_code_expired".to_owned()),
    }
}

/// 记住一个用户亲手输入并确认过的站点（首页「输入站点地址」入口）。
pub fn station_origin_trust(origin: String) -> Result<String, String> {
    crate::station_trust::trust(&origin).map_err(str::to_owned)
}

/// 站点连接页的网址。
///
/// 带 `auto=1` 时网页一打开就自己发连接码、拉起客户端，人不用在网页上点；
/// `manual` 时不带，网页停在按钮上等人点。Chrome、Edge 这类浏览器对「不经人点就
/// 拉起别的程序」只放行一次，之后人要是没在网页上点过东西，再来的都被悄悄拦下
/// （没有弹窗）——重试用 `manual`，那一下点击浏览器一定认。
fn connect_page_url(canonical_origin: &str, manual: bool) -> String {
    let query = if manual { "" } else { "?auto=1" };
    format!("{canonical_origin}{STATION_CONNECT_PAGE_PATH}{query}")
}

pub fn station_connect_page_open(origin: String, manual: bool) -> Result<(), String> {
    let canonical = connect_origin_is_acceptable(&origin)
        .ok_or_else(|| "connect_origin_not_acceptable".to_string())?;
    if !crate::station_trust::is_trusted(&canonical) {
        return Err("connect_origin_untrusted".to_string());
    }
    log::info!("station_connect stage=page_open manual={manual}");
    open_system_browser(&connect_page_url(&canonical, manual))
        .map_err(|_| "connect_browser_open_failed".to_string())
}

pub(crate) fn connect_code_is_valid(value: &str) -> bool {
    (CONNECT_CODE_MIN_LEN..=CONNECT_CODE_MAX_LEN).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn parse_station_connect_url(
    raw: &str,
) -> Result<StationConnectRequest, StationConnectParseError> {
    let url = Url::parse(raw).map_err(|_| StationConnectParseError::InvalidDeepLinkUrl)?;
    if url.scheme() != CONNECT_SCHEME {
        return Err(StationConnectParseError::WrongScheme);
    }
    if url.host_str() != Some(CONNECT_HOST) {
        return Err(StationConnectParseError::WrongHost);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(StationConnectParseError::InvalidDeepLinkUrl);
    }
    if url.port().is_some() {
        return Err(StationConnectParseError::InvalidDeepLinkUrl);
    }
    let path = url.path();
    if !path.is_empty() && path != "/" {
        return Err(StationConnectParseError::InvalidDeepLinkUrl);
    }
    if url.fragment().is_some() {
        return Err(StationConnectParseError::InvalidDeepLinkUrl);
    }

    let (origin_raw, code) = parse_connect_query(&url)?;
    let origin =
        connect_origin_is_acceptable(&origin_raw).ok_or(StationConnectParseError::InvalidOrigin)?;
    if !connect_code_is_valid(&code) {
        return Err(StationConnectParseError::InvalidCode);
    }
    Ok(StationConnectRequest { origin, code })
}

fn parse_connect_query(url: &Url) -> Result<(String, String), StationConnectParseError> {
    if url.query().is_none() {
        return Err(StationConnectParseError::MissingOrigin);
    }
    let mut origin: Option<String> = None;
    let mut code: Option<String> = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "origin" => {
                if origin.is_some() {
                    return Err(StationConnectParseError::DuplicateQueryParameter);
                }
                origin = Some(value.into_owned());
            }
            "code" => {
                if code.is_some() {
                    return Err(StationConnectParseError::DuplicateQueryParameter);
                }
                code = Some(value.into_owned());
            }
            _ => return Err(StationConnectParseError::UnexpectedQueryParameter),
        }
    }
    let origin = origin.ok_or(StationConnectParseError::MissingOrigin)?;
    let code = code.ok_or(StationConnectParseError::MissingCode)?;
    Ok((origin, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CODE: &str = "abcdefghijklmnopqrstuvwxyz012345";

    /// 第一次让网页自己拉起客户端；重试时停在按钮上等人点 —— Chrome、Edge 只放行
    /// 一次不经人点的拉起，带着 `auto=1` 再开多少次都是悄悄被拦。
    #[test]
    fn the_connect_page_launches_by_itself_only_when_not_a_manual_retry() {
        assert_eq!(
            connect_page_url("https://station.example", false),
            "https://station.example/desktop/connect?auto=1"
        );
        assert_eq!(
            connect_page_url("https://station.example", true),
            "https://station.example/desktop/connect"
        );
    }

    #[test]
    fn connect_code_enforces_url_safe_length_bounds() {
        assert!(connect_code_is_valid(VALID_CODE));
        assert!(!connect_code_is_valid("short"));
        let oversized = "a".repeat(CONNECT_CODE_MAX_LEN + 1);
        assert!(!connect_code_is_valid(&oversized));
        assert!(!connect_code_is_valid(&format!("{VALID_CODE}!")));
    }

    #[test]
    fn handle_connect_url_accepts_valid_and_ignores_other_schemes() {
        let raw = format!("yeschoy://connect?origin=https%3A%2F%2Fexample.com&code={VALID_CODE}");
        let outcome = handle_connect_url(&raw);
        assert!(matches!(
            outcome,
            StationConnectHandleOutcome::Accepted(StationConnectRequest {
                origin,
                code
            }) if origin == "https://example.com" && code == VALID_CODE
        ));
        assert_eq!(
            handle_connect_url("https://yeschoy.com"),
            StationConnectHandleOutcome::IgnoredNotConnectScheme
        );
        assert!(matches!(
            handle_connect_url("yeschoy://connect?code=only"),
            StationConnectHandleOutcome::Rejected(StationConnectParseError::MissingOrigin)
        ));
    }

    #[test]
    fn parse_accepts_well_formed_deep_link() {
        let raw = format!("yeschoy://connect?origin=https%3A%2F%2Fexample.com&code={VALID_CODE}");
        let parsed = parse_station_connect_url(&raw).unwrap();
        assert_eq!(parsed.origin, "https://example.com");
        assert_eq!(parsed.code, VALID_CODE);
    }

    #[test]
    fn parse_rejects_wrong_scheme_host_and_query_issues() {
        let base = format!("yeschoy://connect?origin=https%3A%2F%2Fexample.com&code={VALID_CODE}");
        assert_eq!(
            parse_station_connect_url(base.replace("yeschoy://", "http://").as_str()),
            Err(StationConnectParseError::WrongScheme)
        );
        assert_eq!(
            parse_station_connect_url(base.replace("/connect?", "/login?").as_str()),
            Err(StationConnectParseError::WrongHost)
        );
        assert_eq!(
            parse_station_connect_url(
                format!(
                    "yeschoy://connect?origin=https%3A%2F%2Fexample.com&code={VALID_CODE}&extra=1"
                )
                .as_str()
            ),
            Err(StationConnectParseError::UnexpectedQueryParameter)
        );
        assert_eq!(
            parse_station_connect_url("yeschoy://connect?code=only").unwrap_err(),
            StationConnectParseError::MissingOrigin
        );
        assert_eq!(
            parse_station_connect_url("yeschoy://connect?origin=https%3A%2F%2Fexample.com")
                .unwrap_err(),
            StationConnectParseError::MissingCode
        );
        assert_eq!(
            parse_station_connect_url(
                format!(
                    "yeschoy://connect?origin=https%3A%2F%2Fexample.com&origin=https%3A%2F%2Fexample.com&code={VALID_CODE}"
                )
                .as_str()
            ),
            Err(StationConnectParseError::DuplicateQueryParameter)
        );
    }

    #[test]
    fn parse_accepts_third_party_origin_for_exchange_binding_not_auth_allowlist() {
        let raw = format!(
            "yeschoy://connect?origin=https%3A%2F%2Fthird-party.station.example&code={VALID_CODE}"
        );
        let parsed = parse_station_connect_url(&raw).unwrap();
        assert_eq!(parsed.origin, "https://third-party.station.example");
    }

    #[test]
    fn parse_rejects_http_origin_path_and_invalid_code() {
        let http_origin =
            format!("yeschoy://connect?origin=http%3A%2F%2Fexample.com&code={VALID_CODE}");
        assert_eq!(
            parse_station_connect_url(&http_origin),
            Err(StationConnectParseError::InvalidOrigin)
        );
        let path_origin = format!(
            "yeschoy://connect?origin=https%3A%2F%2Fexample.com%2Fwallet&code={VALID_CODE}"
        );
        assert_eq!(
            parse_station_connect_url(&path_origin),
            Err(StationConnectParseError::InvalidOrigin)
        );
        let bad_code = format!(
            "yeschoy://connect?origin=https%3A%2F%2Fexample.com&code={}",
            "a".repeat(CONNECT_CODE_MAX_LEN + 1)
        );
        assert_eq!(
            parse_station_connect_url(&bad_code),
            Err(StationConnectParseError::InvalidCode)
        );
    }

    #[test]
    fn only_our_own_scheme_opens_the_client() {
        let raw = format!("yeschoy://connect?origin=https%3A%2F%2Fexample.com&code={VALID_CODE}");
        assert!(matches!(
            handle_connect_url(&raw),
            StationConnectHandleOutcome::Accepted(_)
        ));
        for other in ["yeschoys://connect?code=x", "kaifan://connect?code=x"] {
            assert_eq!(
                handle_connect_url(other),
                StationConnectHandleOutcome::IgnoredNotConnectScheme
            );
        }
    }
}
