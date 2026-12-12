//! 反馈：在浏览器里打开预填好的 GitHub issue。
//!
//! 渲染进程只传「哪一种反馈」，地址在这里写死：网页内容不能借这个命令打开任意链接。
//! 预填的只有版本号和系统，不带账户、站点、路径或日志，用户自己决定写什么。

use reqwest::Url;
use serde::Deserialize;

use crate::ui_language;

const NEW_ISSUE: &str = "https://github.com/DaydreamZXG/yeschoy/issues/new";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    Bug,
    Experience,
}

fn issue_url(kind: FeedbackKind, zh: bool) -> String {
    let pick = |zh_text: &'static str, en_text: &'static str| if zh { zh_text } else { en_text };
    let (title, label, body) = match kind {
        FeedbackKind::Bug => (
            pick("[Bug] ", "[Bug] "),
            "bug",
            pick(
                "### 发生了什么\n\n\n### 怎么复现\n1. \n2. \n\n### 本来应该怎样\n\n",
                "### What happened\n\n\n### Steps to reproduce\n1. \n2. \n\n### What you expected\n\n",
            ),
        ),
        FeedbackKind::Experience => (
            pick("[体验] ", "[UX] "),
            "enhancement",
            pick(
                "### 哪里用着不顺手\n\n\n### 希望怎么改\n\n",
                "### What felt awkward\n\n\n### How it could be better\n\n",
            ),
        ),
    };
    let environment = format!(
        "\n---\nYesChoy {} · {} {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let mut url = Url::parse(NEW_ISSUE).expect("constant feedback URL parses");
    url.query_pairs_mut()
        .append_pair("title", title)
        .append_pair("labels", label)
        .append_pair("body", &format!("{body}{environment}"));
    url.into()
}

#[tauri::command]
pub fn open_feedback_v1(kind: FeedbackKind) -> Result<(), String> {
    let zh = ui_language::current() == ui_language::Language::Zh;
    crate::account_v2::open_system_browser(&issue_url(kind, zh))
        .map_err(|()| "browser_unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_only_ever_opens_the_project_issue_page() {
        for kind in [FeedbackKind::Bug, FeedbackKind::Experience] {
            for zh in [true, false] {
                let url = Url::parse(&issue_url(kind, zh)).unwrap();
                assert_eq!(url.scheme(), "https");
                assert_eq!(url.host_str(), Some("github.com"));
                assert_eq!(url.path(), "/DaydreamZXG/yeschoy/issues/new");
                let body = url
                    .query_pairs()
                    .find(|(key, _)| key == "body")
                    .map(|(_, value)| value.into_owned())
                    .unwrap();
                assert!(body.contains(env!("CARGO_PKG_VERSION")));
            }
        }
    }

    #[test]
    fn the_two_kinds_get_different_labels() {
        let label = |kind| {
            Url::parse(&issue_url(kind, true))
                .unwrap()
                .query_pairs()
                .find(|(key, _)| key == "labels")
                .map(|(_, value)| value.into_owned())
                .unwrap()
        };
        assert_eq!(label(FeedbackKind::Bug), "bug");
        assert_eq!(label(FeedbackKind::Experience), "enhancement");
    }

    #[test]
    fn unknown_kinds_are_rejected_by_the_decoder() {
        assert!(serde_json::from_str::<FeedbackKind>("\"bug\"").is_ok());
        assert!(serde_json::from_str::<FeedbackKind>("\"experience\"").is_ok());
        assert!(serde_json::from_str::<FeedbackKind>("\"https://evil\"").is_err());
    }
}
