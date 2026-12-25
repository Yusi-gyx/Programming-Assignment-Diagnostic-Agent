//! Rust 语言后端：复用并迁移现有 rustc / Cargo 能力。

use super::LanguageBackend;
use crate::agent::progress::CancelToken;
use crate::agent::workflow::{
    CompiledSubmission, ExecutionLimits, ProgramInvocation, SubmissionTarget,
};
use crate::analysis::classifier::classify_compile_diagnostic;
use crate::analysis::error_parser::{self, CompilerDiagnostic};
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::Diagnostic;
use crate::models::TestResult;
use crate::tools::compiler::{CargoBuildOutput, CompileOutput, CompilerTool};
use std::path::Path;

pub struct RustBackend {
    target: SubmissionTarget,
    limits: ExecutionLimits,
    interactive: bool,
    cancel: Option<CancelToken>,
}

impl RustBackend {
    pub fn new(
        target: SubmissionTarget,
        limits: ExecutionLimits,
        interactive: bool,
        cancel: Option<CancelToken>,
    ) -> Self {
        Self {
            target,
            limits,
            interactive,
            cancel,
        }
    }

    fn compiler(&self) -> CompilerTool {
        let mut tool = CompilerTool::new()
            .with_interactive(self.interactive)
            .with_timeout(self.limits.compile_timeout_secs)
            .with_security(
                self.limits.sandbox,
                self.limits.max_output_bytes.saturating_mul(8),
                self.limits.compile_memory_bytes,
                // RLIMIT_NPROC 按真实用户而不是按进程树计数，会使并行诊断互相干扰。
                // 编译阶段依靠沙箱 PID 隔离、内存和墙钟限制；进程额度仅用于学生程序。
                None,
            );
        if let Some(cancel) = &self.cancel {
            tool = tool.with_cancel(cancel.clone());
        }
        tool
    }
}

impl LanguageBackend for RustBackend {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn check(&self) -> Result<CompileOutput> {
        match &self.target {
            // rustc 默认总是产出二进制；compile_file 内部会把产物放进
            // 自动清理的临时目录，不会污染学生目录。
            SubmissionTarget::SingleFile { path, .. } => self.compiler().compile_file(path, None),
            SubmissionTarget::CargoProject { root, .. } => self.compiler().cargo_check(root),
            other => Err(PadaError::Config(format!(
                "Rust 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn build(&self) -> Result<CompiledSubmission> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => {
                let artifact_dir = tempfile::tempdir()?;
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let program = artifact_dir
                    .path()
                    .join(format!("pada-{stem}{}", std::env::consts::EXE_SUFFIX));
                let output = self.compiler().compile_file(path, Some(&program))?;
                let runnable = output.success.then(|| ProgramInvocation::binary(program));
                Ok(CompiledSubmission {
                    output,
                    program: runnable,
                    build_dir: None,
                    keepalive: vec![std::sync::Arc::new(artifact_dir)],
                })
            }
            SubmissionTarget::CargoProject { root, selected_bin } => {
                let mut built: CargoBuildOutput =
                    self.compiler().cargo_build(root, selected_bin.as_deref())?;
                let target_dir = built.take_target_dir();
                if !built.compile.success {
                    return Ok(CompiledSubmission {
                        output: built.compile.clone(),
                        program: None,
                        build_dir: None,
                        keepalive: target_dir
                            .map(|dir| vec![std::sync::Arc::new(dir)])
                            .unwrap_or_default(),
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
                    program: Some(ProgramInvocation::binary(program)),
                    build_dir: None,
                    keepalive: target_dir
                        .map(|dir| vec![std::sync::Arc::new(dir)])
                        .unwrap_or_default(),
                })
            }
            other => Err(PadaError::Config(format!(
                "Rust 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn native_tests(&self) -> Result<Option<Vec<TestResult>>> {
        match &self.target {
            SubmissionTarget::CargoProject { root, .. } => {
                Ok(Some(self.compiler().cargo_test(root)?.results))
            }
            _ => Ok(None),
        }
    }

    fn parse_diagnostics(&self, output: &CompileOutput) -> Vec<CompilerDiagnostic> {
        error_parser::parse_diagnostics(&output.diagnostic_output())
    }

    fn classify(&self, diag: &CompilerDiagnostic) -> Diagnostic {
        classify_compile_diagnostic(diag)
    }

    fn direction(&self, diag: &CompilerDiagnostic) -> Option<String> {
        diag.code
            .as_deref()
            .and_then(crate::analysis::hint::code_to_direction)
            .map(str::to_owned)
    }

    fn source_context(&self) -> Result<String> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => Ok(std::fs::read_to_string(path)?),
            SubmissionTarget::CargoProject { root, .. } => {
                crate::agent::context::project_sources(root)
            }
            other => Err(PadaError::Config(format!(
                "Rust 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn workdir(&self) -> Option<&Path> {
        self.target.project_root()
    }
}
