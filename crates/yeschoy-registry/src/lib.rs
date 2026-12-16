//! 接入的应用：一张表，其余地方从它派生。
//!
//! 13 个应用的清单以前在 Rust 里手写了好几份（扫描、接入校验、凭据、还原、退出、
//! 登出清理……），彼此没有一致性检查。漏改一份不会编译失败，只会在运行时出错：
//! Windows 还原失败提示把不认识的应用都叫成「DSH web」，就是这么来的。
//!
//! 现在应用的身份和那些「不止一处在用」的固定属性只记在 `TOOLS` 里，别处要么从
//! 它派生，要么对 `ToolId` 做穷尽匹配，新增应用时由编译器指出要补的分支。
//!
//! 这里只收已经在两处以上重复的事实。怎么写配置、怎么还原、要不要本地转发，仍归
//! 各自的适配器，不要往这张表里塞逻辑。
//!
//! `contracts/tool-registry.golden.json` 是这张表的快照：前端测试拿它核对
//! `ACTIVATION_TOOL_IDS` 和应用名单；表一改，快照测试就失败，改法见本文件的测试。

/// 一个接入的应用。顺序就是扫描结果、连接列表和退出还原的顺序，
/// 前端的 `ACTIVATION_TOOL_IDS` 也照这个顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolId {
    ClaudeCode,
    ClaudeDesktop,
    CodexDesktop,
    Pi,
    Opencode,
    DshWeb,
    Workbuddy,
    DshDesktop,
    Cline,
    Hermes,
    Openclaw,
    Cursorpp,
    Zcode,
}

/// 应用装在本机是什么形态：决定去哪里找它、找到的东西怎样才算能接。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// 命令行工具，按可执行文件名找；找到的必须是文件。
    Cli { executable: &'static str },
    /// 桌面应用，按 slug 交给桌面应用发现。macOS 上靠 bundle id 认身份、
    /// 找正在运行的进程。
    Desktop { macos_bundle_id: &'static str },
    /// 不找程序，只认配置目录在不在（Cursor++：只接用户自己装好的）。
    ConfigFolder,
}

/// 应用配置里能放几个型号（前端接入面板「一起带上」的规则）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelRoom {
    /// 一次只认一个型号（Cline、Hermes）。
    One,
    /// 能带多个型号，但只拿得到一把密钥，带上的型号只能和默认型号共用同一方案（Pi）。
    SameKey,
    /// 能带多个型号，且每个型号各用各的方案。
    Many,
}

impl ModelRoom {
    pub const fn as_str(self) -> &'static str {
        match self {
            ModelRoom::One => "one",
            ModelRoom::SameKey => "sameKey",
            ModelRoom::Many => "many",
        }
    }
}

pub struct ToolSpec {
    pub id: ToolId,
    /// IPC、钥匙串账户名、恢复日志文件名里用的那个字符串。改了就认不出用户
    /// 已有的接入，所以它一旦发布就不能再改。
    pub slug: &'static str,
    /// 给人看的名字：扫描结果、Windows 还原失败提示。
    pub display_name: &'static str,
    /// 扫描结果里的一句说明（`TargetProjection.surface`）。
    pub surface: &'static str,
    pub install: Install,
    /// 旧密钥名里的两字母代码（`野菜API cx-…`）。站点上的旧密钥靠它认领，
    /// 两个应用不能共用。
    pub token_code: &'static str,
    /// 新密钥名里的应用名（`野菜API Codex-…`）。站点对密钥名有 50 字节上限，
    /// 所以不带空格。
    pub token_label: &'static str,
    /// false：只能还原以前的接入，不再接受新接入。
    pub accepts_new: bool,
    /// `credential-helper` 给不给它发站点密钥。只有把这条命令写进自己配置的
    /// 应用才需要；多开一个，本机任何进程就能多读一把站点密钥（03 · D7）。
    /// 打开它还要让这个应用的 `ToolRecovery::followed` 认得它写命令的
    /// 位置，不然客户端挪了位置，启动时不会把它配置里的命令跟着改过去。
    pub helper_served: bool,
    /// true：自己直连站点、不经过本机 HTTP 转发桥，带不上客户端专属价要的设备凭证。
    pub direct: bool,
    /// true：终端里使用的命令行应用，接好后打开的是终端窗口。
    pub terminal: bool,
    /// true：应用会自己热重读配置，改回原样后马上生效，不用提示重开。
    pub live_reload: bool,
    /// 接入时配置里能放几个型号，以及能否各用各的价格方案。
    pub model_room: ModelRoom,
}

pub const TOOLS: &[ToolSpec; 13] = &[
    ToolSpec {
        id: ToolId::ClaudeCode,
        slug: "claude_code",
        display_name: "Claude Code",
        surface: "命令行与编辑器工作区",
        install: Install::Cli {
            executable: "claude",
        },
        token_code: "cc",
        token_label: "ClaudeCode",
        accepts_new: true,
        // `apiKeyHelper`
        helper_served: true,
        direct: false,
        terminal: true,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::ClaudeDesktop,
        slug: "claude_desktop",
        display_name: "Claude Desktop",
        surface: "Claude 桌面应用",
        install: Install::Desktop {
            macos_bundle_id: "com.anthropic.claudefordesktop",
        },
        token_code: "cd",
        token_label: "ClaudeDesktop",
        accepts_new: true,
        helper_served: false,
        direct: false,
        terminal: false,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::CodexDesktop,
        slug: "codex_desktop",
        display_name: "Codex",
        surface: "Codex desktop or CLI (one shared settings file)",
        install: Install::Desktop {
            macos_bundle_id: "com.openai.codex",
        },
        token_code: "cx",
        token_label: "Codex",
        accepts_new: true,
        // `auth.command`
        helper_served: true,
        direct: false,
        terminal: false,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::Pi,
        slug: "pi",
        display_name: "Pi",
        surface: "Pi 编程助手",
        install: Install::Cli { executable: "pi" },
        token_code: "pi",
        token_label: "Pi",
        accepts_new: true,
        // `!<命令>` 形式的 apiKey
        helper_served: true,
        direct: true,
        terminal: true,
        live_reload: false,
        model_room: ModelRoom::SameKey,
    },
    ToolSpec {
        id: ToolId::Opencode,
        slug: "opencode",
        display_name: "OpenCode",
        surface: "OpenCode 终端编程助手",
        install: Install::Cli {
            executable: "opencode",
        },
        token_code: "oc",
        token_label: "OpenCode",
        accepts_new: true,
        helper_served: false,
        direct: false,
        terminal: true,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::DshWeb,
        slug: "dsh_web",
        display_name: "DSH web",
        surface: "DeepSeek Harness 浏览器工作台",
        install: Install::Cli { executable: "dsh" },
        token_code: "ds",
        token_label: "DSH",
        // DSH 改成桌面应用（`dsh_desktop`）以后网页版退役：以前接过的还能还原。
        accepts_new: false,
        helper_served: false,
        direct: true,
        terminal: false,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::Workbuddy,
        slug: "workbuddy",
        display_name: "WorkBuddy",
        surface: "腾讯 AI 办公与开发助手",
        install: Install::Desktop {
            macos_bundle_id: "com.tencent.workbuddy.mac",
        },
        token_code: "wb",
        token_label: "WorkBuddy",
        accepts_new: true,
        helper_served: false,
        direct: true,
        terminal: false,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::DshDesktop,
        slug: "dsh_desktop",
        display_name: "DeepSeek Harness",
        surface: "DeepSeek Harness 桌面应用",
        install: Install::Desktop {
            // 0.2.0-rc.2 macOS 版实际的 CFBundleIdentifier。
            macos_bundle_id: "com.deepseek.dsh",
        },
        token_code: "dd",
        token_label: "DSHDesktop",
        accepts_new: true,
        helper_served: false,
        direct: true,
        terminal: false,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::Cline,
        slug: "cline",
        display_name: "Cline",
        surface: "Cline 命令行与编辑器扩展",
        // 只有命令行版能一键接；编辑器扩展另有一份「当前厂商」，不看我们写的设置。
        install: Install::Cli {
            executable: "cline",
        },
        token_code: "cl",
        token_label: "Cline",
        accepts_new: true,
        helper_served: false,
        direct: false,
        terminal: true,
        live_reload: false,
        model_room: ModelRoom::One,
    },
    ToolSpec {
        id: ToolId::Hermes,
        slug: "hermes",
        display_name: "Hermes Agent",
        surface: "Hermes Agent 命令行",
        install: Install::Cli {
            executable: "hermes",
        },
        token_code: "hm",
        token_label: "Hermes",
        accepts_new: true,
        helper_served: false,
        direct: false,
        terminal: true,
        live_reload: false,
        model_room: ModelRoom::One,
    },
    ToolSpec {
        id: ToolId::Openclaw,
        slug: "openclaw",
        display_name: "OpenClaw",
        surface: "OpenClaw 命令行",
        install: Install::Cli {
            executable: "openclaw",
        },
        // 不能再用 `oc`：那是 OpenCode 旧密钥名里的代码，撞了就会把它的旧密钥
        // 当成自己的收走。
        token_code: "cw",
        token_label: "OpenClaw",
        accepts_new: true,
        helper_served: false,
        direct: false,
        terminal: true,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::Cursorpp,
        slug: "cursorpp",
        display_name: "Cursor",
        surface: "Cursor（借助 Cursor++ 接入）",
        install: Install::ConfigFolder,
        token_code: "cp",
        token_label: "CursorPP",
        accepts_new: true,
        helper_served: false,
        direct: true,
        terminal: false,
        live_reload: false,
        model_room: ModelRoom::Many,
    },
    ToolSpec {
        id: ToolId::Zcode,
        slug: "zcode",
        display_name: "ZCode",
        surface: "智谱 ZCode 桌面应用",
        install: Install::Desktop {
            // 4.1.2 macOS 版实际的 CFBundleIdentifier。
            macos_bundle_id: "dev.zcode.app",
        },
        token_code: "zc",
        token_label: "ZCode",
        accepts_new: true,
        helper_served: false,
        direct: true,
        terminal: false,
        live_reload: true,
        model_room: ModelRoom::Many,
    },
];

// `spec()` 按下标取行，所以第 i 行必须就是第 i 个变体。新增应用：变体加在
// 枚举末尾，行加在表的末尾，数组长度跟着改。
const _: () = {
    let mut row = 0;
    while row < TOOLS.len() {
        assert!(
            TOOLS[row].id as usize == row,
            "TOOLS rows must follow the ToolId variant order"
        );
        row += 1;
    }
};

/// 全部 slug，按 `TOOLS` 的顺序。
pub const SLUGS: [&str; TOOLS.len()] = {
    let mut slugs = [""; TOOLS.len()];
    let mut row = 0;
    while row < TOOLS.len() {
        slugs[row] = TOOLS[row].slug;
        row += 1;
    }
    slugs
};

impl ToolId {
    pub(crate) const ALL: [ToolId; TOOLS.len()] = {
        let mut ids = [ToolId::ClaudeCode; TOOLS.len()];
        let mut row = 0;
        while row < TOOLS.len() {
            ids[row] = TOOLS[row].id;
            row += 1;
        }
        ids
    };

    pub const fn spec(self) -> &'static ToolSpec {
        &TOOLS[self as usize]
    }

    pub const fn slug(self) -> &'static str {
        self.spec().slug
    }

    /// 认不出的字符串（渲染进程传来的、旧版本留下的）一律是 `None`，
    /// 由调用方决定怎么拒绝。
    pub fn from_slug(slug: &str) -> Option<Self> {
        TOOLS
            .iter()
            .find(|spec| spec.slug == slug)
            .map(|spec| spec.id)
    }

    /// 命令行工具的可执行文件名。
    pub const fn executable(self) -> Option<&'static str> {
        match self.spec().install {
            Install::Cli { executable } => Some(executable),
            _ => None,
        }
    }

    pub const fn macos_bundle_id(self) -> Option<&'static str> {
        match self.spec().install {
            Install::Desktop { macos_bundle_id } => Some(macos_bundle_id),
            _ => None,
        }
    }

    pub const fn is_desktop(self) -> bool {
        matches!(self.spec().install, Install::Desktop { .. })
    }
}

/// 按 slug 查展示名；认不出就是 `None`，让调用方自己决定兜底（不要猜成别的应用）。
pub fn display_name(slug: &str) -> Option<&'static str> {
    ToolId::from_slug(slug).map(|id| id.spec().display_name)
}

/// 这个可执行文件属于哪个应用：`ToolId::executable` 的反查。
pub fn cli_tool_for(executable: &str) -> Option<ToolId> {
    ToolId::ALL
        .into_iter()
        .find(|id| id.executable() == Some(executable))
}

/// 客户端在站点上铸的密钥都以它开头。站点上已有的密钥靠它认领，改了就认不出。
pub const TOKEN_NAME_PREFIX: &str = "野菜API ";

/// 服务端用量日志里的密钥名反查应用（`token_code` / `token_label` 的反查）。
/// 客户端为每个应用铸独立的密钥，名字形如 `野菜API Codex-<分组哈希>`，旧的是
/// `野菜API cx-<哈希>`，所以按名字前缀归因。
pub fn tool_for_token_name(name: &str) -> Option<&'static str> {
    TOOLS
        .iter()
        // 新名字写应用名，旧名字写两字母代码。两种都要认：用量日志里它们会长期
        // 并存，认不出就归不了因。
        .find(|spec| {
            name.starts_with(&format!("{TOKEN_NAME_PREFIX}{}-", spec.token_label))
                || name.starts_with(&format!("{TOKEN_NAME_PREFIX}{}-", spec.token_code))
        })
        .map(|spec| spec.slug)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{json, Value};

    use super::*;

    const GOLDEN_PATH: &str = "../../contracts/tool-registry.golden.json";
    const GOLDEN: &str = include_str!("../../../contracts/tool-registry.golden.json");

    fn snapshot() -> Value {
        let tools: Vec<Value> = TOOLS
            .iter()
            .map(|spec| {
                let install = match spec.install {
                    Install::Cli { executable } => json!({"kind": "cli", "executable": executable}),
                    Install::Desktop { macos_bundle_id } => {
                        json!({"kind": "desktop", "macosBundleId": macos_bundle_id})
                    }
                    Install::ConfigFolder => json!({"kind": "config_folder"}),
                };
                json!({
                    "id": spec.slug,
                    "displayName": spec.display_name,
                    "surface": spec.surface,
                    "install": install,
                    "tokenCode": spec.token_code,
                    "tokenLabel": spec.token_label,
                    "acceptsNew": spec.accepts_new,
                    "helperServed": spec.helper_served,
                    "direct": spec.direct,
                    "terminal": spec.terminal,
                    "liveReload": spec.live_reload,
                    "modelRoom": spec.model_room.as_str(),
                })
            })
            .collect();
        json!({ "schemaVersion": 1, "tools": tools })
    }

    /// 表和快照必须一致。故意改表时，用下面的命令重写快照，再把快照的 diff
    /// 一起提交（slug、密钥名、helper 名单的变化都要在评审里看得见）：
    ///
    /// `YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry`
    #[test]
    fn the_golden_snapshot_matches_the_table() {
        let expected = snapshot();
        if std::env::var_os("YESCHOY_UPDATE_GOLDEN").is_some() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN_PATH);
            let text = serde_json::to_string_pretty(&expected).unwrap() + "\n";
            std::fs::write(path, text).unwrap();
            return;
        }
        let golden: Value = serde_json::from_str(GOLDEN).expect("golden is valid JSON");
        assert_eq!(
            golden, expected,
            "contracts/tool-registry.golden.json is stale; rerun with \
             YESCHOY_UPDATE_GOLDEN=1 cargo test -p yeschoy-registry and commit the diff"
        );
    }

    #[test]
    fn every_variant_has_its_own_row() {
        for (row, id) in ToolId::ALL.into_iter().enumerate() {
            assert_eq!(id.spec().id, id);
            assert_eq!(id as usize, row);
            assert_eq!(ToolId::from_slug(id.slug()), Some(id));
        }
    }

    /// slug、展示名、两种密钥名都是「认人」用的：重了就会把一个应用当成另一个，
    /// 轻则提示叫错名字，重则把别的应用的站点密钥当成自己的换掉、删掉。
    #[test]
    fn identifying_fields_never_repeat() {
        type Field = fn(&ToolSpec) -> &'static str;
        let fields: [(&str, Field); 4] = [
            ("slug", |spec| spec.slug),
            ("display_name", |spec| spec.display_name),
            ("token_code", |spec| spec.token_code),
            ("token_label", |spec| spec.token_label),
        ];
        for (name, field) in fields {
            let values: BTreeSet<&str> = TOOLS.iter().map(field).collect();
            assert_eq!(values.len(), TOOLS.len(), "duplicate {name}");
            assert!(values.iter().all(|value| !value.is_empty()), "empty {name}");
        }
        let executables: Vec<&str> = ToolId::ALL
            .into_iter()
            .filter_map(ToolId::executable)
            .collect();
        let unique: BTreeSet<&str> = executables.iter().copied().collect();
        assert_eq!(unique.len(), executables.len(), "duplicate executable");
    }

    #[test]
    fn unknown_ids_are_refused_rather_than_guessed() {
        for unknown in ["", "future_tool", "DSH web", "claude", "Claude_Code", " pi"] {
            assert_eq!(ToolId::from_slug(unknown), None, "{unknown:?}");
            assert_eq!(display_name(unknown), None, "{unknown:?}");
        }
        assert_eq!(display_name("zcode"), Some("ZCode"));
        assert_eq!(display_name("workbuddy"), Some("WorkBuddy"));
        // 和 `lib.rs` 里 Windows 还原失败提示同一个写法（那段代码只在 Windows 上
        // 编译，这里替它做类型与借用检查）：认不出就显示 ID 原文，不猜成别的应用。
        let failed = [String::from("future_tool"), String::from("zcode")];
        let names: Vec<&str> = failed
            .iter()
            .map(|tool| display_name(tool).unwrap_or(tool.as_str()))
            .collect();
        assert_eq!(names, ["future_tool", "ZCode"]);
    }

    #[test]
    fn executables_map_back_to_their_tool() {
        for id in ToolId::ALL {
            if let Some(executable) = id.executable() {
                assert_eq!(cli_tool_for(executable), Some(id));
            }
        }
        assert_eq!(cli_tool_for("dsh"), Some(ToolId::DshWeb));
        assert_eq!(cli_tool_for("codex"), None);
        assert_eq!(cli_tool_for("ZCode"), None);
    }
}
