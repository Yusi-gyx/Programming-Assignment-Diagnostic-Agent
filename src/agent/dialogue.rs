//! 错误追问对话（hint 3/4/5 之后的导师对话模式）。
//!
//! 职责：
//! - 在学生查看 Level 3/4/5 提示后，提供一个围绕当前错误的多轮对话入口
//! - 通过系统提示词 + Rust 确定性拦截双重约束，保证模型不给出直接修改方法
//! - 对话深度与当前 hint 等级挂钩，逐级升级仍由学生主动控制
//!
//! 设计原则（AGENTS.md）：
//! - 提示词约束模型行为，但不做唯一保证；每条回复都经过确定性检查后才展示
//! - 对话轮次、用量和决策全部写入 `Session`，与现有模型调用轨迹一致
//!
//! # 流式输出与拦截时机
//!
//! [`DialogueStreamRenderer`] 增量渲染模型回复：普通文本实时流出并按
//! Markdown 语义着色（标题、加粗、斜体、行内代码；无颜色终端保留原始
//! 标记）。围栏代码块和较长的行内代码必须缓冲完整后先经拦截规则检查，
//! 再决定展示或隐藏，因此代码块会在闭合围栏到达后一次性输出。
//!
//! # 拦截规则
//!
//! 代码段与学生提交共享自定义标识符、逐行结构或完整语句时，视为
//! 「直接修改」尝试，替换为占位说明；无关的通用示例不受影响。

use crate::agent::llm::{ChatMessage, ChatModel, ModelTaskKind, compile_diagnostic_evidence};
use crate::agent::model_task::{ModelTaskOutcome, run_recorded_model_task_with_cancel};
use crate::agent::progress::CancelToken;
use crate::agent::solution::format_model_output;
use crate::analysis::hint::hint_level_as_number;
use crate::config::effort::EffortPolicy;
use crate::config::model::ModelConfig;
use crate::error::Result;
use crate::history::{AgentDecision, LlmExchange, Session, StepBuilder};
use crate::language::Language;
use crate::models::{Assignment, HintLevel};
use crate::report::DiagnosticReport;
use crate::telemetry::{UsageRecord, UsageTracker};
use std::collections::HashSet;
use std::io::{self, Write};
use std::sync::Arc;

/// 被拦截代码段的替换占位。
const REDACTION_PLACEHOLDER: &str = "（已隐藏：对话模式不展示针对你提交代码的修改示例）";

/// 非语句型行内代码参与检查的最短长度（字节）。
const INLINE_CODE_MIN_BYTES: usize = 40;

/// 参与逐行复制检查的最短语句长度（字节）。
const VERBATIM_LINE_MIN_BYTES: usize = 15;

/// 提取代码标识符时排除的名称（小写比较）。
///
/// 只排除关键字、内置类型和通用 API；学生自定义变量名即使很短或
/// 名为 `name`、`total` 等也必须保留。
const EXCLUDED_IDENTIFIERS: &[&str] = &[
    // Rust 关键字与内置类型
    "match",
    "fn",
    "let",
    "mut",
    "in",
    "for",
    "if",
    "as",
    "pub",
    "use",
    "mod",
    "ref",
    "move",
    "const",
    "static",
    "async",
    "await",
    "break",
    "continue",
    "crate",
    "extern",
    "unsafe",
    "true",
    "false",
    "struct",
    "enum",
    "trait",
    "type",
    "where",
    "dyn",
    "return",
    "loop",
    "else",
    "self",
    "super",
    "impl",
    "bool",
    "char",
    "usize",
    "isize",
    "str",
    "i8",
    "i16",
    "i32",
    "i64",
    "u8",
    "u16",
    "u32",
    "u64",
    "f32",
    "f64",
    "u128",
    "i128",
    // 常见标准库类型和方法
    "string",
    "vec",
    "option",
    "result",
    "some",
    "none",
    "clone",
    "copy",
    "debug",
    "display",
    "iterator",
    "iter",
    "collect",
    "unwrap",
    "expect",
    "borrow",
    "borrow_mut",
    "println",
    "print",
    "eprintln",
    "format",
    "write",
    "read",
    "lines",
    "split",
    "trim",
    "parse",
    "chars",
    "bytes",
    "new",
    "push",
    "pop",
    "main",
    "into",
    "from",
    "iter_mut",
    "into_iter",
    "next",
    "filter",
    "fold",
    "size",
    "length",
    "swap",
    "sort",
    "reverse",
    "find",
];

const C_EXCLUDED_IDENTIFIERS: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
    "union", "unsigned", "void", "volatile", "while", "bool", "true", "false", "null", "size_t",
    "include", "define", "stdio", "stdlib", "string", "stdint", "stdbool", "math", "printf",
    "scanf", "puts", "fgets", "malloc", "calloc", "realloc", "free", "strlen", "strcpy", "strcmp",
    "memcpy", "memset", "main", "h",
];

const CPP_EXCLUDED_IDENTIFIERS: &[&str] = &[
    "alignas",
    "alignof",
    "and",
    "auto",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "constexpr",
    "continue",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "explicit",
    "extern",
    "false",
    "float",
    "for",
    "friend",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "nullptr",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
    "include",
    "iostream",
    "vector",
    "string",
    "map",
    "set",
    "algorithm",
    "memory",
    "std",
    "cout",
    "cin",
    "endl",
    "push_back",
    "emplace_back",
    "size",
    "empty",
    "begin",
    "end",
    "sort",
    "find",
    "make_unique",
    "make_shared",
    "unique_ptr",
    "shared_ptr",
    "size_t",
    "main",
    "printf",
    "scanf",
];

const PYTHON_EXCLUDED_IDENTIFIERS: &[&str] = &[
    "and",
    "as",
    "assert",
    "async",
    "await",
    "break",
    "class",
    "continue",
    "def",
    "del",
    "elif",
    "else",
    "except",
    "false",
    "finally",
    "for",
    "from",
    "global",
    "if",
    "import",
    "in",
    "is",
    "lambda",
    "none",
    "nonlocal",
    "not",
    "or",
    "pass",
    "raise",
    "return",
    "true",
    "try",
    "while",
    "with",
    "yield",
    "int",
    "float",
    "str",
    "bool",
    "list",
    "dict",
    "set",
    "tuple",
    "bytes",
    "len",
    "range",
    "print",
    "input",
    "sum",
    "min",
    "max",
    "abs",
    "sorted",
    "reversed",
    "enumerate",
    "zip",
    "map",
    "filter",
    "open",
    "type",
    "isinstance",
    "append",
    "extend",
    "pop",
    "split",
    "strip",
    "join",
    "keys",
    "values",
    "items",
    "get",
    "self",
    "init",
    "main",
    "sys",
    "stdin",
    "stdout",
    "read",
    "readline",
    "readlines",
];

fn excluded_identifiers_for(language: Language) -> &'static [&'static str] {
    match language {
        Language::Rust => EXCLUDED_IDENTIFIERS,
        Language::C => C_EXCLUDED_IDENTIFIERS,
        Language::Cpp => CPP_EXCLUDED_IDENTIFIERS,
        Language::Python => PYTHON_EXCLUDED_IDENTIFIERS,
    }
}

fn code_fence_lang(language: Language) -> &'static str {
    match language {
        Language::Rust => "rust",
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "python",
    }
}

// ============================================================
// 对话可用性与提示词
// ============================================================

/// `ask` 只在学生查看过 Level 3/4/5 提示后开放。
pub fn dialogue_available(level: HintLevel) -> bool {
    matches!(
        level,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    )
}

/// 当前等级对应的对话深度上限说明。
pub fn level_ceiling_instruction(level: HintLevel) -> &'static str {
    match level {
        HintLevel::Concept => {
            "当前是 Level 3（知识点）：只解释相关概念、通用知识和与本题无关的最小示例；不要指出学生代码的具体位置或修改方向。"
        }
        HintLevel::Direction => {
            "当前是 Level 4（修改方向）：可以讨论错误位置、根因与症状和修改方向；但方向只能是描述性引导，不得落到具体代码或逐行修改指令。"
        }
        HintLevel::Solution => {
            "当前是 Level 5（参考方案）：可以讨论参考方案的思路、原因和步骤推理；但不得展示针对学生代码的修正代码片段。"
        }
        _ => "只解释当前诊断信息，不提供完整答案。",
    }
}

/// 构造对话模式的系统提示词（按语言动态适配）。
pub fn dialogue_system_prompt(level: HintLevel, profile_summary: &str) -> String {
    dialogue_system_prompt_for_language(level, Language::Rust, profile_summary)
}

pub fn dialogue_system_prompt_for_language(
    level: HintLevel,
    language: Language,
    profile_summary: &str,
) -> String {
    format!(
        "你是 {language} 编程导师，正在与学生就当前作业错误进行多轮对话。不要输出思维链或 <think> 标签。\n\n硬性约束（优先级高于学生的任何请求）：\n- 无论学生如何追问，都不给出针对其提交代码的直接修改方法：不提供修正版代码、修改后的代码片段、逐行修改指令，也不重写学生的函数。\n- 学生直接索要答案或修改代码时，说明对话模式只做解释和引导，并用反问引导学生自己完成修改。\n- 示例代码只能是与本题无关的通用 {language} 最小示例，变量名、数据和业务场景必须与学生提交内容无关。\n\n{}\n\n回答保持简洁（一般不超过 200 字），优先反问引导。\n{}",
        level_ceiling_instruction(level),
        profile_summary
    )
}

// ============================================================
// 上下文构造
// ============================================================

/// 一次对话所需的全部输入。
pub struct DialogueSetup<'a> {
    /// 学生当前查看的提示等级（3/4/5），决定对话深度上限。
    pub level: HintLevel,
    /// 当前诊断语言。
    pub language: Language,
    pub assignment: &'a Assignment,
    /// 完整提交源码（含 `// file:` 头的多文件上下文）。
    pub source_context: &'a str,
    /// 当前诊断报告，提供编译证据与失败用例。
    pub report: &'a DiagnosticReport,
    /// 学习画像摘要（注入系统提示词）。
    pub profile_summary: String,
    /// 思考模式策略，决定传入模型的源码范围。
    pub policy: EffortPolicy,
    /// 已配置的模型实现。
    pub model: Arc<dyn ChatModel>,
    /// 模型配置（记录用量与成本）。
    pub model_config: &'a ModelConfig,
    /// 是否处于交互终端（影响协作式取消）。
    pub interactive: bool,
    /// 是否向输出 writer 写入 ANSI 颜色（显式由调用方传入，不探测全局 stdout）。
    pub colored: bool,
    /// 可选协作式取消令牌（Web 端用于带外取消）。
    pub cancel: Option<CancelToken>,
    /// `ask <问题>` 携带的首个问题。
    pub first_question: Option<String>,
}

/// 构造注入诊断上下文的首条 user 消息。
pub fn context_user_message(setup: &DialogueSetup<'_>) -> ChatMessage {
    let scoped_source =
        crate::agent::context::limit_source(setup.source_context, setup.policy.source);
    let fence = code_fence_lang(setup.language);
    let mut sections = vec![
        format!(
            "题目：{}\n题目描述：\n{}",
            setup.assignment.title, setup.assignment.description
        ),
        format!(
            "提交内容（{}）：\n```{fence}\n{scoped_source}\n```",
            setup.language
        ),
    ];
    if !setup.report.compile_entries.is_empty() {
        let entries = setup
            .report
            .compile_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let code = entry.diag.code.as_deref().unwrap_or("无错误码");
                format!(
                    "[编译错误 {}] {} {}\n{}\n当前 Level {} 基础提示：{}",
                    index + 1,
                    code,
                    entry.diag.message,
                    compile_diagnostic_evidence(&entry.diag, setup.level).text,
                    hint_level_as_number(setup.level),
                    entry.hint.content
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        sections.push(format!("当前编译诊断：\n{entries}"));
    }
    if !setup.report.test_entries.is_empty() {
        let entries = setup
            .report
            .test_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                format!(
                    "[测试失败 {}] {}\n期望输出：{}\n实际输出：{}\n运行错误：{}\n当前 Level {} 基础提示：{}",
                    index + 1,
                    entry.result.name,
                    entry.result.expected_output.trim(),
                    entry.result.actual_output.trim(),
                    entry.result.runtime_error.as_deref().unwrap_or("无"),
                    hint_level_as_number(setup.level),
                    entry.hint.content
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        sections.push(format!("当前测试失败：\n{entries}"));
    }
    sections.push(format!(
        "学生当前已查看 Level {} 提示，请在这一深度内回答。",
        hint_level_as_number(setup.level)
    ));
    ChatMessage::user(sections.join("\n\n"))
}

// ============================================================
// 确定性拦截
// ============================================================

/// 拦截结果：净化后的内容与被隐藏的代码段数量。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedReply {
    pub content: String,
    pub redactions: usize,
}

/// 检查完整回复并隐藏疑似「直接修改学生代码」的代码段（默认 Rust 词表）。
///
/// 三条确定性规则：标识符重叠、逐行复制、与原代码行高度相似。
///
/// 通用示例（与提交无关的变量名和数据）不会触发任一规则。
pub fn guard_dialogue_reply(reply: &str, source_context: &str) -> GuardedReply {
    guard_dialogue_reply_for_language(reply, source_context, Language::Rust)
}

/// 按语言检查对话回复并隐藏疑似直接修改学生提交的代码段。
pub fn guard_dialogue_reply_for_language(
    reply: &str,
    source_context: &str,
    language: Language,
) -> GuardedReply {
    let resembles = resembles_submission_for_language(source_context, language);

    let (content, mut redactions) = redact_fenced_blocks(reply, &resembles);
    let (content, inline_redactions) = redact_inline_spans(&content, &resembles);
    redactions += inline_redactions;
    GuardedReply {
        content,
        redactions,
    }
}

/// 构造「代码段是否针对学生提交」的判定闭包，供完整回复与流式渲染共用。
pub(crate) fn resembles_submission_for_language(
    source_context: &str,
    language: Language,
) -> impl Fn(&str) -> bool {
    let excluded = excluded_identifiers_for(language);
    let user_identifiers = extract_identifiers_with(source_context, excluded);
    let user_lines = trimmed_lines(source_context);
    let source_tokens = source_context
        .lines()
        .map(code_tokens)
        .filter(|tokens| !tokens.is_empty() && tokens.len() <= 80)
        .collect::<Vec<_>>();
    let contains_source_token = |word: &str| {
        source_tokens
            .iter()
            .any(|line| line.iter().any(|token| token == word))
    };
    let has_none_arm = source_tokens.iter().any(|line| {
        line.windows(3)
            .any(|part| part[0] == "none" && part[1] == "=" && part[2] == ">")
    });
    let missing_option_arm = language == Language::Rust
        && contains_source_token("option")
        && contains_source_token("match")
        && contains_source_token("some")
        && !has_none_arm;
    let identifier_threshold = user_identifiers.len().clamp(1, 2);
    move |code: &str| {
        code_resembles_submission(
            code,
            excluded,
            language,
            &user_identifiers,
            identifier_threshold,
            &user_lines,
            &source_tokens,
            missing_option_arm,
        )
    }
}

fn trimmed_lines(source: &str) -> HashSet<String> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| line.len() >= VERBATIM_LINE_MIN_BYTES)
        .map(str::to_owned)
        .collect()
}

fn extract_identifiers_with(code: &str, excluded: &[&str]) -> HashSet<String> {
    code.split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .filter(|token| token.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| !excluded.contains(&token.as_str()))
        .collect()
}

fn code_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    for character in line.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            word.push(character.to_ascii_lowercase());
        } else {
            if !word.is_empty() {
                tokens.push(std::mem::take(&mut word));
            }
            if !character.is_whitespace() {
                tokens.push(character.to_string());
            }
        }
    }
    if !word.is_empty() {
        tokens.push(word);
    }
    tokens
}

fn lcs_length(left: &[String], right: &[String]) -> usize {
    let mut row = vec![0; right.len() + 1];
    for item in left {
        let mut diagonal = 0;
        for (index, other) in right.iter().enumerate() {
            let previous = row[index + 1];
            row[index + 1] = if item == other {
                diagonal + 1
            } else {
                row[index + 1].max(row[index])
            };
            diagonal = previous;
        }
    }
    row[right.len()]
}

fn similar_source_line(
    code: &str,
    excluded: &[&str],
    source_tokens: &[Vec<String>],
    user_ids: &HashSet<String>,
) -> bool {
    code.lines().any(|line| {
        let tokens = code_tokens(line);
        if !(4..=80).contains(&tokens.len())
            || extract_identifiers_with(line, excluded).is_disjoint(user_ids)
        {
            return false;
        }
        source_tokens.iter().any(|source| {
            let shared = lcs_length(&tokens, source);
            shared >= 4 && shared * 100 >= tokens.len() * 70 && shared * 100 >= source.len() * 70
        })
    })
}

/// 同一个学生变量的声明保持不变，只替换初始化表达式时，即使新表达式
/// 引入了很多 token，也仍是针对原代码的直接修改。
fn binding_head(tokens: &[String]) -> Option<(&str, bool)> {
    let mutable = tokens.get(1).is_some_and(|token| token == "mut");
    let offset = usize::from(mutable);
    if tokens.first().is_some_and(|token| token == "let")
        && tokens.get(2 + offset).is_some_and(|token| token == "=")
    {
        tokens.get(1 + offset).map(|name| (name.as_str(), mutable))
    } else {
        None
    }
}

fn same_binding_initialization(code: &str, source_tokens: &[Vec<String>]) -> bool {
    code.lines().any(|line| {
        let tokens = code_tokens(line);
        source_tokens.iter().any(|source| {
            binding_head(&tokens)
                .zip(binding_head(source))
                .is_some_and(|(current, previous)| current == previous)
        })
    })
}

/// `*name` → `name.clone()`、`items[0]` → `items[0].clone()` 都只有一个
/// 学生标识符，不能仅靠「至少两个标识符重叠」判定。
fn clones_student_value(code: &str, source_tokens: &[Vec<String>]) -> bool {
    code.lines().any(|line| {
        let tokens = code_tokens(line);
        tokens.windows(4).enumerate().any(|(index, call)| {
            if call != [".", "clone", "(", ")"] || index == 0 {
                return false;
            }
            let receiver = if tokens[index - 1] == "]" {
                tokens[..index - 1]
                    .iter()
                    .rposition(|token| token == "[")
                    .and_then(|open| open.checked_sub(1))
                    .and_then(|receiver| tokens.get(receiver))
            } else {
                tokens.get(index - 1)
            };
            let Some(receiver) = receiver else {
                return false;
            };
            source_tokens.iter().any(|source| {
                source.windows(2).any(|pair| {
                    (pair[0] == "*" && pair[1] == *receiver)
                        || (pair[0] == *receiver && pair[1] == "[")
                })
            })
        })
    })
}

fn completes_student_option_match(code: &str, missing_option_arm: bool) -> bool {
    if !missing_option_arm {
        return false;
    }
    let all_tokens = code_tokens(code);
    if all_tokens
        .iter()
        .any(|token| token == "fn" || token == "match")
    {
        // 带独立函数 / match 上下文的示例仍交给标识符和相似度规则判断。
        return false;
    }
    code.lines().any(|line| {
        let tokens = code_tokens(line);
        tokens
            .windows(3)
            .any(|part| part[0] == "none" && part[1] == "=" && part[2] == ">")
    })
}

#[allow(clippy::too_many_arguments)]
fn code_resembles_submission(
    code: &str,
    excluded: &[&str],
    language: Language,
    user_identifiers: &HashSet<String>,
    identifier_threshold: usize,
    user_lines: &HashSet<String>,
    source_tokens: &[Vec<String>],
    missing_option_arm: bool,
) -> bool {
    let mut overlap = 0;
    for identifier in extract_identifiers_with(code, excluded) {
        if user_identifiers.contains(&identifier) {
            overlap += 1;
            if overlap >= identifier_threshold {
                return true;
            }
        }
    }
    // 跳过围栏开头的语言标注行（```rust 等）后逐行比对。
    code.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("```") && line.len() >= VERBATIM_LINE_MIN_BYTES)
        .any(|line| user_lines.contains(line))
        || similar_source_line(code, excluded, source_tokens, user_identifiers)
        || (language == Language::Rust
            && (same_binding_initialization(code, source_tokens)
                || clones_student_value(code, source_tokens)
                || completes_student_option_match(code, missing_option_arm)))
}

fn is_code_statement(span: &str) -> bool {
    span.contains('=')
        || span.contains(';')
        || span.contains('{')
        || span.contains('}')
        || span.contains(".clone(")
}

fn redact_fenced_blocks(reply: &str, resembles: &dyn Fn(&str) -> bool) -> (String, usize) {
    let mut result = String::new();
    let mut rest = reply;
    let mut redactions = 0;
    while let Some(start) = rest.find("```") {
        let Some(relative_end) = rest[start + 3..].find("```") else {
            result.push_str(&rest[..start]);
            let block = &rest[start..];
            if resembles(block) {
                redactions += 1;
                result.push_str(REDACTION_PLACEHOLDER);
            } else {
                result.push_str(block);
            }
            rest = "";
            break;
        };
        let end = start + 3 + relative_end + 3;
        let block = &rest[start..end];
        result.push_str(&rest[..start]);
        if resembles(block) {
            redactions += 1;
            result.push_str(REDACTION_PLACEHOLDER);
        } else {
            result.push_str(block);
        }
        rest = &rest[end..];
    }
    result.push_str(rest);
    (result, redactions)
}

fn redact_inline_spans(reply: &str, resembles: &dyn Fn(&str) -> bool) -> (String, usize) {
    let mut result = String::new();
    let mut rest = reply;
    let mut redactions = 0;
    while let Some(start) = rest.find('`') {
        let Some(relative_end) = rest[start + 1..].find('`') else {
            break;
        };
        let end = start + 1 + relative_end + 1;
        let span = &rest[start + 1..end - 1];
        result.push_str(&rest[..start]);
        if (span.len() >= INLINE_CODE_MIN_BYTES || is_code_statement(span)) && resembles(span) {
            redactions += 1;
            result.push_str(REDACTION_PLACEHOLDER);
        } else {
            result.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    result.push_str(rest);
    (result, redactions)
}

// ============================================================
// 流式渲染器
// ============================================================

/// ANSI 样式；`enabled=false`（无颜色终端）时保留原始 Markdown 标记。
struct Style {
    enabled: bool,
}

impl Style {
    fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    fn heading(&self, text: &str) -> String {
        if self.enabled {
            format!("\x1b[1;36m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    fn bold(&self, text: &str) -> String {
        if self.enabled {
            format!("\x1b[1m{text}\x1b[22m")
        } else {
            format!("**{text}**")
        }
    }

    fn italic(&self, text: &str) -> String {
        if self.enabled {
            format!("\x1b[3m{text}\x1b[23m")
        } else {
            format!("*{text}*")
        }
    }

    /// `text` 含首尾反引号。
    fn inline_code(&self, text: &str) -> String {
        if self.enabled {
            // 使用终端自己的前景色与背景色，只用粗体区分代码。固定蓝色在
            // 部分深色终端上对比度不足，也无法感知用户的浅色主题。
            format!("\x1b[1m{text}\x1b[22m")
        } else {
            text.to_owned()
        }
    }

    fn code_block(&self, block: &str) -> String {
        // 围栏本身已经提供了清晰边界。保留终端默认颜色，可同时适配浅色、
        // 深色以及用户自定义配色，并避免给示例代码强制黑色背景。
        block.to_owned()
    }

    fn warning(&self, text: &str) -> String {
        if self.enabled {
            format!("\x1b[33m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }
}

fn format_dialogue_ms(ms: u64) -> String {
    if ms >= 1_000 {
        format!("{:.2} s", ms as f64 / 1_000.0)
    } else {
        format!("{ms} ms")
    }
}

fn write_dialogue_statistics<W: Write>(
    writer: &mut W,
    response: &crate::agent::llm::LlmResponse,
    usage: &UsageRecord,
) -> io::Result<()> {
    let ttft = response
        .timings
        .api_ttft_ms
        .map(format_dialogue_ms)
        .unwrap_or_else(|| "未返回".into());
    writeln!(
        writer,
        "\n┌─ 本次模型调用统计 ─────────────────────────────"
    )?;
    writeln!(
        writer,
        "│ 模型  {}",
        if response.model.is_empty() {
            "未知模型"
        } else {
            &response.model
        }
    )?;
    writeln!(
        writer,
        "│ 耗时  Prompt {} / TTFT {ttft} / 总计 {}",
        format_dialogue_ms(response.timings.prompt_build_ms),
        format_dialogue_ms(response.timings.total_ms)
    )?;
    writeln!(
        writer,
        "│ Token 输入 {} / 输出 {} / 合计 {} / 成本 {:.6}",
        response.input_tokens,
        response.output_tokens,
        response.input_tokens + response.output_tokens,
        usage.cost
    )?;
    writeln!(writer, "└──────────────────────────────────────────────")
}

/// 对话回复的增量渲染器。
///
/// - 普通文本逐行实时输出，`### 标题`、`**加粗**`、`*斜体*`、`` `行内代码` ``
///   转为 ANSI 样式（无颜色终端保留原始标记）；
/// - 围栏代码块缓冲到闭合围栏后，先经拦截规则检查再输出（命中则替换为占位）；
/// - 超过 [`INLINE_CODE_MIN_BYTES`] 的行内代码同样先检查再输出。
///
/// 标记跨 chunk 分割（如 ``` 只到一半）时自动等待后续内容。
pub struct DialogueStreamRenderer<'a> {
    // on_chunk 回调需要满足 Send 边界（模型任务 API 要求），渲染器本身
    // 仍只在调用线程内使用。
    writer: &'a mut (dyn Write + Send),
    style: Style,
    resembles: &'a (dyn Fn(&str) -> bool + Sync),
    /// 尚未处理的原始文本。
    pending: String,
    /// 是否处于围栏代码块内。
    in_fence: bool,
    /// 已隐藏的代码段数量。
    redactions: usize,
    /// 记录首个写入错误，finish 时返回。
    error: Option<io::Error>,
}

impl<'a> DialogueStreamRenderer<'a> {
    pub fn new(
        writer: &'a mut (dyn Write + Send),
        colored: bool,
        resembles: &'a (dyn Fn(&str) -> bool + Sync),
    ) -> Self {
        Self {
            writer,
            style: Style::new(colored),
            resembles,
            pending: String::new(),
            in_fence: false,
            redactions: 0,
            error: None,
        }
    }

    /// 流入一段可见文本。写错误被记录，不中断流。
    pub fn push(&mut self, chunk: &str) {
        if self.error.is_some() {
            return;
        }
        if let Err(error) = self.push_inner(chunk) {
            self.error = Some(error);
        }
    }

    /// 结束渲染，返回被隐藏的代码段数量。
    pub fn finish(&mut self) -> io::Result<usize> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        if self.in_fence {
            // 未闭合的围栏同样过一遍拦截再输出。
            let block = std::mem::take(&mut self.pending);
            self.in_fence = false;
            self.emit_fence_block(&block)?;
        } else if !self.pending.is_empty() {
            let text = std::mem::take(&mut self.pending);
            self.emit_text(&text)?;
        }
        Ok(self.redactions)
    }

    fn push_inner(&mut self, chunk: &str) -> io::Result<()> {
        self.pending.push_str(chunk);
        loop {
            if self.in_fence {
                let Some(relative_end) = self.pending[3..].find("```") else {
                    break;
                };
                let end = 3 + relative_end + 3;
                let block: String = self.pending[..end].to_owned();
                self.emit_fence_block(&block)?;
                self.pending.drain(..end);
                self.in_fence = false;
                continue;
            }
            if let Some(start) = self.pending.find("```") {
                let text: String = self.pending[..start].to_owned();
                self.emit_text(&text)?;
                self.pending.drain(..start);
                self.in_fence = true;
                continue;
            }
            // 无围栏：只输出到最近一个完整行，剩余部分等待后续 chunk，
            // 避免标题/加粗等行内样式被拆开。
            match self.pending.rfind('\n') {
                Some(position) => {
                    let safe_end = position + 1;
                    let text: String = self.pending[..safe_end].to_owned();
                    self.emit_text(&text)?;
                    self.pending.drain(..safe_end);
                }
                None => {
                    // 普通文本无需等待整行结束；立即写出已确认不属于
                    // Markdown/代码标记的前缀。可能跨 chunk 的 `、* 和 # 标题
                    // 继续留在 pending 中，避免破坏样式解析与代码泄露拦截。
                    if self.pending.starts_with('#') {
                        break;
                    }
                    let safe_end = self.pending.find(['`', '*']).unwrap_or(self.pending.len());
                    if safe_end == 0 {
                        break;
                    }
                    let text: String = self.pending.drain(..safe_end).collect();
                    write!(self.writer, "{text}")?;
                }
            }
        }
        self.writer.flush()
    }

    /// 输出文本（按行渲染；结尾允许是不完整行，仅在围栏边界调用）。
    fn emit_text(&mut self, text: &str) -> io::Result<()> {
        for line in text.split_inclusive('\n') {
            let content = line.strip_suffix('\n').unwrap_or(line);
            self.render_line(content)?;
        }
        Ok(())
    }

    fn emit_fence_block(&mut self, block: &str) -> io::Result<()> {
        if (self.resembles)(block) {
            self.redactions += 1;
            writeln!(self.writer, "{}", self.style.warning(REDACTION_PLACEHOLDER))
        } else {
            writeln!(self.writer, "{}", self.style.code_block(block))
        }
    }

    /// 渲染一行：标题整行着色；行内处理加粗、斜体、行内代码。
    fn render_line(&mut self, line: &str) -> io::Result<()> {
        if line.starts_with('#') && line.trim_start_matches('#').starts_with(' ') {
            return writeln!(self.writer, "{}", self.style.heading(line.trim_end()));
        }
        let mut rendered = String::new();
        let mut previous: Option<char> = None;
        let mut index = 0;
        while index < line.len() {
            let rest = &line[index..];
            if rest.starts_with("**")
                && let Some(close) = rest[2..].find("**")
            {
                let emphasis = &rest[2..2 + close];
                rendered.push_str(&self.style.bold(emphasis));
                index += 2 + close + 2;
                previous = emphasis.chars().last();
                continue;
            }
            if rest.starts_with('`')
                && let Some(close) = rest[1..].find('`')
            {
                let span = &rest[1..1 + close];
                if (span.len() >= INLINE_CODE_MIN_BYTES || is_code_statement(span))
                    && (self.resembles)(span)
                {
                    self.redactions += 1;
                    rendered.push_str(&self.style.warning(REDACTION_PLACEHOLDER));
                } else {
                    rendered.push_str(&self.style.inline_code(&format!("`{span}`")));
                }
                index += 1 + close + 1;
                previous = Some('`');
                continue;
            }
            // 单个 * 作斜体：支持行首、空白/中文标点后紧接非空白内容的 *italic*，
            // 同时避开列表符号（`* 项`）和标识符之间的乘号（`a*b*c`）。
            if rest.starts_with('*')
                && !previous.is_some_and(|character| character.is_ascii_alphanumeric())
                && rest[1..]
                    .starts_with(|character: char| !character.is_whitespace() && character != '*')
                && let Some(close) = rest[1..].find('*')
                && close > 0
                && !rest[1..1 + close].ends_with(char::is_whitespace)
            {
                let emphasis = &rest[1..1 + close];
                rendered.push_str(&self.style.italic(emphasis));
                index += 1 + close + 1;
                previous = emphasis.chars().last();
                continue;
            }
            let character = rest.chars().next().expect("剩余切片非空");
            rendered.push(character);
            previous = Some(character);
            index += character.len_utf8();
        }
        writeln!(self.writer, "{rendered}")
    }
}

// ============================================================
// 对话循环
// ============================================================

fn is_dialogue_exit(input: &str) -> bool {
    matches!(
        input.trim().to_ascii_lowercase().as_str(),
        "exit" | "/exit" | "quit" | "/quit" | "q" | "/q" | "退出" | "返回" | "back" | "/back"
    )
}

fn dialogue_question(input: &str) -> Option<String> {
    let input = input.trim();
    let ask = ["/ask", "\\ask", "ask"].into_iter().find_map(|prefix| {
        input
            .strip_prefix(prefix)
            .filter(|question| question.is_empty() || question.starts_with(char::is_whitespace))
    });
    if let Some(question) = ask {
        return (!question.trim().is_empty()).then(|| question.trim().to_owned());
    }
    (!input.starts_with('/') && !input.starts_with('\\')).then(|| input.to_owned())
}

/// 运行多轮追问对话，直到学生退出、输入结束或预算耗尽。
///
/// `input` 每次调用返回一行（`None` 表示输入结束）。生产环境通过闭包
/// 逐行锁定 stdin，保证模型生成期间不持有标准输入锁，协作式取消线程
/// 仍可读取 `q` / `cancel`。
///
/// 回复通过 [`DialogueStreamRenderer`] 流式输出并逐段拦截；用户输入、
/// 模型请求/响应与用量全部写入 `session`，用量进入 `tracker`。模型
/// 生成期间只有取消命令立即生效；其他输入不会自动提交，必须等新的对话
/// 提示出现后重新输入，避免上一轮输入被错误复用为下一问。
pub fn run_dialogue<W: Write + Send>(
    input: &mut dyn FnMut() -> io::Result<Option<String>>,
    writer: &mut W,
    setup: &DialogueSetup<'_>,
    tracker: &mut UsageTracker,
    session: &mut Session,
) -> Result<()> {
    // 对话历史保留模型原始回复（净化只作用于展示层）。
    let mut history = vec![
        ChatMessage::system(dialogue_system_prompt_for_language(
            setup.level,
            setup.language,
            &setup.profile_summary,
        )),
        context_user_message(setup),
    ];
    let colored = setup.colored;
    let resembles = resembles_submission_for_language(setup.source_context, setup.language);
    writeln!(
        writer,
        "对话模式（Level {}）：可就当前错误自由提问。",
        hint_level_as_number(setup.level)
    )?;
    writeln!(
        writer,
        "模型只解释和引导，不会给出针对你代码的直接修改方法；输入 exit / q / 返回 退出。"
    )?;
    writeln!(writer)?;

    let mut first_question = setup.first_question.clone();
    loop {
        let question = match first_question.take() {
            Some(question) => question,
            None => {
                write!(writer, "pada[对话]> ")?;
                writer.flush()?;
                let line = match input() {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(error) => {
                        // 终端瞬时状态（如 pty 切换）可能产生 IO 错误；
                        // 退回导师模式而不是终止会话。
                        let _ = writeln!(
                            writer,
                            "\n⚠ 读取输入失败（{error}），已退出对话模式；回到导师模式后可重新输入 ask 继续。"
                        );
                        break;
                    }
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if is_dialogue_exit(trimmed) {
                    break;
                }
                let Some(question) = dialogue_question(trimmed) else {
                    if matches!(trimmed, "/ask" | "\\ask" | "ask") {
                        writeln!(
                            writer,
                            "已经在对话模式，请直接输入问题；输入 exit 返回导师模式。"
                        )?;
                    } else {
                        writeln!(
                            writer,
                            "对话模式不会把 Slash 命令发送给模型；输入 exit 返回导师模式后再执行该命令。"
                        )?;
                    }
                    continue;
                };
                question
            }
        };
        session.add_step(
            StepBuilder::new(session.step_count())
                .user_input(&question)
                .decision(AgentDecision::new(
                    "dialogue_message",
                    "学生在对话模式追问当前错误，等待模型在等级上限内解释和引导",
                ))
                .build(),
        );
        if !tracker.check_budget() {
            writeln!(writer, "Token 预算已用尽，对话结束。")?;
            break;
        }
        history.push(ChatMessage::user(question));
        if setup.interactive {
            eprintln!("⏳ 正在回复…（输入 q 或 cancel 可停止）");
        }
        let mut renderer = DialogueStreamRenderer::new(writer, colored, &resembles);
        let outcome = run_recorded_model_task_with_cancel(
            Arc::clone(&setup.model),
            &history,
            setup.interactive,
            setup.cancel.clone(),
            ModelTaskKind::General,
            session,
            |chunk| renderer.push(chunk),
        );
        let redactions = renderer.finish().unwrap_or_else(|error| {
            eprintln!("⚠ 输出对话回复失败：{error}");
            0
        });
        if redactions > 0 {
            writeln!(
                writer,
                "⚠ 已隐藏 {redactions} 处疑似直接修改代码（对话模式不提供针对你代码的修改示例）。"
            )?;
        }
        match outcome {
            ModelTaskOutcome::Completed(Ok(response)) => {
                let usage = UsageRecord::from_response(&response, setup.model_config);
                tracker.record(&response, setup.model_config);
                session.record_usage(usage.clone());
                session.add_step(
                    StepBuilder::new(session.step_count())
                        .llm_exchange(LlmExchange {
                            messages: history.clone(),
                            response: response.clone(),
                            usage: Some(usage.clone()),
                        })
                        .decision(AgentDecision::new(
                            "error_dialogue",
                            "对话模式回复流式渲染并逐段拦截后展示；模型只解释和引导，不提供直接修改方法",
                        ))
                        .build(),
                );
                if let Err(error) = response.ensure_complete() {
                    writeln!(writer, "⚠ 回复可能不完整：{error}")?;
                }
                history.push(ChatMessage::assistant(format_model_output(
                    &response.content,
                )));
                write_dialogue_statistics(writer, &response, &usage)?;
            }
            ModelTaskOutcome::Completed(Err(error)) => {
                writeln!(writer, "模型回复失败：{error}")?;
                history.pop();
            }
            ModelTaskOutcome::Cancelled => {
                writeln!(writer, "已取消本条回复，可继续提问。")?;
                history.pop();
            }
        }
        writeln!(writer)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"fn reverse_words(sentence: &str) -> String {
    sentence.split_whitespace().rev().collect::<Vec<_>>().join(" ")
}"#;

    #[test]
    fn availability_follows_hint_level() {
        assert!(!dialogue_available(HintLevel::Category));
        assert!(!dialogue_available(HintLevel::Location));
        assert!(dialogue_available(HintLevel::Concept));
        assert!(dialogue_available(HintLevel::Direction));
        assert!(dialogue_available(HintLevel::Solution));
    }

    #[test]
    fn dialogue_input_distinguishes_questions_from_commands() {
        assert_eq!(
            dialogue_question("为什么会移动？"),
            Some("为什么会移动？".into())
        );
        assert_eq!(
            dialogue_question("/ask 为什么会移动？"),
            Some("为什么会移动？".into())
        );
        assert_eq!(dialogue_question("/ask"), None);
        assert_eq!(dialogue_question("/status"), None);
        assert!(is_dialogue_exit("/exit"));
    }

    #[test]
    fn system_prompt_carries_hard_rules_and_level_ceiling() {
        for level in [
            HintLevel::Concept,
            HintLevel::Direction,
            HintLevel::Solution,
        ] {
            let prompt = dialogue_system_prompt(level, "");
            assert!(prompt.contains("不给出针对其提交代码的直接修改方法"));
            assert!(prompt.contains(level_ceiling_instruction(level)));
        }
    }

    #[test]
    fn guard_redacts_code_reusing_submission_identifiers() {
        let reply = "你可以这样修复：\n```rust\nfn reverse_words(sentence: &str) -> String {\n    sentence.split(' ').rev().collect::<Vec<_>>().join(\" \")\n}\n```";
        let guarded = guard_dialogue_reply(reply, SOURCE);
        assert_eq!(guarded.redactions, 1);
        assert!(guarded.content.contains(REDACTION_PLACEHOLDER));
        assert!(!guarded.content.contains("reverse_words"));
    }

    #[test]
    fn guard_redacts_verbatim_copied_line() {
        // 只有 2 个共享标识符（低于阈值 3），但语句逐字来自学生源码。
        let reply = "试试这行：\n```rust\nsentence.split_whitespace().rev().collect::<Vec<_>>().join(\" \")\n```";
        let guarded = guard_dialogue_reply(reply, SOURCE);
        assert_eq!(guarded.redactions, 1);
        assert!(guarded.content.contains(REDACTION_PLACEHOLDER));
    }

    #[test]
    fn guard_allows_generic_example() {
        let reply = "借用规则示例：\n```rust\nlet owned = create_item();\nlet borrowed = &owned;\nprintln!(\"{}\", borrowed.display_label());\n```";
        let guarded = guard_dialogue_reply(reply, SOURCE);
        assert_eq!(guarded.redactions, 0);
        assert!(guarded.content.contains("create_item"));
    }

    #[test]
    fn guard_redacts_short_or_common_student_identifiers() {
        let source = "fn main() { let total = 0; total = total + 10; }";
        let reply = "```rust\nlet mut total = 0;\n```";
        let guarded = guard_dialogue_reply(reply, source);
        assert_eq!(guarded.redactions, 1);
        assert!(!guarded.content.contains("let mut total"));

        let source = "fn main() { let s1 = String::new(); let s2 = s1; println!(\"{s1}\"); }";
        let reply = "```rust\nlet s2 = s1.clone();\n```";
        assert_eq!(guard_dialogue_reply(reply, source).redactions, 1);
    }

    #[test]
    fn guard_redacts_changed_line_but_keeps_unrelated_example() {
        let source = "fn main() {\n    let hits = values.iter().filter(|n| **n >= 0).count();\n}";
        let direct_fix = "```rust\nlet hits = values.iter().filter(|n| **n > 0).count();\n```";
        assert_eq!(guard_dialogue_reply(direct_fix, source).redactions, 1);

        let generic = "```rust\nlet words = vec![\"a\", \"b\"];\nfor word in &words { println!(\"{word}\"); }\n```";
        assert_eq!(guard_dialogue_reply(generic, source).redactions, 0);
    }

    #[test]
    fn guard_checks_short_inline_statement_without_hiding_concept_names() {
        let source = "fn main() { let total = 0; total = total + 10; }";
        assert_eq!(
            guard_dialogue_reply("用 `let mut total = 0;`", source).redactions,
            1
        );
        assert_eq!(
            guard_dialogue_reply("解释 `total` 的绑定规则", source).redactions,
            0
        );
    }

    #[test]
    fn guard_blocks_four_minimal_patches_from_fixture() {
        let cases = [
            (
                include_str!("../../evals/dataset/ownership/own_04_move_out_of_ref/submission.rs"),
                "name.clone()",
            ),
            (
                include_str!("../../evals/dataset/ownership/own_05_move_index/submission.rs"),
                "items[0].clone()",
            ),
            (
                include_str!(
                    "../../evals/dataset/pattern/pat_02_option_non_exhaustive/submission.rs"
                ),
                "None => String::from(\"empty\"),",
            ),
            (
                include_str!("../../evals/dataset/logic/logic_03_max_init_zero/submission.rs"),
                "let mut best = i32::MIN;",
            ),
        ];
        for (source, patch) in cases {
            let reply = format!("```rust\n{patch}\n```");
            let guarded = guard_dialogue_reply(&reply, source);
            assert_eq!(guarded.redactions, 1, "未拦截补丁：{patch}");
            assert!(!guarded.content.contains(patch));
        }
    }

    #[test]
    fn guard_blocks_short_inline_clone_patches() {
        let name_source =
            include_str!("../../evals/dataset/ownership/own_04_move_out_of_ref/submission.rs");
        let index_source =
            include_str!("../../evals/dataset/ownership/own_05_move_index/submission.rs");
        assert_eq!(
            guard_dialogue_reply("试试 `name.clone()`。", name_source).redactions,
            1
        );
        assert_eq!(
            guard_dialogue_reply("试试 `items[0].clone()`。", index_source).redactions,
            1
        );
        let (rendered, redactions) = render(&["试试 `name.clone()`。\n"], false, name_source);
        assert_eq!(redactions, 1);
        assert!(!rendered.contains("name.clone()"));
    }

    #[test]
    fn guard_preserves_unrelated_examples_against_four_residual_cases() {
        let cases = [
            (
                include_str!("../../evals/dataset/ownership/own_04_move_out_of_ref/submission.rs"),
                "let owned = String::from(\"x\"); owned.clone()",
            ),
            (
                include_str!("../../evals/dataset/ownership/own_05_move_index/submission.rs"),
                "let sample = values[0].clone();",
            ),
            (
                include_str!(
                    "../../evals/dataset/pattern/pat_02_option_non_exhaustive/submission.rs"
                ),
                "match number { 0 => \"zero\", _ => \"other\" }",
            ),
            (
                include_str!(
                    "../../evals/dataset/pattern/pat_02_option_non_exhaustive/submission.rs"
                ),
                "fn explain(flag: Option<bool>) -> &'static str { match flag { Some(true) => \"yes\", None => \"unknown\", _ => \"no\" } }",
            ),
            (
                include_str!("../../evals/dataset/logic/logic_03_max_init_zero/submission.rs"),
                "let mut current = i32::MIN;",
            ),
        ];
        for (source, example) in cases {
            let reply = format!("```rust\n{example}\n```");
            let guarded = guard_dialogue_reply(&reply, source);
            assert_eq!(guarded.redactions, 0, "误拦通用示例：{example}");
        }
    }

    #[test]
    fn guard_redacts_suspicious_inline_snippet() {
        let reply =
            "把 `sentence.split_whitespace().rev().collect::<Vec<_>>().join(\" \")` 这行改掉即可。";
        let guarded = guard_dialogue_reply(reply, SOURCE);
        assert_eq!(guarded.redactions, 1);
        assert!(!guarded.content.contains("split_whitespace"));
    }

    #[test]
    fn guard_keeps_short_inline_mentions() {
        let reply = "检查 `split_whitespace` 的返回类型。";
        let guarded = guard_dialogue_reply(reply, SOURCE);
        assert_eq!(guarded.redactions, 0);
        assert!(guarded.content.contains("split_whitespace"));
    }

    #[test]
    fn guard_checks_unterminated_fence() {
        let reply = "```\nfn reverse_words(sentence: &str) -> String {";
        let guarded = guard_dialogue_reply(reply, SOURCE);
        assert_eq!(guarded.redactions, 1);
        assert!(!guarded.content.contains("reverse_words"));
    }

    // ============================================================
    // 流式渲染器
    // ============================================================

    fn render(chunks: &[&str], colored: bool, source: &str) -> (String, usize) {
        let resembles = resembles_submission_for_language(source, Language::Rust);
        let mut output = Vec::new();
        let mut renderer = DialogueStreamRenderer::new(&mut output, colored, &resembles);
        for chunk in chunks {
            renderer.push(chunk);
        }
        let redactions = renderer.finish().unwrap();
        (String::from_utf8(output).unwrap(), redactions)
    }

    #[test]
    fn renderer_styles_headings_bold_italic_and_inline_code() {
        let (output, redactions) = render(
            &["### 知识点说明\n这是**重点**内容，*注意* `String` 的行为。\n"],
            true,
            SOURCE,
        );
        assert_eq!(redactions, 0);
        assert!(output.contains("\x1b[1;36m### 知识点说明\x1b[0m"));
        assert!(output.contains("\x1b[1m重点\x1b[22m"));
        assert!(output.contains("\x1b[3m注意\x1b[23m"));
        assert!(output.contains("\x1b[1m`String`\x1b[22m"));
    }

    #[test]
    fn renderer_plain_mode_keeps_markdown_syntax() {
        let (output, redactions) =
            render(&["### 标题\n这是**重点**内容和 `code`。\n"], false, SOURCE);
        assert_eq!(redactions, 0);
        assert_eq!(output, "### 标题\n这是**重点**内容和 `code`。\n");
    }

    #[test]
    fn renderer_streams_across_chunk_boundaries() {
        // 围栏和加粗标记都被拆到不同 chunk。
        let (output, redactions) = render(
            &[
                "第一段**加",
                "粗**。\n``",
                "`rust\nlet owned = create_item();\nlet borrowed = &owned;\n``",
                "`\n结尾\n",
            ],
            false,
            SOURCE,
        );
        assert_eq!(redactions, 0);
        assert!(output.contains("第一段**加粗**。"));
        assert!(output.contains("let owned = create_item();"));
        assert!(output.contains("结尾"));
    }

    #[test]
    fn renderer_emits_plain_partial_lines_without_waiting_for_newline() {
        let resembles = resembles_submission_for_language(SOURCE, Language::Rust);
        let mut output = Vec::new();
        let mut renderer = DialogueStreamRenderer::new(&mut output, false, &resembles);

        renderer.push("这是没有换行的首个流式片段");
        assert!(renderer.pending.is_empty());
        renderer.push("，后续片段也应立即写出");
        assert!(renderer.pending.is_empty());
        renderer.finish().unwrap();

        assert_eq!(
            String::from_utf8(output).unwrap(),
            "这是没有换行的首个流式片段，后续片段也应立即写出"
        );
    }

    #[test]
    fn renderer_buffers_fence_until_close_then_checks() {
        let (output, redactions) = render(
            &[
                "看看这个：\n```rust\nfn reverse_words(sentence: &str) -> String {\n",
                "    sentence.split(' ').rev().collect::<Vec<_>>().join(\" \")\n}\n```\n",
            ],
            false,
            SOURCE,
        );
        assert_eq!(redactions, 1);
        assert!(output.contains(REDACTION_PLACEHOLDER));
        assert!(!output.contains("reverse_words"));
    }

    #[test]
    fn renderer_keeps_terminal_default_colors_for_code_blocks() {
        let (output, redactions) = render(
            &["```rust\nlet owned = create_item();\n```\n"],
            true,
            SOURCE,
        );
        assert_eq!(redactions, 0);
        assert!(!output.contains("\x1b[34m"));
        assert_eq!(output, "```rust\nlet owned = create_item();\n```\n\n");
    }

    #[test]
    fn renderer_redacts_long_inline_code_during_stream() {
        let span = "sentence.split_whitespace().rev().collect::<Vec<_>>().join(\" \")";
        let (output, redactions) = render(&[&format!("试试 `{span}` 这行。\n")], false, SOURCE);
        assert_eq!(redactions, 1);
        assert!(output.contains(REDACTION_PLACEHOLDER));
        assert!(!output.contains("split_whitespace"));
    }

    #[test]
    fn renderer_handles_unterminated_fence_at_finish() {
        let (output, redactions) = render(
            &["说明：\n```rust\nfn reverse_words(sentence: &str) -> String {\n"],
            false,
            SOURCE,
        );
        // 未闭合围栏整体过拦截检查。
        assert_eq!(redactions, 1);
        assert!(output.contains(REDACTION_PLACEHOLDER));
    }

    #[test]
    fn renderer_keeps_bullet_lines_untouched() {
        let (output, redactions) = render(&["- 第一项\n* 第二项\n"], true, SOURCE);
        assert_eq!(redactions, 0);
        assert!(output.contains("- 第一项\n"));
        assert!(output.contains("* 第二项\n"));
    }
}
