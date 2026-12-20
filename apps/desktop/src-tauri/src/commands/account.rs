//! 站点账户：会话、授权、余额钱包、公告、粘贴密钥登录。

use tauri::State;

use crate::account_v2::{
    self, key_session::KeyConnectRequest, AccountProjection, AccountRequest,
    AccountSessionSnapshot, AccountV2State, AnnouncementActionRequest, AnnouncementsProjection,
    RewardClaimOutcome, RewardClaimRequest, RewardsProjection,
};

#[tauri::command]
pub(crate) fn account_session_read() -> AccountSessionSnapshot {
    account_v2::account_session_read()
}

#[tauri::command]
pub(crate) async fn account_inspect(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AccountProjection, String> {
    account_v2::account_inspect(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_key_connect(
    state: State<'_, AccountV2State>,
    request: KeyConnectRequest,
) -> Result<AccountProjection, String> {
    account_v2::key_session::account_key_connect(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_authorization_begin(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AccountProjection, String> {
    account_v2::account_authorization_begin(&state, request).await
}

#[tauri::command]
pub(crate) fn account_authorization_open(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AccountProjection, String> {
    account_v2::account_authorization_open(&state, request)
}

#[tauri::command]
pub(crate) async fn account_authorization_poll(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AccountProjection, String> {
    account_v2::account_authorization_poll(&state, request).await
}

#[tauri::command]
pub(crate) fn account_authorization_cancel(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AccountProjection, String> {
    account_v2::account_authorization_cancel(&state, request)
}

#[tauri::command]
pub(crate) async fn account_logout(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AccountProjection, String> {
    account_v2::account_logout(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_wallet_open(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<(), String> {
    account_v2::account_wallet_open(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_announcements_read(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<AnnouncementsProjection, String> {
    account_v2::account_announcements_read(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_announcement_follow(
    state: State<'_, AccountV2State>,
    request: AnnouncementActionRequest,
) -> Result<(), String> {
    account_v2::account_announcement_follow(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_rewards_read(
    state: State<'_, AccountV2State>,
    request: AccountRequest,
) -> Result<RewardsProjection, String> {
    account_v2::account_rewards_read(&state, request).await
}

#[tauri::command]
pub(crate) async fn account_reward_claim(
    state: State<'_, AccountV2State>,
    request: RewardClaimRequest,
) -> Result<RewardClaimOutcome, String> {
    account_v2::account_reward_claim(&state, request).await
}
