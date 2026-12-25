//! C / C++ / Python 单文件与项目后端集成测试。
//!
//! 真实工具链测试先检测环境，不可用时显式跳过（eprintln 说明），
//! 不把“未安装”当成成功。

use pada::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use pada::language::Language;
use pada::models::HintLevel;
use pada::tools::native::detect_native_compiler;
use pada::tools::process::SandboxMode;
use pada::tools::runner::TestCase;
use std::path::PathBuf;

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn limits() -> ExecutionLimits {
    ExecutionLimits {
        sandbox: SandboxMode::Off,
        compile_timeout_secs: 120,
        run_timeout_secs: 10,
        compile_memory_bytes: Some(4 * 1024 * 1024 * 1024),
        run_memory_bytes: Some(256 * 1024 * 1024),
        process_limit: Some(64),
        max_output_bytes: 1024 * 1024,
    }
}

fn engine_for(language: Language, path: &str) -> DiagnosticEngine {
    let target = SubmissionTarget::detect(
        Some(PathBuf::from(path).as_path()),
        None,
        Some(language),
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
fn c_syntax_error_is_parsed_and_classified() {
    if detect_native_compiler(Language::C).is_none() {
        eprintln!("跳过：需要 clang 或 gcc");
        return;
    }
    let engine = engine_for(Language::C, "tests/fixtures/c/syntax/missing_semicolon.c");
    let compiled = engine.compile(false).unwrap();
    assert!(!compiled.output.success);
    let analysis = engine.analyze_compile(&compiled.output).unwrap();
    let diagnostic = &analysis.diagnostics[0];
    assert_eq!(diagnostic.language, Language::C);
    assert_eq!(
        diagnostic.severity,
        pada::analysis::error_parser::Severity::Error
    );
    assert!(
        diagnostic.message.contains("expected") && diagnostic.message.contains("before"),
        "{}",
        diagnostic.message
    );
    let location = diagnostic.location.as_ref().unwrap();
    assert_eq!(location.line, 4);
    let classified = &analysis.classified[0];
    assert!(
        classified
            .knowledge_points
            .iter()
            .all(|point| point.language() == Language::C)
    );
    let report = engine.build_compile_report(&analysis, HintLevel::Concept);
    assert!(report.to_text().contains("知识点"));
}

#[test]
fn c_pointer_problem_is_detected() {
    let Some(compiler) = detect_native_compiler(Language::C) else {
        eprintln!("跳过：需要 clang 或 gcc");
        return;
    };
    // GCC 只给出警告（-fsyntax-only 退出码为 0），Clang 会给 error；
    // 断言改为解析出的诊断中包含指针相关知识点。
    let _ = compiler;
    let engine = engine_for(Language::C, "tests/fixtures/c/pointers/wrong_deref.c");
    let compiled = engine.compile(false).unwrap();
    let points = if compiled.output.success {
        // GCC 语法检查下这是 warning；引擎按 error 解析路径只保留 error 诊断，
        // 因此直接用后端解析 warning 并做分类。
        let backend = pada::languages::backend_for(engine.request(), false).unwrap();
        backend
            .parse_diagnostics(&compiled.output)
            .iter()
            .map(|diagnostic| backend.classify(diagnostic))
            .flat_map(|diagnostic| diagnostic.knowledge_points)
            .collect::<Vec<_>>()
    } else {
        let analysis = engine.analyze_compile(&compiled.output).unwrap();
        analysis
            .classified
            .iter()
            .flat_map(|diagnostic| diagnostic.knowledge_points.clone())
            .collect::<Vec<_>>()
    };
    assert!(
        points.iter().any(|point| matches!(
            point,
            pada::models::KnowledgePoint::C(pada::models::CKnowledgePoint::Pointers)
        )),
        "pointer 问题应映射到 C::Pointers: {points:?}"
    );
}

#[test]
fn c_program_runs_external_tests() {
    if detect_native_compiler(Language::C).is_none() {
        eprintln!("跳过：需要 clang 或 gcc");
        return;
    }
    let engine = engine_for(Language::C, "tests/fixtures/c/runnable/sum.c");
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success, "{}", compiled.output.stderr);
    let execution = engine
        .run_tests(
            &compiled,
            &[
                TestCase::new("sum", "1\n2\n3\n", "6"),
                TestCase::new("empty", "", "0"),
            ],
            |_, _, _| {},
        )
        .unwrap();
    assert_eq!(execution.results.len(), 2);
    assert!(
        execution.results.iter().all(|result| result.passed),
        "{:?}",
        execution.results
    );
}

#[test]
fn cpp_syntax_error_is_parsed() {
    if detect_native_compiler(Language::Cpp).is_none() {
        eprintln!("跳过：需要 clang++ 或 g++");
        return;
    }
    let engine = engine_for(
        Language::Cpp,
        "tests/fixtures/cpp/syntax/missing_semicolon.cpp",
    );
    let compiled = engine.compile(false).unwrap();
    assert!(!compiled.output.success);
    let analysis = engine.analyze_compile(&compiled.output).unwrap();
    let diagnostic = &analysis.diagnostics[0];
    assert_eq!(diagnostic.language, Language::Cpp);
    assert!(
        diagnostic.message.contains("expected") && diagnostic.message.contains("before"),
        "{}",
        diagnostic.message
    );
    assert!(analysis.classified.iter().all(|diagnostic| {
        diagnostic
            .knowledge_points
            .iter()
            .all(|point| point.language() == Language::Cpp)
    }));
}

#[test]
fn cpp_template_error_is_detected() {
    if detect_native_compiler(Language::Cpp).is_none() {
        eprintln!("跳过：需要 clang++ 或 g++");
        return;
    }
    let engine = engine_for(
        Language::Cpp,
        "tests/fixtures/cpp/templates/template_error.cpp",
    );
    let compiled = engine.compile(false).unwrap();
    assert!(!compiled.output.success);
    let analysis = engine.analyze_compile(&compiled.output).unwrap();
    let points = analysis
        .classified
        .iter()
        .flat_map(|diagnostic| diagnostic.knowledge_points.clone())
        .collect::<Vec<_>>();
    assert!(
        points.iter().all(|point| point.language() == Language::Cpp)
            && points.iter().any(|point| point.language() == Language::Cpp
                && !matches!(
                    point,
                    pada::models::KnowledgePoint::Cpp(pada::models::CppKnowledgePoint::Syntax)
                )),
        "C++ 诊断应映射到 Cpp 命名空间知识点: {points:?}"
    );
}

#[test]
fn cpp_program_runs_external_tests() {
    if detect_native_compiler(Language::Cpp).is_none() {
        eprintln!("跳过：需要 clang++ 或 g++");
        return;
    }
    let engine = engine_for(Language::Cpp, "tests/fixtures/cpp/runnable/echo_sum.cpp");
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success, "{}", compiled.output.stderr);
    let execution = engine
        .run_tests(
            &compiled,
            &[TestCase::new("sum", "1\n2\n3\n", "6")],
            |_, _, _| {},
        )
        .unwrap();
    assert!(execution.results[0].passed, "{:?}", execution.results);
}

#[test]
fn cmake_cpp_project_builds_selected_target() {
    if !tool_available("cmake") || detect_native_compiler(Language::Cpp).is_none() {
        eprintln!("跳过：需要 cmake 与 C++ 编译器");
        return;
    }
    let target = SubmissionTarget::detect(
        None,
        Some(&fixture("tests/fixtures/cpp/cmake/hello")),
        Some(Language::Cpp),
        None,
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
    assert!(compiled.output.success, "{}", compiled.output.stderr);
    let execution = engine
        .run_tests(
            &compiled,
            &[TestCase::new("hello", "", "hello")],
            |_, _, _| {},
        )
        .unwrap();
    assert!(execution.results[0].passed, "{:?}", execution.results);
}

fn tool_available(tool: &str) -> bool {
    std::process::Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[test]
fn c_ubsan_captures_out_of_bounds_with_line_snippet_and_progressive_hiding() {
    if detect_native_compiler(Language::C).is_none() {
        eprintln!("跳过：需要 clang 或 gcc");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("oob.c");
    std::fs::write(
        &src,
        "#include <stdio.h>\nint main(void) {\n    int a[3] = {1, 2, 3};\n    int i = 5;\n    printf(\"%d\\n\", a[i]);\n    return 0;\n}\n",
    )
    .unwrap();
    let target = SubmissionTarget::detect(Some(&src), None, Some(Language::C), None, None).unwrap();
    let engine = DiagnosticEngine::try_new(DiagnosisRequest {
        target,
        limits: limits(),
        toolchain: Default::default(),
    })
    .unwrap();
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success, "{}", compiled.output.stderr);
    let execution = engine
        .run_tests(&compiled, &[TestCase::new("oob", "", "0")], |_, _, _| {})
        .unwrap();
    let result = &execution.results[0];
    assert!(!result.passed);
    let err = result
        .runtime_error
        .as_deref()
        .expect("UBSan should report runtime error");
    assert!(err.contains("runtime error"), "{err}");

    let classified =
        pada::analysis::classifier::classify_test_result_for_language(result, Language::C);
    assert!(
        classified
            .knowledge_points
            .contains(&pada::models::KnowledgePoint::C(
                pada::models::CKnowledgePoint::Arrays,
            )),
        "{:?}",
        classified.knowledge_points
    );

    let build = |level| {
        let mut r = pada::report::DiagnosticReport::new().with_language(Language::C);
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
    assert!(!l1.contains("oob.c") && !l1.contains("index-out-of-bounds"));
    assert!(l2.contains("oob.c:5") && l2.contains("printf") && !l2.contains("index-out-of-bounds"));
    assert!(l3.contains("异常类型：index-out-of-bounds") && l3.contains("数组 / Arrays"));
}
