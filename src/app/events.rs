//! 会话事件协议：CLI 渲染器与 Web SSE 服务端共用的强类型事件流。

use crate::analysis::hint::{
    format_location, hint_level_as_number, knowledge_point_text, self_check_question_for,
};
use crate::analysis::trace::{LogicTraceGuide, build_logic_trace_guide};
use crate::config::effort::EffortMode;
use crate::language::Language;
use crate::models::{ErrorCategory, HintLevel, TestResult};
use crate::report::{
    CompileReportEntry, DiagnosticReport, DisclosureMode, KbRecommendation, TestReportEntry,
};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// 带单调序号的事件封包（供 SSE `id:` 与 `Last-Event-ID` 断线补发使用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEventEnvelope {
    pub id: u64,
    pub timestamp_ms: u64,
    pub event: SessionEvent,
}

impl SessionEventEnvelope {
    pub fn new(id: u64, event: SessionEvent) -> Self {
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            id,
            timestamp_ms,
            event,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    Tutor,
    Dialogue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimingsSnapshot {
    pub input_ms: u64,
    pub compile_ms: u64,
    pub analysis_ms: u64,
    pub verification_ms: u64,
    pub report_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCallSummary {
    pub model: String,
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub cost: f64,
    pub prompt_build_ms: u64,
    pub api_ttft_ms: Option<u64>,
    pub total_ms: u64,
    pub api_first_event_ms: Option<u64>,
    pub api_first_reasoning_ms: Option<u64>,
    pub reasoning_tokens: Option<usize>,
    pub finish_reason: Option<String>,
    pub json_fallback: bool,
    pub cancelled: bool,
    pub failed: bool,
}

/// 严格按 `DisclosureMode` 与 `HintLevel` 裁剪后的结构化编译诊断 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredCompileEntry {
    pub category: String,
    pub language: Language,
    pub tool: String,
    pub hint_level: u8,
    pub location: Option<String>,
    #[serde(default)]
    pub source_line: Option<usize>,
    pub source_snippet: Option<String>,
    pub code: Option<String>,
    pub message: Option<String>,
    pub knowledge_points: Vec<String>,
    #[serde(default)]
    pub knowledge_point_keys: Vec<String>,
    #[serde(default)]
    pub self_check_question: Option<String>,
    pub hint: String,
    pub references: Vec<KbRecommendation>,
}

/// 严格按 `DisclosureMode` 与 `HintLevel` 裁剪后的结构化测试失败 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredTestEntry {
    pub category: String,
    pub hint_level: u8,
    pub name: Option<String>,
    #[serde(default)]
    pub runtime_location: Option<String>,
    #[serde(default)]
    pub runtime_source_line: Option<usize>,
    #[serde(default)]
    pub runtime_source_snippet: Option<String>,
    #[serde(default)]
    pub runtime_exception: Option<String>,
    #[serde(default)]
    pub input: Option<String>,
    pub expected_output: Option<String>,
    pub actual_output: Option<String>,
    pub runtime_error: Option<String>,
    pub knowledge_points: Vec<String>,
    #[serde(default)]
    pub knowledge_point_keys: Vec<String>,
    #[serde(default)]
    pub self_check_question: Option<String>,
    #[serde(default)]
    pub trace_guide: Option<LogicTraceGuide>,
    pub hint: String,
    pub references: Vec<KbRecommendation>,
}

/// 按披露级别裁剪后的单条测试运行项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestRunItem {
    pub name: Option<String>,
    pub passed: bool,
    pub expected_output: Option<String>,
    pub actual_output: Option<String>,
    pub runtime_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEvent {
    SessionStarted {
        session_id: String,
        title: String,
        language: Language,
        hint_level: u8,
        disclosure: DisclosureMode,
        effort: EffortMode,
        model_profile: Option<String>,
        problem_path: String,
        submission_path: String,
        #[serde(default)]
        tests_path: Option<String>,
        #[serde(default)]
        sandbox: Option<String>,
        #[serde(default)]
        native_tests: bool,
    },
    StageProgress {
        stage: u8,
        total: u8,
        label: String,
        detail: String,
    },
    TestRunSummary {
        total: usize,
        passed: usize,
        disclosure: DisclosureMode,
        hint_level: u8,
        cases: Vec<TestRunItem>,
        formatted: String,
    },
    DiagnosticReportReady {
        hint_level: u8,
        disclosure: DisclosureMode,
        text: String,
        colored_text: String,
        markdown: String,
        compile_entries: Vec<StructuredCompileEntry>,
        test_entries: Vec<StructuredTestEntry>,
        changes_text: Option<String>,
        is_empty: bool,
        test_run: Option<(usize, usize)>,
        streamed_compile: Vec<usize>,
        streamed_tests: Vec<usize>,
    },
    HintStreamStart {
        entry_kind: String,
        index: usize,
        prefix: String,
    },
    HintStreamDelta {
        entry_kind: String,
        index: usize,
        chunk: String,
    },
    HintStreamEnd {
        entry_kind: String,
        index: usize,
        references: Vec<KbRecommendation>,
    },
    DialogueStarted {
        level: u8,
        question: String,
    },
    DialogueDelta {
        chunk: String,
    },
    DialogueFinished {
        level: u8,
        redactions: usize,
        stats: Option<ModelCallSummary>,
    },
    Notice {
        level: NoticeLevel,
        message: String,
    },
    StatsUpdated {
        timings: Option<TimingsSnapshot>,
        model_calls: Vec<ModelCallSummary>,
        session_input_tokens: usize,
        session_output_tokens: usize,
        session_cost: f64,
        history_tokens: usize,
        history_cost: f64,
    },
    AwaitingInput {
        mode: InputMode,
        hint_level: u8,
        disclosure: DisclosureMode,
        effort: EffortMode,
        model_profile: Option<String>,
        language: Language,
    },
    SessionEnded {
        reason: String,
        exit_code: i32,
    },
}

impl SessionEvent {
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::SessionStarted { .. } => "session_started",
            Self::StageProgress { .. } => "stage_progress",
            Self::TestRunSummary { .. } => "test_run_summary",
            Self::DiagnosticReportReady { .. } => "diagnostic_report_ready",
            Self::HintStreamStart { .. } => "hint_stream_start",
            Self::HintStreamDelta { .. } => "hint_stream_delta",
            Self::HintStreamEnd { .. } => "hint_stream_end",
            Self::DialogueStarted { .. } => "dialogue_started",
            Self::DialogueDelta { .. } => "dialogue_delta",
            Self::DialogueFinished { .. } => "dialogue_finished",
            Self::Notice { .. } => "notice",
            Self::StatsUpdated { .. } => "stats_updated",
            Self::AwaitingInput { .. } => "awaiting_input",
            Self::SessionEnded { .. } => "session_ended",
        }
    }
}

/// 事件接收端（CLI 终端渲染器、Web SSE 环形缓冲区或测试收集器）。
pub trait EventSink: Send {
    fn emit(&mut self, event: SessionEvent);
}

/// 内存收集器，供单元测试使用。
#[derive(Debug, Default)]
pub struct CollectingSink {
    pub events: Vec<SessionEvent>,
}

impl EventSink for CollectingSink {
    fn emit(&mut self, event: SessionEvent) {
        self.events.push(event);
    }
}

fn effective_stage(level: HintLevel, disclosure: DisclosureMode) -> HintLevel {
    match disclosure {
        DisclosureMode::FullEvidence => HintLevel::Solution,
        DisclosureMode::Progressive => level,
    }
}

pub fn structured_compile_entry(
    entry: &CompileReportEntry,
    disclosure: DisclosureMode,
) -> StructuredCompileEntry {
    let stage = effective_stage(entry.hint.level, disclosure);
    let category = match entry.classified.category {
        ErrorCategory::CompileError => "编译错误",
        ErrorCategory::LogicError => "逻辑错误",
    };
    let location = if stage != HintLevel::Category {
        Some(
            entry
                .diag
                .location
                .as_ref()
                .map(format_location)
                .unwrap_or_else(|| "未知位置".into()),
        )
    } else {
        None
    };
    let primary_span = entry
        .diag
        .spans
        .iter()
        .find(|s| s.is_primary)
        .or_else(|| entry.diag.spans.first());
    let source_line = if stage != HintLevel::Category {
        primary_span
            .map(|s| s.line_start)
            .or_else(|| entry.diag.location.as_ref().map(|loc| loc.line))
    } else {
        None
    };
    let source_snippet = if stage != HintLevel::Category {
        primary_span
            .and_then(|s| s.text.first())
            .map(|line| line.text.trim().to_owned())
            .filter(|text| !text.is_empty())
    } else {
        None
    };
    let show_concept = matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    );
    let show_full = matches!(stage, HintLevel::Direction | HintLevel::Solution);
    StructuredCompileEntry {
        category: category.to_owned(),
        language: entry.diag.language,
        tool: entry.diag.tool.clone(),
        hint_level: hint_level_as_number(entry.hint.level),
        location,
        source_line,
        source_snippet,
        code: if show_concept {
            entry.diag.code.clone()
        } else {
            None
        },
        message: if show_full {
            Some(entry.diag.message.clone())
        } else {
            None
        },
        knowledge_points: if show_concept {
            entry
                .classified
                .knowledge_points
                .iter()
                .map(|p| knowledge_point_text(p).to_owned())
                .collect()
        } else {
            Vec::new()
        },
        knowledge_point_keys: if show_concept {
            entry
                .classified
                .knowledge_points
                .iter()
                .map(|p| p.label())
                .collect()
        } else {
            Vec::new()
        },
        self_check_question: if show_concept {
            self_check_question_for(
                entry.diag.language,
                entry.diag.code.as_deref(),
                &entry.classified.knowledge_points,
            )
            .map(str::to_owned)
        } else {
            None
        },
        hint: entry.hint.content.clone(),
        references: if show_concept {
            entry.references.clone()
        } else {
            Vec::new()
        },
    }
}

pub fn structured_test_entry(
    entry: &TestReportEntry,
    disclosure: DisclosureMode,
) -> StructuredTestEntry {
    structured_test_entry_with_input(entry, disclosure, None, Language::Rust)
}

pub fn structured_test_entry_with_input(
    entry: &TestReportEntry,
    disclosure: DisclosureMode,
    input: Option<String>,
    report_language: Language,
) -> StructuredTestEntry {
    let stage = effective_stage(entry.hint.level, disclosure);
    let show_loc = stage != HintLevel::Category;
    let show_concept = matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    );
    let show_full = matches!(stage, HintLevel::Direction | HintLevel::Solution);
    let language = entry
        .classified
        .knowledge_points
        .first()
        .map(|p| p.language())
        .unwrap_or(report_language);
    let rt = entry
        .result
        .runtime_error
        .as_deref()
        .and_then(|err| crate::report::extract_runtime_evidence(language, err));
    let trace_guide = build_logic_trace_guide(
        language,
        input.as_deref(),
        &entry.result.expected_output,
        &entry.result.actual_output,
        entry.result.runtime_error.as_deref(),
        entry.hint.level,
        disclosure,
    );
    StructuredTestEntry {
        category: "逻辑错误".to_owned(),
        hint_level: hint_level_as_number(entry.hint.level),
        name: show_loc.then(|| entry.result.name.clone()),
        runtime_location: if show_loc {
            rt.as_ref().and_then(|e| e.location.clone())
        } else {
            None
        },
        runtime_source_line: if show_loc {
            rt.as_ref().and_then(|e| e.source_line)
        } else {
            None
        },
        runtime_source_snippet: if show_loc {
            rt.as_ref().and_then(|e| e.source_snippet.clone())
        } else {
            None
        },
        runtime_exception: if show_concept {
            rt.as_ref().and_then(|e| e.exception_kind.clone())
        } else {
            None
        },
        input: if show_full { input } else { None },
        expected_output: if show_full {
            Some(entry.result.expected_output.clone())
        } else {
            None
        },
        actual_output: if show_full {
            Some(entry.result.actual_output.clone())
        } else {
            None
        },
        runtime_error: if show_full {
            entry.result.runtime_error.clone()
        } else {
            None
        },
        knowledge_points: if show_concept {
            entry
                .classified
                .knowledge_points
                .iter()
                .map(|p| knowledge_point_text(p).to_owned())
                .collect()
        } else {
            Vec::new()
        },
        knowledge_point_keys: if show_concept {
            entry
                .classified
                .knowledge_points
                .iter()
                .map(|p| p.label())
                .collect()
        } else {
            Vec::new()
        },
        self_check_question: if show_concept {
            self_check_question_for(language, None, &entry.classified.knowledge_points)
                .map(str::to_owned)
        } else {
            None
        },
        trace_guide,
        hint: entry.hint.content.clone(),
        references: if show_concept {
            entry.references.clone()
        } else {
            Vec::new()
        },
    }
}

pub fn structured_test_run_items(
    results: &[TestResult],
    level: HintLevel,
    disclosure: DisclosureMode,
) -> Vec<TestRunItem> {
    let failed = results.iter().filter(|r| !r.passed).count();
    let show_names =
        failed == 0 || disclosure == DisclosureMode::FullEvidence || level != HintLevel::Category;
    let show_outputs = disclosure == DisclosureMode::FullEvidence
        || matches!(level, HintLevel::Direction | HintLevel::Solution);
    results
        .iter()
        .map(|r| TestRunItem {
            name: show_names.then(|| r.name.clone()),
            passed: r.passed,
            expected_output: (show_outputs && !r.passed).then(|| r.expected_output.clone()),
            actual_output: (show_outputs && !r.passed).then(|| r.actual_output.clone()),
            runtime_error: if show_outputs && !r.passed {
                r.runtime_error.clone()
            } else {
                None
            },
        })
        .collect()
}

pub fn build_report_ready_event(
    report: &DiagnosticReport,
    level: HintLevel,
    streamed_compile: Vec<usize>,
    streamed_tests: Vec<usize>,
) -> SessionEvent {
    build_report_ready_event_with_inputs(report, level, streamed_compile, streamed_tests, &[])
}

pub fn build_report_ready_event_with_inputs(
    report: &DiagnosticReport,
    level: HintLevel,
    streamed_compile: Vec<usize>,
    streamed_tests: Vec<usize>,
    tests: &[crate::tools::runner::TestCase],
) -> SessionEvent {
    let disclosure = report.disclosure;
    let changes_text = report
        .changes
        .as_ref()
        .map(|c| c.to_text_for_level(level, disclosure));
    let report_language = report.resolved_language();
    SessionEvent::DiagnosticReportReady {
        hint_level: hint_level_as_number(level),
        disclosure,
        text: report.to_text(),
        colored_text: report.to_colored_text(),
        markdown: report.to_markdown(),
        compile_entries: report
            .compile_entries
            .iter()
            .map(|e| structured_compile_entry(e, disclosure))
            .collect(),
        test_entries: report
            .test_entries
            .iter()
            .map(|e| {
                let input = tests
                    .iter()
                    .find(|tc| tc.name == e.result.name)
                    .map(|tc| tc.input.clone());
                structured_test_entry_with_input(e, disclosure, input, report_language)
            })
            .collect(),
        changes_text,
        is_empty: report.is_empty(),
        test_run: report.test_run,
        streamed_compile,
        streamed_tests,
    }
}
