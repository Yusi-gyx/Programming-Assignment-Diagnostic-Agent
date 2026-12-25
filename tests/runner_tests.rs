//! Runner / TestRunner 测试
//!
//! 验证程序运行与测试用例判定。
//! 可单独运行：
//!
//! ```bash
//! cargo test --test runner_tests
//! ```

use pada::agent::workflow::ProgramInvocation;
use pada::tools::compiler::CompilerTool;
use pada::tools::process::SandboxMode;
use pada::tools::runner::{Runner, TestCase, TestRunner};
use std::path::PathBuf;

fn fixture(relative: &str) -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/rust");
    p.push(relative);
    p
}

/// 编译 io_program 到临时文件，返回其二进制路径。
///
/// 不同测试使用不同 `tag`，避免并行测试时输出路径冲突。
fn compile_io_program(tag: &str) -> PathBuf {
    let compiler = CompilerTool::new();
    let out = std::env::temp_dir().join(format!(
        "pada_test_io_{}{}",
        tag,
        std::env::consts::EXE_SUFFIX
    ));
    compiler
        .compile_file(&fixture("runner/io_program.rs"), Some(&out))
        .expect("编译 io_program 失败，请先实现 CompilerTool::compile_file");
    out
}

fn compile_program(fixture_path: &str, tag: &str) -> PathBuf {
    let compiler = CompilerTool::new();
    let out = std::env::temp_dir().join(format!("pada_test_{tag}{}", std::env::consts::EXE_SUFFIX));
    compiler
        .compile_file(&fixture(fixture_path), Some(&out))
        .expect("编译运行器 fixture 失败");
    out
}

#[test]
fn test_run_program_with_input() {
    let program = compile_io_program("basic");
    let runner = Runner::new();

    // 1 + 2 + 3 = 6
    let output = runner
        .run(&program, "1\n2\n3\n\n")
        .expect("运行程序不应返回 IO 错误");

    assert!(output.success, "程序应正常退出");
    assert_eq!(output.stdout.trim(), "6");
}

#[test]
fn test_run_program_empty_input() {
    let program = compile_io_program("empty");
    let runner = Runner::new();

    // 空输入 -> sum = 0
    let output = runner.run(&program, "").unwrap();
    assert!(output.success);
    assert_eq!(output.stdout.trim(), "0");
}

#[test]
fn runner_caps_output_without_blocking_the_child() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("large_output.rs");
    let program = temp
        .path()
        .join(format!("large_output{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(
        &source,
        "fn main() { for _ in 0..10_000 { print!(\"x\"); } }",
    )
    .unwrap();
    CompilerTool::new()
        .compile_file(&source, Some(&program))
        .unwrap();

    let output = Runner::new()
        .with_security(SandboxMode::Off, 128, Some(128 * 1024 * 1024), Some(16))
        .run(&program, "")
        .unwrap();
    assert!(output.success);
    assert!(output.stdout.contains("PADA: 输出已截断"));
    assert!(output.stdout.len() < 256);
}

#[test]
fn test_run_program_captures_exit_code() {
    let program = compile_io_program("exitcode");
    let runner = Runner::new();
    let output = runner.run(&program, "").unwrap();
    assert_eq!(output.exit_code, Some(0));
}

#[test]
fn test_run_tests_all_pass() {
    let program = compile_io_program("tests_pass");
    let test_runner = TestRunner::new();

    let tests = vec![
        TestCase::new("sum_1_to_3", "1\n2\n3\n\n", "6"),
        TestCase::new("sum_negatives", "-1\n-2\n-3\n\n", "-6"),
        TestCase::new("sum_zeros", "0\n0\n0\n\n", "0"),
    ];

    let results = test_runner
        .run_tests(&ProgramInvocation::binary(&program), &tests)
        .expect("运行测试不应返回 IO 错误");

    assert_eq!(results.len(), 3);
    for (i, r) in results.iter().enumerate() {
        assert!(r.passed, "用例 {} ({}) 应通过", i, r.name);
    }
}

#[test]
fn test_run_tests_with_failure() {
    let program = compile_io_program("tests_fail");
    let test_runner = TestRunner::new();

    let tests = vec![
        TestCase::new("correct", "1\n2\n\n", "3"),
        TestCase::new("wrong_expected", "1\n2\n\n", "100"), // 期望错误
    ];

    let results = test_runner
        .run_tests(&ProgramInvocation::binary(&program), &tests)
        .unwrap();
    assert_eq!(results.len(), 2);
    assert!(results[0].passed, "正确用例应通过");
    assert!(!results[1].passed, "错误用例应失败");
    assert_eq!(results[1].actual_output.trim(), "3");
    assert_eq!(results[1].expected_output, "100");
}

#[test]
fn test_runtime_error_is_not_mixed_into_actual_stdout() {
    let program = compile_program("runtime/panic.rs", "panic");
    let results = TestRunner::new()
        .run_tests(
            &ProgramInvocation::binary(&program),
            &[TestCase::new("panic", "", "expected")],
        )
        .unwrap();

    assert!(!results[0].passed);
    assert_eq!(results[0].actual_output.trim(), "partial output");
    assert!(
        results[0]
            .runtime_error
            .as_deref()
            .unwrap()
            .contains("fixture panic")
    );
}

#[test]
fn test_run_nonexistent_program() {
    let runner = Runner::new();
    let result = runner.run(std::path::Path::new("/nonexistent/pada_program"), "");
    assert!(result.is_err(), "运行不存在的程序应返回错误");
}
