//! 还原引擎（`connection_recovery`）向各个应用要的东西。
//!
//! 引擎只管加密日志、三方合并和文件格式，不认识任何一个应用。凡是「这个应用的文件里
//! 哪些是我们的」「应用自己改过之后怎么还」这类要看应用的事，都由适配器回答，经这里
//! 按 `ToolId` 穷尽分派：新增应用必须在 `rules` 里写明，编译器会指出来。
//!
//! 每个方法都有默认实现（「这个应用没有这回事」），应用只填自己有的；没有必需项。
//! 方法分五组：认文件（`still_ours`）、还原（`restore_whole`、`forget_touch`、`settle`、
//! `without_imported_copy`）、旧接入（`legacy_*`、`outdated_gateway`）、跟着更新
//! （`refreshed`、`followed`）、流程开关（其余几个）。加新方法前先想：是不是已有的哪一处
//! 就能放下。

use std::{
    any::Any,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::common::FileChange;
use super::{
    claude_code, claude_desktop, cline, codex_desktop, cursorpp, dsh_web, hermes, openclaw,
    opencode, pi, workbuddy, zcode,
};
use crate::{tool_credentials::ToolCredential, tool_registry::ToolId};

/// 整份文件由应用自己还原之后的样子。
pub(crate) enum WholeFile {
    /// 文档：引擎按文件原来的格式写回。`None` 是这个文件该删。
    Document(Option<Value>),
    /// 已经是要写回的字节。`None` 是这个文件该删。
    Bytes(Option<Vec<u8>>),
}

/// 通用三方合并的输入：接入前、我们写的、现在的，都已经读成文档。
pub(crate) struct Merge<'a> {
    pub path: &'a Path,
    pub before: &'a Value,
    pub ours: &'a Value,
    pub now: &'a Value,
}

/// 清理一份旧接入文件的结果。
pub(crate) enum LegacyOutcome {
    /// 已经就地改好了文档，引擎照原格式写回。
    Edited,
    /// 整份文件留着不动。
    Keep,
    /// 整份文件都是我们的，拿走。
    Remove,
}

/// 清理旧接入（还原记录出现之前写下的）时，引擎交给应用的东西。
pub(crate) struct Legacy<'a> {
    pub tool: ToolId,
    pub path: &'a Path,
    pub credential: &'a ToolCredential,
    /// `credential.origin` 加上 `/v1`。
    pub origin_v1: String,
    /// 这条记录的某份文件接入前就带着我们的开关，见 `legacy_claims_mode`。
    pub owns_mode: bool,
}

impl Legacy<'_> {
    /// 配置里的这个值是不是我们写的取密钥命令。
    pub(crate) fn helper_matches(&self, value: &Value) -> bool {
        value
            .as_str()
            .is_some_and(|text| text.ends_with(&format!("credential-helper {}", self.tool.slug())))
    }
}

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

    /// 文件有应用自己的还法，通用的三方合并还不对：整份交给应用。`None`：这份文件走
    /// 通用的路。成功时是还原后的样子，和是否因为用户后来改过而留下了我们写的值。
    fn restore_whole(
        &self,
        _path: &Path,
        _before: Option<&[u8]>,
        _ours: &[u8],
        _now: &[u8],
    ) -> Option<Result<(WholeFile, bool), ()>> {
        None
    }

    /// 通用合并之前：应用自己运行时顺手改了、不算用户改动的地方，抹成我们写的样子，
    /// 免得被当成用户的改动留下。
    fn forget_touch(&self, _path: &Path, _ours: &Value, _now: &mut Value) {}

    /// 通用合并之后的收尾：应用自己重排、补默认值、新建又拿走整段这类，合并不知道的事。
    fn settle(&self, _merge: &Merge, _restored: &mut Value, _preserved: &mut bool) {}

    /// 没有接入前留下的记录可依：文件里这份是我们的配置被应用自己导入了一遍，
    /// 不是用户的，要从里面去掉。`None`：这份文件没有这回事。
    fn without_imported_copy(&self, _path: &Path, _bytes: &[u8]) -> Option<Result<Vec<u8>, ()>> {
        None
    }

    /// 旧接入（还原记录出现之前写的，没有「接入前的样子」可还）里，这份文件接入前
    /// 的样子表明某个全局开关是我们打开的。
    fn legacy_claims_mode(&self, _original: &Value) -> bool {
        false
    }

    /// 清理旧接入：只拿走能确认是我们写的那几项，从不凭空补出接入前的型号、凭据或
    /// 供应商。`Err`：这个应用没有旧接入，或者文件的形状不对。
    fn legacy_clean(&self, _legacy: &Legacy, _value: &mut Value) -> Result<LegacyOutcome, ()> {
        Err(())
    }

    /// 记录里写的是以前版本的端点，要重新接一遍才能用。只报告，从不改用户的文件。
    fn outdated_gateway(&self, _files: &[FileChange]) -> bool {
        false
    }

    /// 切换到一半失败时能回到上一次接好的样子：接入时要先把那一份存下来。
    fn keeps_rollback_checkpoint(&self) -> bool {
        false
    }

    /// 应用自己的新版本会增减这个应用的文件（只增，或者旧的已经不在了才减）。
    fn file_set_may_move(&self) -> bool {
        false
    }

    /// 还原要写的文件，应用自己的写入方也会锁；那几把锁在还原期间一直拿着。
    fn lock_for_restore(&self, _paths: &[PathBuf]) -> Result<Box<dyn Any>, ()> {
        Ok(Box::new(()))
    }

    /// 记录里的这份文件已经不在了，是应用自己搬走的，不算出了问题。
    fn may_have_been_moved_away(&self, _path: &Path) -> bool {
        false
    }
}

/// 从文档里拿掉一项；中间有一段不存在就什么也不做。
pub(crate) fn remove_at(root: &mut Value, path: &[&str]) {
    if let Some((last, parents)) = path.split_last() {
        let mut node = root;
        for key in parents {
            let Some(next) = node.get_mut(*key) else {
                return;
            };
            node = next;
        }
        if let Some(object) = node.as_object_mut() {
            object.remove(*last);
        }
    }
}

/// 记录里有哪份文件的内容提到了这个字符串（旧版本的本机端口之类）。
pub(crate) fn any_file_mentions(files: &[FileChange], needle: &str) -> bool {
    files
        .iter()
        .any(|file| std::str::from_utf8(&file.after).is_ok_and(|text| text.contains(needle)))
}

/// 顶层是数组、不是对象的配置文件。读文档的地方手里没有应用可问，所以按文件认。
pub(crate) fn is_list_document(path: &Path) -> bool {
    workbuddy::is_catalog(path) || dsh_web::is_profile_patch(path)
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
