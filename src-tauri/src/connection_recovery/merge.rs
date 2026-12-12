//! 还原的通用部分：把配置读成文档、做三方合并、按原来的格式写回。
//!
//! 这里不认识任何一个应用。哪些文件整份由应用自己还、合并前后要不要插手，都问
//! `ToolRecovery`（见 `tool_adapters::recovery`）。

use std::{collections::BTreeSet, path::Path};

use serde_json::{Map, Value};

use super::{recovery_rules, Failure, FileChange, Result};
use crate::tool_adapters::recovery::{self, Merge, WholeFile};

pub(super) fn document(path: &Path, bytes: Option<&[u8]>) -> Result<Value> {
    let source = std::str::from_utf8(bytes.unwrap_or_default()).map_err(|_| Failure::Invalid)?;
    if source.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let value: Value = match path.extension().and_then(|p| p.to_str()) {
        Some("toml") => toml_edit::de::from_str(source).map_err(|_| Failure::Invalid)?,
        Some("yaml" | "yml") => serde_yaml::from_str(source).map_err(|_| Failure::Invalid)?,
        _ => json5::from_str(source).map_err(|_| Failure::Invalid)?,
    };
    // An object always; a bare array only for the files that are lists by
    // definition (WorkBuddy's catalog, DSH's profile patch).
    let shape_is_expected =
        value.is_object() || (recovery::is_list_document(path) && value.is_array());
    if !shape_is_expected {
        return Err(Failure::Invalid);
    }
    Ok(value)
}

// Three-way merge: before = original values, after = values we wrote.
// No change by us => leave current alone. A conflicting owned leaf => preserve
// the user's newer value. Arrays are atomic, except keyed Claude profile lists.
pub(super) fn undo(
    before: Option<&Value>,
    after: Option<&Value>,
    current: Option<&Value>,
    preserved: &mut bool,
) -> Option<Value> {
    if before == after {
        *preserved |= current != after;
        return current.cloned();
    }
    if current == before {
        return current.cloned();
    }
    if current == after {
        return before.cloned();
    }
    if after.is_some_and(Value::is_object)
        && current.is_some_and(Value::is_object)
        && before.is_none_or(Value::is_object)
    {
        if let (None, Some(after_value), Some(current_value)) = (before, after, current) {
            if object_contains(current_value, after_value) {
                return None;
            }
            *preserved = true;
            return current.cloned();
        }
        let empty = Map::new();
        let base = before.and_then(Value::as_object).unwrap_or(&empty);
        let ours = after.and_then(Value::as_object).unwrap_or(&empty);
        let mut result = current
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        *preserved |= result
            .keys()
            .any(|key| !base.contains_key(key) && !ours.contains_key(key));
        for key in base.keys().chain(ours.keys()).collect::<BTreeSet<_>>() {
            match undo(base.get(key), ours.get(key), result.get(key), preserved) {
                Some(value) => {
                    result.insert(key.clone(), value);
                }
                None => {
                    result.remove(key);
                }
            }
        }
        return if result.is_empty() && before.is_none() {
            None
        } else {
            Some(Value::Object(result))
        };
    }
    // Claude's profile picker may acquire entries from another tool after setup.
    let empty_array = Vec::new();
    let base_array = before
        .and_then(Value::as_array)
        .or_else(|| before.is_none().then_some(&empty_array));
    if let (Some(base), Some(Value::Array(ours)), Some(Value::Array(now))) =
        (base_array, after, current)
    {
        if base
            .iter()
            .chain(ours)
            .chain(now)
            .all(|v| v.get("id").and_then(Value::as_str).is_some())
        {
            let mut result = now.clone();
            *preserved |= now.iter().any(|v| !ours.iter().any(|a| a["id"] == v["id"]));
            let ids = base
                .iter()
                .chain(ours)
                .filter_map(|v| v["id"].as_str())
                .collect::<BTreeSet<_>>();
            for id in ids {
                let b = base.iter().find(|v| v["id"] == id);
                let a = ours.iter().find(|v| v["id"] == id);
                let n = now.iter().find(|v| v["id"] == id);
                let restored = undo(b, a, n, preserved);
                if let Some(index) = result.iter().position(|v| v["id"] == id) {
                    if let Some(value) = restored {
                        result[index] = value;
                    } else {
                        result.remove(index);
                    }
                } else if let Some(value) = restored {
                    result.push(value);
                }
            }
            return Some(Value::Array(result));
        }
    }
    *preserved = true;
    current.cloned()
}

fn object_contains(current: &Value, required: &Value) -> bool {
    match (current, required) {
        (Value::Object(now), Value::Object(need)) => need.iter().all(|(key, value)| {
            now.get(key)
                .is_some_and(|have| object_contains(have, value))
        }),
        (now, need) => now == need,
    }
}

fn toml_patch(
    table: &mut dyn toml_edit::TableLike,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) -> Result<()> {
    for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        if before.get(key) == after.get(key) {
            continue;
        }
        match after.get(key) {
            None => {
                table.remove(key);
            }
            Some(Value::Object(next))
                if table
                    .get(key)
                    .and_then(toml_edit::Item::as_table_like)
                    .is_some()
                    && before.get(key).is_some_and(Value::is_object) =>
            {
                toml_patch(
                    table
                        .get_mut(key)
                        .and_then(toml_edit::Item::as_table_like_mut)
                        .ok_or(Failure::Invalid)?,
                    before[key].as_object().ok_or(Failure::Invalid)?,
                    next,
                )?;
            }
            Some(value) => {
                let mut wrapper = Map::new();
                wrapper.insert(key.clone(), value.clone());
                let mut parsed =
                    toml_edit::ser::to_document(&wrapper).map_err(|_| Failure::Invalid)?;
                let mut replacement = parsed.as_table_mut().remove(key).ok_or(Failure::Invalid)?;
                if let Some(existing) = table.get_mut(key) {
                    if let (Some(old), Some(next)) =
                        (existing.as_value(), replacement.as_value_mut())
                    {
                        *next.decor_mut() = old.decor().clone();
                    }
                    *existing = replacement;
                } else {
                    table.insert(key, replacement);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn serialize(path: &Path, current: Option<&[u8]>, value: &Value) -> Result<Vec<u8>> {
    match path.extension().and_then(|p| p.to_str()) {
        Some("toml") => {
            let source =
                std::str::from_utf8(current.unwrap_or_default()).map_err(|_| Failure::Invalid)?;
            let mut doc = source
                .parse::<toml_edit::DocumentMut>()
                .map_err(|_| Failure::Invalid)?;
            let old = document(path, current)?;
            toml_patch(
                doc.as_table_mut(),
                old.as_object().ok_or(Failure::Invalid)?,
                value.as_object().ok_or(Failure::Invalid)?,
            )?;
            Ok(doc.to_string().into_bytes())
        }
        Some("yaml" | "yml") => serde_yaml::to_string(value)
            .map(String::into_bytes)
            .map_err(|_| Failure::Invalid),
        _ => serde_json::to_vec_pretty(value).map_err(|_| Failure::Invalid),
    }
}

pub(crate) fn restore_bytes(
    tool: &str,
    file: &FileChange,
    current: Option<&[u8]>,
) -> Result<(Option<Vec<u8>>, bool)> {
    if current == file.before.as_deref() {
        return Ok((current.map(Vec::from), false));
    }
    if current == Some(file.after.as_slice()) {
        return Ok((file.before.clone(), false));
    }
    if current.is_none() {
        return Ok((None, true));
    } // Respect a user's deletion.
    let rules = recovery_rules(tool).ok_or(Failure::Invalid)?;
    if let Some(restored) = rules.restore_whole(
        &file.path,
        file.before.as_deref(),
        &file.after,
        current.unwrap_or_default(),
    ) {
        let (restored, preserved) = restored.map_err(|_| Failure::Invalid)?;
        return match restored {
            WholeFile::Bytes(bytes) => Ok((bytes, preserved)),
            WholeFile::Document(None) => Ok((None, preserved)),
            WholeFile::Document(Some(restored)) if restored == document(&file.path, current)? => {
                Ok((current.map(Vec::from), preserved))
            }
            WholeFile::Document(Some(restored)) => {
                Ok((Some(serialize(&file.path, current, &restored)?), preserved))
            }
        };
    }
    let before = document(&file.path, file.before.as_deref())?;
    let after = document(&file.path, Some(&file.after))?;
    let mut now = document(&file.path, current)?;
    // The client may rewrite something of its own on every run; that is not
    // the user's edit.
    let touched = now.clone();
    rules.forget_touch(&file.path, &after, &mut now);
    let mut preserved = false;
    // A first-time WorkBuddy catalog is written as a top-level array. Treat
    // the missing file as an empty keyed array during a later hot-reload
    // merge; coercing it to `{}` makes `undo` preserve the entire current
    // array and leaves our scoped API keys behind on disconnect.
    let semantic_before =
        if file.before.is_none() && recovery::is_list_document(&file.path) && after.is_array() {
            None
        } else {
            Some(&before)
        };
    // `None` from `undo` means "there was no file": WorkBuddy reformats its
    // first-use catalog (drops the trailing newline), so the bytes differ from
    // ours while the content is still exactly what we wrote.
    let Some(mut restored) = undo(semantic_before, Some(&after), Some(&now), &mut preserved) else {
        return if file.before.is_none() {
            Ok((None, preserved))
        } else {
            Err(Failure::Invalid)
        };
    };
    rules.settle(
        &Merge {
            path: &file.path,
            before: &before,
            ours: &after,
            now: &now,
        },
        &mut restored,
        &mut preserved,
    );
    if restored == now || restored == touched {
        return Ok((current.map(Vec::from), preserved));
    }
    if file.before.is_none()
        && (restored.as_object().is_some_and(Map::is_empty)
            || (recovery::is_list_document(&file.path)
                && restored.as_array().is_some_and(Vec::is_empty)))
    {
        return Ok((None, preserved));
    }
    Ok((Some(serialize(&file.path, current, &restored)?), preserved))
}

pub(super) fn owned_values_restored(
    before: Option<&Value>,
    after: Option<&Value>,
    restored: Option<&Value>,
) -> bool {
    if before == after || before == restored {
        return true;
    }
    let empty = Map::new();
    fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
        value.and_then(Value::as_object)
    }
    if let (Some(before), Some(after), Some(restored)) = (
        object(before).or_else(|| before.is_none().then_some(&empty)),
        object(after).or_else(|| after.is_none().then_some(&empty)),
        object(restored).or_else(|| restored.is_none().then_some(&empty)),
    ) {
        return before
            .keys()
            .chain(after.keys())
            .all(|key| owned_values_restored(before.get(key), after.get(key), restored.get(key)));
    }
    // Match the keyed-array merge used by `undo`: a third-party Claude
    // profile added during startup is not an owned-field recovery conflict.
    let empty_array = Vec::new();
    fn array(value: Option<&Value>) -> Option<&Vec<Value>> {
        value.and_then(Value::as_array)
    }
    if let (Some(before), Some(after), Some(restored)) = (
        array(before).or_else(|| before.is_none().then_some(&empty_array)),
        array(after).or_else(|| after.is_none().then_some(&empty_array)),
        array(restored).or_else(|| restored.is_none().then_some(&empty_array)),
    ) {
        let unique_ids = |values: &[Value]| {
            let ids = values
                .iter()
                .filter_map(|v| v.get("id").and_then(Value::as_str))
                .collect::<BTreeSet<_>>();
            ids.len() == values.len()
        };
        if [before, after, restored]
            .iter()
            .all(|values| unique_ids(values))
        {
            return before.iter().chain(after).all(|entry| {
                let id = &entry["id"];
                owned_values_restored(
                    before.iter().find(|value| &value["id"] == id),
                    after.iter().find(|value| &value["id"] == id),
                    restored.iter().find(|value| &value["id"] == id),
                )
            });
        }
    }
    false
}
