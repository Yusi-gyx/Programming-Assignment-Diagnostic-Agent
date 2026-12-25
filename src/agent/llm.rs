//! LLM 客户端（第 9 步）
//!
//! 职责：
//! - 封装 OpenAI 兼容的 chat completions API 调用
//! - 构造请求体、解析响应、提取 token 用量
//! - 供第 7 步 Level 3-5 分层提示增强与后续测试生成使用
//!
//! 设计原则（AGENTS.md）：
//! - LLM 只处理需要语义理解的部分（理解题意、生成测试、自然语言化提示）
//! - token 用量直接取自 API 响应，不做本地估算（R6，第 10 步）
//!
//! # OpenAI 兼容接口
//!
//! 请求体：
//! ```json
//! {
//!   "model": "deepseek-chat",
//!   "messages": [
//!     {"role": "system", "content": "..."},
//!     {"role": "user", "content": "..."}
//!   ],
//!   "temperature": 0.7
//! }
//! ```
//!
//! 响应体：
//! ```json
//! {
//!   "model": "deepseek-chat",
//!   "choices": [
//!     {"message": {"role": "assistant", "content": "..."}}
//!   ],
//!   "usage": {"prompt_tokens": 100, "completion_tokens": 50, "total_tokens": 150}
//! }
//! ```

pub use crate::config::effort::ModelTaskKind;
use crate::config::effort::{EffortMode, EffortPolicy, SourceScope};
use crate::config::model::{ModelConfig, ReasoningProtocol};
use crate::error::{PadaError, Result};
use crate::{
    analysis::error_parser::{CompilerDiagnostic, DiagnosticSpan},
    analysis::hint::{error_category_text, format_location, knowledge_point_text},
    models::{Assignment, Diagnostic, HintLevel, TestResult},
};
use serde::{Deserialize, Serialize};
use std::io::BufRead;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

// OpenAI 兼容端点可能使用不同 tokenizer。请求前以 UTF-8 字节数作为保守的
// token 上界控制输入窗口；实际用量仍只采用 API 返回的 usage。
const REQUEST_TOKEN_RESERVE: usize = 32;
const MESSAGE_TOKEN_RESERVE: usize = 8;
const MIN_INPUT_TOKEN_RESERVE: usize = 256;
const CONTEXT_TRUNCATION_MARKER: &str = "\n…[上下文已裁剪]…\n";

// ============================================================
// 聊天消息
// ============================================================

/// 一条聊天消息。
///
/// `role` 为 `"system"` / `"user"` / `"assistant"` 之一。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    /// 角色：`"system"` / `"user"` / `"assistant"`
    pub role: String,
    /// 消息内容
    pub content: String,
}

impl ChatMessage {
    /// 构造 system 消息（设定 Agent 行为 / 注入画像）
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
        }
    }

    /// 构造 user 消息（用户输入 / 题目 / 代码）
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }

    /// 构造 assistant 消息（历史回复）
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

fn truncate_context(content: &str, max_bytes: usize) -> String {
    if content.len() <= max_bytes {
        return content.to_owned();
    }
    if max_bytes <= CONTEXT_TRUNCATION_MARKER.len() {
        let end = floor_char_boundary(content, max_bytes);
        return content[..end].to_owned();
    }

    let remaining = max_bytes - CONTEXT_TRUNCATION_MARKER.len();
    let head_target = remaining.saturating_mul(2) / 3;
    let head_end = floor_char_boundary(content, head_target);
    let tail_target = remaining - head_end;
    let tail_start = ceil_char_boundary(content, content.len().saturating_sub(tail_target));
    format!(
        "{}{}{}",
        &content[..head_end],
        CONTEXT_TRUNCATION_MARKER,
        &content[tail_start..]
    )
}

fn floor_char_boundary(content: &str, mut index: usize) -> usize {
    index = index.min(content.len());
    while index > 0 && !content.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(content: &str, mut index: usize) -> usize {
    index = index.min(content.len());
    while index < content.len() && !content.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// 构造编译错误的模型增强提示请求。
pub fn compile_hint_messages(
    assignment: &Assignment,
    source_context: &str,
    diag: &CompilerDiagnostic,
    classified: &Diagnostic,
    level: HintLevel,
    deterministic_hint: &str,
    profile_summary: &str,
) -> Vec<ChatMessage> {
    compile_hint_messages_with_policy(
        assignment,
        source_context,
        diag,
        classified,
        level,
        deterministic_hint,
        profile_summary,
        EffortPolicy::for_mode(EffortMode::Medium),
        &[],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compile_hint_messages_with_policy(
    assignment: &Assignment,
    source_context: &str,
    diag: &CompilerDiagnostic,
    classified: &Diagnostic,
    level: HintLevel,
    deterministic_hint: &str,
    profile_summary: &str,
    policy: EffortPolicy,
    references: &[String],
) -> Vec<ChatMessage> {
    // Level 4 优先使用 rustc span 作证据；附近源码只保留小窗口，
    // 避免同一文件中的无关函数成为模型的注意力干扰项。
    let source_scope = if level == HintLevel::Direction {
        SourceScope {
            context_lines: policy.source.context_lines.min(15),
            ..policy.source
        }
    } else {
        policy.source
    };
    let source_context = crate::agent::context::relevant_source_with_scope(
        source_context,
        diag.location.as_ref(),
        source_scope,
    );
    let points = classified
        .knowledge_points
        .iter()
        .map(|point| knowledge_point_text(point))
        .collect::<Vec<_>>()
        .join("、");
    let evidence = compile_diagnostic_evidence(diag, level);
    let language = diag.language;
    let location_contract = if level == HintLevel::Direction && evidence.primary_id.is_some() {
        "只输出一个 JSON 对象且首字符必须是 `{`，不要使用 Markdown 代码围栏或添加解释。格式：{\"anchor\":\"P0\",\"related_spans\":[],\"content\":\"Markdown 提示\"}。anchor 必须是证据中的主位置 ID；related_spans 只能包含已给出的关联位置 ID，可为空；content 必须在“错误锚点”中显式引用 [anchor]，其中换行使用 JSON 转义。"
    } else {
        ""
    };
    let mut messages = vec![
        ChatMessage::system(format!(
            "你是 {language} 编程导师，必须遵守分层教学，不得越级直接给出作业答案。不要输出思维链或 <think> 标签。{}\n{}\n{}",
            hint_level_instruction_for_language(level, language),
            location_contract,
            profile_summary
        )),
        ChatMessage::user(format!(
            "题目：{}\n题目描述：\n{}\n\n提交内容：\n```\n{}\n```\n\n诊断证据（位置 ID 由程序确定）：\n{}\n\n错误类别：{}\n错误位置：{}\n错误码：{}\n错误消息：{}\n相关知识点：{}\n{language} 基础提示：{}{}",
            assignment.title,
            assignment.description,
            source_context,
            evidence.text,
            error_category_text(classified.category),
            diag.location
                .as_ref()
                .map(format_location)
                .unwrap_or_else(|| "未知".into()),
            diag.code.as_deref().unwrap_or("无"),
            diag.message,
            if points.is_empty() {
                "待分析"
            } else {
                &points
            },
            deterministic_hint,
            if location_contract.is_empty() {
                String::new()
            } else {
                format!("\n\n再次确认输出协议：{location_contract}")
            },
        )),
    ];
    // 知识库来源注入：只允许引用本次检索返回的 URL，程序侧校验输出引用。
    if !references.is_empty() {
        messages.push(ChatMessage::system(format!(
            "可参考的官方资料来源（只允许引用下列 URL，禁止编造其他链接）：\n{}",
            references
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        )));
    }
    messages
}

/// 校验模型输出中的 URL 引用只来自允许列表；返回被移除的非法引用数。
/// 自动剥离 URL 尾随标点（`.`、`。`、`` ` ``、`>` 等），避免误杀合法官方链接。
pub fn validate_model_citations(content: &str, allowed: &[String]) -> usize {
    let mut removed = 0;
    for (start, _) in content
        .match_indices("https://")
        .chain(content.match_indices("http://"))
    {
        let raw: String = content[start..]
            .chars()
            .take_while(|c| {
                !c.is_whitespace()
                    && !matches!(c, '）' | ')' | '】' | ']' | '"' | '\'' | '<' | '>' | '`')
            })
            .collect();
        let url = raw.trim_end_matches([
            '.', ',', ';', ':', '!', '?', '。', '，', '；', '：', '！', '？',
        ]);
        if url.is_empty() {
            continue;
        }
        if !allowed.iter().any(|candidate| candidate == url) {
            removed += 1;
        }
    }
    removed
}

/// 构造测试失败的模型增强提示请求。
pub fn test_hint_messages(
    assignment: &Assignment,
    source_context: &str,
    result: &TestResult,
    classified: &Diagnostic,
    level: HintLevel,
    deterministic_hint: &str,
    profile_summary: &str,
) -> Vec<ChatMessage> {
    let language = classified
        .knowledge_points
        .first()
        .map(|point| point.language())
        .unwrap_or_default();
    test_hint_messages_for_language(
        assignment,
        source_context,
        result,
        classified,
        level,
        deterministic_hint,
        profile_summary,
        language,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn test_hint_messages_for_language(
    assignment: &Assignment,
    source_context: &str,
    result: &TestResult,
    classified: &Diagnostic,
    level: HintLevel,
    deterministic_hint: &str,
    profile_summary: &str,
    language: crate::language::Language,
) -> Vec<ChatMessage> {
    let points = classified
        .knowledge_points
        .iter()
        .map(|point| knowledge_point_text(point))
        .collect::<Vec<_>>()
        .join("、");
    vec![
        ChatMessage::system(format!(
            "你是 {language} 编程导师，必须遵守分层教学，不得越级直接给出作业答案。不要输出思维链或 <think> 标签。{}\n{}",
            hint_level_instruction_for_language(level, language),
            profile_summary
        )),
        ChatMessage::user(format!(
            "题目：{}\n题目描述：\n{}\n\n提交内容：\n```\n{}\n```\n\n失败用例：{}\n期望输出：{}\n实际输出：{}\n运行错误：{}\n相关知识点：{}\n{language} 基础提示：{}",
            assignment.title,
            assignment.description,
            source_context,
            result.name,
            result.expected_output.trim(),
            result.actual_output.trim(),
            result.runtime_error.as_deref().unwrap_or("无"),
            if points.is_empty() {
                "待分析"
            } else {
                &points
            },
            deterministic_hint,
        )),
    ]
}

/// 保留旧调用入口：构造 Level 5 编译错误请求。
pub fn compile_solution_messages(
    assignment: &Assignment,
    source_context: &str,
    diag: &CompilerDiagnostic,
    classified: &Diagnostic,
    profile_summary: &str,
) -> Vec<ChatMessage> {
    compile_hint_messages(
        assignment,
        source_context,
        diag,
        classified,
        HintLevel::Solution,
        "",
        profile_summary,
    )
}

/// 保留旧调用入口：构造 Level 5 测试失败请求。
pub fn test_solution_messages(
    assignment: &Assignment,
    source_context: &str,
    result: &TestResult,
    profile_summary: &str,
) -> Vec<ChatMessage> {
    let classified = Diagnostic {
        category: crate::models::ErrorCategory::LogicError,
        knowledge_points: Vec::new(),
        confidence: 0.0,
    };
    test_hint_messages(
        assignment,
        source_context,
        result,
        &classified,
        HintLevel::Solution,
        "",
        profile_summary,
    )
}

pub(crate) fn hint_level_instruction_for_language(
    level: HintLevel,
    language: crate::language::Language,
) -> String {
    match level {
        HintLevel::Concept => format!(
            "当前是 Level 3（相关知识点）。严格使用 Markdown 的“### 知识点说明”“### 通用示例”“### 自检问题”三节。解释诊断中已有知识点，并给一个与本题变量、数据和业务场景不同的最小 {language} 示例。示例只演示概念，不分析用户代码的具体改法，不给本题答案。"
        ),
        HintLevel::Direction => {
            "当前是 Level 4（修改方向）。严格使用 Markdown 的“### 错误锚点”“### 位置与原因”“### 修改方向”“### 自检问题”四节。错误锚点应是编译器位置 ID 或失败用例；如果输入含位置 ID，先引用它，再区分该位置是根因还是症状。只能引用诊断或失败用例证据中已给出的位置、函数和表达式；没有证据时必须说明无法进一步定位，不得猜测其他函数。不得生成用户提交的完整修正版，不得直接给出本题答案。".into()
        }
        HintLevel::Solution => {
            "当前是 Level 5（参考方案）。严格使用 Markdown 的“### 问题原因”“### 修改步骤”“### 关键代码片段”“### 自检”四节。给出可操作的参考方案，但只展示与错误有关的最小代码片段，避免重写无关代码。".into()
        }
        _ => "只解释当前诊断信息，不提供完整答案。".into(),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CompileDiagnosticEvidence {
    pub text: String,
    pub primary_id: Option<String>,
    pub span_ids: Vec<String>,
}

pub(crate) fn compile_diagnostic_evidence(
    diag: &CompilerDiagnostic,
    level: HintLevel,
) -> CompileDiagnosticEvidence {
    let mut rows: Vec<(String, &DiagnosticSpan)> = Vec::new();
    let mut primary_index = 0;
    let mut secondary_index = 0;
    for span in diag
        .spans
        .iter()
        .chain(diag.children.iter().flat_map(|child| child.spans.iter()))
    {
        let id = if span.is_primary {
            let id = format!("P{primary_index}");
            primary_index += 1;
            id
        } else {
            let id = format!("S{secondary_index}");
            secondary_index += 1;
            id
        };
        rows.push((id, span));
    }

    if rows.iter().all(|(id, _)| !id.starts_with('P'))
        && let Some((id, _)) = rows.first_mut()
    {
        *id = "P0".into();
    }

    let mut lines = Vec::new();
    if rows.is_empty() {
        if let Some(location) = &diag.location {
            lines.push(format!("P0 [编译器主位置] {}", format_location(location)));
        }
    } else {
        for (id, span) in &rows {
            lines.push(format_span(id, span, level));
        }
    }
    if diag.children.is_empty() {
        for note in &diag.notes {
            lines.push(format!("编译器附注：{note}"));
        }
    } else {
        for child in &diag.children {
            lines.push(format!("编译器 {}：{}", child.level, child.message));
        }
    }
    if lines.is_empty() {
        lines.push("编译器未提供可用位置或附注。".into());
    }
    let span_ids = if rows.is_empty() && diag.location.is_some() {
        vec!["P0".into()]
    } else {
        rows.iter().map(|(id, _)| id.clone()).collect()
    };
    let primary_id = span_ids.iter().find(|id| id.starts_with('P')).cloned();
    CompileDiagnosticEvidence {
        text: lines.join("\n"),
        primary_id,
        span_ids,
    }
}

fn format_span(id: &str, span: &DiagnosticSpan, level: HintLevel) -> String {
    let kind = if id.starts_with('P') {
        "编译器主位置"
    } else {
        "关联位置"
    };
    let mut output = format!(
        "{id} [{kind}] {}:{}:{}-{}:{}",
        span.file, span.line_start, span.column_start, span.line_end, span.column_end
    );
    if let Some(label) = &span.label {
        output.push_str(&format!("\n  标签：{label}"));
    }
    for (offset, line) in span.text.iter().enumerate() {
        output.push_str(&format!("\n  {}: {}", span.line_start + offset, line.text));
        let marker_width = line
            .highlight_end
            .saturating_sub(line.highlight_start)
            .max(1);
        output.push_str(&format!(
            "\n     {}{}",
            " ".repeat(line.highlight_start.saturating_sub(1)),
            "^".repeat(marker_width)
        ));
    }
    if level == HintLevel::Solution
        && let Some(replacement) = &span.suggested_replacement
    {
        output.push_str(&format!("\n  rustc 建议替换：{replacement}"));
        if let Some(applicability) = &span.suggestion_applicability {
            output.push_str(&format!("（{applicability}）"));
        }
    }
    output
}

/// Level 3 只讲授已确定的知识点；相同知识点可共享通用示例，原始证据留在报告。
pub fn concept_hint_messages(classified: &Diagnostic, profile_summary: &str) -> Vec<ChatMessage> {
    let language = classified
        .knowledge_points
        .first()
        .map(|point| point.language())
        .unwrap_or_default();
    concept_hint_messages_with_references(classified, profile_summary, &[], language)
}

pub fn concept_hint_messages_with_references(
    classified: &Diagnostic,
    profile_summary: &str,
    references: &[String],
    language: crate::language::Language,
) -> Vec<ChatMessage> {
    let mut points = classified
        .knowledge_points
        .iter()
        .map(|p| knowledge_point_text(p))
        .collect::<Vec<_>>();
    points.sort_unstable();
    points.dedup();
    let mut messages = vec![
        ChatMessage::system(format!(
            "你是 {language} 编程导师。不要输出思维链或 <think> 标签。{}\n{}",
            hint_level_instruction_for_language(HintLevel::Concept, language),
            profile_summary
        )),
        ChatMessage::user(format!(
            "解释以下已由诊断确定的知识点：{}。只给通用概念、最小示例和自检问题，不推断具体提交的修改方案。",
            points.join("、")
        )),
    ];
    if !references.is_empty() {
        messages.push(ChatMessage::system(format!(
            "可参考的官方资料来源（只允许引用下列 URL，禁止编造其他链接）：\n{}",
            references.join("\n")
        )));
    }
    messages
}

// ============================================================
// LLM 响应
// ============================================================

/// LLM 的响应结果。
///
/// token 用量直接取自 API 响应的 `usage` 字段（R6 要求）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmResponse {
    #[serde(default)]
    pub details: ResponseDetails,
    #[serde(default)]
    pub timings: CallTimings,
    /// 生成的回复内容
    pub content: String,
    /// 输入 token 数（prompt_tokens）
    pub input_tokens: usize,
    /// 输出 token 数（completion_tokens）
    pub output_tokens: usize,
    /// 实际使用的模型名
    pub model: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResponseDetails {
    pub reasoning_tokens: Option<usize>,
    pub finish_reason: Option<String>,
}

impl LlmResponse {
    /// 先记录 API 用量，再检查完整性；截断结果不能进入缓存或测试文件。
    pub fn ensure_complete(&self) -> Result<()> {
        match self.details.finish_reason.as_deref() {
            Some("length") => Err(PadaError::Llm(
                "模型输出达到长度上限，结果不完整；请提高 output_limits 后重试".into(),
            )),
            Some(reason) if reason != "stop" => {
                Err(PadaError::Llm(format!("模型未正常完成输出：{reason}")))
            }
            _ if self.content.trim().is_empty() => {
                Err(PadaError::Llm("模型没有返回有效正文".into()))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallTimings {
    pub prompt_build_ms: u64,
    pub api_ttft_ms: Option<u64>,
    pub total_ms: u64,
    pub api_first_event_ms: Option<u64>,
    pub api_first_reasoning_ms: Option<u64>,
    pub json_fallback: bool,
}

// ============================================================
// LLM 客户端
// ============================================================

/// LLM 客户端，封装 OpenAI 兼容的 chat completions 调用。
///
/// 普通调用使用同步 HTTP；交互调用使用 SSE 流并通过取消标志协作终止。
pub struct LlmClient {
    /// 模型配置
    config: ModelConfig,
    /// HTTP agent（复用连接池）
    agent: ureq::Agent,
    reasoning_effort: &'static str,
    effort_mode: EffortMode,
}

/// 可替换的聊天模型接口，便于诊断能力共享客户端并进行离线测试。
pub trait ChatModel: Send + Sync {
    fn chat(&self, messages: &[ChatMessage]) -> Result<LlmResponse>;

    fn chat_for_task(
        &self,
        messages: &[ChatMessage],
        _task: ModelTaskKind,
        cancelled: &AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<LlmResponse> {
        self.chat_cancellable_streaming(messages, cancelled, on_chunk)
    }

    fn chat_cancellable(
        &self,
        messages: &[ChatMessage],
        cancelled: &AtomicBool,
    ) -> Result<LlmResponse> {
        if cancelled.load(Ordering::Acquire) {
            return Err(PadaError::Llm("模型生成已取消".into()));
        }
        let response = self.chat(messages)?;
        if cancelled.load(Ordering::Acquire) {
            Err(PadaError::Llm("模型生成已取消".into()))
        } else {
            Ok(response)
        }
    }

    fn chat_cancellable_streaming(
        &self,
        messages: &[ChatMessage],
        cancelled: &AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<LlmResponse> {
        let response = self.chat_cancellable(messages, cancelled)?;
        on_chunk(&response.content);
        Ok(response)
    }
}

impl ChatModel for LlmClient {
    fn chat_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
        cancelled: &AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<LlmResponse> {
        self.chat_streaming_for_task(messages, task, cancelled, on_chunk)
    }

    fn chat(&self, messages: &[ChatMessage]) -> Result<LlmResponse> {
        LlmClient::chat(self, messages)
    }

    fn chat_cancellable(
        &self,
        messages: &[ChatMessage],
        cancelled: &AtomicBool,
    ) -> Result<LlmResponse> {
        LlmClient::chat_cancellable(self, messages, cancelled)
    }

    fn chat_cancellable_streaming(
        &self,
        messages: &[ChatMessage],
        cancelled: &AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<LlmResponse> {
        self.chat_cancellable_streaming(messages, cancelled, on_chunk)
    }
}

impl LlmClient {
    /// 创建客户端。
    pub fn new(config: ModelConfig) -> Self {
        Self::with_effort(config, EffortPolicy::for_mode(EffortMode::Medium))
    }

    pub fn with_effort(config: ModelConfig, policy: EffortPolicy) -> Self {
        Self {
            config,
            agent: HTTP_AGENT
                .get_or_init(|| {
                    ureq::AgentBuilder::new()
                        .timeout(std::time::Duration::from_secs(120))
                        .build()
                })
                .clone(),
            reasoning_effort: policy.reasoning_effort,
            effort_mode: policy.mode,
        }
    }

    /// 发送聊天请求，返回响应。
    ///
    /// 失败原因包括：网络错误、HTTP 非 2xx、响应格式异常。
    pub fn chat(&self, messages: &[ChatMessage]) -> Result<LlmResponse> {
        self.chat_cancellable(messages, &AtomicBool::new(false))
    }

    pub fn chat_json(&self, messages: &[ChatMessage]) -> Result<LlmResponse> {
        let started = Instant::now();
        let body = self.checked_request_body_for_task(messages, ModelTaskKind::General)?;
        let prompt_build_ms = started.elapsed().as_millis() as u64;
        let api_started = Instant::now();
        let endpoint = self.config.chat_endpoint();

        // 构造请求，附带 Authorization header（有 key 时）
        let request = if self.config.api_key.is_empty() {
            self.agent.post(&endpoint)
        } else {
            self.agent
                .post(&endpoint)
                .set("Authorization", &format!("Bearer {}", self.config.api_key))
        };

        // 发送 JSON 请求体（send_json 接受任意 Serialize）
        let response = match request.send_json(body) {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let status_text = response.status_text().to_owned();
                let response_body = response.into_string().unwrap_or_default();
                return Err(PadaError::Llm(format_http_status_error(
                    &endpoint,
                    status,
                    &status_text,
                    &response_body,
                )));
            }
            Err(error) => {
                return Err(PadaError::Llm(format!(
                    "HTTP 请求失败（{endpoint}）: {error}"
                )));
            }
        };

        // 解析响应 JSON
        let json: serde_json::Value = response
            .into_json()
            .map_err(|e| PadaError::Llm(format!("解析响应 JSON 失败: {}", e)))?;

        let mut response = Self::parse_response(&json)?;
        let elapsed = api_started.elapsed().as_millis() as u64;
        response.timings = CallTimings {
            prompt_build_ms,
            api_ttft_ms: Some(elapsed),
            api_first_event_ms: Some(elapsed),
            total_ms: started.elapsed().as_millis() as u64,
            json_fallback: true,
            ..Default::default()
        };
        Ok(response)
    }

    /// 使用 OpenAI 兼容的 SSE 流式响应；取消时丢弃 reader 以关闭 HTTP 连接。
    pub fn chat_cancellable(
        &self,
        messages: &[ChatMessage],
        cancelled: &AtomicBool,
    ) -> Result<LlmResponse> {
        self.chat_cancellable_streaming(messages, cancelled, &mut |_| {})
    }

    pub fn chat_cancellable_streaming(
        &self,
        messages: &[ChatMessage],
        cancelled: &AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<LlmResponse> {
        self.chat_streaming_for_task(messages, ModelTaskKind::General, cancelled, on_chunk)
    }

    fn chat_streaming_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
        cancelled: &AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<LlmResponse> {
        if cancelled.load(Ordering::Acquire) {
            return Err(PadaError::Llm("模型生成已取消".into()));
        }
        let started = Instant::now();
        let mut body = self.checked_request_body_for_task(messages, task)?;
        body["stream"] = serde_json::json!(true);
        body["stream_options"] = serde_json::json!({"include_usage": true});
        let prompt_build_ms = started.elapsed().as_millis() as u64;
        let api_started = Instant::now();
        let endpoint = self.config.chat_endpoint();
        let request = if self.config.api_key.is_empty() {
            self.agent.post(&endpoint)
        } else {
            self.agent
                .post(&endpoint)
                .set("Authorization", &format!("Bearer {}", self.config.api_key))
        };
        let response = match request.send_json(body) {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let status_text = response.status_text().to_owned();
                let response_body = response.into_string().unwrap_or_default();
                return Err(PadaError::Llm(format_http_status_error(
                    &endpoint,
                    status,
                    &status_text,
                    &response_body,
                )));
            }
            Err(error) => {
                return Err(PadaError::Llm(format!(
                    "HTTP 请求失败（{endpoint}）: {error}"
                )));
            }
        };
        let mut ttft = None;
        let mut first_event = None;
        let first_reasoning = std::cell::Cell::new(None);
        let mut visible = StreamText::default();
        let is_json = response
            .header("Content-Type")
            .is_some_and(|value| value.contains("application/json"));
        let mut emit = |chunk: &str| {
            let text = visible.push(chunk);
            if (visible.thinking || chunk.contains("<think>")) && first_reasoning.get().is_none() {
                first_reasoning.set(Some(api_started.elapsed().as_millis() as u64));
            }
            if !text.is_empty() {
                ttft.get_or_insert(api_started.elapsed().as_millis() as u64);
                on_chunk(&text);
            }
        };
        let mut result = if is_json {
            response
                .into_json::<serde_json::Value>()
                .map_err(|error| PadaError::Llm(format!("解析响应 JSON 失败: {error}")))
                .and_then(|json| Self::parse_response(&json))
                .inspect(|response| {
                    if !cancelled.load(Ordering::Acquire) {
                        emit(&response.content);
                    }
                })
        } else {
            parse_stream_response_observed(
                std::io::BufReader::new(response.into_reader()),
                cancelled,
                &mut emit,
                |json| {
                    let elapsed = api_started.elapsed().as_millis() as u64;
                    first_event.get_or_insert(elapsed);
                    if json
                        .pointer("/choices/0/delta/reasoning_content")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|text| !text.is_empty())
                        && first_reasoning.get().is_none()
                    {
                        first_reasoning.set(Some(elapsed));
                    }
                },
            )
        };
        if cancelled.load(Ordering::Acquire) {
            return Err(PadaError::Llm("模型生成已取消".into()));
        }
        let trailing = visible.finish();
        if !trailing.is_empty() {
            ttft.get_or_insert(api_started.elapsed().as_millis() as u64);
            on_chunk(&trailing);
        }
        if let Ok(response) = &mut result {
            response.timings = CallTimings {
                prompt_build_ms,
                api_ttft_ms: ttft,
                total_ms: started.elapsed().as_millis() as u64,
                api_first_event_ms: if is_json { ttft } else { first_event },
                api_first_reasoning_ms: first_reasoning.get(),
                json_fallback: is_json,
            };
        }
        result
    }

    /// 构造请求体（纯函数，便于离线测试）。
    ///
    /// 返回的 JSON 形如：
    /// ```json
    /// {
    ///   "model": "deepseek-chat",
    ///   "messages": [...],
    ///   "temperature": 0.7
    /// }
    /// ```
    ///
    /// 官方 DeepSeek 使用 thinking 开关及原生强度；其他接口保留兼容行为。
    pub fn build_request_body(&self, messages: &[ChatMessage]) -> serde_json::Value {
        self.build_request_body_for_task(messages, ModelTaskKind::General)
    }

    pub fn build_request_body_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
    ) -> serde_json::Value {
        let output_limit = self.effective_output_limit(task);
        let messages = self.fit_messages_to_context(messages, output_limit);
        let mut body = serde_json::json!({
            "model": self.config.model_name,
            "messages": messages,
            "temperature": 0.7,
            "max_tokens": output_limit,
        });

        if self.config.resolved_reasoning_protocol() == ReasoningProtocol::Deepseek {
            body["thinking"] = serde_json::json!({
                "type": if self.config.reasoning { "enabled" } else { "disabled" }
            });
            // 关闭思考时不附带 effort，避免接口拒绝矛盾的参数组合。
            if self.config.reasoning {
                let effort = match (task, self.effort_mode) {
                    (
                        ModelTaskKind::KnowledgeMapping | ModelTaskKind::Hint(HintLevel::Concept),
                        _,
                    ) => "low",
                    (_, EffortMode::Auto | EffortMode::Low | EffortMode::Medium) => "low",
                    (_, EffortMode::High | EffortMode::Xhigh) => "high",
                    (_, EffortMode::Max) => "max",
                };
                body["reasoning_effort"] = serde_json::json!(effort);
            }
        } else if self.config.resolved_reasoning_protocol() == ReasoningProtocol::Ollama {
            let effort = if !self.config.reasoning {
                if self.config.is_ollama_gpt_oss() {
                    "low"
                } else {
                    "none"
                }
            } else if matches!(
                task,
                ModelTaskKind::KnowledgeMapping | ModelTaskKind::Hint(HintLevel::Concept)
            ) {
                "low"
            } else {
                match self.effort_mode {
                    EffortMode::Auto | EffortMode::Medium => "medium",
                    EffortMode::Low => "low",
                    EffortMode::High | EffortMode::Xhigh | EffortMode::Max => "high",
                }
            };
            body["reasoning_effort"] = serde_json::json!(effort);
        } else if self.config.resolved_reasoning_protocol() == ReasoningProtocol::EnableThinking {
            body["enable_thinking"] = serde_json::json!(self.config.reasoning);
        } else if self.config.reasoning {
            body["reasoning"] = serde_json::json!(true);
            body["reasoning_effort"] = serde_json::json!(self.reasoning_effort);
        }

        body
    }

    fn checked_request_body_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
    ) -> Result<serde_json::Value> {
        let minimum = REQUEST_TOKEN_RESERVE
            .saturating_add(MESSAGE_TOKEN_RESERVE.saturating_mul(messages.len()))
            .saturating_add(1);
        if self.config.context_length < minimum {
            return Err(PadaError::Config(format!(
                "模型 context_length={} 过小，当前请求至少需要 {minimum} token 的固定空间",
                self.config.context_length
            )));
        }
        Ok(self.build_request_body_for_task(messages, task))
    }

    fn effective_output_limit(&self, task: ModelTaskKind) -> usize {
        let configured = self.config.output_limits.for_task(task);
        // 至少一半上下文留给 system/user 输入。否则在 4K 等较小窗口中，
        // Hint 5 的默认输出上限会挤掉几乎整条诊断 prompt。
        let input_reserve = MIN_INPUT_TOKEN_RESERVE.max(self.config.context_length / 2);
        let available = self
            .config
            .context_length
            .saturating_sub(REQUEST_TOKEN_RESERVE + input_reserve)
            .max(1);
        configured.min(available)
    }

    fn fit_messages_to_context(
        &self,
        messages: &[ChatMessage],
        output_limit: usize,
    ) -> Vec<ChatMessage> {
        let overhead = REQUEST_TOKEN_RESERVE
            .saturating_add(MESSAGE_TOKEN_RESERVE.saturating_mul(messages.len()))
            .saturating_add(output_limit);
        let content_budget = self.config.context_length.saturating_sub(overhead);
        let mut fitted = messages.to_vec();
        let mut total_bytes: usize = fitted.iter().map(|message| message.content.len()).sum();

        while total_bytes > content_budget {
            let Some((index, largest_len)) = fitted
                .iter()
                .enumerate()
                .map(|(index, message)| (index, message.content.len()))
                .max_by_key(|&(_, len)| len)
            else {
                break;
            };
            if largest_len == 0 {
                break;
            }
            let excess = total_bytes - content_budget;
            let target = largest_len.saturating_sub(excess.min(largest_len));
            fitted[index].content = truncate_context(&fitted[index].content, target);
            let new_len = fitted[index].content.len();
            total_bytes = total_bytes - largest_len + new_len;
        }

        fitted
    }

    /// 解析响应 JSON 为 [`LlmResponse`]（纯函数，便于离线测试）。
    ///
    /// 提取 `choices[0].message.content` 与 `usage` 中的 token 数。
    /// `usage` 缺失时 token 数记为 0（部分本地模型不返回 usage）。
    pub fn parse_response(json: &serde_json::Value) -> Result<LlmResponse> {
        // 提取回复内容
        let content = json
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|v| v.as_str())
            .or_else(|| {
                (json
                    .pointer("/choices/0/finish_reason")
                    .and_then(serde_json::Value::as_str)
                    == Some("length"))
                .then_some("")
            })
            .ok_or_else(|| PadaError::Llm("响应缺少 choices[0].message.content".into()))?
            .to_string();

        // 提取 token 用量（缺失时记为 0）
        let input_tokens = json
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        let output_tokens = json
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        // 提取模型名
        let model = json
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Ok(LlmResponse {
            details: ResponseDetails {
                reasoning_tokens: json
                    .pointer("/usage/completion_tokens_details/reasoning_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| n as usize),
                finish_reason: json
                    .pointer("/choices/0/finish_reason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            },
            timings: CallTimings::default(),
            content,
            input_tokens,
            output_tokens,
            model,
        })
    }

    /// 获取当前使用的模型配置（供 R6 成本统计使用）。
    pub fn config(&self) -> &ModelConfig {
        &self.config
    }
}

// All services share one process-lifetime connection pool, including profile switches.
static HTTP_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

fn format_http_status_error(endpoint: &str, status: u16, status_text: &str, body: &str) -> String {
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| {
            json.pointer("/error/message")
                .and_then(|value| value.as_str())
                .or_else(|| json.get("error").and_then(|value| value.as_str()))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().to_owned());
    let detail = detail.chars().take(800).collect::<String>();
    if detail.is_empty() {
        format!("HTTP 请求失败（{endpoint}）: {status} {status_text}")
    } else {
        format!("HTTP 请求失败（{endpoint}）: {status} {status_text}；服务端信息: {detail}")
    }
}

/// 解析 OpenAI 兼容的 SSE 流式响应，并在每个数据块之间检查取消标志。
pub fn parse_stream_response<R: BufRead>(reader: R, cancelled: &AtomicBool) -> Result<LlmResponse> {
    parse_stream_response_with_callback(reader, cancelled, |_| {})
}

pub fn parse_stream_response_with_callback<R: BufRead>(
    reader: R,
    cancelled: &AtomicBool,
    on_chunk: impl FnMut(&str),
) -> Result<LlmResponse> {
    parse_stream_response_observed(reader, cancelled, on_chunk, |_| {})
}

fn parse_stream_response_observed<R: BufRead>(
    mut reader: R,
    cancelled: &AtomicBool,
    mut on_chunk: impl FnMut(&str),
    mut on_event: impl FnMut(&serde_json::Value),
) -> Result<LlmResponse> {
    let mut details = ResponseDetails::default();
    let mut content = String::new();
    let mut model = String::new();
    let mut input_tokens = 0;
    let mut output_tokens = 0;
    let mut line = String::new();
    let mut completed = false;

    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(PadaError::Llm("模型生成已取消".into()));
        }
        line.clear();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|error| PadaError::Llm(format!("读取模型流式响应失败: {error}")))?;
        if bytes == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty()
            || line.starts_with(':')
            || line.starts_with("event:")
            || line.starts_with("id:")
            || line.starts_with("retry:")
        {
            continue;
        }
        let data = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
        if data == "[DONE]" {
            completed = true;
            // Consume the HTTP body to EOF so ureq can return the socket to its pool.
            std::io::copy(&mut reader, &mut std::io::sink())
                .map_err(|error| PadaError::Llm(format!("读取响应结尾失败: {error}")))?;
            break;
        }
        let json: serde_json::Value = serde_json::from_str(data).map_err(|error| {
            PadaError::Llm(format!("解析模型流式响应失败: {error}；数据: {data}"))
        })?;
        on_event(&json);
        if let Some(reason) = json
            .pointer("/choices/0/finish_reason")
            .and_then(serde_json::Value::as_str)
        {
            details.finish_reason = Some(reason.to_owned());
        }
        if let Some(message) = json
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .or_else(|| json.get("error").and_then(serde_json::Value::as_str))
        {
            return Err(PadaError::Llm(format!("模型流式响应错误: {message}")));
        }
        if let Some(value) = json.get("model").and_then(serde_json::Value::as_str) {
            model = value.to_owned();
        }
        completed |= json
            .pointer("/choices/0/finish_reason")
            .is_some_and(|value| !value.is_null())
            || json.pointer("/choices/0/message/content").is_some();
        if let Some(value) = json
            .pointer("/choices/0/delta/content")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                json.pointer("/choices/0/message/content")
                    .and_then(serde_json::Value::as_str)
            })
        {
            content.push_str(value);
            if !value.is_empty() && !cancelled.load(Ordering::Acquire) {
                on_chunk(value);
            }
        }
        if let Some(usage) = json.get("usage") {
            if let Some(tokens) = usage
                .pointer("/completion_tokens_details/reasoning_tokens")
                .and_then(serde_json::Value::as_u64)
            {
                details.reasoning_tokens = Some(tokens as usize);
            }
            input_tokens = usage
                .get("prompt_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(input_tokens as u64) as usize;
            output_tokens = usage
                .get("completion_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(output_tokens as u64) as usize;
        }
    }

    if cancelled.load(Ordering::Acquire) {
        return Err(PadaError::Llm("模型生成已取消".into()));
    }
    if content.is_empty() && details.finish_reason.as_deref() != Some("length") {
        return Err(PadaError::Llm("模型流式响应没有返回文本内容".into()));
    }
    if !completed {
        return Err(PadaError::Llm(
            "模型流式响应提前结束，未收到完成标记；请重试".into(),
        ));
    }
    Ok(LlmResponse {
        details,
        timings: CallTimings::default(),
        content,
        input_tokens,
        output_tokens,
        model,
    })
}

/// Hide reasoning tags even when a tag spans several SSE chunks.
#[derive(Default)]
pub struct StreamText {
    pending: String,
    thinking: bool,
}

impl StreamText {
    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut visible = String::new();
        loop {
            let tag = if self.thinking { "</think>" } else { "<think>" };
            if let Some(index) = self.pending.find(tag) {
                if !self.thinking {
                    visible.push_str(&self.pending[..index]);
                }
                self.pending.drain(..index + tag.len());
                self.thinking = !self.thinking;
                continue;
            }
            let keep = (1..tag.len())
                .rev()
                .find(|&len| self.pending.ends_with(&tag[..len]))
                .unwrap_or(0);
            let end = self.pending.len() - keep;
            if !self.thinking {
                visible.push_str(&self.pending[..end]);
            }
            self.pending.drain(..end);
            return visible;
        }
    }

    /// 流结束时冲刷未构成 `<think>` 起始标签的残留字符。
    pub fn finish(&mut self) -> String {
        if self.thinking {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

#[cfg(test)]
mod internal_tests {
    use super::format_http_status_error;

    #[test]
    fn http_status_error_includes_json_message() {
        let message = format_http_status_error(
            "http://localhost:11434/v1/chat/completions",
            400,
            "Bad Request",
            r#"{"error":{"message":"invalid reasoning value"}}"#,
        );
        assert!(message.contains("400 Bad Request"));
        assert!(message.contains("invalid reasoning value"));
    }
}
