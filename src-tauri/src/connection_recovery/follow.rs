//! 已经接好的应用，跟着客户端和型号目录的变化把配置改到最新：取密钥命令换位置、
//! 按目录重写型号能力。只改还是我们写的样子的文件，用户改过的不碰。

use std::path::Path;

use super::{common, operation_lock, recovery_rules, still_ours, Failure, Result, Store};

/// 客户端改了名或挪了位置之后，把已接入应用里的取密钥命令改成现在的位置。
///
/// 只在“应用里现在的配置”和“我们上次写的配置”除了那条路径以外完全相同时才动：
/// 用户或别的工具改过的文件不碰，留给界面照常报“要修”。写文件和更新记录之间
/// 断电也没关系——下次启动两边仍然只差那条路径，会接着做完。
pub(super) fn follow_helper(
    store: &Store,
    tool: &str,
    current: &Path,
    quote: fn(&str) -> String,
) -> Result<bool> {
    let Some(mut record) = store.load(tool)? else {
        return Ok(false);
    };
    if record.pending || record.previous.is_some() || record.rollback_checkpoint.is_some() {
        return Ok(false);
    }
    let rules = recovery_rules(tool).ok_or(Failure::Invalid)?;
    let settle = |path: &Path, bytes: &[u8]| {
        rules
            .followed(path, bytes, current, quote)
            .unwrap_or_else(|| bytes.to_vec())
    };
    let mut writes = Vec::new();
    let mut recorded = false;
    for file in &mut record.files {
        let Some(live) = common::snapshot(&file.path).map_err(|_| Failure::Io)? else {
            return Ok(false);
        };
        let target = settle(&file.path, &file.after);
        if settle(&file.path, &live) != target {
            return Ok(false);
        }
        if live != target {
            writes.push((file.path.clone(), live, target.clone()));
        }
        if file.after != target {
            file.after = target;
            recorded = true;
        }
    }
    if writes.is_empty() && !recorded {
        return Ok(false);
    }
    // 写之前再看一眼：读完之后应用自己又存过设置的，这次不动它，也不记，下次
    // 启动再比。和接入时写文件用的是同一套（变了就不写，写到一半出错就退回）。
    let mut staged: Option<common::FileTransaction> = None;
    for (path, live, target) in writes {
        match staged.as_mut() {
            Some(transaction) => transaction.push_with_snapshot(path, Some(live), target),
            None => common::FileTransaction::stage_with_snapshot(path, Some(live), target)
                .map(|transaction| staged = Some(transaction)),
        }
        .map_err(|_| Failure::Io)?;
    }
    if let Some(mut transaction) = staged {
        match transaction.commit() {
            Ok(()) => {}
            Err(common::ConfigFailure::ExternalChange) => return Ok(false),
            Err(_) => return Err(Failure::Io),
        }
    }
    if recorded {
        store.save(&record)?;
    }
    Ok(true)
}

pub(super) fn refreshed_bytes(tool: &str, path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
    recovery_rules(tool)?.refreshed(path, bytes)
}

/// 型号目录更新以后（新版本带的、或者启动时拉到的），已经接好的应用里按目录写的
/// 型号能力还是接入那天的。不改的话，比如接的时候目录里还没有这个型号，应用就
/// 一直以为它不能看图、没有思考档位，只能让用户重新接一次。
///
/// 只动还是我们写的样子的配置：用户或别的工具改过的不碰，留给界面照常报“要修”。
/// 写文件和更新记录之间断电也没关系：下次启动时两边按目录改完仍然对得上，会接着做完。
pub(super) fn refresh_profiles(store: &Store, tool: &str) -> Result<bool> {
    let Some(mut record) = store.load(tool)? else {
        return Ok(false);
    };
    if record.pending || record.previous.is_some() || record.rollback_checkpoint.is_some() {
        return Ok(false);
    }
    let mut refreshed = record.clone();
    let mut recorded = false;
    for file in &mut refreshed.files {
        if let Some(after) = refreshed_bytes(tool, &file.path, &file.after) {
            file.after = after;
            recorded = true;
        }
    }
    // 每份文件只读一次：认它是不是我们写的、算改成什么、提交时比对有没有被
    // 动过，用的都是这一份。一份已经改完、另一份还没改（中途断电）也认。
    let mut staged: Option<common::FileTransaction> = None;
    for (file, fresh) in record.files.iter().zip(refreshed.files.iter_mut()) {
        let Some(live) = common::snapshot(&file.path).map_err(|_| Failure::Io)? else {
            // DSH 0.2 搬进 profile 以后会把 `settings.yaml` 改名，没了是正常的。
            if recovery_rules(tool).is_some_and(|rules| rules.may_have_been_moved_away(&file.path))
            {
                // 没写过的文件，记录里也照原样留着，断开时才认得出放回来的那份。
                fresh.after = file.after.clone();
                continue;
            }
            return Ok(false);
        };
        let ours = |after: &[u8]| live == after || still_ours(tool, &file.path, after, &live);
        if !ours(&file.after) && !ours(&fresh.after) {
            return Ok(false);
        }
        let Some(target) = refreshed_bytes(tool, &file.path, &live) else {
            continue;
        };
        match staged.as_mut() {
            Some(transaction) => {
                transaction.push_with_snapshot(file.path.clone(), Some(live), target)
            }
            None => {
                common::FileTransaction::stage_with_snapshot(file.path.clone(), Some(live), target)
                    .map(|transaction| staged = Some(transaction))
            }
        }
        .map_err(|_| Failure::Io)?;
    }
    let wrote = staged.is_some();
    if let Some(mut transaction) = staged {
        match transaction.commit() {
            Ok(()) => {}
            Err(common::ConfigFailure::ExternalChange) => return Ok(false),
            Err(_) => return Err(Failure::Io),
        }
    }
    if recorded {
        record.files = refreshed.files;
        store.save(&record)?;
    }
    Ok(wrote || recorded)
}

/// 启动时做一次，在恢复各个本地转发之前。
pub(crate) fn refresh_model_profiles() {
    let Ok(_lock) = operation_lock() else {
        return;
    };
    let Ok(Some(store)) = Store::open(false) else {
        return;
    };
    for tool in crate::tool_registry::TOOLS.iter().map(|spec| spec.slug) {
        let outcome = match refresh_profiles(&store, tool) {
            Ok(true) => "refreshed",
            Ok(false) => "unchanged",
            Err(_) => "failed",
        };
        log::info!("model_profiles stage=refresh tool={tool} outcome={outcome}");
    }
}

/// 启动时做一次。开发构建不做：不然在开发机上跑一下，就会把正式安装的那份
/// 客户端接好的应用改成指向开发目录里的程序。
pub(crate) fn follow_client_location() {
    if cfg!(debug_assertions) {
        return;
    }
    let Ok(current) = crate::tool_credentials::executable_path() else {
        return;
    };
    let Ok(_lock) = operation_lock() else {
        return;
    };
    let Ok(Some(store)) = Store::open(false) else {
        return;
    };
    let served = crate::tool_registry::TOOLS
        .iter()
        .filter(|spec| spec.helper_served)
        .map(|spec| spec.slug);
    for tool in served {
        let outcome = match follow_helper(
            &store,
            tool,
            Path::new(&current),
            crate::tool_credentials::shell_quote,
        ) {
            Ok(true) => "followed",
            Ok(false) => "unchanged",
            Err(_) => "failed",
        };
        log::info!("legacy stage=helper tool={tool} outcome={outcome}");
    }
}
