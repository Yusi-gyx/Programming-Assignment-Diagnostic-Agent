use pada::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use pada::config::effort::EffortPolicy;
use pada::models::HintLevel;
use pada::tools::compiler::CompileOutput;
use pada::tools::process::SandboxMode;
use pada::tools::runner::TestCase;
use std::path::PathBuf;

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/rust")
        .join(relative)
}

fn engine(path: &str) -> DiagnosticEngine {
    DiagnosticEngine::new(DiagnosisRequest {
        target: SubmissionTarget::SingleFile {
            language: pada::language::Language::Rust,
            path: fixture(path),
        },
        limits: ExecutionLimits {
            sandbox: SandboxMode::Off,
            compile_timeout_secs: 10,
            run_timeout_secs: 2,
            compile_memory_bytes: Some(4 * 1024 * 1024 * 1024),
            run_memory_bytes: Some(128 * 1024 * 1024),
            process_limit: Some(32),
            max_output_bytes: 64 * 1024,
        },
        toolchain: Default::default(),
    })
    .with_interactive(false)
}

#[test]
fn engine_owns_temporary_program_through_test_execution() {
    let engine = engine("runner/io_program.rs");
    let compiled = engine.compile(true).unwrap();
    assert!(compiled.output.success, "{}", compiled.output.stderr);
    let program = compiled.program.clone().unwrap();
    assert!(program.program.is_file());

    let execution = engine
        .run_tests(
            &compiled,
            &[TestCase::new("sum", "1\n2\n3\n", "6")],
            |_, _, _| {},
        )
        .unwrap();
    assert!(execution.results[0].passed);
    drop(compiled);
    assert!(!program.program.exists());
}

#[test]
fn engine_builds_compile_report_and_verifies_deterministically() {
    let engine = engine("ownership/e0382.rs");
    let compiled = engine.compile(false).unwrap();
    let analysis = engine.analyze_compile(&compiled.output).unwrap();
    let report = engine.build_compile_report(&analysis, HintLevel::Category);
    // 默认逐级隐藏模式下 Level 1 不提前泄露错误码，完整证据文本中保留 E0382
    assert!(report.to_text().contains("[编译错误]"));
    assert!(!report.to_text().contains("E0382"));
    assert!(report.to_full_text().contains("E0382"));

    let outcomes = engine
        .verify(
            &[],
            &compiled.output,
            None,
            EffortPolicy::for_mode(pada::config::effort::EffortMode::High),
            |_, _| {},
        )
        .unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].compile_consistent);
}

#[test]
fn abnormal_compiler_exit_is_not_reported_as_compile_success() {
    let engine = engine("valid/hello.rs");
    let error = engine
        .analyze_compile(&CompileOutput {
            success: false,
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
        })
        .unwrap_err();
    assert!(error.to_string().contains("编译工具异常退出"));
}
