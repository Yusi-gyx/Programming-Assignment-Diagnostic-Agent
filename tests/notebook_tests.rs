//! M5 自动错题本集成测试：自动捕获、去重、修复 Diff、反思笔记、历史回填与 Markdown 导出。

use pada::analysis::error_parser::{CompilerDiagnostic, Severity, SourceLocation};
use pada::analysis::hint::Hint;
use pada::history::{AgentDecision, Session, SessionContext, StepBuilder, ToolCall};
use pada::language::Language;
use pada::models::{Diagnostic, ErrorCategory, HintLevel, KnowledgePoint, RustKnowledgePoint};
use pada::notebook::{MistakeStatus, NotebookStore, report_fingerprints};
use pada::report::{CompileReportEntry, DiagnosticReport};
use pada::storage::DataStore;

fn sample_e0382_report() -> DiagnosticReport {
    let mut report = DiagnosticReport::new();
    report.add_compile(CompileReportEntry {
        diag: CompilerDiagnostic {
            language: Language::Rust,
            tool: "rustc".into(),
            severity: Severity::Error,
            code: Some("E0382".into()),
            message: "borrow of moved value: `s`".into(),
            location: Some(SourceLocation {
                file: "main.rs".into(),
                line: 4,
                column: 20,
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
        hint: Hint::new(HintLevel::Category, "这是一个编译错误"),
        references: vec![],
    });
    report
}

#[test]
fn notebook_captures_deduplicates_resolves_with_diff_and_exports_markdown() {
    let temp = tempfile::tempdir().unwrap();
    let nb_path = temp.path().join("notebook/entries.json");
    let before = "fn main() {\n    let s = String::from(\"hi\");\n    let t = s;\n    println!(\"{s}\");\n}\n";
    let after = "fn main() {\n    let s = String::from(\"hi\");\n    let t = &s;\n    println!(\"{s} {t}\");\n}\n";
    let report = sample_e0382_report();

    let mut store = NotebookStore::default();
    assert_eq!(
        store.capture_report(
            "sess-1",
            Language::Rust,
            "所有权练习",
            Some("problem.md"),
            Some("main.rs"),
            before,
            2,
            &report,
        ),
        1
    );
    // 重复遇到同一错误不新增重复条目，而是递增 occurrences
    assert_eq!(
        store.capture_report(
            "sess-1",
            Language::Rust,
            "所有权练习",
            Some("problem.md"),
            Some("main.rs"),
            before,
            3,
            &report,
        ),
        0
    );
    assert_eq!(store.entries.len(), 1);
    assert_eq!(store.entries[0].occurrences, 2);
    assert_eq!(store.entries[0].max_hint_level, 3);
    assert_eq!(store.entries[0].status, MistakeStatus::Open);

    // 模拟 /recheck 后修复成功（空报告）
    let empty = DiagnosticReport::new();
    let still_open = report_fingerprints(Language::Rust, "所有权练习", &empty);
    let resolved =
        store.mark_resolved_by_fingerprints("sess-1", "所有权练习", &still_open, after, 3);
    assert_eq!(resolved, 1);
    assert_eq!(store.entries[0].status, MistakeStatus::Resolved);
    let diff = store.entries[0].code_diff.as_deref().unwrap();
    assert!(diff.contains("-     let t = s;"), "{diff}");
    assert!(diff.contains("+     let t = &s;"), "{diff}");

    // 添加反思笔记并持久化
    let id = store.entries[0].id.clone();
    store
        .set_note(Some(&id), "下次传只读借用 &s 避免移走所有权")
        .unwrap();
    store.save(&nb_path).unwrap();

    let reloaded = NotebookStore::load(&nb_path).unwrap();
    assert_eq!(reloaded.entries.len(), 1);
    assert_eq!(reloaded.stats().resolved, 1);
    assert_eq!(reloaded.stats().open, 0);

    let md = reloaded.export_markdown(Some(Language::Rust), None);
    assert!(md.contains("# PADA 个人错题本"));
    assert!(md.contains("所有权练习"));
    assert!(md.contains("下次传只读借用"));
    assert!(md.contains("```diff"));
}

#[test]
fn notebook_backfills_from_saved_auto_sessions_idempotently() {
    let temp = tempfile::tempdir().unwrap();
    let data = DataStore::new(temp.path().to_path_buf());
    let mut session = Session::new("历史回填题目");
    session.set_context(SessionContext {
        problem: temp.path().join("p.md"),
        code: Some(temp.path().join("a.rs")),
        language: Some("rust".into()),
        hint: 3,
        ..Default::default()
    });
    session.add_step(
        StepBuilder::new(0)
            .tool_call(ToolCall::new(
                "diagnostic_report",
                "hint=3",
                "[编译错误] a.rs:2:5  E0382 (borrow of moved value)\n  知识点：所有权 / Move\n",
            ))
            .decision(AgentDecision::new("reporting", "done"))
            .build(),
    );
    data.save_auto_session(&session).unwrap();

    let mut nb = NotebookStore::default();
    let first = nb.backfill_from_sessions(&data).unwrap();
    assert_eq!(first, 1);
    assert_eq!(nb.entries[0].error_code.as_deref(), Some("E0382"));

    // 再次回填幂等，不产生重复条目
    let second = nb.backfill_from_sessions(&data).unwrap();
    assert_eq!(second, 0);
    assert_eq!(nb.entries.len(), 1);
}
