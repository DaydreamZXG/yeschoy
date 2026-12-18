//! 本地桥共用的骨架：监听、优雅停机、换凭据不打断在途请求。
//!
//! 每个被接入的工具有自己的一座本地桥（Claude Code → `15728/claude-code`、
//! Claude Desktop → `15729/claude-desktop`、Codex → `15731/codex`）。
//! 端口、路由和协议各不相同，**但起停与状态管理完全一样**。
//!
//! 抽出来共用而不是各写一份，是因为这里有一段不显眼但很讲究的逻辑：
//! 用户在应用已经开着的时候重新接入，凭据要换，而**在途请求不能断**
//! —— 所以检查、换状态、起停全压在同一把锁下，状态本身再套一层 `RwLock`
//! 让处理函数随时读到最新的。复制样板不可怕，复制这种东西才可怕。
//!
//! 各座桥自己提供的只有一个 router 工厂（`RouterFactory`）：一行，
//! 把自己的 `dispatch` 挂上去。用函数指针而不是泛型，是为了让这个类型
//! 保持可以直接存进 adapter 结构体里，不必带类型参数传染上去。

pub(crate) mod context_overflow;
pub(crate) mod pipeline;
pub mod upstream;

use crate::net_route::StationRoute;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::Router;
use tokio::{
    net::TcpListener,
    sync::{broadcast, oneshot, Mutex, RwLock},
    task::JoinHandle,
};

use crate::tool_credentials::ToolCredential;

/// 桥起来了、并且真的收到过一次成功请求。接入流程用它把「配置写好了」
/// 和「首次使用验证过了」分成两级。
#[derive(Clone, Debug)]
pub struct VerificationEvent;

/// 桥为什么没起来。桥在适配器下面一层，不认识适配器的错误类型；适配器那边用
/// `From` 换成 `AdapterFailure`（见 `tool_adapters`）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BridgeFailure {
    /// 凭据里没有合规的本地令牌。
    NoLocalToken,
    /// 端口被占着：多半是上次开的终端窗口还留着，界面要能说清楚。
    PortBusy,
    Failed,
}

/// 转发到中转站用的 HTTP 客户端。
///
/// `redirect: none` 与 `retry: never` 是有意的：这条路上我们**不替用户重试**
/// ——请求可能已经被上游计费，重发一次就是重复扣费；重定向则可能把凭据
/// 带到另一个域名去。
pub(crate) fn upstream_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .station_route(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(600))
        .build()
}

/// 一座桥运行时的全部状态。各座桥的 `dispatch` 从这里取。
pub struct BridgeState {
    pub(crate) credential: ToolCredential,
    pub(crate) local_token: String,
    /// 这座桥的 URL 前缀（`/claude-desktop`、`/codex`……）。
    /// 同一个端口上区分不同工具，也让不带前缀的请求直接 404。
    pub(crate) prefix: &'static str,
    pub(crate) client: reqwest::Client,
    pub(crate) events: broadcast::Sender<VerificationEvent>,
}

/// 处理函数看到的状态句柄。外层 `RwLock` 让换凭据对在途请求透明。
pub(crate) type SharedState = Arc<RwLock<Arc<BridgeState>>>;

/// 各座桥把自己的路由挂上去。
pub(crate) type RouterFactory = fn(SharedState) -> Router;

struct Running {
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
    credential: ToolCredential,
    events: broadcast::Sender<VerificationEvent>,
    state: SharedState,
}

#[derive(Clone)]
pub struct LocalBridgeRuntime {
    address: &'static str,
    prefix: &'static str,
    router: RouterFactory,
    runtime: Arc<Mutex<Option<Running>>>,
    retrying: Arc<AtomicBool>,
}

impl LocalBridgeRuntime {
    pub fn new(address: &'static str, prefix: &'static str, router: RouterFactory) -> Self {
        Self {
            address,
            prefix,
            router,
            runtime: Arc::new(Mutex::new(None)),
            retrying: Arc::new(AtomicBool::new(false)),
        }
    }

    pub async fn start(
        &self,
        credential: ToolCredential,
    ) -> Result<broadcast::Receiver<VerificationEvent>, BridgeFailure> {
        self.start_with(credential, true).await
    }

    /// 和 `start` 一样起桥，但桥已经在跑时什么都不动：后台重试拿的是磁盘上
    /// 存的那份凭据，可能比用户刚接入、桥正在用的那份旧。
    pub(crate) async fn start_if_idle(
        &self,
        credential: ToolCredential,
    ) -> Result<(), BridgeFailure> {
        self.start_with(credential, false).await.map(|_| ())
    }

    async fn start_with(
        &self,
        credential: ToolCredential,
        replace_running: bool,
    ) -> Result<broadcast::Receiver<VerificationEvent>, BridgeFailure> {
        let local_token = credential
            .local_gateway_token
            .clone()
            .filter(|value| value.starts_with("ycg-") && value.len() == 68)
            .ok_or(BridgeFailure::NoLocalToken)?;
        // Opening an already configured app must not interrupt its requests:
        // check, update and start all happen under the same lock as stop.
        let mut slot = self.runtime.lock().await;
        if let Some(running) = slot.as_mut() {
            if !running.task.is_finished() {
                if replace_running && running.credential != credential {
                    let previous = running.state.read().await.clone();
                    *running.state.write().await = Arc::new(BridgeState {
                        credential: credential.clone(),
                        local_token,
                        prefix: self.prefix,
                        client: previous.client.clone(),
                        events: running.events.clone(),
                    });
                    running.credential = credential;
                }
                return Ok(running.events.subscribe());
            }
        }
        if let Some(mut previous) = slot.take() {
            if let Some(shutdown) = previous.shutdown.take() {
                let _ = shutdown.send(());
            }
            previous.task.abort();
            let _ = previous.task.await;
        }
        let listener = TcpListener::bind(self.address)
            .await
            .map_err(bind_failure)?;
        keep_out_of_child_processes(&listener);
        let (events, receiver) = broadcast::channel(8);
        let state: SharedState = Arc::new(RwLock::new(Arc::new(BridgeState {
            credential: credential.clone(),
            local_token,
            prefix: self.prefix,
            client: upstream_client().map_err(|_| BridgeFailure::Failed)?,
            events: events.clone(),
        })));
        let router = (self.router)(state.clone());
        let (shutdown, shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });
        *slot = Some(Running {
            shutdown: Some(shutdown),
            task,
            credential,
            events,
            state,
        });
        Ok(receiver)
    }

    /// 桥现在替哪一份接入转发；没在跑就是 `None`。
    #[cfg(any(test, feature = "test-support"))]
    pub async fn serving(&self) -> Option<ToolCredential> {
        let slot = self.runtime.lock().await;
        slot.as_ref()
            .filter(|running| !running.task.is_finished())
            .map(|running| running.credential.clone())
    }

    pub async fn stop(&self) {
        let runtime = self.runtime.lock().await.take();
        if let Some(mut runtime) = runtime {
            if let Some(shutdown) = runtime.shutdown.take() {
                let _ = shutdown.send(());
            }
            runtime.task.abort();
            let _ = runtime.task.await;
        }
    }
}

const PORT_RETRY_INTERVAL: Duration = Duration::from_secs(3);

/// 打开应用时桥起不来、原因是端口被占着：多半是旧版接入时开的终端窗口还带着
/// 那个端口（0.5.1 及以前的监听套接字会被子进程继承，客户端退了它也不放）。
/// 用户关掉那个窗口端口就空出来了，不该还要再重开一次客户端。所以在后台隔几秒
/// 再试，直到起来，或者 `wanted` 说这份接入已经不指向桥了。
struct RetryGuard(Arc<AtomicBool>);

impl Drop for RetryGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub fn retry_while_port_busy<W>(bridge: LocalBridgeRuntime, label: &'static str, wanted: W)
where
    W: Fn() -> Option<ToolCredential> + Send + 'static,
{
    retry_while_port_busy_every(bridge, label, PORT_RETRY_INTERVAL, wanted);
}

fn retry_while_port_busy_every<W>(
    bridge: LocalBridgeRuntime,
    label: &'static str,
    interval: Duration,
    wanted: W,
) -> bool
where
    W: Fn() -> Option<ToolCredential> + Send + 'static,
{
    // 多次恢复检查（如开机后又点开窗口）可能先后遇到端口占用；同一座桥只留
    // 一条后台重试循环，避免重复起协程。
    if bridge.retrying.swap(true, Ordering::AcqRel) {
        return false;
    }
    let guard = RetryGuard(bridge.retrying.clone());
    log::warn!("{label} stage=resume_start_failed reason=local_port_busy retry=background");
    tokio::spawn(async move {
        let _guard = guard;
        loop {
            tokio::time::sleep(interval).await;
            let Some(credential) = wanted() else {
                log::info!("{label} stage=resume_retry outcome=no_longer_configured");
                return;
            };
            match bridge.start_if_idle(credential).await {
                Ok(()) => {
                    log::info!("{label} stage=resume_retry outcome=started");
                    return;
                }
                Err(BridgeFailure::PortBusy) => {}
                Err(failure) => {
                    log::warn!("{label} stage=resume_retry outcome=failed reason={failure:?}");
                    return;
                }
            }
        }
    });
    true
}

/// 端口被占着时单独报出来：多半是上次开的终端窗口还留着，界面要能说清楚。
fn bind_failure(error: std::io::Error) -> BridgeFailure {
    match error.kind() {
        std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied => {
            BridgeFailure::PortBusy
        }
        _ => BridgeFailure::Failed,
    }
}

/// Windows 上 tokio（mio）建的监听套接字是可继承的，而 `Command::spawn` 总是让
/// 子进程继承句柄：接入时开的终端会带走这个端口，客户端退出后端口也不放，
/// 下次接入就起不来桥。
#[cfg(windows)]
fn keep_out_of_child_processes(listener: &TcpListener) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    let handle = listener.as_raw_socket() as HANDLE;
    // SAFETY: the socket is owned by `listener`, which outlives this call.
    if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
        log::warn!("local_bridge inherit_flag=unchanged");
    }
}

#[cfg(not(windows))]
fn keep_out_of_child_processes(_: &TcpListener) {}

#[cfg(test)]
mod tests;

/// 常数时间比较：本地令牌、Codex 配置里那把限定范围的站点密钥都用它比，不让
/// 比较耗时泄露前几个字节对没对上。
pub fn secure_equal(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(
            left.get(index).copied().unwrap_or_default()
                ^ right.get(index).copied().unwrap_or_default(),
        );
    }
    difference == 0
}

#[cfg(test)]
mod secure_equal_tests {
    use super::{retry_while_port_busy_every, secure_equal, LocalBridgeRuntime, SharedState};
    use axum::Router;
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::Duration,
    };

    fn empty_router(_: SharedState) -> Router {
        Router::new()
    }

    #[test]
    fn secure_comparison_requires_exact_value() {
        assert!(secure_equal("sk-example", "sk-example"));
        assert!(!secure_equal("sk-example", "sk-other"));
        assert!(!secure_equal("", "sk-example"));
    }

    #[tokio::test]
    async fn port_busy_retry_deduplicates_and_releases_flag_on_exit() {
        let bridge = LocalBridgeRuntime::new("127.0.0.1:0", "/test", empty_router);
        let keep_waiting = Arc::new(AtomicBool::new(true));
        let flag = keep_waiting.clone();
        assert!(retry_while_port_busy_every(
            bridge.clone(),
            "test_bridge",
            Duration::from_millis(20),
            move || {
                // Keep returning None once flag flips so the loop exits cleanly.
                if flag.load(Ordering::Acquire) {
                    Some(crate::tool_credentials::ToolCredential {
                        origin: "https://example.com".into(),
                        model_id: "m".into(),
                        api_key: "sk-test".into(),
                        local_gateway_token: None,
                        claude_transport: None,
                        codex_transport: None,
                        workbuddy_transport: None,
                        pasted_key: false,
                        models: Vec::new(),
                    })
                } else {
                    None
                }
            },
        ));
        // Second call while first retry task is active must be suppressed.
        assert!(!retry_while_port_busy_every(
            bridge.clone(),
            "test_bridge",
            Duration::from_millis(20),
            || None,
        ));
        keep_waiting.store(false, Ordering::Release);
        // Wait for task to exit and drop RetryGuard.
        for _ in 0..40 {
            if !bridge.retrying.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!bridge.retrying.load(Ordering::Acquire));
    }
}
