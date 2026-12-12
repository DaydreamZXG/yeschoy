//! 还原引擎（`connection_recovery`）向各个应用要的东西。
//!
//! 引擎只管加密日志、三方合并和文件格式，不认识任何一个应用。凡是「这个应用的文件里
//! 哪些是我们的」「应用自己改过之后怎么还」这类要看应用的事，都由适配器回答，经这里
//! 按 `ToolId` 穷尽分派：新增应用必须在 `rules` 里写明，编译器会指出来。
//!
//! 每个方法都有默认实现（「这个应用没有这回事」），应用只填自己有的。别在这里加不止
//! 一个应用用得上之外的方法：方法越多，新增应用要想的事越多。

use std::path::Path;

use super::{
    claude_code, claude_desktop, cline, codex_desktop, cursorpp, dsh_web, hermes, openclaw,
    opencode, pi, workbuddy, zcode,
};
use crate::tool_registry::ToolId;

pub(crate) trait ToolRecovery {
    /// 文件是不是还是接入时写下的样子。有的应用自己和用户平时就会改这份文件，只看
    /// 我们写的那一块还在不在、还是不是那个样子。`None`：这份文件不归我管，按字节比。
    fn still_ours(&self, _path: &Path, _ours: &[u8], _now: &[u8]) -> Option<bool> {
        None
    }

    /// 这份文件按现在的型号目录重写后的样子：能不能看图、思考档位、上下文长度这些
    /// 按目录填的项。不用改、认不出都是 `None`。
    fn refreshed(&self, _path: &Path, _bytes: &[u8]) -> Option<Vec<u8>> {
        None
    }

    /// 配置里写的取密钥命令换成客户端现在的位置之后的样子。不用换、认不出都是
    /// `None`。除了那条路径，一个字节都不动。只有 `ToolSpec.helper_served` 的应用要填。
    fn followed(
        &self,
        _path: &Path,
        _bytes: &[u8],
        _current: &Path,
        _quote: fn(&str) -> String,
    ) -> Option<Vec<u8>> {
        None
    }
}

pub(crate) fn rules(tool: ToolId) -> &'static dyn ToolRecovery {
    match tool {
        ToolId::ClaudeCode => &claude_code::Recovery,
        ToolId::ClaudeDesktop => &claude_desktop::Recovery,
        ToolId::CodexDesktop => &codex_desktop::Recovery,
        ToolId::Pi => &pi::Recovery,
        ToolId::Opencode => &opencode::Recovery,
        ToolId::DshWeb => &dsh_web::WebRecovery,
        ToolId::Workbuddy => &workbuddy::Recovery,
        ToolId::DshDesktop => &dsh_web::DesktopRecovery,
        ToolId::Cline => &cline::Recovery,
        ToolId::Hermes => &hermes::Recovery,
        ToolId::Openclaw => &openclaw::Recovery,
        ToolId::Cursorpp => &cursorpp::Recovery,
        ToolId::Zcode => &zcode::Recovery,
    }
}

/// JSON 配置里的取密钥命令跟着客户端换位置：按 JSON 里实际写的样子（转义后）整段
/// 替换，文件的缩进和别的字段原样不动。`commands` 是调用方从同一份文本里读出来的。
pub(crate) fn follow_commands_in_json(
    text: &str,
    commands: &[&str],
    tool: ToolId,
    current: &Path,
    quote: fn(&str) -> String,
) -> Option<Vec<u8>> {
    let written = |command: &str| {
        let encoded = serde_json::to_string(command).ok()?;
        Some(encoded[1..encoded.len() - 1].to_owned())
    };
    let mut next = text.to_owned();
    let mut changed = false;
    for command in commands {
        let Some(followed) = crate::legacy::followed_command(command, tool.slug(), current, quote)
        else {
            continue;
        };
        let (old, new) = (written(command)?, written(&followed)?);
        if !next.contains(&old) {
            return None;
        }
        next = next.replace(&old, &new);
        changed = true;
    }
    changed.then(|| next.into_bytes())
}
