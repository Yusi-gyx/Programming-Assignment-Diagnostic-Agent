use pada::agent::llm::{ChatMessage, ChatModel, LlmResponse, ModelTaskKind};
use pada::agent::solution::{SolutionHintService, format_model_output};
use pada::analysis::error_parser::{CompilerDiagnostic, Severity, SourceLocation};
use pada::analysis::hint::generate_compile_hint;
use pada::config::effort::EffortMode;
use pada::config::model::ModelConfig;
use pada::history::Session;
use pada::memory::KnowledgeProfile;
use pada::models::{
    Assignment, Diagnostic, ErrorCategory, HintLevel, KnowledgePoint, RustKnowledgePoint,
};
use pada::report::{CompileReportEntry, DiagnosticReport};
use pada::telemetry::UsageTracker;

struct MockModel;

impl ChatModel for MockModel {
    fn chat_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
        cancelled: &std::sync::atomic::AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> pada::error::Result<LlmResponse> {
        assert_eq!(task, ModelTaskKind::Hint(HintLevel::Solution));
        self.chat_cancellable_streaming(messages, cancelled, on_chunk)
    }

    fn chat(&self, messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
        assert!(
            messages
                .iter()
                .any(|message| message.content.contains("E0382"))
        );
        Ok(LlmResponse {
            details: Default::default(),
            timings: Default::default(),
            content: "模型生成的参考方案".into(),
            input_tokens: 12,
            output_tokens: 8,
            model: "mock".into(),
        })
    }
}

struct DirectionModel {
    mention_distractor: bool,
}

impl ChatModel for DirectionModel {
    fn chat_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
        _cancelled: &std::sync::atomic::AtomicBool,
        _on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> pada::error::Result<LlmResponse> {
        assert_eq!(task, ModelTaskKind::Hint(HintLevel::Direction));
        assert!(messages[0].content.contains("错误锚点"));
        assert!(messages[1].content.contains("P0"));
        let focus = if self.mention_distractor {
            "[P0] 请检查 `correct_helper` 函数。"
        } else {
            "[P0] 编译器在这个表达式上报告类型不匹配。"
        };
        let content = format!(
            "### 错误锚点\n{focus}\n\n### 位置与原因\n返回表达式与声明类型不一致。\n\n### 修改方向\n对照期望类型和实际类型。\n\n### 自检问题\n返回值类型是什么？"
        );
        Ok(LlmResponse {
            details: Default::default(),
            timings: Default::default(),
            content: serde_json::json!({
                "anchor": "P0",
                "related_spans": [],
                "content": content,
            })
            .to_string(),
            input_tokens: 10,
            output_tokens: 10,
            model: "mock".into(),
        })
    }

    fn chat(&self, _: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
        unreachable!()
    }
}

struct CompatibleDirectionModel {
    content: &'static str,
}

impl ChatModel for CompatibleDirectionModel {
    fn chat_for_task(
        &self,
        _messages: &[ChatMessage],
        task: ModelTaskKind,
        _cancelled: &std::sync::atomic::AtomicBool,
        _on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> pada::error::Result<LlmResponse> {
        assert_eq!(task, ModelTaskKind::Hint(HintLevel::Direction));
        Ok(LlmResponse {
            details: Default::default(),
            timings: Default::default(),
            content: self.content.into(),
            input_tokens: 10,
            output_tokens: 10,
            model: "mock".into(),
        })
    }

    fn chat(&self, _: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
        unreachable!()
    }
}

fn direction_report() -> (Assignment, DiagnosticReport) {
    let assignment = Assignment {
        title: "返回类型".into(),
        description: "返回整数".into(),
    };
    let diag = CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity: Severity::Error,
        code: Some("E0308".into()),
        message: "mismatched types".into(),
        location: Some(SourceLocation {
            file: "main.rs".into(),
            line: 7,
            column: 5,
        }),
        notes: vec!["expected i32, found &str".into()],
        spans: vec![],
        children: vec![],
    };
    let classified = Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem)],
        confidence: 1.0,
    };
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        references: Vec::new(),
        hint: generate_compile_hint(&diag, &classified, HintLevel::Direction),
        diag,
        classified,
    });
    (assignment, report)
}

#[test]
fn level_four_accepts_a_validated_primary_location_anchor() {
    let (assignment, mut report) = direction_report();
    let mut service = SolutionHintService::with_model(
        ModelConfig::local("mock", 8192),
        Box::new(DirectionModel {
            mention_distractor: false,
        }),
    );
    service.enrich(
        &mut report,
        &assignment,
        "fn correct_helper() -> i32 { 1 }\n\nfn broken() -> i32 {\n    \"wrong\"\n}",
        &KnowledgeProfile::default(),
        &mut UsageTracker::new(),
        &mut Session::new("test"),
        false,
    );

    assert!(report.compile_entries[0].hint.content.contains("[P0]"));
    assert!(
        !report.compile_entries[0]
            .hint
            .content
            .contains("correct_helper")
    );
}

#[test]
fn level_four_rejects_a_correct_but_ungrounded_distractor_function() {
    let (assignment, mut report) = direction_report();
    let base = report.compile_entries[0].hint.content.clone();
    let mut service = SolutionHintService::with_model(
        ModelConfig::local("mock", 8192),
        Box::new(DirectionModel {
            mention_distractor: true,
        }),
    );
    service.enrich(
        &mut report,
        &assignment,
        "fn correct_helper() -> i32 { 1 }\n\nfn broken() -> i32 {\n    \"wrong\"\n}",
        &KnowledgeProfile::default(),
        &mut UsageTracker::new(),
        &mut Session::new("test"),
        false,
    );

    assert_eq!(report.compile_entries[0].hint.content, base);
}

#[test]
fn level_four_accepts_plain_markdown_and_adds_the_compiler_anchor() {
    let (assignment, mut report) = direction_report();
    let mut service = SolutionHintService::with_model(
        ModelConfig::local("mock", 8192),
        Box::new(CompatibleDirectionModel {
            content: "## 错误锚点\n编译器标记了当前表达式。\n\n**位置与原因**\n返回表达式与声明类型不一致。\n\n## 修改方向\n对照期望类型和实际类型。\n\n### 自检问题\n返回值类型是什么？",
        }),
    );
    service.enrich(
        &mut report,
        &assignment,
        "fn broken() -> i32 { \"wrong\" }",
        &KnowledgeProfile::default(),
        &mut UsageTracker::new(),
        &mut Session::new("test"),
        false,
    );

    let hint = &report.compile_entries[0].hint.content;
    assert!(hint.contains("### 错误锚点"));
    assert!(hint.contains("[P0] [编译器主位置] main.rs:7:5"));
    assert!(hint.contains("### 位置与原因"));
}

#[test]
fn level_four_accepts_json_with_surrounding_text_and_implicit_anchor() {
    let (assignment, mut report) = direction_report();
    let mut service = SolutionHintService::with_model(
        ModelConfig::local("mock", 8192),
        Box::new(CompatibleDirectionModel {
            content: "下面是结果：\n{\"related_spans\":[],\"content\":\"### 错误锚点\\n当前表达式类型不匹配。\\n\\n### 位置与原因\\n返回值类型不同。\\n\\n### 修改方向\\n统一两侧类型。\\n\\n### 自检问题\\n两侧类型分别是什么？\"}\n完成。",
        }),
    );
    service.enrich(
        &mut report,
        &assignment,
        "fn broken() -> i32 { \"wrong\" }",
        &KnowledgeProfile::default(),
        &mut UsageTracker::new(),
        &mut Session::new("test"),
        false,
    );

    let hint = &report.compile_entries[0].hint.content;
    assert!(hint.contains("[P0]"));
    assert!(hint.contains("统一两侧类型"));
}

#[test]
fn configured_level_five_uses_model_response_and_records_usage() {
    let assignment = Assignment {
        title: "所有权练习".into(),
        description: "修复移动后使用".into(),
    };
    let diag = CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity: Severity::Error,
        code: Some("E0382".into()),
        message: "borrow of moved value".into(),
        location: None,
        notes: vec![],
        spans: vec![],
        children: vec![],
    };
    let classified = Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
        confidence: 0.95,
    };
    let hint = generate_compile_hint(&diag, &classified, HintLevel::Solution);
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        references: Vec::new(),
        diag,
        classified,
        hint,
    });
    let config = ModelConfig::cloud("https://unused", "key", "mock", 8192, 1.0, 2.0);
    let mut service = SolutionHintService::with_model(config, Box::new(MockModel));
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");

    service.enrich(
        &mut report,
        &assignment,
        "fn main() {}",
        &KnowledgeProfile::default(),
        &mut tracker,
        &mut session,
        false,
    );

    assert_eq!(report.compile_entries[0].hint.content, "模型生成的参考方案");
    assert_eq!(tracker.session().total_tokens(), 20);
    assert_eq!(session.usage_records.len(), 1);
    assert!(session.steps[0].llm_exchange.is_some());
}

#[test]
fn level_five_reports_configuration_state_only_in_the_model_service() {
    let assignment = Assignment {
        title: "所有权练习".into(),
        description: "修复移动后使用".into(),
    };
    let diag = CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity: Severity::Error,
        code: Some("E0382".into()),
        message: "borrow of moved value".into(),
        location: None,
        notes: vec![],
        spans: vec![],
        children: vec![],
    };
    let classified = Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
        confidence: 0.95,
    };
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        references: Vec::new(),
        hint: generate_compile_hint(&diag, &classified, HintLevel::Solution),
        diag,
        classified,
    });
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");

    SolutionHintService::new(None).enrich(
        &mut report,
        &assignment,
        "fn main() {}",
        &KnowledgeProfile::default(),
        &mut tracker,
        &mut session,
        false,
    );

    assert!(
        report.compile_entries[0]
            .hint
            .content
            .contains("尚未配置模型")
    );
}

#[test]
fn configured_low_effort_still_generates_level_five_hint() {
    let assignment = Assignment {
        title: "所有权练习".into(),
        description: "修复移动后使用".into(),
    };
    let diag = CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity: Severity::Error,
        code: Some("E0382".into()),
        message: "borrow of moved value".into(),
        location: None,
        notes: vec![],
        spans: vec![],
        children: vec![],
    };
    let classified = Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
        confidence: 0.95,
    };
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        references: Vec::new(),
        hint: generate_compile_hint(&diag, &classified, HintLevel::Solution),
        diag,
        classified,
    });
    let policy = EffortMode::Low.initial_policy();
    let mut service = SolutionHintService::with_model_and_effort(
        ModelConfig::local("mock", 8192),
        Box::new(MockModel),
        policy,
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");

    service.enrich(
        &mut report,
        &assignment,
        "fn main() {}",
        &KnowledgeProfile::default(),
        &mut tracker,
        &mut session,
        false,
    );

    let hint = &report.compile_entries[0].hint.content;
    assert_eq!(hint, "模型生成的参考方案");
    assert!(!hint.contains("未配置"), "{hint}");
}

struct ConceptModel;

impl ChatModel for ConceptModel {
    fn chat_for_task(
        &self,
        messages: &[ChatMessage],
        task: ModelTaskKind,
        cancelled: &std::sync::atomic::AtomicBool,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> pada::error::Result<LlmResponse> {
        assert_eq!(task, ModelTaskKind::Hint(HintLevel::Concept));
        self.chat_cancellable_streaming(messages, cancelled, on_chunk)
    }

    fn chat(&self, messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
        assert!(messages[0].content.contains("Level 3"));
        assert!(messages[0].content.contains("不给本题答案"));
        Ok(LlmResponse {
        details: Default::default(),
        timings: Default::default(),
            content: "<think>内部推理</think>\n```markdown\n### 知识点说明\n所有权决定值由谁释放。\n\n### 通用示例\n```rust\nlet name = String::from(\"Ada\");\nlet copy = name.clone();\n```\n### 自检问题\n哪个变量拥有数据？\n```"
                .into(),
            input_tokens: 10,
            output_tokens: 10,
            model: "mock".into(),
        })
    }
}

#[test]
fn configured_level_three_adds_structured_model_explanation() {
    let assignment = Assignment {
        title: "所有权练习".into(),
        description: "修复移动后使用".into(),
    };
    let diag = CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity: Severity::Error,
        code: Some("E0382".into()),
        message: "borrow of moved value".into(),
        location: None,
        notes: vec![],
        spans: vec![],
        children: vec![],
    };
    let classified = Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
        confidence: 0.95,
    };
    let hint = generate_compile_hint(&diag, &classified, HintLevel::Concept);
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        references: Vec::new(),
        diag,
        classified,
        hint,
    });
    let config = ModelConfig::cloud("https://unused", "key", "mock", 8192, 1.0, 2.0);
    let mut service = SolutionHintService::with_model(config, Box::new(ConceptModel));
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");

    service.enrich(
        &mut report,
        &assignment,
        "fn main() {}",
        &KnowledgeProfile::default(),
        &mut tracker,
        &mut session,
        false,
    );

    let content = &report.compile_entries[0].hint.content;
    assert!(content.starts_with("### 知识点说明"));
    assert!(content.contains("```rust"));
    assert!(!content.contains("内部推理"));
    assert_eq!(session.steps[0].decisions[0].stage, "level_3_hint");

    service.enrich(
        &mut report,
        &assignment,
        "fn main() {}",
        &KnowledgeProfile::default(),
        &mut tracker,
        &mut session,
        false,
    );
    assert_eq!(report.compile_entries[0].hint.level, HintLevel::Concept);
    assert_eq!(
        tracker.session().total_tokens(),
        20,
        "缓存命中不应再次调用模型"
    );
}

#[test]
fn model_output_formatter_removes_outer_fence_and_think_block() {
    let rendered =
        format_model_output("<think>do not show</think>\r\n```markdown\r\n### 原因\r\n内容\r\n```");
    assert_eq!(rendered, "### 原因\n内容");
}
