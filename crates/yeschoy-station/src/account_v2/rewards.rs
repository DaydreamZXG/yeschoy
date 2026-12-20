//! 桌面客户端试用奖励：读取两档奖励状态、用户点击领取，以及官方发行包的挑战签名。
//!
//! 服务端契约（见 new-api `controller/desktop_rewards.go` 与 `service/desktop_rewards.go`）：
//! - bootstrap 可选宣告 `rewards_path`（如 `/api/desktop/v2/rewards`）与
//!   `reward_attestation_path`（如 `/api/desktop/v2/reward-attestations`）；
//!   老站点或未开启活动的站点不宣告或返回空列表，界面据此隐藏入口。
//! - `GET {rewards_path}` 返回两档奖励快照（`first_connect` / `first_call`）。
//! - `POST {rewards_path}/{stage}/claim` 由用户主动点击触发，绝不自动领取。
//! - 官方发行包在编译期带入 `YESCHOY_REWARD_ATTESTATION_KEY_ID` 与
//!   `YESCHOY_REWARD_ATTESTATION_SECRET`（hex）；建 Key 与领取前先向
//!   `GET {reward_attestation_path}` 取一次性 nonce，再以 HMAC-SHA256 构造
//!   `X-Desktop-Attestation: v1 k=<id> t=<unix> n=<nonce> s=<hex64>`。
//!   社区构建两项均为空串，跳过挑战签名（不发额外请求）。

use std::collections::BTreeMap;
use std::sync::Mutex;

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    data_object, fetch_bootstrap, key_session, load_stored_session, native_session_access,
    native_session_epoch, now_epoch_seconds, passing_trouble, request_is_valid,
    send_json_with_headers, worth_rereading, AccountProjectionFailure, AccountRequest,
    AccountV2State, DesktopBootstrap, ACCOUNT_PATH, TOOL_KEYS_PATH,
};

pub(super) const ATTESTATION_HEADER: &str = "X-Desktop-Attestation";
const ATTESTATION_CONTEXT: &str = "desktop-reward-attest-v1";
const ATTESTATION_PURPOSE_CREATE_KEY: &str = "create_key";
const COMPILED_ATTESTATION_KEY_ID: &str = env!("YESCHOY_REWARD_ATTESTATION_KEY_ID");
const COMPILED_ATTESTATION_SECRET: &str = env!("YESCHOY_REWARD_ATTESTATION_SECRET");

const MAX_REWARDS: usize = 8;

/// 各站点最近一次 bootstrap 宣告的挑战签名路径（同源相对路径），供建 Key 时使用。
static REWARD_ATTESTATION_PATHS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// 当前桌面会话的 `(session_id, user_id)` 缓存，用于构造挑战签名而不重复读钥匙串或 `/api/user/self`。
#[derive(Default)]
struct SessionIdentity {
    session_id: String,
    user_id: Option<i64>,
}

static SESSION_IDENTITY: Mutex<SessionIdentity> = Mutex::new(SessionIdentity {
    session_id: String::new(),
    user_id: None,
});

pub(super) fn remember_attestation_path(origin: &str, path: &str) {
    let mut map = REWARD_ATTESTATION_PATHS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if path.is_empty() {
        map.remove(origin);
    } else {
        map.insert(origin.to_owned(), path.to_owned());
    }
}

fn attestation_path_for(origin: &str) -> Option<String> {
    REWARD_ATTESTATION_PATHS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(origin)
        .cloned()
}

pub(super) fn remember_session_id(session_id: &str) {
    if session_id.is_empty() {
        return;
    }
    let mut guard = SESSION_IDENTITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.session_id != session_id {
        guard.session_id = session_id.to_owned();
        guard.user_id = None;
    }
}

pub(super) fn remember_current_user_id(user_id: i64) {
    if user_id <= 0 {
        return;
    }
    let mut guard = SESSION_IDENTITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !guard.session_id.is_empty() {
        guard.user_id = Some(user_id);
    }
}

pub(super) fn clear_session_identity() {
    let mut guard = SESSION_IDENTITY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.session_id.clear();
    guard.user_id = None;
}

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RewardStage {
    pub id: String,
    pub amount: f64,
    pub quota: i64,
    pub status: String,
    pub locked_reasons: Vec<String>,
    pub expires_at_epoch_ms: u64,
}

#[derive(Debug, Serialize, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RewardsProjection {
    pub request_id: String,
    pub available: bool,
    pub missed: bool,
    pub campaign: String,
    pub currency: String,
    pub expires_at_epoch_ms: u64,
    pub rewards: Vec<RewardStage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RewardClaimRequest {
    pub request_id: String,
    pub line_id: String,
    pub stage: String,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RewardClaimOutcome {
    pub request_id: String,
    pub status: &'static str,
    pub reason_code: &'static str,
    pub id: String,
    pub amount: f64,
    pub quota_credited: i64,
    pub quota: i64,
    pub claimed_at_epoch_ms: u64,
}

impl RewardClaimOutcome {
    fn failed(
        request_id: String,
        status: &'static str,
        reason_code: &'static str,
        id: &str,
    ) -> Self {
        Self {
            request_id,
            status,
            reason_code,
            id: id.to_owned(),
            amount: 0.0,
            quota_credited: 0,
            quota: 0,
            claimed_at_epoch_ms: 0,
        }
    }
}

fn compiled_attestation_credentials() -> Option<(u32, &'static str)> {
    let key_id = COMPILED_ATTESTATION_KEY_ID.trim().parse::<u32>().ok()?;
    let secret = COMPILED_ATTESTATION_SECRET.trim();
    if key_id == 0 || secret.len() < 32 || secret.len() > 256 || !secret.len().is_multiple_of(2) {
        return None;
    }
    Some((key_id, secret))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    let bytes = raw.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_encode_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// RFC 2104 HMAC-SHA256，复用 workspace 里的 `sha2`，不引入额外依赖。
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut padded = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let digest = Sha256::digest(key);
        padded[..32].copy_from_slice(&digest);
    } else {
        padded[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; BLOCK_SIZE];
    let mut opad = [0u8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] = padded[i] ^ 0x36;
        opad[i] = padded[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let outer_digest = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_digest);
    out
}

/// 构造 `X-Desktop-Attestation` 头值，与服务端 `ConsumeDesktopRewardAttestation` 逐字节对齐。
pub(crate) fn build_attestation_header(
    key_id: u32,
    secret_hex: &str,
    nonce: &str,
    session_id: &str,
    user_id: i64,
    timestamp: i64,
    purpose: &str,
) -> Option<String> {
    if key_id == 0
        || nonce.len() < 24
        || nonce.len() > 128
        || !nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || session_id.is_empty()
        || user_id <= 0
        || timestamp <= 0
        || purpose.is_empty()
    {
        return None;
    }
    let secret = hex_decode(secret_hex)?;
    if secret.len() < 16 || secret.len() > 128 {
        return None;
    }
    let message =
        format!("{ATTESTATION_CONTEXT}\n{nonce}\n{session_id}\n{user_id}\n{timestamp}\n{purpose}");
    let signature = hex_encode_lower(&hmac_sha256(&secret, message.as_bytes()));
    Some(format!(
        "v1 k={key_id} t={timestamp} n={nonce} s={signature}"
    ))
}

async fn resolve_session_identity(origin: &str, access_token: &str) -> Option<(String, i64)> {
    let (mut session_id, mut user_id) = {
        let guard = SESSION_IDENTITY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (guard.session_id.clone(), guard.user_id)
    };
    if session_id.is_empty() {
        let stored = load_stored_session().ok().flatten()?;
        if stored.api_key.is_some() || stored.session_id.is_empty() {
            return None;
        }
        session_id = stored.session_id;
        remember_session_id(&session_id);
        user_id = None;
    }
    if let Some(uid) = user_id {
        return Some((session_id, uid));
    }
    let url = format!("{origin}{ACCOUNT_PATH}");
    let response = send_json_with_headers(Method::GET, &url, Some(access_token), None, &[])
        .await
        .ok()?;
    if !response.status.is_success() {
        return None;
    }
    let uid = data_object(Some(&response.value))
        .and_then(|data| data.get("id"))
        .and_then(Value::as_i64)
        .filter(|&id| id > 0)?;
    remember_current_user_id(uid);
    Some((session_id, uid))
}

async fn best_effort_attestation_header(
    origin: &str,
    attestation_path: &str,
    access_token: &str,
    purpose: &str,
) -> Option<String> {
    let (key_id, secret_hex) = compiled_attestation_credentials()?;
    if attestation_path.is_empty() {
        return None;
    }
    let (session_id, user_id) = resolve_session_identity(origin, access_token).await?;
    let url = format!("{origin}{attestation_path}");
    let response =
        match send_json_with_headers(Method::GET, &url, Some(access_token), None, &[]).await {
            Ok(response) => response,
            Err(_) => {
                log::info!(
                    "account stage=reward_attestation_skipped purpose={purpose} reason=transport"
                );
                return None;
            }
        };
    if !response.status.is_success() {
        log::info!(
            "account stage=reward_attestation_skipped purpose={purpose} http={}",
            response.status.as_u16()
        );
        return None;
    }
    let nonce = data_object(Some(&response.value))
        .and_then(|data| data.get("nonce"))
        .and_then(Value::as_str)?;
    build_attestation_header(
        key_id,
        secret_hex,
        nonce,
        &session_id,
        user_id,
        now_epoch_seconds(),
        purpose,
    )
}

/// 建 Key（`POST {origin}/api/token/`）前尽力取一张 `create_key` 挑战签名。
/// 社区构建或未宣告路径的站点直接返回 `None`，不发额外请求；取签失败也不阻断建 Key。
pub(super) async fn create_key_attestation_header(url: &str, access_token: &str) -> Option<String> {
    compiled_attestation_credentials()?;
    let origin = url.strip_suffix(TOOL_KEYS_PATH)?;
    let path = attestation_path_for(origin)?;
    best_effort_attestation_header(origin, &path, access_token, ATTESTATION_PURPOSE_CREATE_KEY)
        .await
}

fn known_stage(stage: &str) -> Option<&'static str> {
    match stage {
        "first_connect" => Some("first_connect"),
        "first_call" => Some("first_call"),
        _ => None,
    }
}

fn known_status(status: &str) -> Option<&'static str> {
    match status {
        "claimable" => Some("claimable"),
        "locked" => Some("locked"),
        "claimed" => Some("claimed"),
        "expired" => Some("expired"),
        _ => None,
    }
}

fn known_locked_reason(reason: &str) -> Option<&'static str> {
    match reason {
        "identity_binding" => Some("identity_binding"),
        "desktop_key_missing" => Some("desktop_key_missing"),
        "qualifying_call_missing" => Some("qualifying_call_missing"),
        _ => None,
    }
}

fn sanitize_currency(raw: &str) -> &'static str {
    match raw {
        "CNY" => "CNY",
        "USD" => "USD",
        _ => "",
    }
}

fn non_negative_epoch_ms(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_i64)
        .filter(|&v| v >= 0)
        .map(|v| v as u64)
        .unwrap_or(0)
}

fn parse_rewards_overview(value: &Value, request_id: String) -> Option<RewardsProjection> {
    let data = data_object(Some(value))?;
    let campaign = data
        .get("campaign")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if campaign.len() > 64 {
        return None;
    }
    let currency = sanitize_currency(
        data.get("currency")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let expires_at_epoch_ms = non_negative_epoch_ms(data.get("expiresAtEpochMs"));
    let items = data.get("rewards").and_then(Value::as_array)?;
    let mut rewards = Vec::with_capacity(items.len().min(MAX_REWARDS));
    for item in items.iter().take(MAX_REWARDS) {
        let Some(id) = item.get("id").and_then(Value::as_str).and_then(known_stage) else {
            continue;
        };
        let Some(status) = item
            .get("status")
            .and_then(Value::as_str)
            .and_then(known_status)
        else {
            continue;
        };
        let Some(amount) = item
            .get("amount")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 100_000.0)
        else {
            continue;
        };
        let quota = item
            .get("quota")
            .and_then(Value::as_i64)
            .filter(|&v| v >= 0)
            .unwrap_or(0);
        let locked_reasons = item
            .get("lockedReasons")
            .and_then(Value::as_array)
            .map(|reasons| {
                let mut out = Vec::new();
                for reason in reasons {
                    if let Some(known) = reason.as_str().and_then(known_locked_reason) {
                        if !out.iter().any(|existing: &String| existing == known) {
                            out.push(known.to_owned());
                        }
                    }
                }
                out
            })
            .unwrap_or_default();
        let stage_expires = non_negative_epoch_ms(item.get("expiresAtEpochMs"));
        rewards.push(RewardStage {
            id: id.to_owned(),
            amount,
            quota,
            status: status.to_owned(),
            locked_reasons,
            expires_at_epoch_ms: stage_expires,
        });
    }
    Some(RewardsProjection {
        request_id,
        available: true,
        missed: false,
        campaign: campaign.to_owned(),
        currency: currency.to_owned(),
        expires_at_epoch_ms,
        rewards,
    })
}

fn parse_reward_claim_success(
    value: &Value,
    expected_stage: &str,
    request_id: String,
) -> Option<RewardClaimOutcome> {
    let data = data_object(Some(value))?;
    let id = data
        .get("id")
        .and_then(Value::as_str)
        .and_then(known_stage)?;
    if id != expected_stage {
        return None;
    }
    let status = data.get("status").and_then(Value::as_str)?;
    if status != "claimed" {
        return None;
    }
    let amount = data
        .get("amount")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 100_000.0)?;
    let quota_credited = data
        .get("quotaCredited")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0)?;
    let quota = data
        .get("quota")
        .and_then(Value::as_i64)
        .filter(|&v| v >= 0)?;
    let claimed_at_epoch_ms = non_negative_epoch_ms(data.get("claimedAtEpochMs"));
    Some(RewardClaimOutcome {
        request_id,
        status: "claimed",
        reason_code: "none",
        id: id.to_owned(),
        amount,
        quota_credited,
        quota,
        claimed_at_epoch_ms,
    })
}

fn sanitize_reward_error_code(status: u16, value: &Value) -> &'static str {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match code {
        "desktop_session_required" => "desktop_session_required",
        "reward_unknown" => "reward_unknown",
        "reward_identity_required" => "reward_identity_required",
        "reward_campaign_ended" => "reward_campaign_ended",
        "reward_not_claimable" => "reward_not_claimable",
        "reward_identity_taken" => "reward_identity_taken",
        "reward_attestation_missing" => "reward_attestation_missing",
        "reward_attestation_invalid" => "reward_attestation_invalid",
        "reward_attestation_not_configured" => "reward_attestation_not_configured",
        "temporarily_unavailable" => "temporarily_unavailable",
        _ if passing_trouble(status) => "temporarily_unavailable",
        _ if status == StatusCode::UNAUTHORIZED.as_u16() => "desktop_session_required",
        _ => "reward_claim_failed",
    }
}

/// 读取当前站点的桌面试用奖励状态快照。
///
/// 站点未宣告 `rewards_path`、走粘贴密钥连接或活动已关闭时返回 `available: false`
/// 或空列表；读取失败绝不影响登录与接入。
pub async fn account_rewards_read(
    state: &AccountV2State,
    request: AccountRequest,
) -> Result<RewardsProjection, String> {
    let _permit = crate::shutdown_coordinator::global()
        .admit_operation()
        .map_err(|_| "assistant_shutting_down")?;
    if !request_is_valid(&request) {
        return Err("invalid_account_request".into());
    }
    let unavailable = RewardsProjection {
        request_id: request.request_id.clone(),
        ..Default::default()
    };
    let missed = || RewardsProjection {
        request_id: request.request_id.clone(),
        missed: true,
        ..Default::default()
    };
    if key_session::origin_from_line_id(&request.line_id).is_some() {
        return Ok(unavailable);
    }
    let bootstrap = match fetch_bootstrap(&request.line_id).await {
        Ok(bootstrap) => bootstrap,
        Err(AccountProjectionFailure::Transport(failure)) if worth_rereading(&failure) => {
            return Ok(missed());
        }
        Err(_) => return Ok(unavailable),
    };
    if bootstrap.rewards_path.is_empty() {
        return Ok(unavailable);
    }
    let Ok(epoch) = native_session_epoch(state) else {
        return Ok(unavailable);
    };
    let Ok((origin, access_token)) = native_session_access(state, &request.line_id, epoch).await
    else {
        return Ok(unavailable);
    };
    fetch_rewards_at(
        &origin,
        &bootstrap.rewards_path,
        &access_token,
        request.request_id,
    )
    .await
}

async fn fetch_rewards_at(
    origin: &str,
    rewards_path: &str,
    access_token: &str,
    request_id: String,
) -> Result<RewardsProjection, String> {
    let unavailable = RewardsProjection {
        request_id: request_id.clone(),
        ..Default::default()
    };
    let missed = || RewardsProjection {
        request_id: request_id.clone(),
        missed: true,
        ..Default::default()
    };
    let url = format!("{origin}{rewards_path}");
    let response =
        match send_json_with_headers(Method::GET, &url, Some(access_token), None, &[]).await {
            Ok(response) => response,
            Err(failure) if worth_rereading(&failure) => return Ok(missed()),
            Err(_) => return Ok(unavailable),
        };
    if !response.status.is_success() {
        log::info!(
            "account stage=rewards_unavailable http={}",
            response.status.as_u16()
        );
        return Ok(if passing_trouble(response.status.as_u16()) {
            missed()
        } else {
            unavailable
        });
    }
    Ok(parse_rewards_overview(&response.value, request_id).unwrap_or(unavailable))
}

/// 领取一档桌面试用奖励。由用户明确点击触发；官方包在发送前附带一次性挑战签名。
pub async fn account_reward_claim(
    state: &AccountV2State,
    request: RewardClaimRequest,
) -> Result<RewardClaimOutcome, String> {
    let _permit = crate::shutdown_coordinator::global()
        .admit_operation()
        .map_err(|_| "assistant_shutting_down")?;
    let account = AccountRequest {
        request_id: request.request_id.clone(),
        line_id: request.line_id.clone(),
    };
    let Some(stage) = known_stage(&request.stage) else {
        return Err("invalid_account_request".into());
    };
    if !request_is_valid(&account) {
        return Err("invalid_account_request".into());
    }
    if key_session::origin_from_line_id(&request.line_id).is_some() {
        return Ok(RewardClaimOutcome::failed(
            request.request_id,
            "rejected",
            "desktop_session_required",
            stage,
        ));
    }
    let bootstrap: DesktopBootstrap = match fetch_bootstrap(&request.line_id).await {
        Ok(bootstrap) => bootstrap,
        Err(AccountProjectionFailure::Transport(_)) => {
            return Ok(RewardClaimOutcome::failed(
                request.request_id,
                "unavailable",
                "temporarily_unavailable",
                stage,
            ));
        }
        Err(_) => {
            return Ok(RewardClaimOutcome::failed(
                request.request_id,
                "unavailable",
                "reward_unavailable",
                stage,
            ));
        }
    };
    if bootstrap.rewards_path.is_empty() {
        return Ok(RewardClaimOutcome::failed(
            request.request_id,
            "unavailable",
            "reward_unavailable",
            stage,
        ));
    }
    let Ok(epoch) = native_session_epoch(state) else {
        return Ok(RewardClaimOutcome::failed(
            request.request_id,
            "rejected",
            "desktop_session_required",
            stage,
        ));
    };
    let Ok((origin, access_token)) = native_session_access(state, &request.line_id, epoch).await
    else {
        return Ok(RewardClaimOutcome::failed(
            request.request_id,
            "rejected",
            "desktop_session_required",
            stage,
        ));
    };
    let purpose = format!("claim:{stage}");
    let attestation = best_effort_attestation_header(
        &origin,
        &bootstrap.reward_attestation_path,
        &access_token,
        &purpose,
    )
    .await;
    claim_reward_at(
        &origin,
        &bootstrap.rewards_path,
        &access_token,
        stage,
        attestation.as_deref(),
        request.request_id,
    )
    .await
}

async fn claim_reward_at(
    origin: &str,
    rewards_path: &str,
    access_token: &str,
    stage: &'static str,
    attestation: Option<&str>,
    request_id: String,
) -> Result<RewardClaimOutcome, String> {
    let base = rewards_path.trim_end_matches('/');
    let url = format!("{origin}{base}/{stage}/claim");
    let headers: Vec<(&str, &str)> = attestation
        .map(|value| vec![(ATTESTATION_HEADER, value)])
        .unwrap_or_default();
    let response = match send_json_with_headers(
        Method::POST,
        &url,
        Some(access_token),
        None,
        &headers,
    )
    .await
    {
        Ok(response) => response,
        Err(_) => {
            log::info!("account stage=reward_claim_failed stage={stage} reason=transport");
            return Ok(RewardClaimOutcome::failed(
                request_id,
                "unavailable",
                "temporarily_unavailable",
                stage,
            ));
        }
    };
    let status = response.status.as_u16();
    if response.status.is_success() {
        if let Some(outcome) =
            parse_reward_claim_success(&response.value, stage, request_id.clone())
        {
            log::info!("account stage=reward_claimed stage={stage}");
            return Ok(outcome);
        }
        log::warn!("account stage=reward_claim_invalid_response stage={stage}");
        return Ok(RewardClaimOutcome::failed(
            request_id,
            "unavailable",
            "temporarily_unavailable",
            stage,
        ));
    }
    let code = sanitize_reward_error_code(status, &response.value);
    let outcome_status = if passing_trouble(status) {
        "unavailable"
    } else {
        "rejected"
    };
    log::info!("account stage=reward_claim_rejected stage={stage} http={status} code={code}");
    Ok(RewardClaimOutcome::failed(
        request_id,
        outcome_status,
        code,
        stage,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode as AxumStatus},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex as StdMutex};

    #[test]
    fn hmac_sha256_matches_rfc4231_vectors() {
        // RFC 4231 Test Case 1
        let key1 = [0x0bu8; 20];
        let digest1 = hex_encode_lower(&hmac_sha256(&key1, b"Hi There"));
        assert_eq!(
            digest1,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );

        // RFC 4231 Test Case 2
        let digest2 = hex_encode_lower(&hmac_sha256(b"Jefe", b"what do ya want for nothing?"));
        assert_eq!(
            digest2,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        // RFC 4231 Test Case 6 (> 64-byte key hashed first)
        let key6 = [0xaau8; 131];
        let digest6 = hex_encode_lower(&hmac_sha256(
            &key6,
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        ));
        assert_eq!(
            digest6,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn attestation_header_matches_server_format_and_rejects_bad_inputs() {
        let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let nonce = "abcdef0123456789abcdef0123456789";
        let header = build_attestation_header(
            2,
            secret,
            nonce,
            "sess-42",
            1001,
            1_760_000_000,
            "claim:first_connect",
        )
        .expect("valid header");
        let parts: Vec<&str> = header.split_whitespace().collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0], "v1");
        assert_eq!(parts[1], "k=2");
        assert_eq!(parts[2], "t=1760000000");
        assert_eq!(parts[3], format!("n={nonce}"));
        let sig = parts[4].strip_prefix("s=").expect("s=");
        assert_eq!(sig.len(), 64);
        assert!(sig.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

        // 显式核对完整载荷签名：确保客户端与 Go 端完全一致。
        let expected_sig = hex_encode_lower(&hmac_sha256(
            &hex_decode(secret).unwrap(),
            b"desktop-reward-attest-v1\nabcdef0123456789abcdef0123456789\nsess-42\n1001\n1760000000\nclaim:first_connect",
        ));
        assert_eq!(sig, expected_sig);

        // 非法参数一律拒绝。
        assert!(build_attestation_header(0, secret, nonce, "s", 1, 1, "create_key").is_none());
        assert!(build_attestation_header(1, "deadbeef", nonce, "s", 1, 1, "create_key").is_none());
        assert!(build_attestation_header(1, secret, "short", "s", 1, 1, "create_key").is_none());
        assert!(build_attestation_header(1, secret, nonce, "", 1, 1, "create_key").is_none());
        assert!(build_attestation_header(1, secret, nonce, "s", 0, 1, "create_key").is_none());
        assert!(build_attestation_header(1, secret, nonce, "s", 1, 0, "create_key").is_none());
        assert!(build_attestation_header(1, secret, nonce, "s", 1, 1, "").is_none());
    }

    #[test]
    fn parse_rewards_overview_keeps_known_stages_and_drops_unknown_values() {
        let payload = json!({
            "success": true,
            "data": {
                "campaign": "desktop_trial_v1",
                "currency": "CNY",
                "expiresAtEpochMs": 1_900_000_000_000u64,
                "rewards": [
                    {
                        "id": "first_connect",
                        "amount": 1,
                        "quota": 500000,
                        "status": "claimable",
                        "expiresAtEpochMs": 1_900_000_000_000u64
                    },
                    {
                        "id": "first_call",
                        "amount": 2,
                        "quota": 1000000,
                        "status": "locked",
                        "lockedReasons": ["qualifying_call_missing", "identity_binding", "unknown_reason", "identity_binding"],
                        "expiresAtEpochMs": 1_900_000_000_000u64
                    },
                    {
                        "id": "unrecognized_stage",
                        "amount": 99,
                        "quota": 99,
                        "status": "claimable"
                    }
                ]
            }
        });
        let parsed = parse_rewards_overview(&payload, "req-1".into()).expect("parsed");
        assert!(parsed.available);
        assert!(!parsed.missed);
        assert_eq!(parsed.campaign, "desktop_trial_v1");
        assert_eq!(parsed.currency, "CNY");
        assert_eq!(parsed.rewards.len(), 2);
        assert_eq!(parsed.rewards[0].id, "first_connect");
        assert_eq!(parsed.rewards[0].status, "claimable");
        assert_eq!(parsed.rewards[0].amount, 1.0);
        assert_eq!(parsed.rewards[1].id, "first_call");
        assert_eq!(
            parsed.rewards[1].locked_reasons,
            vec!["qualifying_call_missing", "identity_binding"]
        );

        // 活动关闭时返回空数组但 available=true，前端据此隐藏入口而不报错。
        let disabled = json!({
            "success": true,
            "data": {
                "campaign": "desktop_trial_v1",
                "currency": "CNY",
                "expiresAtEpochMs": 0,
                "rewards": []
            }
        });
        let parsed_disabled = parse_rewards_overview(&disabled, "req-2".into()).expect("disabled");
        assert!(parsed_disabled.available);
        assert!(parsed_disabled.rewards.is_empty());

        assert!(parse_rewards_overview(&json!({"success": false}), "req-3".into()).is_none());
    }

    #[test]
    fn sanitize_reward_error_code_maps_known_and_drops_untrusted_strings() {
        assert_eq!(
            sanitize_reward_error_code(403, &json!({"code": "reward_identity_required"})),
            "reward_identity_required"
        );
        assert_eq!(
            sanitize_reward_error_code(409, &json!({"code": "reward_identity_taken"})),
            "reward_identity_taken"
        );
        assert_eq!(
            sanitize_reward_error_code(410, &json!({"code": "reward_campaign_ended"})),
            "reward_campaign_ended"
        );
        assert_eq!(
            sanitize_reward_error_code(400, &json!({"code": "SQL syntax error: leak"})),
            "reward_claim_failed"
        );
        assert_eq!(
            sanitize_reward_error_code(503, &json!({"code": "unexpected"})),
            "temporarily_unavailable"
        );
    }

    type HeaderLog = Arc<StdMutex<Vec<(String, Option<String>)>>>;

    #[test]
    fn bootstrap_reward_paths_accept_same_origin_and_drop_off_origin() {
        assert_eq!(
            super::super::relative_api_path("/api/desktop/v2/rewards").as_deref(),
            Some("/api/desktop/v2/rewards")
        );
        assert_eq!(
            super::super::relative_api_path("/api/desktop/v2/reward-attestations").as_deref(),
            Some("/api/desktop/v2/reward-attestations")
        );
        assert!(
            super::super::relative_api_path("https://evil.example/api/desktop/v2/rewards")
                .is_none()
        );
        assert!(super::super::relative_api_path("//evil.example/rewards").is_none());
        assert!(super::super::relative_api_path("/api/../admin").is_none());
    }

    #[tokio::test]
    async fn fetch_and_claim_rewards_round_trip_against_local_server() {
        let seen_headers: HeaderLog = Arc::new(StdMutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/api/desktop/v2/rewards",
                get(|headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer token-123")
                    );
                    Json(json!({
                        "success": true,
                        "data": {
                            "campaign": "desktop_trial_v1",
                            "currency": "CNY",
                            "expiresAtEpochMs": 0,
                            "rewards": [{
                                "id": "first_connect",
                                "amount": 1,
                                "quota": 500000,
                                "status": "claimable",
                                "expiresAtEpochMs": 0
                            }]
                        }
                    }))
                }),
            )
            .route(
                "/api/desktop/v2/rewards/first_connect/claim",
                post(
                    |State(log): State<HeaderLog>, headers: HeaderMap| async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        let attest = headers
                            .get(ATTESTATION_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        log.lock().unwrap().push((auth, attest));
                        (
                            AxumStatus::OK,
                            Json(json!({
                                "success": true,
                                "data": {
                                    "id": "first_connect",
                                    "status": "claimed",
                                    "amount": 1,
                                    "quotaCredited": 500000,
                                    "quota": 1500000,
                                    "claimedAtEpochMs": 1_760_000_000_000u64
                                }
                            })),
                        )
                    },
                ),
            )
            .route(
                "/api/desktop/v2/rewards/first_call/claim",
                post(|| async {
                    (
                        AxumStatus::FORBIDDEN,
                        Json(json!({
                            "success": false,
                            "code": "reward_identity_required"
                        })),
                    )
                }),
            )
            .with_state(Arc::clone(&seen_headers));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let origin = format!("http://{addr}");

        // Note: send_json_with_headers uses the production client (https_only).
        // Verify HTTP round-trip directly with a local no_proxy client using our exact parsers
        // and header construction so we never touch the network or weaken https_only.
        let local = reqwest::Client::builder().no_proxy().build().unwrap();
        let overview_resp: Value = local
            .get(format!("{origin}/api/desktop/v2/rewards"))
            .header("Authorization", "Bearer token-123")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let overview = parse_rewards_overview(&overview_resp, "req-1".into()).unwrap();
        assert_eq!(overview.rewards.len(), 1);
        assert_eq!(overview.rewards[0].status, "claimable");

        let header = build_attestation_header(
            1,
            "0123456789abcdef0123456789abcdef",
            "nonce_0123456789abcdef0123456789",
            "sess-1",
            7,
            1_760_000_000,
            "claim:first_connect",
        )
        .unwrap();
        let claim_resp = local
            .post(format!(
                "{origin}/api/desktop/v2/rewards/first_connect/claim"
            ))
            .header("Authorization", "Bearer token-123")
            .header(ATTESTATION_HEADER, &header)
            .send()
            .await
            .unwrap();
        assert_eq!(claim_resp.status(), StatusCode::OK);
        let claim_json: Value = claim_resp.json().await.unwrap();
        let outcome =
            parse_reward_claim_success(&claim_json, "first_connect", "req-2".into()).unwrap();
        assert_eq!(outcome.status, "claimed");
        assert_eq!(outcome.quota_credited, 500_000);
        assert_eq!(outcome.quota, 1_500_000);

        {
            let recorded = seen_headers.lock().unwrap();
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].0, "Bearer token-123");
            assert_eq!(recorded[0].1.as_deref(), Some(header.as_str()));
        }

        let rejected_resp = local
            .post(format!("{origin}/api/desktop/v2/rewards/first_call/claim"))
            .header("Authorization", "Bearer token-123")
            .send()
            .await
            .unwrap();
        let rejected_status = rejected_resp.status().as_u16();
        let rejected_json: Value = rejected_resp.json().await.unwrap();
        assert_eq!(
            sanitize_reward_error_code(rejected_status, &rejected_json),
            "reward_identity_required"
        );

        server.abort();
    }
}
