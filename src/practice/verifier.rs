//! 练习题双验证沙箱：确保每道微练习（含 LLM 变式题）均满足
//! 1) `starter_code` 必然编译失败或至少 1 个测试失败；
//! 2) `reference_solution` 必然编译通过且 100% 通过 `test_cases`。

use super::drills::PracticeDrill;
use crate::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use crate::error::Result;
use crate::language::Language;
use crate::languages::ToolchainOverrides;
use crate::models::TestResult;
use crate::tools::process::SandboxMode;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DrillVerificationReport {
    pub valid: bool,
    pub starter_failed: bool,
    pub solution_compiled: bool,
    pub solution_passed_all: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PracticeCheckResult {
    pub drill_id: String,
    pub language: Language,
    pub compiled: bool,
    pub compile_output: String,
    pub test_results: Vec<TestResult>,
    pub passed_count: usize,
    pub total_count: usize,
    pub passed_all: bool,
}

fn extension_for(language: Language) -> &'static str {
    match language {
        Language::Rust => "rs",
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "py",
    }
}

/// 在真实沙箱中判题，检查学生代码是否通过该微练习的全部用例。
pub fn check_student_solution(
    drill: &PracticeDrill,
    student_code: &str,
    sandbox: SandboxMode,
) -> Result<PracticeCheckResult> {
    let dir = tempfile::tempdir()?;
    let source_path = dir
        .path()
        .join(format!("solution.{}", extension_for(drill.language)));
    std::fs::write(&source_path, student_code)?;

    let engine = DiagnosticEngine::new(DiagnosisRequest {
        target: SubmissionTarget::SingleFile {
            language: drill.language,
            path: source_path,
        },
        limits: ExecutionLimits {
            sandbox,
            compile_timeout_secs: 30,
            run_timeout_secs: 5,
            compile_memory_bytes: Some(
                crate::app::session_runner::DEFAULT_COMPILE_MEMORY_MIB * 1024 * 1024,
            ),
            run_memory_bytes: Some(
                crate::app::session_runner::DEFAULT_RUN_MEMORY_MIB * 1024 * 1024,
            ),
            process_limit: Some(crate::app::session_runner::DEFAULT_PROCESS_LIMIT),
            max_output_bytes: crate::app::session_runner::DEFAULT_MAX_OUTPUT_KIB * 1024,
        },
        toolchain: ToolchainOverrides::default(),
    })
    .with_interactive(false);

    let total_count = drill.test_cases.len();
    let compiled = engine.compile(true)?;
    if !compiled.output.success {
        return Ok(PracticeCheckResult {
            drill_id: drill.id.clone(),
            language: drill.language,
            compiled: false,
            compile_output: compiled.output.diagnostic_output(),
            test_results: Vec::new(),
            passed_count: 0,
            total_count,
            passed_all: false,
        });
    }

    let execution = engine.run_tests(&compiled, &drill.test_cases, |_, _, _| {})?;
    let passed_count = execution.results.iter().filter(|r| r.passed).count();
    let passed_all = total_count > 0 && passed_count == total_count;
    Ok(PracticeCheckResult {
        drill_id: drill.id.clone(),
        language: drill.language,
        compiled: true,
        compile_output: compiled.output.diagnostic_output(),
        test_results: execution.results,
        passed_count,
        total_count,
        passed_all,
    })
}

/// 强制双验证：
/// - `starter_code` 必须失败（否则题目本身已是正确解，毫无练习意义）；
/// - `reference_solution` 必须编译通过且 100% 通过 `test_cases`。
pub fn verify_drill(
    drill: &PracticeDrill,
    sandbox: SandboxMode,
) -> Result<DrillVerificationReport> {
    if drill.test_cases.is_empty() {
        return Ok(DrillVerificationReport {
            valid: false,
            starter_failed: false,
            solution_compiled: false,
            solution_passed_all: false,
            reason: "练习题缺少测试用例".into(),
        });
    }
    let starter = check_student_solution(drill, &drill.starter_code, sandbox)?;
    let starter_failed = !starter.compiled || !starter.passed_all;
    if !starter_failed {
        return Ok(DrillVerificationReport {
            valid: false,
            starter_failed: false,
            solution_compiled: false,
            solution_passed_all: false,
            reason: "starter_code 已经通过了全部测试，不是有效的缺陷练习题".into(),
        });
    }

    let solution = check_student_solution(drill, &drill.reference_solution, sandbox)?;
    if !solution.compiled {
        return Ok(DrillVerificationReport {
            valid: false,
            starter_failed: true,
            solution_compiled: false,
            solution_passed_all: false,
            reason: format!("reference_solution 无法编译: {}", solution.compile_output),
        });
    }
    if !solution.passed_all {
        return Ok(DrillVerificationReport {
            valid: false,
            starter_failed: true,
            solution_compiled: true,
            solution_passed_all: false,
            reason: format!(
                "reference_solution 仅通过 {}/{} 个用例",
                solution.passed_count, solution.total_count
            ),
        });
    }
    Ok(DrillVerificationReport {
        valid: true,
        starter_failed: true,
        solution_compiled: true,
        solution_passed_all: true,
        reason: "双验证通过".into(),
    })
}
