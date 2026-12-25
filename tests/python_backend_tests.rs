//! Python 后端集成测试：语法检查、运行、外部用例与可选 pytest。

use pada::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use pada::language::Language;
use pada::models::HintLevel;
use pada::tools::process::SandboxMode;
use pada::tools::python::detect_python_interpreter;
use pada::tools::runner::TestCase;
use std::path::Path;

fn limits() -> ExecutionLimits {
    ExecutionLimits {
        sandbox: SandboxMode::Off,
        compile_timeout_secs: 60,
        run_timeout_secs: 10,
        compile_memory_bytes: Some(4 * 1024 * 1024 * 1024),
        run_memory_bytes: Some(256 * 1024 * 1024),
        process_limit: Some(64),
        max_output_bytes: 1024 * 1024,
    }
}

fn python_available() -> bool {
    detect_python_interpreter().is_some()
}

#[test]
fn python_syntax_error_is_parsed_and_classified() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let engine = engine_for("tests/fixtures/python/syntax/unclosed_paren.py");
    let compiled = engine.compile(false).unwrap();
    assert!(!compiled.output.success);
    let analysis = engine.analyze_compile(&compiled.output).unwrap();
    let diagnostic = &analysis.diagnostics[0];
    assert_eq!(diagnostic.language, Language::Python);
    assert!(
        diagnostic.message.starts_with("SyntaxError"),
        "{}",
        diagnostic.message
    );
    let location = diagnostic.location.as_ref().unwrap();
    assert_eq!(location.line, 2);
    assert!(analysis.classified.iter().all(|diagnostic| {
        diagnostic
            .knowledge_points
            .iter()
            .all(|point| point.language() == Language::Python)
    }));
    let report = engine.build_compile_report(&analysis, HintLevel::Concept);
    assert!(report.to_text().contains("语法"));
}

#[test]
fn python_indentation_error_is_parsed() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let engine = engine_for("tests/fixtures/python/indentation/bad_indent.py");
    let compiled = engine.compile(false).unwrap();
    assert!(!compiled.output.success);
    let analysis = engine.analyze_compile(&compiled.output).unwrap();
    let diagnostic = &analysis.diagnostics[0];
    assert!(
        diagnostic.message.starts_with("IndentationError"),
        "{}",
        diagnostic.message
    );
    assert!(
        analysis.classified[0]
            .knowledge_points
            .iter()
            .any(|point| format!("{point:?}").contains("Indentation"))
    );
}

#[test]
fn python_program_runs_external_tests() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let engine = engine_for("tests/fixtures/python/project/simple_main.py");
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success, "{}", compiled.output.stderr);
    let execution = engine
        .run_tests(
            &compiled,
            &[
                TestCase::new("sum", "1\n2\n3\n", "6"),
                TestCase::new("negatives", "-1\n-2\n", "-3"),
            ],
            |_, _, _| {},
        )
        .unwrap();
    assert!(
        execution.results.iter().all(|result| result.passed),
        "{:?}",
        execution.results
    );
}

#[test]
fn python_runtime_exception_becomes_diagnostic_evidence() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let engine = engine_for("tests/fixtures/python/runtime/div_zero.py");
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success);
    let execution = engine
        .run_tests(
            &compiled,
            &[TestCase::new("div", "", "anything")],
            |_, _, _| {},
        )
        .unwrap();
    let result = &execution.results[0];
    assert!(!result.passed);
    let error = result.runtime_error.as_deref().expect("应记录运行错误");
    assert!(error.contains("ZeroDivisionError"), "{error}");
}

#[test]
fn python_project_with_entry_runs_and_detects_output_mismatch() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let target = SubmissionTarget::detect(
        None,
        Some(Path::new("tests/fixtures/python/project/pytest_project")),
        Some(Language::Python),
        Some(Path::new("main.py")),
        None,
    )
    .unwrap();
    let engine = DiagnosticEngine::try_new(DiagnosisRequest {
        target,
        limits: limits(),
        toolchain: Default::default(),
    })
    .unwrap();
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success);
    let execution = engine
        .run_tests(&compiled, &[TestCase::new("main", "", "99")], |_, _, _| {})
        .unwrap();
    let result = &execution.results[0];
    assert!(!result.passed, "期望输出 99，实际 3，应判失败");
    assert_eq!(result.actual_output.trim(), "3");
}

#[test]
fn python_project_pytest_native_tests() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let interpreter = detect_python_interpreter().unwrap();
    let pytest = std::process::Command::new(&interpreter)
        .arg("-m")
        .arg("pytest")
        .arg("--version")
        .output();
    if !pytest.is_ok_and(|output| output.status.success()) {
        eprintln!("跳过：当前 Python 环境没有 pytest（清晰提示路径已由单元测试覆盖）");
        return;
    }
    let target = SubmissionTarget::detect(
        None,
        Some(Path::new("tests/fixtures/python/project/pytest_project")),
        Some(Language::Python),
        Some(Path::new("main.py")),
        None,
    )
    .unwrap();
    let engine = DiagnosticEngine::try_new(DiagnosisRequest {
        target,
        limits: limits(),
        toolchain: Default::default(),
    })
    .unwrap();
    let native = engine.request().toolchain.clone();
    // 通过后端直接获取原生测试
    let backend = pada::languages::backend_for(engine.request(), false).unwrap();
    let _ = native;
    if let Some(results) = backend.native_tests().unwrap() {
        assert!(
            results
                .iter()
                .any(|result| result.name.starts_with("pytest::")),
            "{results:?}"
        );
        assert!(results.iter().all(|result| result.passed), "{results:?}");
    }
}

fn engine_for(path: &str) -> DiagnosticEngine {
    let target = SubmissionTarget::detect(
        Some(Path::new(path)),
        None,
        Some(Language::Python),
        None,
        None,
    )
    .unwrap();
    DiagnosticEngine::try_new(DiagnosisRequest {
        target,
        limits: limits(),
        toolchain: Default::default(),
    })
    .unwrap()
}

#[test]
fn python_runtime_traceback_reveals_location_at_l2_and_exception_at_l3() {
    if !python_available() {
        eprintln!("跳过：需要 python3");
        return;
    }
    let engine = engine_for("tests/fixtures/python/runtime/div_zero.py");
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success);
    let execution = engine
        .run_tests(&compiled, &[TestCase::new("zero", "", "0")], |_, _, _| {})
        .unwrap();
    let result = &execution.results[0];
    assert!(!result.passed);
    let classified =
        pada::analysis::classifier::classify_test_result_for_language(result, Language::Python);
    assert!(
        classified
            .knowledge_points
            .contains(&pada::models::KnowledgePoint::Python(
                pada::models::PythonKnowledgePoint::Exceptions
            )),
        "{:?}",
        classified.knowledge_points
    );

    let build = |level| {
        let mut r = pada::report::DiagnosticReport::new().with_language(Language::Python);
        r.add_test(pada::report::TestReportEntry {
            result: result.clone(),
            classified: classified.clone(),
            hint: pada::analysis::hint::generate_test_result_hint(result, &classified, level),
            references: vec![],
        });
        r.to_text()
    };
    let l1 = build(pada::models::HintLevel::Category);
    let l2 = build(pada::models::HintLevel::Location);
    let l3 = build(pada::models::HintLevel::Concept);
    assert!(!l1.contains("div_zero.py") && !l1.contains("ZeroDivisionError"));
    assert!(
        l2.contains("div_zero.py:") && l2.contains("代码：") && !l2.contains("ZeroDivisionError")
    );
    assert!(l3.contains("异常类型：ZeroDivisionError") && l3.contains("异常 / Exceptions"));
}
