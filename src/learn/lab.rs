//! 交互式沙箱预测实验（Predict-the-Output）：用真实语言工具链运行代码并更新学习画像。

use super::catalog::{ExpectedBehavior, Lesson, PredictChallenge};
use crate::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::languages::ToolchainOverrides;
use crate::memory::{KnowledgeProfile, now_timestamp};
use crate::tools::process::SandboxMode;
use crate::tools::runner::TestCase;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct ExperimentOutcome {
    pub language: Language,
    pub compiled: bool,
    pub compile_output: String,
    pub ran: bool,
    pub stdout: String,
    pub runtime_error: Option<String>,
    pub actual_behavior: ExpectedBehavior,
    pub expected_behavior: Option<ExpectedBehavior>,
    pub user_passed: Option<bool>,
    pub explanation: Option<String>,
}

fn extension_for(language: Language) -> &'static str {
    match language {
        Language::Rust => "rs",
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "py",
    }
}

/// 在临时沙箱中编译并运行一段任意学习代码，返回真实工具链结果。
pub fn run_free_experiment(
    language: Language,
    code: &str,
    stdin: &str,
    sandbox: SandboxMode,
) -> Result<ExperimentOutcome> {
    let dir = tempfile::tempdir()?;
    let source_path = dir
        .path()
        .join(format!("experiment.{}", extension_for(language)));
    std::fs::write(&source_path, code)?;

    let engine = DiagnosticEngine::new(DiagnosisRequest {
        target: SubmissionTarget::SingleFile {
            language,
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

    let compiled = engine.compile(true)?;
    if !compiled.output.success {
        return Ok(ExperimentOutcome {
            language,
            compiled: false,
            compile_output: compiled.output.diagnostic_output(),
            ran: false,
            stdout: String::new(),
            runtime_error: None,
            actual_behavior: ExpectedBehavior::CompileError,
            expected_behavior: None,
            user_passed: None,
            explanation: None,
        });
    }

    let cases = [TestCase::new("experiment", stdin, "")];
    let execution = engine.run_tests(&compiled, &cases, |_, _, _| {})?;
    let result = execution
        .results
        .into_iter()
        .next()
        .ok_or_else(|| PadaError::Run("沙箱实验未产生运行结果".into()))?;
    let actual_behavior = if result.runtime_error.is_some() {
        ExpectedBehavior::RuntimeError
    } else {
        ExpectedBehavior::Output
    };
    Ok(ExperimentOutcome {
        language,
        compiled: true,
        compile_output: compiled.output.diagnostic_output(),
        ran: true,
        stdout: result.actual_output.replace("\r\n", "\n"),
        runtime_error: result.runtime_error,
        actual_behavior,
        expected_behavior: None,
        user_passed: None,
        explanation: None,
    })
}

/// 运行课程中的 Predict-the-Output 挑战，校验学生选项并更新 `KnowledgeProfile`（`LearnQuiz` 事件）。
pub fn run_predict_experiment(
    lesson: &Lesson,
    challenge: &PredictChallenge,
    user_choice: usize,
    sandbox: SandboxMode,
    profile_path: Option<&Path>,
) -> Result<ExperimentOutcome> {
    let mut outcome =
        run_free_experiment(lesson.language, &challenge.code, &challenge.stdin, sandbox)?;
    let passed = user_choice == challenge.correct_choice;
    outcome.expected_behavior = Some(challenge.expected_behavior);
    outcome.user_passed = Some(passed);
    outcome.explanation = Some(challenge.explanation.clone());

    if let Some(path) = profile_path {
        let mut profile = if path.is_file() {
            KnowledgeProfile::load(path).unwrap_or_default()
        } else {
            KnowledgeProfile::default()
        };
        profile.record_learn_quiz(lesson.knowledge_point, passed, now_timestamp());
        profile.save(path)?;
    }

    Ok(outcome)
}
