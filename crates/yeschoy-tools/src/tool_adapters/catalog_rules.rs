//! 适配器之间共用的型号目录判断：只看公开的型号 ID，从不碰凭据。

use std::collections::HashSet;

/// `fields` 里的每一项照 `fresh` 改：`fresh` 有就写上，没有就拿掉。返回有没有改。
pub(crate) fn replace_fields(
    entry: &mut serde_json::Map<String, serde_json::Value>,
    fresh: &serde_json::Value,
    fields: &[&str],
) -> bool {
    let mut changed = false;
    for field in fields {
        match fresh.get(*field) {
            Some(value) if entry.get(*field) != Some(value) => {
                entry.insert((*field).into(), value.clone());
                changed = true;
            }
            None if entry.remove(*field).is_some() => changed = true,
            _ => {}
        }
    }
    changed
}

pub(crate) fn validate_catalog(default: &str, ids: &[String]) -> Result<(), super::AdapterFailure> {
    let unique: HashSet<_> = ids.iter().collect();
    if ids.is_empty()
        || ids.len() > 200
        || unique.len() != ids.len()
        || !ids.iter().any(|id| id == default)
        || ids
            .iter()
            .any(|id| id.is_empty() || id.chars().count() > 200 || id.chars().any(char::is_control))
    {
        return Err(super::AdapterFailure::ConfigurationFailed(
            "configuration_parse_failed",
        ));
    }
    Ok(())
}

pub(crate) fn catalog_matches(
    value: &serde_json::Value,
    field: Option<&str>,
    ids: &[String],
) -> bool {
    value.as_array().is_some_and(|rows| {
        let actual: Option<HashSet<&str>> = rows
            .iter()
            .map(|row| field.map_or(row, |key| &row[key]).as_str())
            .collect();
        rows.len() == ids.len()
            && actual.is_some_and(|actual| {
                actual.len() == ids.len() && ids.iter().all(|id| actual.contains(id.as_str()))
            })
    })
}

pub(crate) fn default_matches(
    actual: Option<&str>,
    default: &str,
    ids: &[String],
    strict: bool,
) -> bool {
    actual.is_some_and(|actual| {
        if strict {
            actual == default
        } else {
            ids.iter().any(|id| id == actual)
        }
    })
}
