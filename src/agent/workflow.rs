//! 确定性诊断引擎：统一编译、测试和重复验证，不负责 CLI 展示或模型调用。
use crate::analysis::classifier::classify_compile_diagnostics;
use crate::analysis::error_parser::{RustcDiagnostic, Severity, parse_diagnostics};
use crate::analysis::hint::generate_compile_hint;
use crate::config::effort::EffortPolicy;
use crate::error::{PadaError, Result};
use crate::models::{Diagnostic, HintLevel, TestResult};
use crate::report::{CompileReportEntry, DiagnosticReport};
use crate::tools::compiler::{CargoBuildOutput, CompileOutput, CompilerTool};
use crate::tools::process::SandboxMode;
use crate::tools::runner::{Runner, TestCase, TestRunner};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmissionTarget {
    SingleFile(PathBuf),
    CargoProject {
        root: PathBuf,
        selected_bin: Option<String>,
    },
}

impl SubmissionTarget {
    pub fn from_paths(
        code: Option<&Path>,
        project: Option<&Path>,
        selected_bin: Option<&str>,
    ) -> Result<Self> {
        match (code, project) {
            (Some(path), None) => Ok(Self::SingleFile(path.to_path_buf())),
            (None, Some(root)) => Ok(Self::CargoProject {
                root: root.to_path_buf(),
                selected_bin: selected_bin.map(str::to_owned),
            }),
            _ => Err(PadaError::Config(
                "必须且只能提供一个 Rust 单文件或 Cargo 项目".into(),
            )),
        }
    }

    pub fn project_root(&self) -> Option<&Path> {
        match self {
            Self::SingleFile(_) => None,
            Self::CargoProject { root, .. } => Some(root),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExecutionLimits {
    pub sandbox: SandboxMode,
    pub compile_timeout_secs: u64,
    pub run_timeout_secs: u64,
    pub compile_memory_bytes: Option<u64>,
    pub run_memory_bytes: Option<u64>,
    pub process_limit: Option<u64>,
    pub max_output_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct DiagnosisRequest {
    pub target: SubmissionTarget,
    pub limits: ExecutionLimits,
}

pub struct CompiledSubmission {
    pub output: CompileOutput,
    pub program: Option<PathBuf>,
    _single_file_dir: Option<tempfile::TempDir>,
    _cargo_build: Option<CargoBuildOutput>,
}

#[derive(Debug)]
pub struct CompileAnalysis {
    pub diagnostics: Vec<RustcDiagnostic>,
    pub classified: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationOutcome {
    pub pass: usize,
    pub compile_consistent: bool,
    pub tests_consistent: bool,
}

#[derive(Debug)]
pub struct TestExecution {
    pub results: Vec<TestResult>,
    pub native_total: usize,
    pub native_passed: usize,
}

pub struct DiagnosticEngine {
    request: DiagnosisRequest,
    interactive: bool,
}

impl DiagnosticEngine {
    pub fn new(request: DiagnosisRequest) -> Self {
        Self {
            request,
            interactive: std::io::stdin().is_terminal(),
        }
    }

    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    pub fn request(&self) -> &DiagnosisRequest {
        &self.request
    }

    pub fn compile(&self, needs_binary: bool) -> Result<CompiledSubmission> {
        let compiler = self.compiler();
        match &self.request.target {
            SubmissionTarget::SingleFile(source) => {
                let artifact_dir = tempfile::tempdir()?;
                let stem = source.file_stem().unwrap_or_default().to_string_lossy();
                let program = artifact_dir.path().join(format!("pada-{stem}"));
                let output = compiler.compile_file(source, Some(&program))?;
                Ok(CompiledSubmission {
                    output,
                    program: Some(program),
                    _single_file_dir: Some(artifact_dir),
                    _cargo_build: None,
                })
            }
            SubmissionTarget::CargoProject { root, selected_bin } if !needs_binary => {
                Ok(CompiledSubmission {
                    output: compiler.cargo_check(root)?,
                    program: None,
                    _single_file_dir: None,
                    _cargo_build: None,
                })
            }
            SubmissionTarget::CargoProject { root, selected_bin } => {
                let built = compiler.cargo_build(root, selected_bin.as_deref())?;
                if !built.compile.success {
                    return Ok(CompiledSubmission {
                        output: built.compile.clone(),
                        program: None,
                        _single_file_dir: None,
                        _cargo_build: Some(built),
                    });
                }
                let program = match built.binaries.as_slice() {
                    [binary] => binary.path.clone(),
                    [] => {
                        return Err(PadaError::Config(
                            "Cargo 项目没有可运行的二进制目标，无法执行 stdin/stdout 测试".into(),
                        ));
                    }
                    binaries => {
                        let names = binaries
                            .iter()
                            .map(|binary| binary.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(PadaError::Config(format!(
                            "Cargo 项目包含多个二进制目标（{names}）；请使用 --bin <名称> 选择"
                        )));
                    }
                };
                Ok(CompiledSubmission {
                    output: built.compile.clone(),
                    program: Some(program),
                    _single_file_dir: None,
                    _cargo_build: Some(built),
                })
            }
        }
    }

    pub fn analyze_compile(&self, output: &CompileOutput) -> Result<CompileAnalysis> {
        if output.success {
            return Ok(CompileAnalysis {
                diagnostics: Vec::new(),
                classified: Vec::new(),
            });
        }
        let diagnostics = parse_diagnostics(&output.diagnostic_output());
        if diagnostics.is_empty() {
            let detail = if output.stderr.trim().is_empty() {
                String::from("编译器未返回错误详情")
            } else {
                output.stderr.trim().chars().take(500).collect()
            };
            return Err(PadaError::Run(format!(
                "编译工具异常退出（退出码：{}），且没有可解析的 Rust 诊断：{detail}",
                output
                    .exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "信号终止".into())
            )));
        }
        let classified = classify_compile_diagnostics(&diagnostics);
        Ok(CompileAnalysis {
            diagnostics,
            classified,
        })
    }

    pub fn build_compile_report(
        &self,
        analysis: &CompileAnalysis,
        level: HintLevel,
    ) -> DiagnosticReport {
        let mut report = DiagnosticReport::new();
        for (diagnostic, classified) in analysis
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity != Severity::Warning)
            .zip(&analysis.classified)
        {
            report.add_compile(CompileReportEntry {
                diag: diagnostic.clone(),
                classified: classified.clone(),
                hint: generate_compile_hint(diagnostic, classified, level),
            });
        }
        report
    }

    pub fn run_tests(
        &self,
        compiled: &CompiledSubmission,
        tests: &[TestCase],
        mut on_case: impl FnMut(usize, usize, &TestCase),
    ) -> Result<TestExecution> {
        let mut results = Vec::new();
        let mut native_total = 0;
        let mut native_passed = 0;
        if let Some(project) = self.request.target.project_root() {
            let native = self.compiler().cargo_test(project)?.results;
            native_total = native.len();
            native_passed = native.iter().filter(|result| result.passed).count();
            results.extend(native);
        }
        if tests.is_empty() {
            return Ok(TestExecution {
                results,
                native_total,
                native_passed,
            });
        }
        let program = compiled.program.as_deref().ok_or_else(|| {
            PadaError::Config("没有可运行程序，无法执行 stdin/stdout 测试".into())
        })?;
        let limits = &self.request.limits;
        let mut runner = Runner::new()
            .with_interactive(self.interactive)
            .with_timeout(limits.run_timeout_secs)
            .with_security(
                limits.sandbox,
                limits.max_output_bytes,
                limits.run_memory_bytes,
                limits.process_limit,
            );
        if let Some(project) = self.request.target.project_root() {
            runner = runner.with_workdir(project);
        }
        results.extend(TestRunner::with_runner(runner).run_tests_with_progress(
            program,
            tests,
            |a, b, c| {
                on_case(a, b, c);
            },
        )?);
        Ok(TestExecution {
            results,
            native_total,
            native_passed,
        })
    }

    pub fn verify(
        &self,
        tests: &[TestCase],
        baseline_compile: &CompileOutput,
        baseline_tests: Option<&[TestResult]>,
        policy: EffortPolicy,
        mut on_pass: impl FnMut(usize, usize),
    ) -> Result<Vec<VerificationOutcome>> {
        let mut outcomes = Vec::new();
        for pass in 1..=policy.verification_passes {
            on_pass(pass.into(), policy.verification_passes.into());
            let compiled = self.compile(!tests.is_empty())?;
            let compile_consistent =
                compile_signature(&compiled.output) == compile_signature(baseline_compile);
            let mut tests_consistent = true;
            if compiled.output.success
                && let Some(expected) = baseline_tests
            {
                let actual = self.run_tests(&compiled, tests, |_, _, _| {})?;
                tests_consistent = test_signature(&actual.results) == test_signature(expected);
            }
            outcomes.push(VerificationOutcome {
                pass: pass.into(),
                compile_consistent,
                tests_consistent,
            });
            if !compile_consistent || !tests_consistent {
                break;
            }
        }
        Ok(outcomes)
    }

    fn compiler(&self) -> CompilerTool {
        let limits = &self.request.limits;
        CompilerTool::new()
            .with_interactive(self.interactive)
            .with_timeout(limits.compile_timeout_secs)
            .with_security(
                limits.sandbox,
                limits.max_output_bytes.saturating_mul(8),
                limits.compile_memory_bytes,
                // RLIMIT_NPROC 按真实用户而不是按进程树计数，会使并行诊断互相干扰。
                // 编译阶段依靠沙箱 PID 隔离、内存和墙钟限制；进程额度仅用于学生程序。
                None,
            )
    }
}

fn compile_signature(output: &CompileOutput) -> Vec<String> {
    if output.success {
        return vec!["success".into()];
    }
    parse_diagnostics(&output.diagnostic_output())
        .into_iter()
        .map(|diagnostic| {
            format!(
                "{}:{}:{:?}",
                diagnostic.code.as_deref().unwrap_or(""),
                diagnostic.message,
                diagnostic.location
            )
        })
        .collect()
}

fn test_signature(results: &[TestResult]) -> Vec<(&str, bool, &str, &str, Option<&str>)> {
    results
        .iter()
        .map(|result| {
            (
                result.name.as_str(),
                result.passed,
                result.actual_output.as_str(),
                result.expected_output.as_str(),
                result.runtime_error.as_deref(),
            )
        })
        .collect()
}
