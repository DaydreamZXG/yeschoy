//! 排障摘要：从 `yeschoy.log` 末尾挑出界面报过的错误、本次启动以来的警告，以及某个
//! 错误发生前同一个应用走到了哪几步。
//!
//! 界面上每出一个错误，就经 [`record_fault`] 往日志里记一行 `ui_fault …`：前后端的事
//! 落在同一条时间线上，重启以后也还在，错误只记这一处。摘要是给用户复制出去的，出这个
//! 模块之前一律脱敏（家目录换成 `~`、网址换成 `<url>`、形似密钥的串换成 `<key>`）并
//! 截断；重复的警告合成一条，标上次数。

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// 只读文件末尾这么多：日志最大 4 MiB，排障只关心最近的事。
const TAIL_BYTES: u64 = 256 * 1024;
const LINE_CHARS: usize = 160;
const MAX_FAULTS: usize = 20;
const MAX_WARNINGS: usize = 15;
const CONTEXT_LINES: usize = 3;
const CONTEXT_WINDOW_MS: u64 = 10_000;
const FAULT_TAG: &str = "ui_fault";
/// `logging::init` 每次启动写的第一行。
const SESSION_START: &str = "yeschoy_desktop stage=start";

/// 界面报的一个错误。只有固定的词、版本号和型号名，没有自由文本：既不会把日志写乱，
/// 也不会把网址、路径、账户带进去。可选的几项缺省是空串。
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fault {
    /// 在哪一步出的错：join、install、connect、restore、update……
    pub area: String,
    /// 最具体的那个原因码。
    pub code: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub tool: String,
    /// 出错时这个应用的版本。
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub group: String,
    /// 连的是哪种站：`builtin:mainland_optimized`、`key:custom`、`provider:deepseek`……
    #[serde(default)]
    pub line: String,
    /// 只出不进：界面传来的不认，读回日志时由那一行的时间填上。
    #[serde(skip_deserializing)]
    pub at_epoch_ms: u64,
}

/// 和界面认的原因码同一种写法：`[a-z0-9_]`，最长 80。
fn is_word(value: &str) -> bool {
    (1..=80).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// 版本号、型号、分组、线路：日志按空格和 `=` 切回去，所以这两样和控制字符都不能有。
fn is_label(value: &str) -> bool {
    (1..=128).contains(&value.chars().count())
        && value.chars().all(|c| {
            !c.is_whitespace()
                && !c.is_control()
                && c != '='
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Fault {
    /// 必填的两项不像样就整条不要；可选的哪一项不像样就只丢那一项。
    fn cleaned(mut self) -> Option<Self> {
        if !is_word(&self.area) || !is_word(&self.code) {
            return None;
        }
        for word in [&mut self.status, &mut self.tool] {
            if !is_word(word) {
                word.clear();
            }
        }
        for label in [
            &mut self.version,
            &mut self.model,
            &mut self.group,
            &mut self.line,
        ] {
            if !is_label(label) {
                label.clear();
            }
        }
        Some(self)
    }

    fn line(&self) -> String {
        let fields = [
            ("area", &self.area),
            ("tool", &self.tool),
            ("status", &self.status),
            ("code", &self.code),
            ("version", &self.version),
            ("model", &self.model),
            ("group", &self.group),
            ("line", &self.line),
        ];
        fields
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .fold(FAULT_TAG.to_owned(), |line, (key, value)| {
                format!("{line} {key}={value}")
            })
    }

    fn parse(entry: &Entry) -> Option<Self> {
        let rest = entry.message.strip_prefix(FAULT_TAG)?.strip_prefix(' ')?;
        let mut fault = Fault {
            at_epoch_ms: entry.at,
            ..Fault::default()
        };
        for (key, value) in rest.split(' ').filter_map(|pair| pair.split_once('=')) {
            let slot = match key {
                "area" => &mut fault.area,
                "tool" => &mut fault.tool,
                "status" => &mut fault.status,
                "code" => &mut fault.code,
                "version" => &mut fault.version,
                "model" => &mut fault.model,
                "group" => &mut fault.group,
                "line" => &mut fault.line,
                _ => continue,
            };
            *slot = value.to_owned();
        }
        fault.cleaned()
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub at_epoch_ms: u64,
    pub level: &'static str,
    pub text: String,
}

/// 同一种警告合成一条：留最新那一次的原文，记下第一次和最后一次的时间。
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    pub first_at_epoch_ms: u64,
    pub last_at_epoch_ms: u64,
    pub count: u32,
    pub level: &'static str,
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Digest {
    /// 最近的错误，旧的在前。
    pub faults: Vec<Fault>,
    /// 本次启动以来的警告和错误日志，按最后一次出现排，旧的在前。
    pub warnings: Vec<Warning>,
    /// 本次启动还没有警告时，列的是上一次启动的（用户常常是出了错就重开客户端）。
    pub previous_session: bool,
}

/// 记下界面报的一个错误，返回它发生前不久同一个应用的几行日志（已脱敏），
/// 用户复制这个错误时一起带上，看得到卡在了哪一步。
pub fn record_fault(fault: Fault) -> Result<Vec<LogLine>, &'static str> {
    let fault = fault.cleaned().ok_or("invalid_fault")?;
    let context = read_tail()
        .map(|text| context_of(&text, &fault, now_ms(), home().as_deref()))
        .unwrap_or_default();
    log::warn!("{}", fault.line());
    Ok(context)
}

/// 最近的错误和本次启动以来的警告。读不到日志就是空的。
pub fn digest() -> Digest {
    read_tail()
        .map(|text| digest_of(&text, home().as_deref()))
        .unwrap_or_default()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_millis() as u64)
}

fn home() -> Option<String> {
    crate::platform::user_home().map(|path| path.to_string_lossy().into_owned())
}

fn read_tail() -> Option<String> {
    read_tail_at(&crate::logging::log_path()?)
}

fn read_tail_at(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let skip = file.metadata().ok()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(skip)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // 从中间读起时第一行多半是半截，丢掉。
    Some(match (skip, text.split_once('\n')) {
        (0, _) => text.into_owned(),
        (_, Some((_, rest))) => rest.to_owned(),
        (_, None) => String::new(),
    })
}

/// 日志里的一行：`<秒>.<毫秒> <级别> <模块> <消息>`，见 `logging.rs`。
struct Entry<'a> {
    at: u64,
    level: &'static str,
    message: &'a str,
    /// 第几次启动（从读到的这一段开头数）。
    session: usize,
}

fn entries(text: &str) -> Vec<Entry<'_>> {
    let mut session = 0;
    text.lines()
        .filter_map(|line| {
            let (stamp, rest) = line.split_once(' ')?;
            let (secs, millis) = stamp.split_once('.')?;
            let at = secs.parse::<u64>().ok()? * 1000 + millis.parse::<u64>().ok()?;
            let (level, rest) = rest.trim_start().split_once(' ')?;
            let level = match level {
                "ERROR" => "error",
                "WARN" => "warn",
                _ => "info",
            };
            let (_module, message) = rest.trim_start().split_once(' ')?;
            if message.starts_with(SESSION_START) {
                session += 1;
            }
            Some(Entry {
                at,
                level,
                message,
                session,
            })
        })
        .collect()
}

fn digest_of(text: &str, home: Option<&str>) -> Digest {
    let entries = entries(text);
    let mut faults: Vec<Fault> = entries.iter().filter_map(Fault::parse).collect();
    faults.drain(..faults.len().saturating_sub(MAX_FAULTS));
    let last = entries.last().map_or(0, |entry| entry.session);
    let mut warnings = warnings_in(&entries, last, home);
    let previous_session = warnings.is_empty() && last > 0;
    if previous_session {
        warnings = warnings_in(&entries, last - 1, home);
    }
    Digest {
        previous_session: previous_session && !warnings.is_empty(),
        faults,
        warnings,
    }
}

fn warnings_in(entries: &[Entry], session: usize, home: Option<&str>) -> Vec<Warning> {
    let mut grouped: Vec<(String, Warning)> = Vec::new();
    for entry in entries.iter().filter(|entry| {
        entry.session == session && entry.level != "info" && !entry.message.starts_with(FAULT_TAG)
    }) {
        let message = without_request_id(entry.message);
        let key = shape(&without_upstream_request_id(&message));
        let text = scrub(&message, home);
        match grouped.iter_mut().find(|(seen, _)| *seen == key) {
            Some((_, warning)) => {
                warning.count += 1;
                warning.last_at_epoch_ms = entry.at;
                warning.text = text;
                if entry.level == "error" {
                    warning.level = "error";
                }
            }
            None => grouped.push((
                key,
                Warning {
                    first_at_epoch_ms: entry.at,
                    last_at_epoch_ms: entry.at,
                    count: 1,
                    level: entry.level,
                    text,
                },
            )),
        }
    }
    let mut warnings: Vec<Warning> = grouped.into_iter().map(|(_, warning)| warning).collect();
    warnings.sort_by_key(|warning| warning.last_at_epoch_ms);
    warnings.drain(..warnings.len().saturating_sub(MAX_WARNINGS));
    warnings
}

/// 错误发生前 10 秒内的日志：有应用的看提到这个应用的那几行（步骤行也要，能看出走到
/// 了哪一步），没有应用的只看警告。
fn context_of(text: &str, fault: &Fault, now: u64, home: Option<&str>) -> Vec<LogLine> {
    let mentions = |message: &str| {
        message.split(' ').any(|word| {
            word.strip_prefix("tool=")
                .or_else(|| word.strip_prefix("tool_id="))
                == Some(fault.tool.as_str())
        })
    };
    let entries = entries(text);
    let mut lines: Vec<LogLine> = entries
        .iter()
        .filter(|entry| {
            entry.at + CONTEXT_WINDOW_MS >= now
                && !entry.message.starts_with(FAULT_TAG)
                && if fault.tool.is_empty() {
                    entry.level != "info"
                } else {
                    mentions(entry.message)
                }
        })
        .map(|entry| LogLine {
            at_epoch_ms: entry.at,
            level: entry.level,
            text: scrub(&without_request_id(entry.message), home),
        })
        .collect();
    lines.drain(..lines.len().saturating_sub(CONTEXT_LINES));
    lines
}

/// `request_id=…` 每次都不一样，对看问题没用，合并时还会把同一种警告拆开。
fn without_request_id(message: &str) -> String {
    message
        .split(' ')
        .filter(|word| !word.starts_with("request_id="))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 站点那边的请求号（`upstream_request_id=…`）每次也不一样，但开发要拿它去站点日志里查，
/// 所以只在合并时不看它，文字里留着最近那一次的。
fn without_upstream_request_id(message: &str) -> String {
    message
        .split(' ')
        .filter(|word| !word.starts_with("upstream_request_id="))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 合并用的样子：数字不算（耗时、计数每次不同），连着的数字算一个。
fn shape(message: &str) -> String {
    let mut shape = String::with_capacity(message.len());
    for c in message.chars() {
        let c = if c.is_ascii_digit() { '#' } else { c };
        if !(c == '#' && shape.ends_with('#')) {
            shape.push(c);
        }
    }
    shape
}

fn scrub(message: &str, home: Option<&str>) -> String {
    let mut text = message.to_owned();
    if let Some(home) = home.filter(|home| home.len() > 1) {
        // Debug 输出里 Windows 路径的反斜杠是成对的。
        text = text
            .replace(home, "~")
            .replace(&home.replace('\\', "\\\\"), "~");
    }
    let text = mask(
        &mask(&text, &["https://", "http://"], 1, "<url>"),
        &["sk-"],
        8,
        "<key>",
    );
    if text.chars().count() <= LINE_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(LINE_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// 把以 `prefixes` 之一开头、到空白或引号为止的一段换成 `with`。前缀前面紧挨着字母数字
/// 的不算（`disk-…` 不是密钥），前缀后面不足 `min` 个字符的也不算。
fn mask(text: &str, prefixes: &[&str], min: usize, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, prefix)) = prefixes
        .iter()
        .filter_map(|prefix| rest.find(prefix).map(|at| (at, *prefix)))
        .min_by_key(|(at, _)| *at)
    {
        let tail = &rest[at + prefix.len()..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ','))
            .unwrap_or(tail.len());
        let glued = rest[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        out.push_str(&rest[..at]);
        out.push_str(if glued || end < min {
            &rest[at..at + prefix.len() + end]
        } else {
            with
        });
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(lines: &[(u64, &str, &str)]) -> String {
        lines
            .iter()
            .map(|(at, level, message)| {
                format!(
                    "{}.{:03} {level:<5} yeschoy_x::y {message}\n",
                    at / 1000,
                    at % 1000
                )
            })
            .collect()
    }

    fn fault(area: &str, code: &str) -> Fault {
        Fault {
            area: area.into(),
            code: code.into(),
            ..Fault::default()
        }
    }

    #[test]
    fn rejections_that_differ_only_by_station_request_id_merge_and_keep_the_latest_id() {
        let digest = digest_of(
            &log(&[
                (1_000, "INFO", "yeschoy_desktop stage=start"),
                (
                    2_000,
                    "WARN",
                    "codex_bridge stage=upstream_rejected via=direct status=400 upstream_request_id=2026aaa111",
                ),
                (
                    3_000,
                    "WARN",
                    "codex_bridge stage=upstream_rejected via=direct status=400 upstream_request_id=2026bbb222",
                ),
            ]),
            None,
        );
        assert_eq!(digest.warnings.len(), 1);
        assert_eq!(digest.warnings[0].count, 2);
        assert!(digest.warnings[0]
            .text
            .ends_with("upstream_request_id=2026bbb222"));
    }

    #[test]
    fn a_fault_goes_into_the_log_as_one_line_and_comes_back_whole() {
        let written = Fault {
            tool: "codex_desktop".into(),
            status: "configuration_failed".into(),
            version: "26.1203.1".into(),
            model: "gpt-5.5".into(),
            group: "\u{9ed8}\u{8ba4}".into(),
            line: "builtin:mainland_optimized".into(),
            ..fault("join", "configuration_write_failed")
        };
        let line = written.line();
        assert_eq!(
            line,
            "ui_fault area=join tool=codex_desktop status=configuration_failed \
             code=configuration_write_failed version=26.1203.1 model=gpt-5.5 \
             group=\u{9ed8}\u{8ba4} line=builtin:mainland_optimized"
        );
        let digest = digest_of(&log(&[(1_000_123, "WARN", &line)]), None);
        assert_eq!(
            digest.faults,
            [Fault {
                at_epoch_ms: 1_000_123,
                ..written
            }]
        );
        // 界面的错误不再在警告里重复一遍。
        assert!(digest.warnings.is_empty());
    }

    #[test]
    fn faults_carry_only_fixed_words_and_labels() {
        assert_eq!(fault("join", "Not A Code").cleaned(), None);
        assert_eq!(fault("", "x").cleaned(), None);
        let cleaned = Fault {
            tool: "../etc".into(),
            model: "gpt 5 area=connect".into(),
            line: "key:custom".into(),
            ..fault("connect", "station_unreachable")
        }
        .cleaned()
        .unwrap();
        assert_eq!(cleaned.tool, "");
        assert_eq!(cleaned.model, "");
        assert_eq!(cleaned.line, "key:custom");
        // 界面传来的字段多一个都不认，时间也不由界面定。
        assert!(
            serde_json::from_str::<Fault>(r#"{"area":"join","code":"x","url":"https://a"}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<Fault>(r#"{"area":"join","code":"x","atEpochMs":1}"#).is_err()
        );
        assert!(serde_json::from_str::<Fault>(r#"{"area":"join","code":"x"}"#).is_ok());
    }

    #[test]
    fn warnings_are_this_sessions_merged_and_scrubbed() {
        let text = log(&[
            (1_000, "WARN", "account stage=old reason=from_last_run"),
            (2_000, "INFO", "yeschoy_desktop stage=start version=0.5.8 log=/Users/zxg/.yeschoy/logs/yeschoy.log"),
            (3_000, "INFO", "activation stage=prepare tool=codex_desktop"),
            (4_000, "WARN", "connection_inspection request_id=c-1 code=connection_operation_busy elapsed_ms=12"),
            (5_000, "WARN", "station_connect stage=parse_rejected error=Bad(\"https://evil.example/x?token=1\")"),
            (6_000, "ERROR", "connection_inspection request_id=c-2 code=connection_operation_busy elapsed_ms=340"),
            (7_000, "WARN", "restore files failed failure=Io(\"/Users/zxg/.codex/config.toml\") key=sk-abcdefghijklmnop"),
        ]);
        let digest = digest_of(&text, Some("/Users/zxg"));
        assert!(!digest.previous_session);
        let shown: Vec<_> = digest
            .warnings
            .iter()
            .map(|w| {
                (
                    w.first_at_epoch_ms,
                    w.last_at_epoch_ms,
                    w.count,
                    w.level,
                    w.text.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (
                    5_000,
                    5_000,
                    1,
                    "warn",
                    "station_connect stage=parse_rejected error=Bad(\"<url>\")"
                ),
                (
                    4_000,
                    6_000,
                    2,
                    "error",
                    "connection_inspection code=connection_operation_busy elapsed_ms=340"
                ),
                (
                    7_000,
                    7_000,
                    1,
                    "warn",
                    "restore files failed failure=Io(\"~/.codex/config.toml\") key=<key>"
                ),
            ]
        );
    }

    #[test]
    fn with_nothing_wrong_yet_this_run_the_previous_runs_warnings_are_shown() {
        let text = log(&[
            (1_000, "INFO", "yeschoy_desktop stage=start version=0.5.7"),
            (
                2_000,
                "WARN",
                "activation stage=rollback tool=cline reason=Busy",
            ),
            (3_000, "INFO", "yeschoy_desktop stage=start version=0.5.8"),
            (4_000, "INFO", "activation stage=prepare tool=cline"),
        ]);
        let digest = digest_of(&text, None);
        assert!(digest.previous_session);
        assert_eq!(
            digest.warnings[0].text,
            "activation stage=rollback tool=cline reason=Busy"
        );
        // 一次启动都没有过的那一段（读到的是半截）不算上一次。
        assert_eq!(
            digest_of(&log(&[(1, "INFO", "x y")]), None),
            Digest::default()
        );
    }

    #[test]
    fn only_the_latest_faults_and_warnings_are_kept() {
        let lines: Vec<(u64, &str, String)> = (0..30)
            .flat_map(|i| {
                [
                    (i * 10, "WARN", format!("ui_fault area=join code=code_{i}")),
                    (
                        i * 10 + 1,
                        "WARN",
                        format!("kind_{} stage=x", char::from(b'a' + i as u8)),
                    ),
                ]
            })
            .collect();
        let text = lines
            .iter()
            .map(|(at, level, message)| format!("0.{at:03} {level} m {message}\n"))
            .collect::<String>();
        let digest = digest_of(&text, None);
        assert_eq!(digest.faults.len(), MAX_FAULTS);
        assert_eq!(digest.faults.last().unwrap().code, "code_29");
        assert_eq!(digest.warnings.len(), MAX_WARNINGS);
        assert!(digest.warnings.last().unwrap().text.starts_with("kind_"));
    }

    #[test]
    fn a_faults_context_is_what_its_app_did_just_before() {
        let text = log(&[
            (1_000, "INFO", "activation stage=prepare tool=codex_desktop"),
            (
                95_000,
                "INFO",
                "activation stage=prepare tool=codex_desktop restart=false",
            ),
            (96_000, "INFO", "activation stage=prepare tool=cline"),
            (
                97_000,
                "INFO",
                "activation stage=local_commit tool=codex_desktop ok=false",
            ),
            (
                98_000,
                "WARN",
                "activation stage=rollback tool=codex_desktop reason=Io(PermissionDenied)",
            ),
            (
                99_000,
                "WARN",
                "account stage=inspect_deadline_exceeded request_id=a-1 limit_ms=8000",
            ),
            (
                99_500,
                "WARN",
                "ui_fault area=join tool=codex_desktop code=configuration_write_failed",
            ),
        ]);
        let joined = Fault {
            tool: "codex_desktop".into(),
            ..fault("join", "configuration_write_failed")
        };
        let lines: Vec<_> = context_of(&text, &joined, 100_000, None)
            .into_iter()
            .map(|line| (line.at_epoch_ms, line.level, line.text))
            .collect();
        assert_eq!(
            lines,
            [
                (
                    95_000,
                    "info",
                    "activation stage=prepare tool=codex_desktop restart=false".into()
                ),
                (
                    97_000,
                    "info",
                    "activation stage=local_commit tool=codex_desktop ok=false".into()
                ),
                (
                    98_000,
                    "warn",
                    "activation stage=rollback tool=codex_desktop reason=Io(PermissionDenied)"
                        .into()
                ),
            ]
        );
        // 不属于哪个应用的错误：看同一段时间里的警告。
        let lines = context_of(
            &text,
            &fault("connect", "station_unreachable"),
            100_000,
            None,
        );
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            [
                "activation stage=rollback tool=codex_desktop reason=Io(PermissionDenied)",
                "account stage=inspect_deadline_exceeded limit_ms=8000",
            ]
        );
    }

    #[test]
    fn scrubbing_hides_urls_keys_and_home_but_not_lookalikes() {
        assert_eq!(
            scrub(
                "task-runner disk-abcdefghijk sk-short url=http://x/y,next",
                None
            ),
            "task-runner disk-abcdefghijk sk-short url=<url>,next"
        );
        assert_eq!(
            scrub(
                r#"path="C:\\Users\\zxg\\a" C:\Users\zxg\b"#,
                Some(r"C:\Users\zxg")
            ),
            r#"path="~\\a" ~\b"#
        );
        let long = scrub(&"x".repeat(500), None);
        assert_eq!(long.chars().count(), LINE_CHARS);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn only_the_tail_of_a_big_log_is_read() {
        let path = std::env::temp_dir().join(format!(
            "yeschoy-log-digest-{}-{}.log",
            std::process::id(),
            now_ms()
        ));
        let filler = "0.000 INFO  m filler\n".repeat((TAIL_BYTES as usize) / 20 + 10);
        std::fs::write(&path, format!("{filler}9.000 WARN  m last stage=x\n")).unwrap();
        let text = read_tail_at(&path).unwrap();
        assert!(text.len() as u64 <= TAIL_BYTES);
        assert!(text.starts_with("0.000 INFO  m filler\n"));
        assert!(text.ends_with("last stage=x\n"));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_tail_at(&path), None);
    }
}
