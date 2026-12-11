//! Station deep-link connect protocol (`yeschoy://connect`) — parse, validation,
//! OS/runtime delivery, and HTTPS code exchange (T3).
//! This module is intentionally separate from the compile-time authorization-page
//! allowlist in `account_v2` / `oauth_pkce`.

use reqwest::Url;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Listener, Manager, Runtime};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::account_v2::{
    account_project_line_after_connect, install_station_connect_session,
    line_id_for_station_connect_origin, open_system_browser,
    station_connect_projection_failure_reason, AccountV2State,
};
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
pub(crate) struct StationConnectRequest {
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

fn deliver_connect_urls<R: Runtime, S: AsRef<str>>(app: &AppHandle<R>, urls: &[S]) {
    // 窗口在轻量后台里被释放了的话先建回来：要用户在界面里点「信任并继续」。
    // 新界面挂载后会发 station-trust-sync，把这里暂存的站点再要一遍。
    if !urls.is_empty() {
        crate::restore_released_window(app);
    }
    for url in urls {
        match handle_connect_url(url.as_ref()) {
            StationConnectHandleOutcome::Accepted(request) => {
                if crate::station_trust::is_trusted(&request.origin) {
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        run_station_connect_exchange(&app, request).await;
                    });
                } else {
                    // 第一次见到的站点：先问用户，不静默兑换连接码。
                    log::info!(
                        "station_connect stage=confirm_required origin={}",
                        request.origin
                    );
                    let origin = request.origin.clone();
                    crate::station_trust::hold(request);
                    emit_station_connect_progress(
                        app,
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
                    app,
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

pub(crate) fn emit_station_connect_progress<R: Runtime>(
    app: &AppHandle<R>,
    event: StationConnectProgressEvent,
) {
    if let Err(error) = app.emit(STATION_CONNECT_PROGRESS_EVENT, event) {
        log::warn!("station_connect stage=emit_progress_failed error={error}");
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

async fn run_station_connect_exchange<R: Runtime>(
    app: &AppHandle<R>,
    request: StationConnectRequest,
) {
    let origin = request.origin.clone();
    emit_station_connect_progress(
        app,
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
            app,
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
    let state = app.state::<AccountV2State>();
    match exchange_connect_code(&request.origin, &request.code).await {
        Ok(bundle) => {
            let line_id = line_id_for_station_connect_origin(&request.origin);
            match install_station_connect_session(&state, &line_id, bundle) {
                Ok(()) => {
                    log::info!(
                        "station_connect stage=exchange_installed origin={} line_id={}",
                        request.origin,
                        line_id
                    );
                    match account_project_line_after_connect(&state, &line_id).await {
                        Ok(projection) if projection.is_signed_in() => {
                            emit_station_connect_progress(
                                app,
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
                                app,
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
                                app,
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
                        app,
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
                app,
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

/// Wire `tauri-plugin-deep-link` and drain any URLs already captured at startup.
pub(crate) fn wire_station_connect_deep_link<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<(), tauri_plugin_deep_link::Error> {
    // 界面就绪后会发这个事件：把冷启动时暂存、还没问过用户的站点重发一遍。
    let app_for_sync = app.clone();
    app.listen("yeschoy://station-trust-sync", move |_| {
        for origin in crate::station_trust::pending_origins() {
            emit_station_connect_progress(
                &app_for_sync,
                StationConnectProgressEvent {
                    phase: "confirm_required",
                    origin: Some(origin),
                    line_id: None,
                    reason_code: None,
                    recoverable: true,
                },
            );
        }
    });
    let app_for_events = app.clone();
    app.deep_link().on_open_url(move |event| {
        let urls = event
            .urls()
            .into_iter()
            .map(|url| url.to_string())
            .collect::<Vec<_>>();
        deliver_connect_urls(&app_for_events, &urls);
    });

    if let Some(urls) = app.deep_link().get_current()? {
        let urls = urls
            .into_iter()
            .map(|url| url.to_string())
            .collect::<Vec<_>>();
        deliver_connect_urls(app, &urls);
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if let Err(error) = app.deep_link().register_all() {
        log::warn!("station_connect stage=register_all_failed error={error}");
    }

    Ok(())
}

/// 用户在确认框里的选择：`accept=true` 记住该站点并继续兑换连接码。
#[tauri::command]
pub async fn station_connect_confirm_origin_v1(
    app: AppHandle,
    origin: String,
    accept: bool,
) -> Result<(), String> {
    let canonical = connect_origin_is_acceptable(&origin)
        .ok_or_else(|| "connect_origin_not_acceptable".to_string())?;
    let pending = crate::station_trust::take(&canonical);
    if !accept {
        emit_station_connect_progress(
            &app,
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
            run_station_connect_exchange(&app, request).await;
            Ok(())
        }
        None => Err("connect_code_expired".to_owned()),
    }
}

/// 记住一个用户亲手输入并确认过的站点（首页「输入站点地址」入口）。
#[tauri::command]
pub fn station_trust_origin_v1(origin: String) -> Result<String, String> {
    crate::station_trust::trust(&origin).map_err(str::to_owned)
}

#[tauri::command]
pub fn station_trust_state_v1() -> serde_json::Value {
    serde_json::json!({
        "trusted": crate::station_trust::list(),
        "builtin": crate::station_trust::BUILTIN_TRUSTED,
        "pending": crate::station_trust::pending_origins(),
    })
}

#[tauri::command]
pub fn station_trust_forget_v1(origin: String) {
    crate::station_trust::forget(&origin);
}

#[tauri::command]
pub fn station_connect_open_connect_page_v1(origin: String) -> Result<(), String> {
    let canonical = connect_origin_is_acceptable(&origin)
        .ok_or_else(|| "connect_origin_not_acceptable".to_string())?;
    if !crate::station_trust::is_trusted(&canonical) {
        return Err("connect_origin_untrusted".to_string());
    }
    let url = format!("{}{}?auto=1", canonical, STATION_CONNECT_PAGE_PATH);
    open_system_browser(&url).map_err(|_| "connect_browser_open_failed".to_string())
}

/// 不给连的站点：名单上的域名和它下面的所有子域。连接、信任、探测、读已存的
/// 接入都从 `connect_origin_is_acceptable` 过，所以拦在这一处就全拦住了。
///
/// OpenDesign 以应用的名义做中转站，客户端不接它。
const REFUSED_STATION_HOSTS: &[&str] = &["open-design.ai"];

pub(crate) fn station_host_is_refused(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    REFUSED_STATION_HOSTS.iter().any(|refused| {
        host == *refused
            || host
                .strip_suffix(refused)
                .is_some_and(|rest| rest.ends_with('.'))
    })
}

/// Returns the canonical HTTPS origin when `raw` is acceptable for connect exchange.
///
/// This is **not** the compile-time authorization-page allowlist; third-party
/// HTTPS origins are allowed when they pass structural checks.
pub(crate) fn connect_origin_is_acceptable(raw: &str) -> Option<String> {
    let Ok(url) = Url::parse(raw) else {
        return None;
    };
    if !origin_url_structure_is_valid(&url) {
        return None;
    }
    let host = url.host_str()?;
    if host_is_literal_ip(host) || station_host_is_refused(host) {
        return None;
    }
    let canonical = canonical_https_origin_from_host(host);
    if raw != canonical && raw != format!("{canonical}/") {
        return None;
    }
    Some(canonical)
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

fn origin_url_structure_is_valid(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "/" | "")
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| !host.is_empty())
}

fn canonical_https_origin_from_host(host: &str) -> String {
    format!("https://{}", host.to_ascii_lowercase())
}

fn host_is_literal_ip(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<std::net::Ipv4Addr>().is_ok() || bare.parse::<std::net::Ipv6Addr>().is_ok()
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

    #[test]
    fn connect_origin_accepts_third_party_https_canonical() {
        assert_eq!(
            connect_origin_is_acceptable("https://example.com"),
            Some("https://example.com".to_owned())
        );
        assert_eq!(
            connect_origin_is_acceptable("https://ai.yeschoy.io"),
            Some("https://ai.yeschoy.io".to_owned())
        );
    }

    #[test]
    fn connect_origin_refuses_the_listed_station_and_its_subdomains() {
        for refused in [
            "https://open-design.ai",
            "https://open-design.ai/",
            "https://api.open-design.ai",
            "https://amr-api.open-design.ai",
            "https://go.open-design.ai",
            "https://a.b.open-design.ai",
            "https://OPEN-DESIGN.AI",
            "https://open-design.ai.",
        ] {
            assert_eq!(connect_origin_is_acceptable(refused), None, "{refused}");
        }
        assert!(station_host_is_refused("Api.Open-Design.AI."));
        // 只是名字里带着这几个字的别家站点照常能连。
        for other in [
            "https://not-open-design.ai",
            "https://open-design.ai.example.com",
            "https://opendesign.ai",
            "https://open-design.com",
        ] {
            assert_eq!(
                connect_origin_is_acceptable(other).as_deref(),
                Some(other),
                "{other}"
            );
        }
    }

    #[test]
    fn connect_origin_rejects_non_canonical_and_malicious_shapes() {
        for rejected in [
            "http://example.com",
            "https://example.com/path",
            "https://example.com?x=1",
            "https://example.com#frag",
            "https://user:pass@example.com",
            "https://example.com:443",
            "https://127.0.0.1",
            "https://[::1]",
            "https://EXAMPLE.COM",
            "not-a-url",
        ] {
            assert!(
                connect_origin_is_acceptable(rejected).is_none(),
                "expected reject: {rejected}"
            );
        }
    }

    #[test]
    fn connect_origin_is_independent_of_authorization_page_allowlist() {
        assert!(connect_origin_is_acceptable("https://third-party.example").is_some());
        // Lookalike hostnames are structurally valid; device-code allowlist rejects
        // these, but connect exchange binds code to the declared origin instead.
        assert!(connect_origin_is_acceptable("https://yeschoy.com.evil.invalid").is_some());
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
