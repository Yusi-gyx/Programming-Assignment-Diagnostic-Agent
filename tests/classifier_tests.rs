//! 错误分类与知识点映射测试
//!
//! 可单独运行：
//!
//! ```bash
//! cargo test --test classifier_tests
//! ```

use pada::analysis::classifier::{
    classify_compile_diagnostic, classify_compile_diagnostics, classify_test_failure,
    classify_test_result, code_to_knowledge_point,
};
use pada::analysis::error_parser::{
    CompilerDiagnostic, DiagnosticChild, DiagnosticSpan, Severity, parse_diagnostics,
};
use pada::models::{ErrorCategory, KnowledgePoint, RustKnowledgePoint, TestResult};
use pada::tools::compiler::CompilerTool;
use std::path::PathBuf;

fn fixture(relative: &str) -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/rust");
    p.push(relative);
    p
}

/// 构造一条编译诊断用于测试
fn make_diag(code: Option<&str>, severity: Severity) -> CompilerDiagnostic {
    CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity,
        code: code.map(String::from),
        message: "test message".into(),
        location: None,
        notes: vec![],
        spans: vec![],
        children: vec![],
    }
}

// ============================================================
// code_to_knowledge_point 单元测试
// ============================================================

#[test]
fn test_code_to_knowledge_ownership() {
    assert_eq!(
        code_to_knowledge_point("E0382"),
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Ownership))
    );
}

#[test]
fn test_code_to_knowledge_borrowing() {
    assert_eq!(
        code_to_knowledge_point("E0499"),
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Borrowing))
    );
    assert_eq!(
        code_to_knowledge_point("E0502"),
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Borrowing))
    );
}

#[test]
fn test_code_to_knowledge_lifetime() {
    assert_eq!(
        code_to_knowledge_point("E0106"),
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Lifetime))
    );
    assert_eq!(
        code_to_knowledge_point("E0597"),
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Lifetime))
    );
}

#[test]
fn test_code_to_knowledge_trait() {
    assert_eq!(
        code_to_knowledge_point("E0277"),
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Trait))
    );
}

#[test]
fn test_code_to_knowledge_unknown() {
    assert!(code_to_knowledge_point("E9999").is_none());
    assert!(code_to_knowledge_point("E0000").is_none());
}

#[test]
fn common_rustc_codes_have_deterministic_mappings() {
    for (code, expected) in [
        (
            "E0054",
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
        ),
        (
            "E0384",
            KnowledgePoint::Rust(RustKnowledgePoint::Mutability),
        ),
        (
            "E0063",
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
        ),
        (
            "E0308",
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
        ),
        (
            "E0618",
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
        ),
        (
            "E0255",
            KnowledgePoint::Rust(RustKnowledgePoint::NameResolution),
        ),
        (
            "E0425",
            KnowledgePoint::Rust(RustKnowledgePoint::NameResolution),
        ),
        (
            "E0761",
            KnowledgePoint::Rust(RustKnowledgePoint::NameResolution),
        ),
        ("E0053", KnowledgePoint::Rust(RustKnowledgePoint::Trait)),
        ("E0599", KnowledgePoint::Rust(RustKnowledgePoint::Trait)),
        (
            "E0004",
            KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching),
        ),
        (
            "E0027",
            KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching),
        ),
        ("E0107", KnowledgePoint::Rust(RustKnowledgePoint::Generic)),
        ("E0747", KnowledgePoint::Rust(RustKnowledgePoint::Generic)),
        ("E0521", KnowledgePoint::Rust(RustKnowledgePoint::Lifetime)),
        ("E0621", KnowledgePoint::Rust(RustKnowledgePoint::Lifetime)),
        ("E0716", KnowledgePoint::Rust(RustKnowledgePoint::Lifetime)),
        ("E0503", KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)),
        ("E0596", KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)),
        ("E0509", KnowledgePoint::Rust(RustKnowledgePoint::Ownership)),
        ("E0762", KnowledgePoint::Rust(RustKnowledgePoint::Syntax)),
    ] {
        assert_eq!(code_to_knowledge_point(code), Some(expected), "{code}");
    }
}

#[test]
fn option_related_knowledge_uses_span_labels_and_child_messages() {
    let mut diag = make_diag(Some("E0308"), Severity::Error);
    diag.message = "mismatched types".into();
    diag.spans.push(DiagnosticSpan {
        file: "src/main.rs".into(),
        line_start: 3,
        line_end: 3,
        column_start: 1,
        column_end: 5,
        is_primary: true,
        label: Some("expected `i32`, found enum `Option<_>`".into()),
        text: vec![],
        suggested_replacement: None,
        suggestion_applicability: None,
    });
    let classified = classify_compile_diagnostic(&diag);
    assert_eq!(
        classified.knowledge_points,
        vec![
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
            KnowledgePoint::Rust(RustKnowledgePoint::Option)
        ]
    );

    diag.spans.clear();
    diag.children.push(DiagnosticChild {
        level: "note".into(),
        message: "expected `Result<i32, E>`".into(),
        spans: vec![],
    });
    let classified = classify_compile_diagnostic(&diag);
    assert_eq!(
        classified.knowledge_points,
        vec![
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
            KnowledgePoint::Rust(RustKnowledgePoint::Result)
        ]
    );
}

// ============================================================
// classify_compile_diagnostic 单元测试
// ============================================================

#[test]
fn test_classify_with_known_code() {
    // E0382 → Ownership，高置信度
    let diag = make_diag(Some("E0382"), Severity::Error);
    let result = classify_compile_diagnostic(&diag);
    assert_eq!(result.category, ErrorCategory::CompileError);
    assert_eq!(
        result.knowledge_points,
        vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)]
    );
    assert!(
        result.confidence >= 0.9,
        "已知映射应高置信度，实际: {}",
        result.confidence
    );
}

#[test]
fn test_classify_with_unknown_code() {
    // 未知错误码 → 空知识点，中置信度
    let diag = make_diag(Some("E9999"), Severity::Error);
    let result = classify_compile_diagnostic(&diag);
    assert_eq!(result.category, ErrorCategory::CompileError);
    assert!(result.knowledge_points.is_empty());
    assert!(
        result.confidence < 0.9 && result.confidence > 0.0,
        "未知错误码应中置信度，实际: {}",
        result.confidence
    );
}

#[test]
fn test_classify_without_code() {
    // 无错误码 → 空知识点，低置信度
    let diag = make_diag(None, Severity::Error);
    let result = classify_compile_diagnostic(&diag);
    assert_eq!(result.category, ErrorCategory::CompileError);
    assert!(result.knowledge_points.is_empty());
    assert!(
        result.confidence <= 0.5,
        "无错误码应低置信度，实际: {}",
        result.confidence
    );
}

#[test]
fn test_classify_confidence_ordering() {
    // 置信度排序：已知码 > 未知码 > 无码
    let known = classify_compile_diagnostic(&make_diag(Some("E0382"), Severity::Error));
    let unknown = classify_compile_diagnostic(&make_diag(Some("E9999"), Severity::Error));
    let none = classify_compile_diagnostic(&make_diag(None, Severity::Error));
    assert!(known.confidence > unknown.confidence);
    assert!(unknown.confidence > none.confidence);
}

#[test]
fn no_code_messages_use_specific_rules_without_treating_every_expected_as_syntax() {
    for (message, expected) in [
        (
            "this file contains an unclosed delimiter",
            Some(KnowledgePoint::Rust(RustKnowledgePoint::Syntax)),
        ),
        (
            "cannot find value `answer` in this scope",
            Some(KnowledgePoint::Rust(RustKnowledgePoint::NameResolution)),
        ),
        (
            "cannot borrow `items` as mutable",
            Some(KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)),
        ),
        (
            "non-exhaustive patterns: `None` not covered",
            Some(KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching)),
        ),
        ("expected i32, found String", None),
    ] {
        let mut diag = make_diag(None, Severity::Error);
        diag.message = message.into();
        let result = classify_compile_diagnostic(&diag);
        assert_eq!(
            result.knowledge_points.first().copied(),
            expected,
            "{message}"
        );
    }
}

#[test]
fn method_diagnostics_can_add_container_specific_knowledge() {
    let diag = CompilerDiagnostic {
        language: pada::language::Language::Rust,
        tool: "rustc".to_owned(),
        severity: Severity::Error,
        code: Some("E0599".into()),
        message: "no method named `map` found for struct `Vec<i32>`; Vec is not an iterator".into(),
        location: None,
        notes: vec![],
        spans: vec![],
        children: vec![],
    };
    let result = classify_compile_diagnostic(&diag);
    assert_eq!(
        result.knowledge_points,
        vec![
            KnowledgePoint::Rust(RustKnowledgePoint::Trait),
            KnowledgePoint::Rust(RustKnowledgePoint::Iterator)
        ]
    );
}

// ============================================================
// classify_compile_diagnostics 批量测试
// ============================================================

#[test]
fn test_classify_batch_filters_warnings() {
    // 批量分类应只处理 error，跳过 warning
    let diags = vec![
        make_diag(Some("E0382"), Severity::Error),
        make_diag(None, Severity::Warning), // 应被跳过
        make_diag(Some("E0499"), Severity::Error),
    ];
    let results = classify_compile_diagnostics(&diags);
    assert_eq!(results.len(), 2, "应只分类 2 条 error（跳过 warning）");
    assert_eq!(
        results[0].knowledge_points,
        vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)]
    );
    assert_eq!(
        results[1].knowledge_points,
        vec![KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)]
    );
}

#[test]
fn test_classify_batch_empty() {
    assert!(classify_compile_diagnostics(&[]).is_empty());
}

// ============================================================
// classify_test_failure 测试
// ============================================================

#[test]
fn test_classify_test_failure() {
    let result = classify_test_failure("case_1", "9", "6");
    assert_eq!(result.category, ErrorCategory::LogicError);
    assert!(
        result.knowledge_points.is_empty(),
        "测试失败的知识点应由 LLM 后续补充"
    );
}

#[test]
fn test_classify_runtime_failure_as_logic_error_from_execution_metadata() {
    let result = classify_test_result(&TestResult {
        name: "panic".into(),
        passed: false,
        actual_output: "partial".into(),
        expected_output: "done".into(),
        runtime_error: Some("thread 'main' panicked".into()),
    });
    assert_eq!(result.category, ErrorCategory::LogicError);
    assert_eq!(
        result.knowledge_points,
        vec![KnowledgePoint::Rust(RustKnowledgePoint::ErrorHandling)]
    );
}

#[test]
fn old_error_categories_deserialize_as_logic_error() {
    for old in ["RuntimeError", "BoundaryCondition", "AlgorithmError"] {
        let category: ErrorCategory = serde_json::from_str(&format!("\"{old}\"")).unwrap();
        assert_eq!(category, ErrorCategory::LogicError, "{old}");
    }
    assert_eq!(
        serde_json::to_string(&ErrorCategory::LogicError).unwrap(),
        "\"LogicError\""
    );
}

// ============================================================
// 集成测试：编译 → 解析 → 分类
// ============================================================

#[test]
fn test_classify_real_e0382() {
    let compiler = CompilerTool::new();
    let output = compiler
        .compile_file(&fixture("ownership/e0382.rs"), None)
        .unwrap();
    let parsed = parse_diagnostics(&output.stderr);
    let diagnostics = classify_compile_diagnostics(&parsed);

    // 应至少有一条 Ownership 诊断
    let ownership = diagnostics.iter().find(|d| {
        d.knowledge_points
            .contains(&KnowledgePoint::Rust(RustKnowledgePoint::Ownership))
    });
    assert!(ownership.is_some(), "E0382 应映射到 Ownership");
    assert_eq!(ownership.unwrap().category, ErrorCategory::CompileError);
}

#[test]
fn test_classify_real_e0499() {
    let compiler = CompilerTool::new();
    let output = compiler
        .compile_file(&fixture("borrowing/e0499.rs"), None)
        .unwrap();
    let parsed = parse_diagnostics(&output.stderr);
    let diagnostics = classify_compile_diagnostics(&parsed);

    let borrowing = diagnostics.iter().find(|d| {
        d.knowledge_points
            .contains(&KnowledgePoint::Rust(RustKnowledgePoint::Borrowing))
    });
    assert!(borrowing.is_some(), "E0499 应映射到 Borrowing");
}

#[test]
fn real_fixtures_cover_common_compile_categories_and_no_code_syntax() {
    for (path, code, point) in [
        (
            "option/e0308.rs",
            Some("E0308"),
            KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem),
        ),
        (
            "iterator/e0599.rs",
            Some("E0599"),
            KnowledgePoint::Rust(RustKnowledgePoint::Trait),
        ),
        (
            "pattern/e0004.rs",
            Some("E0004"),
            KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching),
        ),
        (
            "name_resolution/e0425.rs",
            Some("E0425"),
            KnowledgePoint::Rust(RustKnowledgePoint::NameResolution),
        ),
        (
            "syntax/unclosed_delimiter.rs",
            None,
            KnowledgePoint::Rust(RustKnowledgePoint::Syntax),
        ),
    ] {
        let output = CompilerTool::new()
            .compile_file(&fixture(path), None)
            .unwrap();
        assert!(!output.success, "{path} 应编译失败");
        let parsed = parse_diagnostics(&output.stderr);
        let diagnostic = parsed
            .iter()
            .find(|diagnostic| diagnostic.code.as_deref() == code)
            .unwrap_or_else(|| panic!("{path} 未解析出预期错误码 {code:?}: {}", output.stderr));
        let classified = classify_compile_diagnostic(diagnostic);
        assert!(
            classified.knowledge_points.contains(&point),
            "{path}: {classified:?}"
        );
    }
}
