//! 语言识别与歧义拒绝测试。

use pada::agent::workflow::SubmissionTarget;
use pada::language::{Language, detect_single_file_language};
use std::path::{Path, PathBuf};

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

#[test]
fn detects_single_file_languages() {
    let cases = [
        ("tests/fixtures/rust/ownership/e0382.rs", Language::Rust),
        ("tests/fixtures/c/runnable/sum.c", Language::C),
        ("tests/fixtures/cpp/runnable/echo_sum.cpp", Language::Cpp),
        (
            "tests/fixtures/python/syntax/unclosed_paren.py",
            Language::Python,
        ),
    ];
    for (path, language) in cases {
        assert_eq!(detect_single_file_language(Path::new(path)), Some(language));
    }
}

#[test]
fn detect_rejects_unknown_extension_without_language() {
    let error = SubmissionTarget::detect(Some(Path::new("submit.txt")), None, None, None, None)
        .unwrap_err();
    assert!(error.to_string().contains("--language"));
}

#[test]
fn detect_accepts_explicit_language_for_unknown_extension() {
    let target = SubmissionTarget::detect(
        Some(Path::new("submit.txt")),
        None,
        Some(Language::Python),
        None,
        None,
    )
    .unwrap();
    assert!(matches!(
        target,
        SubmissionTarget::SingleFile {
            language: Language::Python,
            ..
        }
    ));
}

#[test]
fn detect_rejects_language_extension_mismatch() {
    let error = SubmissionTarget::detect(
        Some(Path::new("main.rs")),
        None,
        Some(Language::Python),
        None,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("不一致"));
}

#[test]
fn detect_cargo_project() {
    let target = SubmissionTarget::detect(
        None,
        Some(&fixture("tests/fixtures/rust/cargo/runnable_project")),
        None,
        None,
        None,
    )
    .unwrap();
    assert!(matches!(target, SubmissionTarget::CargoProject { .. }));
    assert_eq!(target.language(), Language::Rust);
}

#[test]
fn detect_cmake_requires_explicit_c_or_cpp() {
    let error = SubmissionTarget::detect(
        None,
        Some(&fixture("tests/fixtures/c/cmake/multi_target")),
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("--language"));

    let target = SubmissionTarget::detect(
        None,
        Some(&fixture("tests/fixtures/c/cmake/multi_target")),
        Some(Language::C),
        None,
        None,
    )
    .unwrap();
    assert!(matches!(target, SubmissionTarget::CMakeProject { .. }));

    let rejected = SubmissionTarget::detect(
        None,
        Some(&fixture("tests/fixtures/c/cmake/multi_target")),
        Some(Language::Rust),
        None,
        None,
    )
    .unwrap_err();
    assert!(rejected.to_string().contains("只支持 C 或 C++"));
}

#[test]
fn detect_python_project_requires_entry() {
    let root = fixture("tests/fixtures/python/project/pytest_project");
    let error = SubmissionTarget::detect(None, Some(&root), None, None, None).unwrap_err();
    assert!(error.to_string().contains("--entry"));

    let target = SubmissionTarget::detect(
        None,
        Some(&root),
        Some(Language::Python),
        Some(Path::new("main.py")),
        None,
    )
    .unwrap();
    let SubmissionTarget::PythonProject { entry, .. } = target else {
        panic!("expected python project");
    };
    assert!(entry.is_file());

    let missing = SubmissionTarget::detect(
        None,
        Some(&root),
        Some(Language::Python),
        Some(Path::new("nope.py")),
        None,
    )
    .unwrap_err();
    assert!(missing.to_string().contains("nope.py"));
}

#[test]
fn detect_cmake_multi_target_ambiguity_is_reported_at_build() {
    use pada::agent::workflow::{DiagnosisRequest, DiagnosticEngine, ExecutionLimits};
    use pada::tools::process::SandboxMode;
    // 只在安装了 cmake 的环境执行真实构建
    if !tool_available("cmake") || !tool_available("clang") && !tool_available("gcc") {
        eprintln!("跳过：需要 cmake 与 C 编译器");
        return;
    }
    let request = DiagnosisRequest {
        target: SubmissionTarget::detect(
            None,
            Some(&fixture("tests/fixtures/c/cmake/multi_target")),
            Some(Language::C),
            None,
            None,
        )
        .unwrap(),
        limits: ExecutionLimits {
            sandbox: SandboxMode::Off,
            compile_timeout_secs: 120,
            run_timeout_secs: 10,
            compile_memory_bytes: Some(4 * 1024 * 1024 * 1024),
            run_memory_bytes: Some(256 * 1024 * 1024),
            process_limit: Some(64),
            max_output_bytes: 1024 * 1024,
        },
        toolchain: Default::default(),
    };
    let engine = DiagnosticEngine::try_new(request).unwrap();
    let error = engine.compile(true).err().expect("多目标必须报歧义");
    assert!(
        error.to_string().contains("多个可执行目标"),
        "unexpected: {error}"
    );

    let selected = engine
        .compile_with_target("alpha", true)
        .expect("显式选择目标应成功");
    assert!(selected.output.success, "{}", selected.output.stderr);
}

fn tool_available(tool: &str) -> bool {
    std::process::Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// 显式目标选择的辅助方法测试钩子（见 workflow 实现）。
#[test]
fn knowledge_points_are_language_namespaced() {
    use pada::models::KnowledgePoint;
    let rust = KnowledgePoint::from_label("Ownership").unwrap();
    assert_eq!(rust.language(), Language::Rust);
    let c = KnowledgePoint::from_label("C:Pointers").unwrap();
    assert_eq!(c.language(), Language::C);
    let cpp = KnowledgePoint::from_label("Cpp:Templates").unwrap();
    assert_eq!(cpp.language(), Language::Cpp);
    let python = KnowledgePoint::from_label("Python:Indentation").unwrap();
    assert_eq!(python.language(), Language::Python);
    assert!(KnowledgePoint::from_label("Java:Anything").is_none());
}
