//! 领域层的 [`EventSink`] 落到 Tauri 上：进度事件经 `AppHandle` 发给界面。

use tauri::{AppHandle, Emitter, Runtime};

use crate::events::{EmitFailed, EventSink};

pub(crate) struct TauriEvents<R: Runtime = tauri::Wry> {
    app: AppHandle<R>,
    main_window_only: bool,
}

impl<R: Runtime> TauriEvents<R> {
    /// 发给所有窗口和监听者（站点连接的进度一向这样发）。
    pub(crate) fn broadcast(app: AppHandle<R>) -> Self {
        Self {
            app,
            main_window_only: false,
        }
    }

    /// 只发给主窗口（接入进度一向这样发）。
    pub(crate) fn to_main(app: AppHandle<R>) -> Self {
        Self {
            app,
            main_window_only: true,
        }
    }
}

impl<R: Runtime> EventSink for TauriEvents<R> {
    fn emit_json(&self, event: &'static str, payload: serde_json::Value) -> Result<(), EmitFailed> {
        let sent = if self.main_window_only {
            self.app.emit_to("main", event, payload)
        } else {
            self.app.emit(event, payload)
        };
        sent.map_err(|_| EmitFailed)
    }
}
