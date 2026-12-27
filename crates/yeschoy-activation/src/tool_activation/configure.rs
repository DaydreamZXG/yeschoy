//! 接入一个应用：`activation_configure` 的事务本体。
//!
//! `attempt` 从上往下读就是接入的顺序，每一段是一个具名函数：
//!
//! 1. 准入：排队、拿锁（`attempt` 开头），确认应用和 claude.ai 登录态的状态
//!    （`check_application`），先把上一次没做完的接入还原掉（`finish_interrupted`）。
//! 2. 鉴权（`authenticate`）：拿站点会话、检查型号、记下钥匙串里原来的凭据。
//! 3. 暂存（`stage`，由 `stage_or_discard` 包着）：铸令牌、准备设置、记 pending 日志、
//!    接管登录态和 Codex 历史。做过的事边做边记进 `Footprint`；这一段任何一步停下，
//!    都由 `Footprint::discard` 一处收回。
//! 4. 提交（`publish`）：发布凭据、写文件。从这里起没有取消点，失败只能显式还原，
//!    不能指望 Drop。4 到 6 都在 `settle` 里。
//! 5. 生效（`apply`）：起本机转发、按需重开桌面应用、把日志转为完成。失败走
//!    `roll_back`：先还原文件、凭据、登录态和转发，再走和 `discard` 同一个收尾
//!    `Footprint::release`。
//! 6. 交付（`deliver`）：打开应用，后台退掉被替换的旧令牌。
//!
//! 收回时日志永远最后撤：撤到一半掉电或出错，pending 日志还在，下一次接入会先处理它
//! （`finish_interrupted`），用户也还能点「还原」重试。

use super::*;
use crate::{
    account_v2::NativeSessionEpoch, app_installation::AppInstallationState,
    codex_history_takeover::Takeover,
};

/// 一步的结果。停下时只带原因，到 `run` 才拼成给界面的投影。
pub(super) type Step<T> = Result<T, Refusal>;

/// 接入停在某一步时给界面的答复。
///
/// 各步只带原因码，最后才拼投影：投影是个大结构，`?` 一路搬它不划算，
/// 也没必要让每一步都知道请求长什么样。
#[derive(Debug)]
pub(super) enum Refusal {
    Failed(ActivationFailure),
    /// 要用户先处理：桌面应用还开着，或者 claude.ai 的登录态要挪得先问过。
    NeedsUser(&'static str),
    /// 默认型号所在的分组铸不出密钥。点名是谁，界面据此给出「移除它」的出路。
    Blocked {
        reason: &'static str,
        skipped: Vec<SkippedBinding>,
    },
}

impl Refusal {
    fn projection(self, request: &ToolActivationRequest) -> ToolActivationProjection {
        match self {
            Self::Failed(failure) => failure.projection(request),
            Self::NeedsUser(reason) => {
                ToolActivationProjection::new(request, "application_running", reason)
            }
            Self::Blocked { reason, skipped } => {
                ToolActivationProjection::new(request, "server_unavailable", reason)
                    .with_skipped(skipped)
            }
        }
    }
}

impl From<ActivationFailure> for Refusal {
    fn from(failure: ActivationFailure) -> Self {
        Self::Failed(failure)
    }
}

impl From<AdapterFailure> for Refusal {
    fn from(failure: AdapterFailure) -> Self {
        Self::Failed(ActivationFailure::Adapter(failure))
    }
}

pub(super) fn failed(reason: &'static str) -> Refusal {
    Refusal::Failed(ActivationFailure::ConfigurationFailed(reason))
}

/// 被取消时报哪一种：用户点了取消，还是助手正在退出。
fn cancel_reason(cancellation: &ActivationCancellation) -> &'static str {
    if cancellation.is_requested() {
        "activation_cancelled"
    } else {
        "assistant_shutting_down"
    }
}

/// 排障时间线：只记录阶段与耗时，不记录请求内容、密钥或路径。
fn log_stage(request: &ToolActivationRequest, started: std::time::Instant, name: &str) {
    log::info!(
        "activation stage={} tool={} restart={} elapsed_ms={}",
        name,
        request.tool_id,
        request.restart_running_app,
        started.elapsed().as_millis()
    );
}

/// 每一步都要用的东西：请求、取消信号、进度事件和排障时间线。
struct Context<'a> {
    /// 发进度事件用。生产里一定有；测试不看进度，传 `None`。
    events: Option<&'a dyn EventSink>,
    request: &'a ToolActivationRequest,
    tool: ToolId,
    account: &'a AccountV2State,
    runtimes: Runtimes<'a>,
    cancellation: &'a ActivationCancellation,
    permit: shutdown_coordinator::OperationPermit,
    started: std::time::Instant,
    /// 测试把「用户主目录」指到临时目录，不去碰开发机真实的 HOME。
    #[cfg(test)]
    home_override: Option<PathBuf>,
}

impl<'a> Context<'a> {
    fn enter(
        events: &'a dyn EventSink,
        request: &'a ToolActivationRequest,
        tool: ToolId,
        cancellation: &'a ActivationCancellation,
        account: &'a AccountV2State,
        runtimes: Runtimes<'a>,
    ) -> Step<Self> {
        emit_activation_progress(events, request, "queued", 0);
        let started = std::time::Instant::now();
        log_stage(request, started, "enter");
        let permit = shutdown_coordinator::global()
            .admit_operation()
            .map_err(|_| failed(cancel_reason(cancellation)))?;
        Ok(Self {
            events: Some(events),
            request,
            tool,
            account,
            runtimes,
            cancellation,
            permit,
            started,
            #[cfg(test)]
            home_override: None,
        })
    }

    fn is_cancelled(&self) -> bool {
        self.permit.is_cancelled() || self.cancellation.is_requested()
    }

    fn cancelled(&self) -> Refusal {
        failed(cancel_reason(self.cancellation))
    }

    fn check_cancelled(&self) -> Step<()> {
        if self.is_cancelled() {
            Err(self.cancelled())
        } else {
            Ok(())
        }
    }

    /// 动账户之前的检查点：取消了，或者中途换了账户，就停下。
    fn proceed(&self, epoch: NativeSessionEpoch) -> Step<()> {
        self.check_cancelled()?;
        ensure_session_epoch(self.account, epoch).map_err(|_| failed("account_changed"))
    }

    /// 等一个可能要很久的步骤；助手开始退出就不再等。
    async fn bounded<F: std::future::Future>(&self, step: F) -> Step<F::Output> {
        self.permit
            .cancel_safe(step)
            .await
            .map_err(|_| self.cancelled())
    }

    fn progress(&self, stage: &'static str, completed_steps: u8) {
        if let Some(events) = self.events {
            emit_activation_progress(events, self.request, stage, completed_steps);
        }
    }

    /// 用户主目录。接入里所有要主目录的地方都从这里取，测试才能指到临时目录。
    fn home(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(home) = &self.home_override {
            return Some(home.clone());
        }
        crate::platform::user_home()
    }

    fn mark(&self, name: &str) {
        log_stage(self.request, self.started, name);
    }
}

pub(super) async fn run(
    events: &dyn EventSink,
    request: &ToolActivationRequest,
    tool: ToolId,
    cancellation: &ActivationCancellation,
    account: &AccountV2State,
    installations: &AppInstallationState,
    runtimes: Runtimes<'_>,
) -> ToolActivationProjection {
    let outcome = match Context::enter(events, request, tool, cancellation, account, runtimes) {
        Ok(ctx) => attempt(&ctx, installations).await,
        Err(refused) => Err(refused),
    };
    outcome.unwrap_or_else(|refused| refused.projection(request))
}

/// 停在哪一步就从哪一步返回 `Err`；走到底的（包括提交后失败、已经还原的）返回 `Ok`。
async fn attempt(
    ctx: &Context<'_>,
    installations: &AppInstallationState,
) -> Result<ToolActivationProjection, Refusal> {
    let epoch = session_epoch(ctx, installations)?;
    let _activation_guard = ctx.bounded(ACTIVATION_LOCK.lock()).await?;
    ctx.mark("lock");
    ctx.check_cancelled()?;
    ctx.progress("checking_application", 1);
    let _process_guard =
        connection_recovery::operation_lock().map_err(|_| failed("recovery_pending"))?;
    let installation = check_application(ctx).await?;
    let mut reload_guard = DesktopReloadGuard::new(ctx.request, &installation);
    let store = Store::open(false).map_err(|_| failed("recovery_storage_unavailable"))?;
    if let Some(store) = &store {
        finish_interrupted(ctx, store, &installation, &mut reload_guard).await?;
    }
    // Session refresh and token issuance may mutate the account. Never drop
    // these futures on shutdown; finish the bounded request then clean up.
    ctx.check_cancelled()?;
    let auth = authenticate(ctx, epoch).await?;
    let (staged, mut footprint) =
        stage_or_discard(ctx, &auth, epoch, store, &installation, &mut reload_guard).await?;
    footprint.closed_running_app = reload_guard.closed;
    reload_guard.disarm();
    Ok(settle(ctx, &auth, epoch, staged, footprint, &installation).await)
}

/// 提交前：暂存好要写的一切。停下时当场收回已经做过的事再返回；这一段还没写过
/// 应用的设置和钥匙串里的凭据。
///
/// 和 `settle` 分成两个函数，是为了测试能在两段之间插入故障（外部改了文件、
/// 用户点了取消）；`attempt` 照旧顺序调它们，没有别的逻辑。
async fn stage_or_discard(
    ctx: &Context<'_>,
    auth: &Authenticated,
    epoch: NativeSessionEpoch,
    store: Option<Store>,
    installation: &ResolvedInstallation,
    reload_guard: &mut DesktopReloadGuard,
) -> Step<(Staged, Footprint)> {
    let mut footprint = Footprint::default();
    match stage(
        ctx,
        auth,
        epoch,
        store,
        installation,
        reload_guard,
        &mut footprint,
    )
    .await
    {
        Ok(staged) => Ok((staged, footprint)),
        Err(refused) => {
            footprint.discard(&auth.tokens(), &auth.origin).await;
            Err(refused)
        }
    }
}

/// 提交之后：写进去、交付；失败就还原，还原不了就停在那一步。
async fn settle(
    ctx: &Context<'_>,
    auth: &Authenticated,
    epoch: NativeSessionEpoch,
    mut staged: Staged,
    mut footprint: Footprint,
    installation: &ResolvedInstallation,
) -> ToolActivationProjection {
    // No cancellation point between credential publication and local file
    // commit. From here failures require an explicit successful rollback, not
    // a Drop that could reopen a partially-written or unrecoverable
    // configuration.
    if let Err(error) = apply(ctx, auth, epoch, &mut staged, &mut footprint, installation).await {
        return roll_back(ctx, auth, &mut staged, &mut footprint, installation, error).await;
    }
    deliver(ctx, auth, staged, &footprint, installation).await
}

/// 这次接入属于哪个账户会话。之后每次动账户前都核对一遍，中途换了账户就停。
fn session_epoch(
    ctx: &Context<'_>,
    installations: &AppInstallationState,
) -> Step<NativeSessionEpoch> {
    let request = ctx.request;
    let Some(job) = request.installation_job_id.as_deref() else {
        return native_session_epoch(ctx.account)
            .map_err(|_| ActivationFailure::ServerUnavailable.into());
    };
    let intent = crate::app_installation::Intent {
        line_id: request.line_id.clone(),
        model_id: request.model_id.clone(),
        billing_group: request.billing_group.clone(),
        models: request.bindings(),
    };
    installations
        .claim(
            job,
            &request.tool_id,
            &request.installation_id,
            &intent,
            ctx.account,
        )
        .map_err(failed)
}

/// 找到要接的那份安装，确认它现在能接。
async fn check_application(ctx: &Context<'_>) -> Step<ResolvedInstallation> {
    let request = ctx.request;
    let installation = ctx
        .bounded(tool_adapters::resolve_installation(
            &request.tool_id,
            &request.installation_id,
        ))
        .await??;
    // claude.ai 的登录态存在钥匙串里，写配置文件碰不到它。两份凭据并存时
    // Claude Code 用 claude.ai 那份，中转从头到尾没被用上 —— YesChoy 显示
    // 「设置已完成」，用户在 Claude Code 里看到的却是账号被限制。
    //
    // 探测不弹窗（只查属性不查数据），所以没登录 claude.ai 的人不会平白
    // 收到任何东西。真要挪它才会弹系统授权框，而那个框必须先有解释，
    // 所以这里先回一个待确认状态，由界面把话说清楚。
    if needs_claude_login_consent(
        &request.tool_id,
        request.displace_claude_login,
        crate::claude_login_takeover::present,
    ) {
        return Err(Refusal::NeedsUser("claude_login_conflict"));
    }
    if desktop_lifecycle::requires_reload(&request.tool_id)
        && desktop_lifecycle::is_running(&request.tool_id, &installation.path).await?
        && !request.restart_running_app
    {
        return Err(Refusal::NeedsUser("save_work_before_restart"));
    }
    Ok(installation)
}

/// 桌面应用要先关掉才能改它的设置：用户同意了重启就体面地退出它，没同意而它
/// 开着就停下，让用户先保存工作。只对 `requires_reload` 的应用有事可做。
async fn close_running_app(
    ctx: &Context<'_>,
    installation: &ResolvedInstallation,
    reload_guard: &mut DesktopReloadGuard,
) -> Step<()> {
    let request = ctx.request;
    if !desktop_lifecycle::requires_reload(&request.tool_id) {
        return Ok(());
    }
    if !request.restart_running_app {
        if desktop_lifecycle::is_running(&request.tool_id, &installation.path).await? {
            return Err(Refusal::NeedsUser("save_work_before_restart"));
        }
        return Ok(());
    }
    match ctx
        .bounded(desktop_lifecycle::quit_for_reconfigure(
            &request.tool_id,
            &installation.path,
        ))
        .await?
    {
        Ok(closed) => {
            reload_guard.record_normal_quit(closed);
            Ok(())
        }
        Err(AdapterFailure::LaunchError("graceful_restart_required")) => {
            Err(Refusal::NeedsUser("graceful_restart_required"))
        }
        Err(error) => Err(error.into()),
    }
}

/// 上一次接入停在了半路（日志还是 pending）：先把它还原完，再开始这一次。
async fn finish_interrupted(
    ctx: &Context<'_>,
    store: &Store,
    installation: &ResolvedInstallation,
    reload_guard: &mut DesktopReloadGuard,
) -> Step<()> {
    let request = ctx.request;
    let pending = store
        .load(&request.tool_id)
        .map_err(|_| failed("recovery_storage_unavailable"))?
        .filter(|record| record.pending);
    let Some(pending) = pending else {
        return Ok(());
    };
    // A pending record may restore application files. Desktop apps must be
    // stopped before that local mutation, using the same explicit save-work
    // consent as a normal update.
    close_running_app(ctx, installation, reload_guard).await?;
    let reopen_after_recovery = reload_guard.closed;
    reload_guard.disarm();
    ctx.bounded(stop_helper_runtime(&request.tool_id, ctx.runtimes))
        .await?;
    let previous = pending.rollback_credential().cloned();
    let recovered = store.recover_pending(&request.tool_id, || match previous.as_ref() {
        Some(credential) => tool_credentials::store(&request.tool_id, credential).is_ok(),
        None => tool_credentials::restore(&request.tool_id, None).is_ok(),
    });
    match recovered {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(failure) => {
            use connection_recovery::PendingRecoveryFailure as RecoveryFailure;
            return Err(failed(match failure {
                RecoveryFailure::Load => "recovery_storage_unavailable",
                RecoveryFailure::Files => "configuration_rollback_failed",
                RecoveryFailure::Credential => "credential_restore_failed",
                RecoveryFailure::Receipt => "recovery_receipt_failed",
            }));
        }
    }
    if ctx.tool == ToolId::CodexDesktop
        && ctx
            .home()
            .is_none_or(|home| crate::codex_history_takeover::restore(&home).is_err())
    {
        return Err(failed("codex_history_takeover_recovery_failed"));
    }
    crate::request_diagnostics::clear(&request.tool_id);
    let restarted = match (ctx.tool, previous) {
        (ToolId::ClaudeCode, Some(previous)) if needs_background("claude_code", &previous) => {
            ctx.runtimes.claude_code.start(previous).await.is_ok()
        }
        (ToolId::ClaudeDesktop, Some(previous)) => {
            ctx.runtimes.claude_desktop.start(previous).await.is_ok()
        }
        _ => true,
    };
    if !restarted {
        return Err(failed("previous_connection_runtime_failed"));
    }
    reload_guard.record_normal_quit(reopen_after_recovery);
    Ok(())
}

/// 鉴权的结果：铸令牌、拼凭据、失败时还原要用的东西。
struct Authenticated {
    origin: String,
    /// 账户会话令牌。粘贴密钥的线路没有会话，留空 —— 那条路上一把密钥也不铸，
    /// 删令牌时用不上它。
    access_token: String,
    /// 用户粘贴的密钥；走账户会话的线路是 `None`。
    pasted_key: Option<String>,
    /// 请求里的全部型号和各自的格式，铸令牌之前的样子。
    bindings: Vec<ModelBinding>,
    transports: Vec<protocol::ResolvedTransport>,
    /// 接入前钥匙串里那份凭据的原样，提交后失败时照它还原。
    credential_before: Option<String>,
    previous_record: Option<ToolCredential>,
}

impl Authenticated {
    fn tokens(&self) -> NativeTokenApi<'_> {
        NativeTokenApi {
            access_token: &self.access_token,
        }
    }
}

async fn authenticate(ctx: &Context<'_>, epoch: NativeSessionEpoch) -> Step<Authenticated> {
    use crate::account_v2::key_session::{self, KeyAccess};
    let request = ctx.request;
    let secure_storage = || Refusal::from(AdapterFailure::SecureStorageUnavailable);
    ctx.progress("authenticating", 2);
    // 粘贴密钥的线路没有账户会话：密钥本身就是凭据。
    let (origin, access_token, pasted_key) = match key_session::access(&request.line_id) {
        Ok(KeyAccess::Ready { origin, key }) => (origin, String::new(), Some(key)),
        Ok(KeyAccess::SignedOut) => return Err(ActivationFailure::SignedOut.into()),
        Err(()) => return Err(secure_storage()),
        Ok(KeyAccess::NotKeyLine) => {
            let (origin, access_token) =
                native_session_access(ctx.account, &request.line_id, epoch)
                    .await
                    .map_err(|failure| match failure {
                        NativeSessionFailure::SignedOut => ActivationFailure::SignedOut.into(),
                        NativeSessionFailure::ServerUnavailable => {
                            ActivationFailure::ServerUnavailable.into()
                        }
                        NativeSessionFailure::AccountChanged => failed("account_changed"),
                    })?;
            (origin, access_token, None)
        }
    };
    if !tool_adapters::preset_allows_tool(&origin, &request.tool_id) {
        return Err(failed("provider_tool_unsupported"));
    }
    let bindings = request.bindings();
    ctx.check_cancelled()?;
    ctx.progress("checking_models", 3);
    let transports = ctx
        .bounded(async {
            match &pasted_key {
                Some(key) => {
                    pasted_key::validate_models(&origin, key, &bindings, &request.tool_id).await
                }
                None => validate_models(&origin, &access_token, &bindings, &request.tool_id).await,
            }
        })
        .await??;
    let credential_before =
        tool_credentials::snapshot(&request.tool_id).map_err(|_| secure_storage())?;
    let previous_record = match tool_credentials::load(&request.tool_id) {
        Ok(credential) => Some(credential),
        Err(CredentialFailure::Missing) if credential_before.is_none() => None,
        Err(_) => return Err(secure_storage()),
    };
    ctx.mark("credentials");
    Ok(Authenticated {
        origin,
        access_token,
        pasted_key,
        bindings,
        transports,
        credential_before,
        previous_record,
    })
}

/// 给每个计费分组拿一把限定范围的密钥，边拿边记进 `leases`。
///
/// 铸不出的分组**不拖垮整单**，记进返回的跳过列表，其余照常 —— 以前第一个失败的
/// 分组就让整次接入回滚，用户只看到一句「暂时无法从野菜API获取接入信息」，而那句话
/// 背后有十七个不同的原因，日志里也没有任何一行说是哪个分组。于是重试一百次还是同一个
/// 分组失败，人就卡在这儿了。
///
/// 会话没了、助手在退出，或者 `proceed` 喊停，就整单停下；已经拿到的留在 `leases`
/// 里，由调用方一起收回。
/// 同时在铸的分组密钥数。一次接入通常只绑一两个分组；上限防的是绑了很多分组时
/// 对账户接口一下子发出一串请求。
const TOKEN_MINT_CONCURRENCY: usize = 4;

pub(super) async fn mint_tokens(
    api: &impl TokenApi,
    origin: &str,
    request: &ToolActivationRequest,
    bindings: &[ModelBinding],
    leases: &mut Vec<(String, TokenLease)>,
    proceed: impl Fn() -> Step<()>,
) -> Step<Vec<SkippedBinding>> {
    use futures::StreamExt;
    let mut skipped: Vec<SkippedBinding> = Vec::new();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for binding in bindings {
        let group = &binding.billing_group;
        if leases.iter().any(|(leased, _)| leased == group)
            || groups.iter().any(|(pending, _)| pending == group)
        {
            continue;
        }
        let mut group_model_ids = bindings
            .iter()
            .filter(|candidate| &candidate.billing_group == group)
            .map(|candidate| candidate.model_id.clone())
            .collect::<Vec<_>>();
        group_model_ids.sort_unstable();
        groups.push((group.clone(), group_model_ids));
    }
    if groups.is_empty() {
        return Ok(skipped);
    }
    proceed()?;
    // 各分组的密钥互不相干，一组一组排队时，绑了几个分组就要等几轮往返。
    // 结果按分组原来的顺序处理；整单失败之前已经铸出来的密钥照样记进
    // `leases`，由调用方收回。
    // 先收成 Vec 再进流：流里留着借用参数的闭包时，命令的 future 过不了 Send 检查
    // （「implementation of Send is not general enough」）。
    let pending: Vec<_> = groups
        .iter()
        .map(|(group, model_ids)| acquire_token(api, origin, &request.tool_id, group, model_ids))
        .collect();
    let minted = futures::stream::iter(pending)
        .buffered(TOKEN_MINT_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    let mut global_failure = None;
    for ((group, group_model_ids), minted) in groups.into_iter().zip(minted) {
        match minted {
            Ok(lease) => leases.push((group, lease)),
            // 会话没了 / 助手在退出：不是这个分组的事，停下来按整单失败报 ——
            // 而不是记成一个「跳过」。
            Err(e) if token_failure_is_global(&e) => {
                global_failure.get_or_insert(e);
            }
            Err(e) => {
                let group = &group;
                // 记下来，其余分组照常。分组名是中转返回的数据，不进日志；
                // 哈希（密钥名里本来就带这一截）足够把日志和后台的密钥对上，
                // 模型 id 与 `codex_probe` 那几行的口径一致。
                let reason = e.projection(request).reason_code;
                log::warn!(
                    "activation stage=token_group_skipped tool={} group_hash={:08x} models={} reason={reason}",
                    request.tool_id,
                    group_hash(group),
                    group_model_ids.join(","),
                );
                skipped.extend(
                    bindings
                        .iter()
                        .filter(|candidate| &candidate.billing_group == group)
                        .map(|candidate| SkippedBinding {
                            model_id: candidate.model_id.clone(),
                            billing_group: candidate.billing_group.clone(),
                            reason_code: reason,
                        }),
                );
            }
        }
    }
    if let Some(failure) = global_failure {
        return Err(failure.into());
    }
    proceed()?;
    Ok(skipped)
}

/// 接入时对尚未由云厂商预设表拍板的型号解析传输方式：优先命中本地跨应用协议缓存
/// （24h TTL），仅对缓存未命中的端点做最小实探，并把最终传输方式落进凭据 ——
/// 桥与直连配置之后按型号读它。
async fn probe_transports(
    ctx: &Context<'_>,
    origin: &str,
    bindings: &[ModelBinding],
    leases: &[(String, TokenLease)],
    transports: &mut [protocol::ResolvedTransport],
) -> Step<()> {
    if crate::provider_presets::for_origin(origin).is_some() {
        return Ok(());
    }
    let unsettled: Vec<usize> = transports
        .iter()
        .enumerate()
        .filter_map(|(index, item)| (!item.settled && item.transport.is_some()).then_some(index))
        .collect();
    if unsettled.is_empty() {
        return Ok(());
    }
    let probe_bindings: Vec<ModelBinding> = unsettled
        .iter()
        .map(|&index| bindings[index].clone())
        .collect();
    let mut probed_transports: Vec<Option<ModelTransport>> = unsettled
        .iter()
        .map(|&index| transports[index].transport)
        .collect();
    let started = crate::probe_marks::now_ms();
    let network_probed = match ctx.tool {
        // 要用 lease 铸出来的受限 key：`/v1/*` 不收账户令牌，而 lease 到上一步才存在。
        //
        // 不另发进度事件：这一步用的就是刚铸出来的 key，本来就属于
        // `securing_access`（上一条已经发过）。为它复用 `checking_models`
        // 会让界面从「获取访问权限」倒退回「检查模型」，看着像出错了。
        ToolId::CodexDesktop => {
            ctx.bounded(apply_codex_probes(
                origin,
                &probe_bindings,
                leases,
                &mut probed_transports,
            ))
            .await?
        }
        ToolId::ClaudeCode | ToolId::ClaudeDesktop => {
            ctx.bounded(pasted_key::apply_claude_probes(
                origin,
                &ctx.request.tool_id,
                &probe_bindings,
                leases,
                &mut probed_transports,
            ))
            .await?
        }
        ToolId::Cursorpp => {
            ctx.bounded(pasted_key::apply_cursorpp_probes(
                origin,
                &ctx.request.tool_id,
                &probe_bindings,
                leases,
                &mut probed_transports,
            ))
            .await?
        }
        ToolId::Workbuddy => {
            ctx.bounded(pasted_key::apply_workbuddy_probes(
                origin,
                &probe_bindings,
                leases,
                &mut probed_transports,
            ))
            .await?
        }
        _ => return Ok(()),
    };
    for (index, probed) in unsettled.into_iter().zip(probed_transports) {
        transports[index] = protocol::ResolvedTransport::settled(probed);
    }
    if !network_probed.is_empty() {
        crate::probe_marks::record(
            &ctx.request.tool_id,
            network_probed,
            started,
            crate::probe_marks::now_ms(),
        );
    }
    Ok(())
}

/// 暂存好、等着提交的东西。
struct Staged {
    journal: Journal,
    prepared: Box<dyn PreparedChange>,
    credential: ToolCredential,
    /// 真正写进去的型号：铸不出密钥的分组已经剔掉。
    bindings: Vec<ModelBinding>,
    /// 剔掉的型号和原因。只在设置真的写进去的出口带给界面。
    skipped: Vec<SkippedBinding>,
    /// 顺带注入生图 MCP 的结果（`none` / `connected` / `failed`）。
    image_mcp: &'static str,
}

/// 记下的 pending 日志和它所在的存储。
pub(super) struct Journal {
    pub(super) store: Store,
    pub(super) record: connection_recovery::Record,
}

/// 提交前要做的全部：铸令牌、准备设置、记 pending 日志、接管登录态和 Codex 历史。
/// 每做一件就记进 `footprint`；停下时由调用方 `discard`。
async fn stage(
    ctx: &Context<'_>,
    auth: &Authenticated,
    epoch: NativeSessionEpoch,
    store: Option<Store>,
    installation: &ResolvedInstallation,
    reload_guard: &mut DesktopReloadGuard,
    footprint: &mut Footprint,
) -> Step<Staged> {
    let request = ctx.request;
    ctx.progress("securing_access", 4);
    if let Some(key) = &auth.pasted_key {
        footprint.leases = pasted_key::leases(&auth.bindings, key);
    }
    let skipped = mint_tokens(
        &auth.tokens(),
        &auth.origin,
        request,
        &auth.bindings,
        &mut footprint.leases,
        || ctx.proceed(epoch),
    )
    .await?;
    let leased_groups = footprint
        .leases
        .iter()
        .map(|(group, _)| group.clone())
        .collect::<Vec<_>>();
    let (bindings, mut transports) = match surviving_bindings(
        auth.bindings.clone(),
        auth.transports.clone(),
        &leased_groups,
        &skipped,
        &request.model_id,
    ) {
        Ok(pair) => pair,
        Err(blocker) => {
            return Err(Refusal::Blocked {
                reason: blocker.reason_code,
                skipped,
            })
        }
    };
    ctx.proceed(epoch)?;
    probe_transports(
        ctx,
        &auth.origin,
        &bindings,
        &footprint.leases,
        &mut transports,
    )
    .await?;
    ctx.mark("tokens_start");
    let final_transports: Vec<Option<ModelTransport>> =
        transports.iter().map(|item| item.transport).collect();
    let credential = ToolCredential {
        pasted_key: auth.pasted_key.is_some(),
        ..credential_for_models(
            request,
            &auth.origin,
            &bindings,
            &final_transports,
            &footprint.leases,
            auth.previous_record.as_ref(),
        )?
    };
    ctx.mark("tokens_ready");
    let default_transport = bindings
        .iter()
        .position(|m| m.model_id == request.model_id)
        .and_then(|i| final_transports[i]);
    let store = match store {
        Some(store) => store,
        None => match Store::open(true) {
            Ok(Some(store)) => store,
            _ => return Err(failed("recovery_storage_unavailable")),
        },
    };
    close_running_app(ctx, installation, reload_guard).await?;
    ctx.mark("lifecycle");
    // Desktop apps can flush their own config while closing. Snapshot only
    // after the graceful shutdown has completed; otherwise the transaction
    // mistakes that legitimate final write for a competing configuration
    // tool and sends the user into a false "higher precedence" failure.
    ctx.progress("preparing_settings", 5);
    let hint = codex_provider_hint(ctx, &store)?;
    let prepared = prepare_adapter(
        ctx.home(),
        request,
        &credential,
        default_transport,
        hint.as_deref(),
    )?;
    ctx.mark("prepared");
    let journal = begin_journal(ctx, auth, store, prepared.as_ref(), &credential)?;
    // 日志记下之后的步骤都在 `take_over_existing` 里：它停下时日志交给 footprint，
    // 由 `discard` 最后一起撤。
    if let Err(refused) = take_over_existing(ctx, prepared.as_ref(), footprint).await {
        footprint.journal = Some(journal);
        return Err(refused);
    }
    Ok(Staged {
        journal,
        prepared,
        credential,
        bindings,
        skipped,
        image_mcp: "none",
    })
}

/// A pre-0.4.19 receipt may currently show `yeschoy`, while its encrypted
/// original snapshot still records the previous provider identifier. Reuse
/// that identifier so upgrading users get the compatibility fix without
/// first restoring or touching config.toml themselves.
fn codex_provider_hint(ctx: &Context<'_>, store: &Store) -> Step<Option<String>> {
    if ctx.tool != ToolId::CodexDesktop {
        return Ok(None);
    }
    match store.load(&ctx.request.tool_id) {
        Ok(Some(record)) if record.original_known && !record.pending => Ok(record
            .files
            .iter()
            .find(|file| {
                file.path
                    .file_name()
                    .is_some_and(|name| name == "config.toml")
            })
            .and_then(|file| codex_desktop::provider_id_from_snapshot(file.before.as_deref()))),
        Ok(_) => Ok(None),
        Err(_) => Err(failed("recovery_storage_unavailable")),
    }
}

/// 写任何东西之前，先把「要改什么、原来是什么」加密落盘，状态是 pending（不变量 4）。
fn begin_journal(
    ctx: &Context<'_>,
    auth: &Authenticated,
    store: Store,
    prepared: &dyn PreparedChange,
    credential: &ToolCredential,
) -> Step<Journal> {
    let request = ctx.request;
    let receipt = Receipt {
        tool_id: request.tool_id.clone(),
        model_id: request.model_id.clone(),
        line_id: request.line_id.clone(),
        billing_group: request.billing_group.clone(),
        updated_at_epoch_ms: now_epoch_ms(),
        requires_background: needs_background(&request.tool_id, credential),
    };
    match store.begin(receipt, prepared.changes(), auth.previous_record.as_ref()) {
        Ok(record) => Ok(Journal { store, record }),
        Err(connection_recovery::Failure::Changed) => Err(failed("recovery_pending")),
        Err(_) => Err(failed("recovery_storage_unavailable")),
    }
}

/// 日志记下之后、提交之前：挪走 claude.ai 登录态、接管 Codex 历史，最后看一次是否取消。
async fn take_over_existing(
    ctx: &Context<'_>,
    prepared: &dyn PreparedChange,
    footprint: &mut Footprint,
) -> Step<()> {
    use crate::claude_login_takeover::{Failure, Outcome};
    // 同意已经拿到了（`displace_claude_login`），这里才真的动钥匙串 —— 系统
    // 会弹一次授权框。挪走而不是删掉，`connection_manage` 的 restore
    // 分支会把它搬回去；在那之前若接入失败或被取消，回滚时就得搬回去
    // （`restore_displaced_login`），所以记住这次到底有没有挪。
    if ctx.tool == ToolId::ClaudeCode && ctx.request.displace_claude_login {
        match tokio::task::spawn_blocking(crate::claude_login_takeover::take_over).await {
            Ok(Ok(outcome)) => footprint.login_displaced = outcome == Outcome::Displaced,
            // 用户在系统框上点了拒绝。不能当成成功继续 —— 那样会写完配置宣布
            // 「设置已完成」，而 Claude Code 依旧走 claude.ai，正是这次要修的
            // 那个不报错的错误。
            Ok(Err(Failure::NotPermitted)) => return Err(failed("claude_login_not_released")),
            Ok(Err(_)) | Err(_) => return Err(failed("claude_login_takeover_failed")),
        }
    }
    if ctx.tool == ToolId::CodexDesktop {
        let home = ctx.home().ok_or_else(|| failed("home_unavailable"))?;
        let provider_id = prepared
            .codex_provider_id()
            .ok_or_else(|| failed("codex_history_takeover_failed"))?
            .to_owned();
        footprint.codex_history =
            Some(codex_history_on_worker(move || Takeover::begin(&home, &provider_id)).await?);
    }
    // Helper-owned runtimes are started by `start_local_adapter` only after
    // both the credential and settings commits have succeeded.
    ctx.check_cancelled()
}

/// 发布凭据、提交文件：这次接入唯一写应用设置和凭据的地方。
///
/// 参数里要一份 pending 日志，拿不到日志就调不了它：「先记日志再写文件」
/// （不变量 4）由签名保证。同步函数，中间没有 await，也就没有取消点。
fn publish(
    journal: &connection_recovery::Record,
    tool_id: &str,
    credential: &ToolCredential,
    prepared: &mut Box<dyn PreparedChange>,
) -> Result<(), AdapterFailure> {
    debug_assert!(journal.pending, "publish needs a pending journal");
    tool_credentials::store(tool_id, credential)
        .map_err(|_| AdapterFailure::SecureStorageUnavailable)
        .and_then(|()| prepared.commit())
}

/// 提交，然后起本机转发、按需注入生图 MCP、重开桌面应用、把日志转为完成。
async fn apply(
    ctx: &Context<'_>,
    auth: &Authenticated,
    epoch: NativeSessionEpoch,
    staged: &mut Staged,
    footprint: &mut Footprint,
    installation: &ResolvedInstallation,
) -> Result<(), AdapterFailure> {
    let request = ctx.request;
    ctx.progress("applying_settings", 6);
    let local_result = publish(
        &staged.journal.record,
        &request.tool_id,
        &staged.credential,
        &mut staged.prepared,
    );
    ctx.mark("committed");
    log::info!(
        "activation stage=local_commit tool={} ok={}",
        request.tool_id,
        local_result.is_ok()
    );
    let configured = match local_result {
        Err(error) => Err(error),
        Ok(()) => ctx
            .permit
            .cancel_safe(start_local_adapter(
                ctx.tool,
                &staged.credential,
                ctx.runtimes,
            ))
            .await
            .unwrap_or(Err(AdapterFailure::ConfigurationFailed(
                "assistant_shutting_down",
            ))),
    };
    let mut desktop_open_attempted = false;
    let mut image_mcp_outcome: &'static str = "none";
    let journal = &mut staged.journal;
    let result = finalize_after_start(
        configured,
        commit_codex_history_on_worker(&mut footprint.codex_history),
        async {
            // 在打开桌面应用 / 终端之前注入生图 MCP，这样拉起来的 Codex / Claude Code
            // 第一时间就能读到 `yeschoy-image`，无需再重启一次；失败只记录状态，绝不拖垮主接入。
            if let Some(image_input) = &request.image_mcp {
                if crate::image_mcp_activation::image_client_for_tool(ctx.tool).is_some() {
                    if let Some(home) = ctx.home() {
                        match crate::image_mcp_activation::configure_for_tool_activation(
                            ctx.tool,
                            &request.request_id,
                            &request.line_id,
                            &auth.origin,
                            &auth.access_token,
                            auth.pasted_key.as_deref(),
                            image_input,
                            &home,
                        )
                        .await
                        {
                            Ok(()) => image_mcp_outcome = "connected",
                            Err(reason) => {
                                log::warn!(
                                    "image_mcp stage=auto_inject_failed tool={} reason={}",
                                    request.tool_id,
                                    reason
                                );
                                image_mcp_outcome = "failed";
                            }
                        }
                    } else {
                        image_mcp_outcome = "failed";
                    }
                }
            }
            if desktop_lifecycle::reloads_installation(&request.tool_id, &installation.path) {
                if ctx.is_cancelled() {
                    return Err(AdapterFailure::ConfigurationFailed("activation_cancelled"));
                }
                desktop_open_attempted = true;
                ctx.progress("opening_application", 7);
                ctx.progress("checking_application_started", 7);
                desktop_lifecycle::open_and_wait(&request.tool_id, &installation.path).await?;
            }
            Ok(())
        },
        || {
            if ctx.is_cancelled() {
                return Err(AdapterFailure::ConfigurationFailed(cancel_reason(
                    ctx.cancellation,
                )));
            }
            if ensure_session_epoch(ctx.account, epoch).is_err() {
                return Err(AdapterFailure::ConfigurationFailed("account_changed"));
            }
            journal
                .store
                .finish(&mut journal.record)
                .map_err(|_| AdapterFailure::ConfigurationFailed("recovery_receipt_failed"))
        },
    )
    .await;
    staged.image_mcp = image_mcp_outcome;
    footprint.desktop_open_attempted = desktop_open_attempted;
    if result.is_ok() {
        if let Some(history) = footprint.codex_history.as_mut() {
            history.disarm();
        }
    }
    result
}

/// 提交之后失败：等打开过的桌面应用退出，还原文件、凭据、登录态和转发，再走和
/// 提交前同一个收尾。还原不了就停在那一步：令牌和 pending 日志都留着，用户还能点
/// 「还原」重试。
async fn roll_back(
    ctx: &Context<'_>,
    auth: &Authenticated,
    staged: &mut Staged,
    footprint: &mut Footprint,
    installation: &ResolvedInstallation,
    error: AdapterFailure,
) -> ToolActivationProjection {
    let request = ctx.request;
    log::warn!(
        "activation stage=rollback tool={} reason={:?}",
        request.tool_id,
        error
    );
    ctx.progress("restoring_settings", 6);
    let desktop_open_attempted = footprint.desktop_open_attempted;
    let cleanup = recover_after_stop(
        async {
            if desktop_open_attempted {
                desktop_lifecycle::quit_for_reconfigure(&request.tool_id, &installation.path)
                    .await?;
            }
            Ok(())
        },
        || {
            restore_after_failure(
                ctx,
                auth,
                &mut staged.prepared,
                &staged.journal.record,
                footprint,
            )
        },
    )
    .await;
    if let Some(failure) = cleanup {
        return ActivationFailure::Adapter(failure).projection(request);
    }
    if staged.image_mcp == "connected" {
        crate::image_mcp_activation::disconnect_client_for_tool_restore(ctx.tool);
    }
    if footprint
        .release(Some(&staged.journal), &auth.tokens(), &auth.origin)
        .await
        .is_err()
    {
        return failed("recovery_receipt_failed").projection(request);
    }
    if (footprint.closed_running_app || desktop_open_attempted)
        && !shutdown_coordinator::global().is_shutting_down()
        && desktop_lifecycle::open_and_wait(&request.tool_id, &installation.path)
            .await
            .is_err()
    {
        return failed("previous_app_reopen_failed").projection(request);
    }
    if desktop_open_attempted {
        let reason = if matches!(error, AdapterFailure::LaunchError(_)) {
            "desktop_start_failed_restored"
        } else {
            "desktop_change_failed_restored"
        };
        failed(reason).projection(request)
    } else {
        rolled_back(error).projection(request)
    }
}

/// 提交之后失败时的还原：文件 → Codex 历史 → 凭据 → 登录态 → 本机转发。
///
/// 先让应用读到的东西回到原样，再动它背后的运行时。任何一步还原不了就停下（fail
/// closed），删令牌、撤日志留给调用方在这里成功之后做（`Footprint::release`）。
async fn restore_after_failure(
    ctx: &Context<'_>,
    auth: &Authenticated,
    prepared: &mut Box<dyn PreparedChange>,
    journal: &connection_recovery::Record,
    footprint: &mut Footprint,
) -> Option<AdapterFailure> {
    let request = ctx.request;
    let rollback_failed = if desktop_lifecycle::requires_reload(&request.tool_id) {
        connection_recovery::restore_attempt(journal).is_err()
    } else {
        prepared.rollback().is_err()
    };
    if rollback_failed {
        // The live files may still reference the new key. Keep both keys and
        // the encrypted pending checkpoint until recovery really succeeds.
        return restoration_failure(true, false);
    }
    if let Some(history) = footprint.codex_history.as_mut() {
        if history.rollback().is_err() {
            return restoration_failure(true, false);
        }
    }
    let credential_failure =
        tool_credentials::restore(&request.tool_id, auth.credential_before.as_deref()).err();
    if credential_failure.is_some() {
        return restoration_failure(false, true);
    }
    // 文件和凭据都还原了，登录态也要还。放在这两步之后：它们失败时回执仍是
    // pending，用户之后点 restore 会连登录态一起搬回去。
    restore_displaced_login(footprint.login_displaced).await;
    let previous_record = auth
        .previous_record
        .as_ref()
        .filter(|_| !shutdown_coordinator::global().is_shutting_down());
    let runtimes = ctx.runtimes;
    let runtime_result = ctx
        .permit
        .cancel_safe(async {
            if let Some(runtime) = tool_adapters::adapter(ctx.tool).runtime() {
                runtime.restore(previous_record, runtimes).await?;
            }
            Ok::<(), AdapterFailure>(())
        })
        .await;
    if matches!(runtime_result, Ok(Err(_))) {
        return Some(AdapterFailure::ConfigurationFailed(
            "previous_connection_runtime_failed",
        ));
    }
    None
}

/// 设置已经写进去了：把应用交到用户手上，后台退掉被替换的旧令牌。
async fn deliver(
    ctx: &Context<'_>,
    auth: &Authenticated,
    staged: Staged,
    footprint: &Footprint,
    installation: &ResolvedInstallation,
) -> ToolActivationProjection {
    let request = ctx.request;
    let reloaded = desktop_lifecycle::reloads_installation(&request.tool_id, &installation.path);
    #[cfg(test)]
    let skip_launch = ctx.home_override.is_some();
    #[cfg(not(test))]
    let skip_launch = false;
    let open_result = if reloaded || skip_launch {
        Ok(()) // Already opened and observed before the transaction finished.
    } else {
        ctx.progress("opening_application", 7);
        open_configured_adapter(ctx.tool, installation, &staged.credential, ctx.runtimes.dsh).await
    };
    ctx.mark("opened");
    log::info!(
        "activation stage=open tool={} ok={}",
        request.tool_id,
        open_result.is_ok()
    );
    // The committed configuration now references only scoped keys. Broad or
    // stale helper-owned predecessors can be retired without risking rollback
    // to a key that was deleted mid-transaction. This cleanup is deliberately
    // scheduled only after the user-facing application open has been tried.
    retire_superseded_tokens(&auth.origin, &auth.access_token, &footprint.leases);
    if auth.pasted_key.is_none() {
        retire_dropped_group_tokens(
            &auth.origin,
            &auth.access_token,
            &request.tool_id,
            auth.previous_record.as_ref(),
            &staged.bindings,
        )
        .await;
    }
    // 这两条是「设置已经写进去了」的出口，所以必须带上 `skipped` 与 `image_mcp`：
    // 其余返回点都已经回滚，跳过了谁不再有意义。
    if let Err(error) = open_result {
        let reason = match error {
            AdapterFailure::LaunchError(reason) => reason,
            _ => "configuration_ready_open_failed",
        };
        return ToolActivationProjection::new(request, "launch_failed", reason)
            .with_skipped(staged.skipped)
            .with_image_mcp(staged.image_mcp);
    }
    ctx.progress("complete", 7);
    ToolActivationProjection::new(
        request,
        "ready",
        if reloaded {
            "desktop_start_observed"
        } else {
            "configuration_ready"
        },
    )
    .with_skipped(staged.skipped)
    .with_image_mcp(staged.image_mcp)
}

/// 这次接入到目前为止做过、失败时要收回的事。各步边做边记。
#[derive(Default)]
pub(super) struct Footprint {
    /// 站点上的令牌。只有 `created` 的是这次铸的，收回时只删这些。
    pub(super) leases: Vec<(String, TokenLease)>,
    /// 日志记下之后、提交之前停下时才放在这里，由 `discard` 一起撤。
    /// 走到提交的日志在 `Staged` 里。
    pub(super) journal: Option<Journal>,
    pub(super) codex_history: Option<Takeover>,
    /// claude.ai 的登录态真的被挪走了，收回时要搬回去。
    pub(super) login_displaced: bool,
    /// 为了改设置关掉了用户开着的桌面应用；提交后还原完要重新打开。
    pub(super) closed_running_app: bool,
    /// 提交后已经试着打开桌面应用；还原前要先等它退出。
    pub(super) desktop_open_attempted: bool,
}

impl Footprint {
    /// 提交前停下：应用的设置和钥匙串里的凭据都还没写，收回这次留下的东西就行。
    pub(super) async fn discard(mut self, api: &impl TokenApi, origin: &str) {
        if let Some(history) = self.codex_history.as_mut() {
            let _ = history.rollback();
        }
        restore_displaced_login(self.login_displaced).await;
        // 撤日志失败不改结论：设置一个字都没写。留下的 pending 日志由下一次接入先处理。
        let _ = self.release(self.journal.as_ref(), api, origin).await;
    }

    /// 收回的最后两步，提交前后共用：删掉这次铸的令牌，恢复原地改过的令牌，再撤日志。
    pub(super) async fn release(
        &self,
        journal: Option<&Journal>,
        api: &impl TokenApi,
        origin: &str,
    ) -> Result<(), connection_recovery::Failure> {
        delete_created_tokens(api, origin, &self.leases).await;
        restore_updated_tokens(api, origin, &self.leases).await;
        journal.map_or(Ok(()), |journal| journal.store.abandon(&journal.record))
    }
}

/// 跳过失败的分组之后，谁还留下 —— 以及谁把整单挡住。
///
/// 抽成纯函数，是因为外层那个 async fn 要 Tauri handle、钥匙串和真网络，测不了；
/// 而这里每一条分支都会让用户看到完全不同的结果。`resume_if_configured` 上一轮
/// 就是这么找出一个静默 bug 的。
///
/// 两种情况仍然整单失败，各有各的理由：
///
/// - **一个分组都没成**：没有任何东西可写，"接入完成" 会是假话。
/// - **默认模型所在的分组没成**：默认模型是用户不选时应用实际会用的那个，价格
///   也跟着它。悄悄换成另一个幸存模型，等于替他改了计费对象 —— 那比失败更糟。
///   所以这里失败，但**点名是谁**，界面据此给出「移除它」的出路。
pub(super) fn surviving_bindings<T>(
    bindings: Vec<ModelBinding>,
    transports: Vec<T>,
    leased_groups: &[String],
    skipped: &[SkippedBinding],
    default_model_id: &str,
) -> Result<(Vec<ModelBinding>, Vec<T>), SkippedBinding> {
    if let Some(blocker) = skipped
        .iter()
        .find(|s| s.model_id == default_model_id)
        .or_else(|| leased_groups.is_empty().then(|| skipped.first()).flatten())
    {
        return Err(blocker.clone());
    }
    // 绑定和 transport 一起过滤 —— 两个 Vec 按下标配对，分开过滤迟早错位，
    // 而错位的后果是某个模型带着别人的 transport 被写进应用。
    Ok(bindings
        .into_iter()
        .zip(transports)
        .filter(|(binding, _)| {
            leased_groups
                .iter()
                .any(|group| group == &binding.billing_group)
        })
        .unzip())
}

pub(super) fn credential_for_models(
    request: &ToolActivationRequest,
    origin: &str,
    // 存活下来的绑定，不是 `request.bindings()`：铸不出密钥的分组已经在上面被
    // 跳过了，这里再取一遍请求里的全量，就会要求一个不存在的 lease。
    bindings: &[ModelBinding],
    transports: &[Option<ModelTransport>],
    leases: &[(String, TokenLease)],
    previous: Option<&ToolCredential>,
) -> Result<ToolCredential, ActivationFailure> {
    let models = bindings
        .iter()
        .zip(transports)
        .map(|(m, transport)| {
            let lease = leases
                .iter()
                .find(|(group, _)| group == &m.billing_group)
                .ok_or(ActivationFailure::ConfigurationFailed("invalid_request"))?;
            Ok(ToolModelRoute {
                model_id: m.model_id.clone(),
                billing_group: m.billing_group.clone(),
                origin: origin.into(),
                api_key: lease.1.key.clone(),
                claude_transport: match transport {
                    Some(ModelTransport::Claude(t)) => Some(t.credential_value().into()),
                    _ => None,
                },
                codex_transport: match transport {
                    Some(ModelTransport::Codex(t)) => Some(t.credential_value().into()),
                    _ => None,
                },
                workbuddy_transport: match transport {
                    Some(ModelTransport::WorkBuddy(t)) => Some(t.credential_value().into()),
                    _ => None,
                },
            })
        })
        .collect::<Result<Vec<_>, ActivationFailure>>()?;
    let default = models
        .iter()
        .find(|m| m.model_id == request.model_id)
        .ok_or(ActivationFailure::ConfigurationFailed("invalid_request"))?;
    let local_token = match previous
        .and_then(|p| p.local_gateway_token.as_ref())
        .filter(|v| v.starts_with("ycg-") && v.len() == 68)
    {
        Some(v) => v.clone(),
        None => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|_| {
                ActivationFailure::Adapter(AdapterFailure::SecureStorageUnavailable)
            })?;
            format!(
                "ycg-{}",
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            )
        }
    };
    Ok(ToolCredential {
        pasted_key: false,
        model_id: default.model_id.clone(),
        api_key: default.api_key.clone(),
        origin: origin.into(),
        claude_transport: default.claude_transport.clone(),
        codex_transport: default.codex_transport.clone(),
        workbuddy_transport: default.workbuddy_transport.clone(),
        local_gateway_token: Some(local_token),
        models,
    })
}

fn prepare_adapter(
    home: Option<PathBuf>,
    request: &ToolActivationRequest,
    credential: &ToolCredential,
    model_transport: Option<ModelTransport>,
    codex_provider_hint: Option<&str>,
) -> Result<Box<dyn PreparedChange>, AdapterFailure> {
    let home = home
        .filter(|path| path.is_absolute() && path.is_dir())
        .ok_or(AdapterFailure::ConfigurationFailed("home_unavailable"))?;
    let tool = ToolId::from_slug(&request.tool_id)
        .ok_or(AdapterFailure::ConfigurationFailed("invalid_request"))?;
    tool_adapters::prepare_catalog(
        &home,
        tool,
        credential,
        model_transport,
        codex_provider_hint,
    )
}

async fn start_local_adapter(
    tool: ToolId,
    credential: &ToolCredential,
    runtimes: Runtimes<'_>,
) -> Result<(), AdapterFailure> {
    start_runtime(tool, credential, runtimes).await?;
    if tool == ToolId::CodexDesktop {
        codex_desktop::ensure_credential_ready(credential).await?;
    }
    Ok(())
}

/// 是否要先向用户要一次「挪走 claude.ai 登录态」的同意。
///
/// 抽成函数是因为它曾经被写死在 `if desktop_lifecycle::requires_reload(..)`
/// 里面：那个条件只对 `claude_desktop` / `codex_desktop` 为真，里面再判
/// `claude_code` 是两个互斥条件相与 —— 整段代码一次都没执行过，而当时的测试
/// 直接 mock 了 `activation_configure` 的返回，走的是界面契约，根本没到
/// 这里。判定独立出来才有东西可测。
///
/// `present` 是惰性的：探测要 shell 出去查钥匙串，只有 claude_code 且尚未
/// 同意时才值得付这个代价。
pub(super) fn needs_claude_login_consent(
    tool_id: &str,
    already_consented: bool,
    present: impl FnOnce() -> bool,
) -> bool {
    tool_id == "claude_code" && !already_consented && present()
}

struct DesktopReloadGuard {
    tool_id: String,
    path: PathBuf,
    closed: bool,
}

impl DesktopReloadGuard {
    fn new(request: &ToolActivationRequest, installation: &ResolvedInstallation) -> Self {
        Self {
            tool_id: request.tool_id.clone(),
            path: installation.path.clone(),
            closed: false,
        }
    }

    fn record_normal_quit(&mut self, closed: bool) {
        self.closed |= closed;
    }

    fn disarm(&mut self) {
        self.closed = false;
    }
}

impl Drop for DesktopReloadGuard {
    fn drop(&mut self) {
        if !self.closed {
            return;
        }
        let result = if desktop_lifecycle::requires_reload(&self.tool_id) {
            tool_adapters::launch_desktop(&self.tool_id, &self.path)
        } else {
            Ok(())
        };
        if result.is_err() {
            log::warn!("desktop_reload stage=rollback_reopen result=failed");
        }
    }
}

pub(super) async fn codex_history_on_worker<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, AdapterFailure> + Send + 'static,
) -> Result<T, AdapterFailure> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| AdapterFailure::ConfigurationFailed("codex_history_takeover_failed"))?
}

/// 把接入时挪走的 claude.ai 登录态还回去，作为回滚的一部分。
///
/// 接管发生在凭据和配置落盘之前；之后每一条失败或取消的出口都会把文件和
/// 凭据还原，唯独钥匙串里那份以前没人管 —— 用户在 Claude Code 里发现自己
/// 被登出了，而 YesChoy 显示「未接入」，也没有任何入口能把它搬回来（restore
/// 分支要有回执，而回执已经被 abandon 了）。
///
/// 还不回去只记一行 warn，不改变回滚的结论：登录态仍在备份位，下一次接入
/// 或 restore 还能搬。真钥匙串没法在单元测试里模拟，所以这里只是把「什么
/// 时候调」收成一个点，调用方按 `Outcome::Displaced` 传 `displaced`。
async fn restore_displaced_login(displaced: bool) {
    if !displaced {
        return;
    }
    match tokio::task::spawn_blocking(crate::claude_login_takeover::restore).await {
        Ok(Ok(())) => log::info!("activation stage=claude_login_restored"),
        Ok(Err(failure)) => {
            log::warn!("activation stage=claude_login_restore_failed reason={failure:?}")
        }
        Err(_) => log::warn!("activation stage=claude_login_restore_failed reason=worker_failed"),
    }
}

/// 接入没成之后，把本机桥换回上一次接好的那份；没有上一次就停掉。
/// `start` 对正在跑的桥是原地换，不断开正在进行的请求。
///
/// 换不回去（端口被别的程序占着）不算这次回滚失败：设置和密钥已经还原，
/// 桥起不来是接入之前就有的状况，下次打开应用时照常再起。要是算失败，
/// 这次接入会一直挂着，再点一次就把原来好好的那份接入清掉了。
/// 只保证一件事：桥里不留这次没成的线路。
#[cfg(test)]
pub(super) async fn restore_bridge(
    bridge: &crate::local_bridge::LocalBridgeRuntime,
    previous: Option<ToolCredential>,
) {
    let restored = match previous {
        Some(previous) => bridge.start(previous).await.is_ok(),
        None => false,
    };
    if !restored {
        bridge.stop().await;
    }
}

// Codex history must be committed after its provider config but before Codex
// starts and reads the old provider bucket. The durable receipt still follows
// startup observation. Kept separate so fixtures exercise the exact ordering.
pub(super) async fn finalize_after_start<BeforeStart, Start>(
    configured: Result<(), AdapterFailure>,
    before_start: BeforeStart,
    start: Start,
    finish: impl FnOnce() -> Result<(), AdapterFailure>,
) -> Result<(), AdapterFailure>
where
    BeforeStart: std::future::Future<Output = Result<(), AdapterFailure>>,
    Start: std::future::Future<Output = Result<(), AdapterFailure>>,
{
    configured?;
    before_start.await?;
    start.await?;
    finish()
}

/// 已经改回原样的失败。`launch_failed` 在界面上是「设置写好了，只是没打开」，
/// 所以本机桥没起来这种回滚过的失败不能再用它报。
fn rolled_back(error: AdapterFailure) -> ActivationFailure {
    match error {
        AdapterFailure::LaunchFailed => {
            ActivationFailure::ConfigurationFailed("local_bridge_start_failed")
        }
        AdapterFailure::LaunchError(reason) => ActivationFailure::ConfigurationFailed(reason),
        other => ActivationFailure::Adapter(other),
    }
}

async fn commit_codex_history_on_worker(
    history: &mut Option<crate::codex_history_takeover::Takeover>,
) -> Result<(), AdapterFailure> {
    let Some(mut takeover) = history.take() else {
        return Ok(());
    };
    let (takeover, result) = codex_history_on_worker(move || {
        let result = takeover.commit();
        Ok((takeover, result))
    })
    .await?;
    *history = Some(takeover);
    result
}

// Never restore files or revoke credentials while an attempted launch might
// still be using them. A refused/unknown stop leaves the checkpoint intact.
pub(super) async fn recover_after_stop<Stop, Restore, RestoreFuture>(
    stopped: Stop,
    restore: Restore,
) -> Option<AdapterFailure>
where
    Stop: std::future::Future<Output = Result<(), AdapterFailure>>,
    Restore: FnOnce() -> RestoreFuture,
    RestoreFuture: std::future::Future<Output = Option<AdapterFailure>>,
{
    if stopped.await.is_err() {
        return Some(AdapterFailure::ConfigurationFailed(
            "desktop_recovery_waiting_for_exit",
        ));
    }
    restore().await
}

// A failed restoration happens after writes. Keep it distinct from an initial
// secure-storage failure so the UI cannot claim the settings were untouched.
pub(super) fn restoration_failure(
    files_failed: bool,
    credential_failed: bool,
) -> Option<AdapterFailure> {
    if files_failed {
        Some(AdapterFailure::ConfigurationFailed(
            "configuration_rollback_failed",
        ))
    } else if credential_failed {
        Some(AdapterFailure::ConfigurationFailed(
            "credential_restore_failed",
        ))
    } else {
        None
    }
}

/// 接入命令后半段的演练：真走 `stage_or_discard → settle`（提交、生效、还原、交付）。
///
/// 用 Cursor++（没有本机转发、不重启、不联网）加粘贴密钥的线路，所以整段不碰网络。
/// 前半段（鉴权、铸令牌、型号探测、应用发现）要真账户和真站点，这里手工造出它的
/// 结果（`Authenticated`），不演练。
///
/// 钥匙串走内存版（`legacy::memory_keychain`），按线程生效：这里的测试必须跑在单线程
/// 运行时上（`#[tokio::test]` 的默认），被测路径上也不能有 `spawn_blocking` 摸钥匙串。
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        legacy::memory_keychain,
        tool_adapters::{
            claude_code::ClaudeCodeRuntimeState, claude_desktop::ClaudeDesktopRuntimeState,
            codex_desktop::CodexRuntimeState, common, cursorpp, dsh_web::DshRuntimeState,
        },
    };

    const TOOL: &str = "cursorpp";
    const ORIGIN: &str = "https://relay.example.com";
    const KEY_A: &str = "sk-rehearsal-key-aaaaaaaaaaaa";
    const KEY_B: &str = "sk-rehearsal-key-bbbbbbbbbbbb";
    /// 用户自己的 providers.json：接入前后都不能被动。
    const THEIRS: &[u8] = br#"{"$schemaVersion":1,"providers":[{"id":"mine","name":"Mine","type":"anthropic","baseUrl":"https://api.anthropic.com","auth":{"kind":"apiKey","value":"keep"},"models":[{"id":"kimi-k3"}]}]}"#;

    struct Rig {
        home: PathBuf,
        account: AccountV2State,
        cancellation: ActivationCancellation,
        claude_code: ClaudeCodeRuntimeState,
        claude_desktop: ClaudeDesktopRuntimeState,
        codex: CodexRuntimeState,
        dsh: DshRuntimeState,
        _keychain: memory_keychain::Armed,
    }

    impl Rig {
        fn new(label: &str) -> Self {
            let keychain = memory_keychain::arm();
            let home = common::temporary_working_directory(label).unwrap();
            std::fs::create_dir_all(cursorpp::config_dir(&home)).unwrap();
            std::fs::create_dir_all(home.join("recovery")).unwrap();
            let rig = Self {
                home,
                account: AccountV2State::default(),
                cancellation: ActivationCancellation::default(),
                claude_code: ClaudeCodeRuntimeState::default(),
                claude_desktop: ClaudeDesktopRuntimeState::default(),
                codex: CodexRuntimeState::default(),
                dsh: DshRuntimeState::default(),
                _keychain: keychain,
            };
            std::fs::write(rig.settings_path(), THEIRS).unwrap();
            rig
        }

        fn settings_path(&self) -> PathBuf {
            cursorpp::providers_path(&self.home)
        }

        fn settings(&self) -> Vec<u8> {
            std::fs::read(self.settings_path()).unwrap()
        }

        fn store(&self) -> Store {
            Store::at(self.home.join("recovery"))
        }

        /// `None` 是没有日志；`Some(true)` 是还停在 pending。
        fn journal_pending(&self) -> Option<bool> {
            self.store()
                .load(TOOL)
                .unwrap()
                .map(|record| record.pending)
        }

        fn installation(&self) -> ResolvedInstallation {
            ResolvedInstallation {
                path: self.home.join("Cursor++"),
            }
        }

        fn context<'a>(&'a self, request: &'a ToolActivationRequest) -> Context<'a> {
            Context {
                events: None,
                request,
                tool: ToolId::Cursorpp,
                account: &self.account,
                runtimes: Runtimes {
                    claude_code: &self.claude_code,
                    claude_desktop: &self.claude_desktop,
                    codex: &self.codex,
                    dsh: &self.dsh,
                },
                cancellation: &self.cancellation,
                permit: shutdown_coordinator::global().admit_operation().unwrap(),
                started: std::time::Instant::now(),
                home_override: Some(self.home.clone()),
            }
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    fn request_for(model: &str) -> ToolActivationRequest {
        ToolActivationRequest {
            request_id: "rehearsal".into(),
            line_id: "line".into(),
            tool_id: TOOL.into(),
            model_id: model.into(),
            installation_id: "i0123456789abcdef".into(),
            billing_group: "default".into(),
            models: None,
            installation_job_id: None,
            restart_running_app: false,
            displace_claude_login: false,
            image_mcp: None,
        }
    }

    /// 鉴权那一段的结果，手工造：粘贴密钥的线路没有会话令牌。
    fn authenticated(request: &ToolActivationRequest, key: &str) -> Authenticated {
        Authenticated {
            origin: ORIGIN.into(),
            access_token: String::new(),
            pasted_key: Some(key.into()),
            bindings: request.bindings(),
            transports: vec![protocol::ResolvedTransport::settled(None)],
            credential_before: tool_credentials::snapshot(TOOL).unwrap(),
            previous_record: tool_credentials::load(TOOL).ok(),
        }
    }

    async fn stage_it(
        rig: &Rig,
        ctx: &Context<'_>,
        key: &str,
    ) -> (Authenticated, Step<(Staged, Footprint)>) {
        let installation = rig.installation();
        let auth = authenticated(ctx.request, key);
        let epoch = native_session_epoch(&rig.account).unwrap();
        let mut guard = DesktopReloadGuard::new(ctx.request, &installation);
        let staged = stage_or_discard(
            ctx,
            &auth,
            epoch,
            Some(rig.store()),
            &installation,
            &mut guard,
        )
        .await;
        (auth, staged)
    }

    async fn settle_it(
        rig: &Rig,
        ctx: &Context<'_>,
        auth: &Authenticated,
        staged: Staged,
        footprint: Footprint,
    ) -> ToolActivationProjection {
        let epoch = native_session_epoch(&rig.account).unwrap();
        settle(ctx, auth, epoch, staged, footprint, &rig.installation()).await
    }

    /// 前后半段连着走一遍，中间不插故障。
    async fn activate(rig: &Rig, model: &str, key: &str) -> ToolActivationProjection {
        let request = request_for(model);
        let ctx = rig.context(&request);
        let (auth, staged) = stage_it(rig, &ctx, key).await;
        let (staged, footprint) = staged.unwrap();
        settle_it(rig, &ctx, &auth, staged, footprint).await
    }

    #[tokio::test]
    async fn first_activation_writes_settings_credential_and_a_finished_journal() {
        let rig = Rig::new("rehearsal-first");
        let projection = activate(&rig, "kimi-k3", KEY_A).await;
        assert_eq!(
            (projection.status, projection.reason_code),
            ("ready", "configuration_ready")
        );
        let root: Value = serde_json::from_slice(&rig.settings()).unwrap();
        let providers = root["providers"].as_array().unwrap();
        assert_eq!(providers[0]["id"], "yeschoy");
        assert_eq!(providers[0]["auth"]["value"], KEY_A);
        assert!(providers
            .iter()
            .any(|p| p["id"] == "mine" && p["auth"]["value"] == "keep"));
        let credential = tool_credentials::load(TOOL).unwrap();
        assert_eq!(credential.api_key, KEY_A);
        assert!(credential.pasted_key);
        assert_eq!(rig.journal_pending(), Some(false));
    }

    #[tokio::test]
    async fn cancelling_after_the_commit_puts_the_previous_connection_back() {
        let rig = Rig::new("rehearsal-cancel-after");
        assert_eq!(activate(&rig, "kimi-k3", KEY_A).await.status, "ready");
        let settings_a = rig.settings();
        let credential_a = tool_credentials::snapshot(TOOL).unwrap();
        assert!(credential_a.is_some());

        let request = request_for("glm-5.3-flash");
        let ctx = rig.context(&request);
        let (auth, staged) = stage_it(&rig, &ctx, KEY_B).await;
        let (staged, footprint) = staged.unwrap();
        // 暂存阶段不写设置也不写凭据。
        assert_eq!(rig.settings(), settings_a);
        assert_eq!(tool_credentials::snapshot(TOOL).unwrap(), credential_a);
        assert_eq!(rig.journal_pending(), Some(true));

        // 取消在提交之后才被看到：`finish` 前的那次检查会让这次接入失败，
        // 原因码 `activation_cancelled` 本身就说明文件和凭据已经写过一遍。
        rig.cancellation.request();
        let projection = settle_it(&rig, &ctx, &auth, staged, footprint).await;
        assert_eq!(
            (projection.status, projection.reason_code),
            ("configuration_failed", "activation_cancelled")
        );
        assert_eq!(rig.settings(), settings_a);
        assert_eq!(tool_credentials::snapshot(TOOL).unwrap(), credential_a);
        assert_eq!(rig.journal_pending(), Some(false));
    }

    #[tokio::test]
    async fn an_outside_edit_before_the_commit_is_kept_and_the_credential_goes_back() {
        let rig = Rig::new("rehearsal-outside-edit");
        assert_eq!(activate(&rig, "kimi-k3", KEY_A).await.status, "ready");
        let credential_a = tool_credentials::snapshot(TOOL).unwrap();

        let request = request_for("glm-5.3-flash");
        let ctx = rig.context(&request);
        let (auth, staged) = stage_it(&rig, &ctx, KEY_B).await;
        let (staged, footprint) = staged.unwrap();
        // 用户（或别的工具）在我们暂存之后改了文件：提交要拒绝，而且不能覆盖它。
        // 凭据是先于文件发布的，所以这里验的是「凭据发布了、文件被拒」时凭据能还回去。
        let edited = br#"{"$schemaVersion":1,"providers":[],"edited":"by someone else"}"#;
        std::fs::write(rig.settings_path(), edited).unwrap();

        let projection = settle_it(&rig, &ctx, &auth, staged, footprint).await;
        assert_eq!(
            (projection.status, projection.reason_code),
            ("external_override", "higher_precedence_override")
        );
        assert_eq!(rig.settings(), edited);
        assert_eq!(tool_credentials::snapshot(TOOL).unwrap(), credential_a);
        assert_eq!(rig.journal_pending(), Some(false));
    }

    #[tokio::test]
    async fn the_next_activation_undoes_one_that_stopped_after_publishing() {
        let rig = Rig::new("rehearsal-crash");
        let request = request_for("kimi-k3");
        let ctx = rig.context(&request);
        {
            let (_auth, staged) = stage_it(&rig, &ctx, KEY_A).await;
            let (mut staged, _footprint) = staged.unwrap();
            publish(
                &staged.journal.record,
                TOOL,
                &staged.credential,
                &mut staged.prepared,
            )
            .unwrap();
            // 到这里什么都不收尾，等于发布之后掉了电。
        }
        assert_eq!(rig.journal_pending(), Some(true));
        assert_ne!(rig.settings(), THEIRS);
        assert!(tool_credentials::snapshot(TOOL).unwrap().is_some());

        let installation = rig.installation();
        let mut guard = DesktopReloadGuard::new(&request, &installation);
        finish_interrupted(&ctx, &rig.store(), &installation, &mut guard)
            .await
            .unwrap();
        assert_eq!(rig.settings(), THEIRS);
        assert_eq!(tool_credentials::snapshot(TOOL).unwrap(), None);
        assert_eq!(rig.journal_pending(), None);
    }

    #[tokio::test]
    async fn cancelling_before_staging_leaves_nothing_behind() {
        let rig = Rig::new("rehearsal-cancel-before");
        rig.cancellation.request();
        let request = request_for("kimi-k3");
        let ctx = rig.context(&request);
        let (_auth, staged) = stage_it(&rig, &ctx, KEY_A).await;
        let Err(refused) = staged else {
            panic!("取消之后暂存不该成功");
        };
        assert_eq!(
            refused.projection(&request).reason_code,
            "activation_cancelled"
        );
        assert_eq!(rig.settings(), THEIRS);
        assert_eq!(tool_credentials::snapshot(TOOL).unwrap(), None);
        assert_eq!(rig.journal_pending(), None);
    }

    #[tokio::test]
    async fn discarding_after_the_journal_is_written_takes_the_journal_back() {
        let rig = Rig::new("rehearsal-discard");
        let request = request_for("kimi-k3");
        let ctx = rig.context(&request);
        let (auth, staged) = stage_it(&rig, &ctx, KEY_A).await;
        let (staged, mut footprint) = staged.unwrap();
        assert_eq!(rig.journal_pending(), Some(true));
        // `stage` 在日志记下之后停下时，就是把日志交给 footprint 再返回。
        footprint.journal = Some(staged.journal);
        footprint.discard(&auth.tokens(), &auth.origin).await;
        assert_eq!(rig.settings(), THEIRS);
        assert_eq!(tool_credentials::snapshot(TOOL).unwrap(), None);
        assert_eq!(rig.journal_pending(), None);
    }
}
