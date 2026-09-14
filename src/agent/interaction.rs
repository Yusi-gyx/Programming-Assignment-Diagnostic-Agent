//! CLI 多轮交互所需的确定性状态与命令解析。

use crate::models::HintLevel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandInfo {
    pub name: &'static str,
    pub description: &'static str,
}

pub const COMMAND_CATALOG: &[CommandInfo] = &[
    CommandInfo {
        name: "/next",
        description: "提升一级提示",
    },
    CommandInfo {
        name: "/hint",
        description: "查看或切换提示等级",
    },
    CommandInfo {
        name: "/recheck",
        description: "重新诊断修改后的提交",
    },
    CommandInfo {
        name: "/show",
        description: "再次显示当前报告",
    },
    CommandInfo {
        name: "/ask",
        description: "围绕当前证据追问",
    },
    CommandInfo {
        name: "/test",
        description: "更换外部测试文件",
    },
    CommandInfo {
        name: "/case",
        description: "生成边界测试",
    },
    CommandInfo {
        name: "/status",
        description: "查看会话、模型与用量状态",
    },
    CommandInfo {
        name: "/usage",
        description: "查看 Token 与成本",
    },
    CommandInfo {
        name: "/effort",
        description: "查看或切换诊断深度",
    },
    CommandInfo {
        name: "/model",
        description: "配置或切换模型 profile",
    },
    CommandInfo {
        name: "/config",
        description: "配置或切换模型 profile（/model 的别名）",
    },
    CommandInfo {
        name: "/progress",
        description: "查看学习进度",
    },
    CommandInfo {
        name: "/understood",
        description: "记录已理解当前知识点",
    },
    CommandInfo {
        name: "/notyet",
        description: "记录尚未掌握当前知识点",
    },
    CommandInfo {
        name: "/save",
        description: "导出会话",
    },
    CommandInfo {
        name: "/help",
        description: "查看完整命令帮助",
    },
    CommandInfo {
        name: "/exit",
        description: "保存并退出",
    },
];

/// 返回应在输入框下方实时展示的 slash 命令。输入参数后不再显示候选项。
pub fn matching_commands(input: &str) -> Vec<CommandInfo> {
    let input = input.trim_start();
    if !input.starts_with('/') || input.contains(char::is_whitespace) {
        return Vec::new();
    }
    COMMAND_CATALOG
        .iter()
        .copied()
        .filter(|command| command.name.starts_with(input))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteractiveCommand {
    Next,
    Hint(Option<u8>),
    Recheck,
    Show,
    Usage,
    Status,
    Progress,
    Feedback(bool),
    Config,
    Effort(Option<String>),
    Tests(Option<String>),
    Case,
    Save(Option<String>),
    Ask(Option<String>),
    Help,
    Exit,
    Prompt(String),
}

pub fn parse_command(input: &str) -> InteractiveCommand {
    let input = input.trim();
    let mut parts = input.split_whitespace();
    match parts.next().unwrap_or("") {
        "/next" | "\\next" | "next" => InteractiveCommand::Next,
        "/hint" | "\\hint" | "hint" => {
            InteractiveCommand::Hint(parts.next().and_then(|v| v.parse().ok()))
        }
        "/recheck" | "\\recheck" | "recheck" => InteractiveCommand::Recheck,
        "/show" | "\\show" | "show" => InteractiveCommand::Show,
        "/usage" | "\\usage" | "usage" => InteractiveCommand::Usage,
        "/status" | "\\status" | "status" => InteractiveCommand::Status,
        "/process" | "/progress" | "\\process" | "\\progress" | "process" | "progress" => {
            InteractiveCommand::Progress
        }
        "/understood" | "understood" | "懂了" => InteractiveCommand::Feedback(true),
        "/notyet" | "notyet" | "还不会" => InteractiveCommand::Feedback(false),
        "/config" | "/model" | "\\config" | "config" => InteractiveCommand::Config,
        "/effort" | "\\effort" | "effort" => {
            InteractiveCommand::Effort(parts.next().map(str::to_owned))
        }
        "/test" | "/tests" | "\\test" | "\\tests" | "test" | "tests" => {
            InteractiveCommand::Tests(parts.next().map(str::to_owned))
        }
        "/case" | "\\case" | "case" => InteractiveCommand::Case,
        "/save" | "\\save" | "save" => InteractiveCommand::Save(parts.next().map(str::to_owned)),
        // ask 可携带首个问题：ask 为什么不能借用？保留原始空格。
        "/ask" | "\\ask" | "ask" => InteractiveCommand::Ask(
            input
                .strip_prefix("/ask")
                .or_else(|| input.strip_prefix("\\ask"))
                .or_else(|| input.strip_prefix("ask"))
                .map(str::trim)
                .filter(|rest| !rest.is_empty())
                .map(str::to_owned),
        ),
        "/" | "/help" | "\\help" | "help" | "?" => InteractiveCommand::Help,
        "/exit" | "/quit" | "\\exit" | "exit" | "quit" => InteractiveCommand::Exit,
        "" => InteractiveCommand::Prompt(String::new()),
        _ if input.starts_with('/') || command_suggestion(input).is_some() => {
            InteractiveCommand::Prompt(input.to_owned())
        }
        _ => InteractiveCommand::Ask(Some(input.to_owned())),
    }
}

/// 对短命令做保守的拼写纠错。只检查不含空白的 ASCII 单词，避免把中文或
/// 完整自然语言问题误判为命令。除单字符编辑外，也识别 `eixt` 这类相邻换位。
pub fn command_suggestion(input: &str) -> Option<&'static str> {
    let input = input.trim().trim_start_matches(['/', '\\']);
    if input.is_empty()
        || input.contains(char::is_whitespace)
        || !input.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }

    const COMMANDS: &[&str] = &[
        "next",
        "hint",
        "recheck",
        "show",
        "usage",
        "status",
        "progress",
        "understood",
        "notyet",
        "config",
        "model",
        "effort",
        "test",
        "tests",
        "case",
        "save",
        "ask",
        "help",
        "exit",
        "quit",
    ];
    COMMANDS
        .iter()
        .copied()
        .find(|command| is_single_edit(input, command) || is_adjacent_transposition(input, command))
        .map(|command| match command {
            "config" => "/model",
            other => match other {
                "tests" => "/test",
                _ => command_with_slash(other),
            },
        })
}

fn command_with_slash(command: &'static str) -> &'static str {
    match command {
        "next" => "/next",
        "hint" => "/hint",
        "recheck" => "/recheck",
        "show" => "/show",
        "usage" => "/usage",
        "status" => "/status",
        "progress" => "/progress",
        "understood" => "/understood",
        "notyet" => "/notyet",
        "model" => "/model",
        "effort" => "/effort",
        "test" => "/test",
        "case" => "/case",
        "save" => "/save",
        "ask" => "/ask",
        "help" => "/help",
        "exit" => "/exit",
        "quit" => "/quit",
        _ => "/help",
    }
}

fn is_adjacent_transposition(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mismatches = left
        .bytes()
        .zip(right.bytes())
        .enumerate()
        .filter_map(|(index, (a, b))| (a != b).then_some(index))
        .collect::<Vec<_>>();
    matches!(mismatches.as_slice(), [first, second]
        if *second == *first + 1
            && left.as_bytes()[*first] == right.as_bytes()[*second]
            && left.as_bytes()[*second] == right.as_bytes()[*first])
}

fn is_single_edit(left: &str, right: &str) -> bool {
    let (shorter, longer) = if left.len() <= right.len() {
        (left.as_bytes(), right.as_bytes())
    } else {
        (right.as_bytes(), left.as_bytes())
    };
    if longer.len() - shorter.len() > 1 {
        return false;
    }
    if shorter.len() == longer.len() {
        return shorter.iter().zip(longer).filter(|(a, b)| a != b).count() == 1;
    }

    let (mut short_index, mut long_index, mut skipped) = (0, 0, false);
    while short_index < shorter.len() && long_index < longer.len() {
        if shorter[short_index] == longer[long_index] {
            short_index += 1;
            long_index += 1;
        } else if skipped {
            return false;
        } else {
            skipped = true;
            long_index += 1;
        }
    }
    true
}

pub fn hint_number(level: HintLevel) -> u8 {
    match level {
        HintLevel::Category => 1,
        HintLevel::Location => 2,
        HintLevel::Concept => 3,
        HintLevel::Direction => 4,
        HintLevel::Solution => 5,
    }
}

/// 新测试属于一轮新证据，必须从确定性的 Level 1 开始展示。
pub fn reset_hint_for_new_tests(level: &mut HintLevel) {
    *level = HintLevel::Category;
}

pub fn help_text() -> &'static str {
    "会话命令（输入 / 可查看此列表）\n\
  /next                 提升一级提示\n\
  /hint [1-5]           查看或切换提示等级\n\
  /recheck              重新诊断修改后的提交\n\
  /show                 再次显示当前报告\n\
  /ask [问题]           围绕当前证据追问（也可直接输入问题）\n\
  /test <文件.json>     更换外部测试\n\
  /case                 生成边界测试\n\
  /status               查看会话、模型与用量状态\n\
  /usage                查看 Token 与成本\n\
  /effort [模式]        查看或切换诊断深度\n\
  /config, /model       配置或切换模型 profile\n\
  /progress             查看学习进度\n\
  /understood           记录已理解当前知识点\n\
  /notyet               记录尚未掌握当前知识点\n\
  /save [文件]          导出会话\n\
  /exit                 保存并退出\n\
\n旧式无斜杠命令仍然可用。"
}
