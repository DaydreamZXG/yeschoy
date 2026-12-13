//! 已接好的连接：列出、还原、打开。

use tauri::State;

use crate::account_v2::AccountV2State;
use crate::open_connection::{self, OpenRequest, OpenResponse};
use crate::tool_activation::{self, ConnectionRequest, ConnectionResponse, Runtimes};
use crate::tool_adapters::{claude_code, claude_desktop, codex_desktop, dsh_web};

#[tauri::command]
pub(crate) async fn connection_manage(
    account_state: State<'_, AccountV2State>,
    claude_code_runtime: State<'_, claude_code::ClaudeCodeRuntimeState>,
    claude_runtime: State<'_, claude_desktop::ClaudeDesktopRuntimeState>,
    codex_runtime: State<'_, codex_desktop::CodexRuntimeState>,
    dsh_runtime: State<'_, dsh_web::DshRuntimeState>,
    request: ConnectionRequest,
) -> Result<ConnectionResponse, String> {
    let runtimes = Runtimes {
        claude_code: claude_code_runtime.inner(),
        claude_desktop: claude_runtime.inner(),
        codex: codex_runtime.inner(),
        dsh: dsh_runtime.inner(),
    };
    tool_activation::connection_manage(&account_state, runtimes, request).await
}

#[tauri::command]
pub(crate) async fn connection_open(
    claude_code: State<'_, claude_code::ClaudeCodeRuntimeState>,
    claude: State<'_, claude_desktop::ClaudeDesktopRuntimeState>,
    codex: State<'_, codex_desktop::CodexRuntimeState>,
    dsh: State<'_, dsh_web::DshRuntimeState>,
    request: OpenRequest,
) -> Result<OpenResponse, String> {
    let runtimes = Runtimes {
        claude_code: claude_code.inner(),
        claude_desktop: claude.inner(),
        codex: codex.inner(),
        dsh: dsh.inner(),
    };
    open_connection::connection_open(runtimes, request).await
}
