//! M2 严格逐级隐藏（DisclosureMode::Progressive）与完整证据切换测试。

use pada::analysis::diff::DiagnosisSnapshot;
use pada::analysis::error_parser::{
    CompilerDiagnostic, DiagnosticSpan, DiagnosticSpanLine, Severity, SourceLocation,
};
use pada::analysis::hint::{generate_compile_hint, generate_test_result_hint};
use pada::language::Language;
use pada::models::{
    Diagnostic, ErrorCategory, HintLevel, KnowledgePoint, RustKnowledgePoint, TestResult,
};
use pada::report::{
    CompileReportEntry, DiagnosticReport, DisclosureMode, KbRecommendation, TestReportEntry,
    format_test_run_for_level,
};

fn sample_compile_diag() -> CompilerDiagnostic {
    CompilerDiagnostic {
        language: Language::Rust,
        tool: "rustc".into(),
        severity: Severity::Error,
        code: Some("E0382".into()),
        message: "borrow of moved value: `s`".into(),
        location: Some(SourceLocation {
            file: "src/main.rs".into(),
            line: 7,
            column: 20,
        }),
        notes: vec![],
        spans: vec![DiagnosticSpan {
            file: "src/main.rs".into(),
            line_start: 7,
            line_end: 7,
            column_start: 20,
            column_end: 21,
            label: Some("value borrowed here after move".into()),
            text: vec![DiagnosticSpanLine {
                text: "    println!(\"{s}\");".into(),
                highlight_start: 14,
                highlight_end: 17,
            }],
            is_primary: true,
            suggested_replacement: None,
            suggestion_applicability: None,
        }],
        children: vec![],
    }
}

fn sample_compile_classified() -> Diagnostic {
    Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
        confidence: 0.95,
    }
}

fn sample_kb_ref() -> KbRecommendation {
    KbRecommendation {
        title: "The Rust Programming Language".into(),
        section: "What is Ownership?".into(),
        url: "https://doc.rust-lang.org/stable/book/print.html#what-is-ownership".into(),
        reason: "与当前诊断的知识点直接相关".into(),
        source_name: "The Rust Programming Language".into(),
        version: "v1".into(),
    }
}

fn compile_report_at(level: HintLevel, disclosure: DisclosureMode) -> DiagnosticReport {
    let diag = sample_compile_diag();
    let classified = sample_compile_classified();
    let hint = generate_compile_hint(&diag, &classified, level);
    let mut report = DiagnosticReport::new().with_disclosure(disclosure);
    report.add_compile(CompileReportEntry {
        diag,
        classified,
        hint,
        references: vec![sample_kb_ref()],
    });
    report
}

#[test]
fn progressive_compile_report_reveals_strictly_one_layer_per_level() {
    // Level 1: 仅错误类别与提示
    let l1 = compile_report_at(HintLevel::Category, DisclosureMode::Progressive).to_text();
    assert!(l1.contains("[编译错误]"));
    assert!(l1.contains("这是一个编译错误"));
    assert!(!l1.contains("src/main.rs:7:20"));
    assert!(!l1.contains("println!"));
    assert!(!l1.contains("E0382"));
    assert!(!l1.contains("borrow of moved value"));
    assert!(!l1.contains("知识点"));
    assert!(!l1.contains("官方资料"));

    // Level 2: 位置 + 源码行片段，隐藏错误码/消息/知识点/官方资料
    let l2 = compile_report_at(HintLevel::Location, DisclosureMode::Progressive).to_text();
    assert!(l2.contains("src/main.rs:7:20"));
    assert!(l2.contains("println!(\"{s}\");"));
    assert!(!l2.contains("value borrowed here after move"));
    assert!(!l2.contains("E0382"));
    assert!(!l2.contains("borrow of moved value"));
    assert!(!l2.contains("知识点"));
    assert!(!l2.contains("官方资料"));

    // Level 3: 解锁错误码 + 知识点 + 官方资料，仍隐藏编译器完整消息
    let l3 = compile_report_at(HintLevel::Concept, DisclosureMode::Progressive).to_text();
    assert!(l3.contains("src/main.rs:7:20"));
    assert!(l3.contains("E0382"));
    assert!(l3.contains("知识点：所有权 / Move"));
    assert!(l3.contains("官方资料：What is Ownership?"));
    assert!(!l3.contains("borrow of moved value"));

    // Level 4: 完整编译器消息与修改方向
    let l4 = compile_report_at(HintLevel::Direction, DisclosureMode::Progressive).to_text();
    assert!(l4.contains("E0382"));
    assert!(l4.contains("borrow of moved value: `s`"));
    assert!(l4.contains("修改方向："));
    assert!(l4.contains("官方资料：What is Ownership?"));

    // FullEvidence 模式在 Level 1 也显示全部证据
    let full = compile_report_at(HintLevel::Category, DisclosureMode::FullEvidence).to_text();
    assert!(full.contains("src/main.rs:7:20"));
    assert!(full.contains("E0382"));
    assert!(full.contains("borrow of moved value: `s`"));
    assert!(full.contains("知识点：所有权 / Move"));
    assert!(full.contains("官方资料：What is Ownership?"));
}

#[test]
fn progressive_test_report_and_summary_hide_outputs_until_level_four() {
    let failed = TestResult {
        name: "reverse_edge".into(),
        passed: false,
        actual_output: "1 2 3".into(),
        expected_output: "3 2 1".into(),
        runtime_error: Some("index out of bounds".into()),
    };
    let classified = Diagnostic {
        category: ErrorCategory::LogicError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Iterator)],
        confidence: 0.85,
    };

    let build = |level| {
        let mut r = DiagnosticReport::new();
        r.add_test(TestReportEntry {
            hint: generate_test_result_hint(&failed, &classified, level),
            classified: classified.clone(),
            result: failed.clone(),
            references: vec![sample_kb_ref()],
        });
        r.to_text()
    };

    // L1: 无用例名、无输出、无运行错误、无知识点
    let l1 = build(HintLevel::Category);
    assert!(l1.contains("[逻辑错误]"));
    assert!(!l1.contains("reverse_edge"));
    assert!(!l1.contains("3 2 1"));
    assert!(!l1.contains("index out of bounds"));
    assert!(!l1.contains("知识点"));
    assert!(!l1.contains("官方资料"));

    // L2: 仅解锁用例名
    let l2 = build(HintLevel::Location);
    assert!(l2.contains("reverse_edge"));
    assert!(!l2.contains("3 2 1"));
    assert!(!l2.contains("index out of bounds"));
    assert!(!l2.contains("知识点"));

    // L3: 解锁知识点和官方资料，仍隐藏输出与运行错误
    let l3 = build(HintLevel::Concept);
    assert!(l3.contains("reverse_edge"));
    assert!(l3.contains("迭代器 / Iterator"));
    assert!(l3.contains("官方资料：What is Ownership?"));
    assert!(!l3.contains("期望输出"));
    assert!(!l3.contains("index out of bounds"));

    // L4: 解锁完整期望/实际输出与运行错误
    let l4 = build(HintLevel::Direction);
    assert!(l4.contains("期望输出：3 2 1"));
    assert!(l4.contains("实际输出：1 2 3"));
    assert!(l4.contains("运行错误：index out of bounds"));

    // 测试汇总表同样受控
    let sum_l1 = format_test_run_for_level(
        std::slice::from_ref(&failed),
        HintLevel::Category,
        DisclosureMode::Progressive,
        false,
    );
    assert!(sum_l1.contains("0/1 通过"));
    assert!(!sum_l1.contains("reverse_edge"));
    assert!(!sum_l1.contains("3 2 1"));

    let sum_l2 = format_test_run_for_level(
        std::slice::from_ref(&failed),
        HintLevel::Location,
        DisclosureMode::Progressive,
        false,
    );
    assert!(sum_l2.contains("reverse_edge"));
    assert!(!sum_l2.contains("3 2 1"));
    assert!(!sum_l2.contains("index out of bounds"));

    let sum_l4 = format_test_run_for_level(
        std::slice::from_ref(&failed),
        HintLevel::Direction,
        DisclosureMode::Progressive,
        false,
    );
    assert!(sum_l4.contains("期望：3 2 1"));
    assert!(sum_l4.contains("运行错误：index out of bounds"));
}

#[test]
fn progressive_diff_hides_codes_and_locations_at_low_levels() {
    let before = DiagnosisSnapshot::capture(
        &compile_report_at(HintLevel::Category, DisclosureMode::Progressive),
        Some(&[TestResult {
            name: "secret_case".into(),
            passed: false,
            actual_output: "0".into(),
            expected_output: "1".into(),
            runtime_error: None,
        }]),
    );
    let after = DiagnosisSnapshot::capture(
        &DiagnosticReport::new(),
        Some(&[TestResult {
            name: "secret_case".into(),
            passed: true,
            actual_output: "1".into(),
            expected_output: "1".into(),
            runtime_error: None,
        }]),
    );
    let diff = before.compare(&after);

    let l1 = diff.to_text_for_level(HintLevel::Category, DisclosureMode::Progressive);
    assert!(l1.contains("已解决：1 项"));
    assert!(l1.contains("测试转为通过：1 项"));
    assert!(!l1.contains("E0382"));
    assert!(!l1.contains("src/main.rs"));
    assert!(!l1.contains("secret_case"));

    let l2 = diff.to_text_for_level(HintLevel::Location, DisclosureMode::Progressive);
    assert!(l2.contains("src/main.rs:7:20"));
    assert!(!l2.contains("E0382"));
    assert!(!l2.contains("borrow of moved value"));
    assert!(l2.contains("secret_case"));

    let l3 = diff.to_text_for_level(HintLevel::Concept, DisclosureMode::Progressive);
    assert!(l3.contains("E0382"));
    assert!(!l3.contains("borrow of moved value"));

    let l4 = diff.to_text_for_level(HintLevel::Direction, DisclosureMode::Progressive);
    assert!(l4.contains("E0382"));
    assert!(l4.contains("borrow of moved value"));
}

#[test]
fn colored_report_resets_hint_blue_before_official_references() {
    let mut report = compile_report_at(HintLevel::Direction, DisclosureMode::Progressive);
    report.compile_entries[0].hint = pada::analysis::hint::Hint::new(
        HintLevel::Direction,
        "### 修改方向\n请检查所有权移动位置。",
    );
    let colored = report.to_colored_text();
    let ref_line = colored
        .lines()
        .find(|line| line.contains("官方资料："))
        .expect("should contain official reference line");
    assert!(
        !ref_line.starts_with("\x1b[34;1m"),
        "官方资料不应继续被染成提示蓝色: {ref_line:?}"
    );
}

#[test]
fn logic_trace_guide_obeys_strict_progressive_disclosure_in_reports() {
    let failed = TestResult {
        name: "empty_edge".into(),
        passed: false,
        actual_output: "".into(),
        expected_output: "0".into(),
        runtime_error: None,
    };
    let classified = Diagnostic {
        category: ErrorCategory::LogicError,
        knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::AlgorithmLogic)],
        confidence: 0.9,
    };
    let build = |level| {
        let mut r = DiagnosticReport::new();
        r.add_test(TestReportEntry {
            hint: generate_test_result_hint(&failed, &classified, level),
            classified: classified.clone(),
            result: failed.clone(),
            references: vec![],
        });
        r.to_text()
    };

    let l1 = build(HintLevel::Category);
    let l2 = build(HintLevel::Location);
    let l3 = build(HintLevel::Concept);
    let l4 = build(HintLevel::Direction);

    assert!(!l1.contains("边界自检") && !l1.contains("差异观察") && !l1.contains("手推追踪"));
    assert!(!l2.contains("边界自检") && !l2.contains("差异观察") && !l2.contains("手推追踪"));
    assert!(l3.contains("边界自检") && !l3.contains("差异观察") && !l3.contains("手推追踪"));
    assert!(l4.contains("差异观察：实际输出为空"));
    assert!(l4.contains("手推追踪："));
}
