//! 原生命令清单的对齐测试。
//!
//! `contracts/ipc-commands.golden.json` 是注册命令的唯一清单：`generate_handler!`
//! 多注册、漏登记、改名都会在这里失败。前端那一侧（界面调用了哪些、mockIpc
//! 有没有假实现）由 `src/dev/ipcContract.test.ts` 对照同一份清单。

use std::collections::BTreeSet;

use serde_json::Value;

const GOLDEN: &str = include_str!("../../../../contracts/ipc-commands.golden.json");
const HANDLER: &str = include_str!("commands/mod.rs");

/// `generate_handler![...]` 里每一项路径的最后一段，也就是前端 invoke 用的名字。
fn registered() -> Vec<String> {
    const OPEN: &str = "generate_handler![";
    let start = HANDLER
        .find(OPEN)
        .expect("generate_handler! not found in commands/mod.rs")
        + OPEN.len();
    let end = start
        + HANDLER[start..]
            .find(']')
            .expect("generate_handler! is not closed");
    HANDLER[start..end]
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| path.rsplit("::").next().unwrap_or(path).to_owned())
        .collect()
}

fn golden() -> Vec<Value> {
    let value: Value = serde_json::from_str(GOLDEN).expect("golden is valid JSON");
    assert_eq!(value["schemaVersion"], 1);
    value["commands"]
        .as_array()
        .expect("commands is an array")
        .clone()
}

#[test]
fn every_registered_command_is_in_the_golden_list_and_nothing_else_is() {
    let registered = registered();
    let unique: BTreeSet<&str> = registered.iter().map(String::as_str).collect();
    assert_eq!(
        unique.len(),
        registered.len(),
        "duplicate command in generate_handler!"
    );
    let listed: BTreeSet<String> = golden()
        .iter()
        .map(|entry| entry["name"].as_str().expect("name").to_owned())
        .collect();
    let unique: BTreeSet<String> = registered.into_iter().collect();
    let missing: Vec<_> = unique.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&unique).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "registered but not in contracts/ipc-commands.golden.json: {missing:?}; \
         listed but not registered: {stale:?}"
    );
}

#[test]
fn golden_entries_are_sorted_unique_and_explained() {
    let entries = golden();
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(names, sorted, "golden names must be sorted and unique");
    for entry in &entries {
        let name = entry["name"].as_str().unwrap_or_default();
        let object = entry.as_object().expect("entry is an object");
        let text = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or_default();
        assert!(!text("purpose").trim().is_empty(), "{name}: purpose");
        match text("status") {
            "active" => assert_eq!(object.len(), 3, "{name}: active takes name/status/purpose"),
            "exempted" => {
                assert!(
                    !text("reason").trim().is_empty(),
                    "{name}: exempted needs a reason"
                );
                assert_eq!(
                    object.len(),
                    4,
                    "{name}: exempted takes name/status/purpose/reason"
                );
            }
            other => panic!("{name}: unknown status {other:?}"),
        }
    }
}

/// 站点看到的客户端版本（`clientVersion`、User-Agent）由站点层的 build.rs 从本
/// crate 的 Cargo.toml 读出；两边必须是同一个数。
#[test]
fn the_station_reports_the_apps_own_version() {
    assert_eq!(yeschoy_station::CLIENT_VERSION, env!("CARGO_PKG_VERSION"));
    assert_eq!(yeschoy_bridges::CLIENT_VERSION, env!("CARGO_PKG_VERSION"));
}
