use pada::analysis::diff::DiagnosisSnapshot;
use pada::analysis::error_parser::{CompilerDiagnostic, Severity, SourceLocation};
use pada::analysis::hint::Hint;
use pada::models::{
    Diagnostic, ErrorCategory, HintLevel, KnowledgePoint, RustKnowledgePoint, TestResult,
};
use pada::report::{CompileReportEntry, DiagnosticReport};

fn compile_report(code: &str, message: &str, line: usize) -> DiagnosticReport {
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        references: Vec::new(),
        diag: CompilerDiagnostic {
            language: pada::language::Language::Rust,
            tool: "rustc".to_owned(),
            severity: Severity::Error,
            code: Some(code.into()),
            message: message.into(),
            location: Some(SourceLocation {
                file: "main.rs".into(),
                line,
                column: 5,
            }),
            notes: vec![],
            spans: vec![],
            children: vec![],
        },
        classified: Diagnostic {
            category: ErrorCategory::CompileError,
            knowledge_points: vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
            confidence: 0.95,
        },
        hint: Hint::new(HintLevel::Category, "编译错误"),
    });
    report
}

fn test_result(name: &str, passed: bool) -> TestResult {
    TestResult {
        name: name.into(),
        passed,
        actual_output: if passed { "ok" } else { "bad" }.into(),
        expected_output: "ok".into(),
        runtime_error: None,
    }
}

#[test]
fn moved_compile_location_is_remaining_instead_of_new() {
    let before_report = compile_report("E0382", "borrow of moved value", 7);
    let after_report = compile_report("E0382", "borrow of moved value", 11);
    let before = DiagnosisSnapshot::capture(&before_report, None);
    let after = DiagnosisSnapshot::capture(&after_report, None);
    let diff = before.compare(&after);

    assert!(diff.resolved.is_empty());
    assert!(diff.introduced.is_empty());
    assert_eq!(diff.remaining.len(), 1);
    assert!(diff.remaining[0].contains("main.rs:11:5"));
}

#[test]
fn reports_resolved_new_and_test_transitions() {
    let before_report = compile_report("E0382", "borrow of moved value", 7);
    let after_report = compile_report("E0499", "cannot borrow twice", 9);
    let before_tests = [test_result("edge", false), test_result("normal", true)];
    let after_tests = [test_result("edge", true), test_result("normal", false)];
    let before = DiagnosisSnapshot::capture(&before_report, Some(&before_tests));
    let after = DiagnosisSnapshot::capture(&after_report, Some(&after_tests));
    let diff = before.compare(&after);

    assert_eq!(diff.resolved.len(), 1);
    assert_eq!(diff.introduced.len(), 1);
    assert_eq!(diff.tests_improved, vec![String::from("edge")]);
    assert_eq!(diff.tests_regressed, vec![String::from("normal")]);
    assert!(diff.to_text().contains("本轮变化"));

    let mut rendered = after_report;
    rendered.set_changes(diff);
    assert!(rendered.to_text().contains("已解决"));
    assert!(rendered.to_markdown().contains("## 本轮变化"));
}

#[test]
fn unexecuted_tests_are_not_assumed_to_have_changed() {
    let report = DiagnosticReport::new();
    let before_tests = [test_result("edge", false)];
    let before = DiagnosisSnapshot::capture(&report, Some(&before_tests));
    let after = DiagnosisSnapshot::capture(&report, None);
    let diff = before.compare(&after);

    assert!(diff.tests_improved.is_empty());
    assert!(diff.tests_regressed.is_empty());
}
