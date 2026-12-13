//! 已接入连接的查看与还原：用户退出时的还原、连接列表的检查，
//! 以及旧版本留下的、没有回执的配置怎么认领。

use super::*;

/// Called only by the exit owner after admission closes and active operations
/// drain. Blocking storage work stays off the UI/async executor. No remote keys
/// are revoked, and missing originals fail visibly instead of inventing them.
pub(crate) async fn restore_connection_for_exit(tool: &'static str) -> Result<(), ()> {
    let _guard = tokio::time::timeout(CONNECTION_LOCK_WAIT_TIMEOUT, ACTIVATION_LOCK.lock())
        .await
        .map_err(|_| ())?;
    let needs_restore = tokio::time::timeout(
        CONNECTION_INSPECTION_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            let store = Store::open(false).map_err(|_| ())?;
            let projection = inspect_connection(tool, Ok(store.as_ref()));
            match projection.state {
                "not_connected" => Ok(false),
                "unavailable" | "legacy" => Err(()),
                _ if projection.restore_mode != "original" => Err(()),
                _ => Ok(true),
            }
        }),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())??;
    if !needs_restore {
        return Ok(());
    }
    crate::exit_restore::after_normal_close(
        async {
            if desktop_lifecycle::requires_reload(tool) {
                // Multiple installations are ambiguous: never guess which to close.
                let installation = tool_adapters::resolve_installation(tool, "")
                    .await
                    .map_err(|_| ())?;
                desktop_lifecycle::quit_for_exit_restore(tool, &installation.path)
                    .await
                    .map_err(|_| ())?;
            }
            Ok(())
        },
        || async {
            tokio::task::spawn_blocking(move || {
                let _process_guard = connection_recovery::operation_lock().map_err(|_| ())?;
                let store = Store::open(false).map_err(|_| ())?.ok_or(())?;
                let Some(mut record) = store.load(tool).map_err(|_| ())? else {
                    return Ok(());
                };
                if !record.original_known {
                    return Err(());
                }
                record.pending = true;
                store.save(&record).map_err(|_| ())?;
                connection_recovery::restore_files(&record).map_err(|_| ())?;
                if tool == "codex_desktop" {
                    let home = crate::platform::user_home().ok_or(())?;
                    crate::codex_history_takeover::restore(&home).map_err(|_| ())?;
                }
                // 和 `manage_tool_connections_v1` 的 restore 分支同款：接入时挪走
                // 的 claude.ai 登录态一起搬回去。回执里不记「挪没挪」，而没备份
                // 时 `restore` 本来就什么都不做，所以对 claude_code 一律调。
                if tool == "claude_code" {
                    crate::claude_login_takeover::restore().map_err(|_| ())?;
                }
                tool_credentials::restore(tool, None).map_err(|_| ())?;
                store.remove(tool).map_err(|_| ())?;
                crate::request_diagnostics::clear(tool);
                Ok(())
            })
            .await
            .map_err(|_| ())?
        },
    )
    .await
}

pub(super) fn inspect_connection(
    tool: &str,
    store: std::result::Result<Option<&Store>, ()>,
) -> ConnectionProjection {
    // Keychain/Credential Manager reads can block. Reuse one read per tool for
    // both legacy detection and the model projection.
    let credential = tool_credentials::load(tool);
    let mut projection = ConnectionProjection::empty(tool);
    let stored = match store {
        Ok(Some(store)) => store.load(tool),
        Ok(None) => Ok(None),
        Err(()) => Err(connection_recovery::Failure::Storage),
    };
    match stored {
        Ok(Some(record)) => {
            projection.state = if record.pending {
                "recovery_pending"
            } else if connection_recovery::configuration_matches(&record)
                && !connection_recovery::requires_gateway_migration(tool, &record)
            {
                "connected"
            } else {
                "changed"
            };
            projection.restore_mode = if record.original_known {
                "original"
            } else {
                "remove_yeschoy"
            };
            projection.model_id = record.receipt.model_id;
            projection.line_id = record.receipt.line_id;
            projection.billing_group = record.receipt.billing_group;
            projection.updated_at_epoch_ms = record.receipt.updated_at_epoch_ms;
            projection.requires_background = record.receipt.requires_background;
            projection.reason_code = projection.state;
        }
        Err(_) => {
            projection.state = "unavailable";
            projection.reason_code = "recovery_storage_unavailable";
        }
        Ok(None) => match &credential {
            Ok(credential) => {
                projection.state = "legacy";
                projection.restore_mode = "remove_yeschoy";
                projection.model_id = credential.model_id.clone();
                projection.line_id = if credential.origin == "https://api.yeschoy.com" {
                    "global_accelerated"
                } else {
                    "mainland_optimized"
                }
                .into();
                projection.requires_background = needs_background(tool, credential);
                projection.reason_code = "original_settings_unavailable";
            }
            Err(CredentialFailure::Missing) => {}
            Err(_) => {
                projection.state = "unavailable";
                projection.reason_code = "secure_storage_unavailable";
            }
        },
    }
    if let Ok(credential) = &credential {
        projection.models = credential
            .models
            .iter()
            .map(|m| ModelBinding {
                model_id: m.model_id.clone(),
                billing_group: m.billing_group.clone(),
            })
            .collect();
        if projection.models.is_empty()
            && !projection.model_id.is_empty()
            && !projection.billing_group.is_empty()
        {
            projection.models.push(ModelBinding {
                model_id: projection.model_id.clone(),
                billing_group: projection.billing_group.clone(),
            });
        }
        if projection.state == "changed"
            && credential.has_model_set()
            && crate::platform::user_home().is_some_and(|home| {
                crate::tool_adapters::validate_settings(&home, tool, credential).is_ok()
            })
        {
            projection.state = "connected";
            projection.reason_code = "connected";
        }
        projection.requires_background = needs_background(tool, credential);
    }
    projection.last_request = crate::request_diagnostics::latest(tool);
    projection
}

pub(crate) async fn inspect_on_worker<T: Send + 'static>(
    lock: &'static tokio::sync::Mutex<()>,
    deadline: Duration,
    inspect: impl FnOnce() -> T + Send + 'static,
) -> Result<T, &'static str> {
    tokio::time::timeout(deadline, async move {
        let guard = tokio::time::timeout(CONNECTION_LOCK_WAIT_TIMEOUT, lock.lock())
            .await
            .map_err(|_| "connection_operation_busy")?;
        // Same blocking-worker boundary as the existing provider commands. Keep
        // the write lock in the worker even if the caller times out: an OS read
        // cannot be cancelled safely, and must not overlap configuration writes.
        tauri::async_runtime::spawn_blocking(move || {
            let _guard = guard;
            inspect()
        })
        .await
        .map_err(|_| "connection_inspection_failed")
    })
    .await
    .map_err(|_| "connection_inspect_timed_out")?
}

pub(super) fn inspect_connections(store: Result<Option<&Store>, ()>) -> Vec<ConnectionProjection> {
    inspect_connections_with(|tool| inspect_connection(tool, store))
}

pub(super) fn inspect_connections_with(
    mut inspect: impl FnMut(&str) -> ConnectionProjection,
) -> Vec<ConnectionProjection> {
    SLUGS
        .iter()
        .map(|tool| {
            // A single adapter must not discard the other six local results.
            // No writes/recovery take place here; preserve an unknown state
            // for the failed tool and never expose the raw panic payload.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inspect(tool))).unwrap_or_else(
                |_| {
                    let mut projection = ConnectionProjection::empty(tool);
                    projection.state = "unavailable";
                    projection.reason_code = "connection_inspection_failed";
                    projection
                },
            )
        })
        .collect()
}

pub(crate) fn needs_background(tool: &str, credential: &ToolCredential) -> bool {
    // Nothing of ours has to keep running: both read their key from a file.
    if matches!(tool, "workbuddy" | "dsh_desktop" | "cursorpp" | "zcode") {
        return false;
    }
    credential.has_model_set()
        || matches!(
            tool,
            "claude_desktop" | "dsh_web" | "opencode" | "cline" | "hermes" | "openclaw"
        )
        || credential.claude_transport.as_deref() == Some("chat_bridge")
        || credential.codex_transport.as_deref() == Some("chat_bridge")
}

pub(super) fn legacy_paths(tool: &str) -> Result<Vec<std::path::PathBuf>, AdapterFailure> {
    let home = crate::platform::user_home()
        .ok_or(AdapterFailure::ConfigurationFailed("home_unavailable"))?;
    Ok(match tool {
        "claude_code" => vec![home.join(".claude/settings.json")],
        "codex_desktop" => {
            let config_dir = codex_desktop::config_dir(&home)?;
            vec![
                config_dir.join("config.toml"),
                config_dir.join("yeschoy-model-catalog.json"),
            ]
        }
        "claude_desktop" => {
            let (a, b, c, d) = claude_desktop::current_paths(&home)?;
            vec![a, b, c, d]
        }
        "pi" => vec![
            home.join(".pi/agent/models.json"),
            home.join(".pi/agent/settings.json"),
        ],
        // DSH 0.2 moves `settings.yaml` into the web profile's patch and
        // renames it, so a connection from before the journal may now live
        // there instead. Only files that exist are taken.
        "dsh_web" => {
            let root = dsh_web::dsh_home(&home, std::env::var_os("DSH_HOME"))?;
            vec![
                root.join("settings.yaml"),
                root.join("profiles/web/cordis.patch.yml"),
            ]
        }
        "workbuddy" => vec![home.join(".workbuddy/models.json")],
        // Support began with the recovery journal: nothing legacy.
        "opencode" | "cline" | "hermes" | "openclaw" | "cursorpp" | "zcode" => Vec::new(),
        // Desktop support began with the recovery journal: nothing legacy.
        "dsh_desktop" => Vec::new(),
        _ => return Err(AdapterFailure::UnsupportedProfile),
    })
}

pub(super) fn legacy_recovery(
    store: &Store,
    tool: &str,
) -> Result<Option<connection_recovery::Record>, ()> {
    let credential = match tool_credentials::load(tool) {
        Ok(value) => value,
        Err(CredentialFailure::Missing) => return Ok(None),
        Err(_) => return Err(()),
    };
    let mut changes = Vec::new();
    for path in legacy_paths(tool).map_err(|_| ())? {
        let before = tool_adapters::common::snapshot(&path).map_err(|_| ())?;
        if let Some(bytes) = &before {
            let transaction = tool_adapters::common::FileTransaction::stage_with_snapshot(
                path,
                before.clone(),
                bytes.clone(),
            )
            .map_err(|_| ())?;
            changes.extend_from_slice(transaction.changes());
        }
    }
    if changes.is_empty() {
        return Ok(None);
    }
    let receipt = Receipt {
        tool_id: tool.into(),
        model_id: credential.model_id.clone(),
        line_id: if credential.origin == "https://api.yeschoy.com" {
            "global_accelerated"
        } else {
            "mainland_optimized"
        }
        .into(),
        billing_group: String::new(),
        updated_at_epoch_ms: 0,
        requires_background: needs_background(tool, &credential),
    };
    store
        .begin(receipt, &changes, Some(&credential))
        .map(Some)
        .map_err(|_| ())
}
