//! C++ 语言后端：单文件（Clang++/G++）与 CMake 项目。
//!
//! C++ 与 C 是不同的语言后端：独立的工具链探测（clang++/g++）、
//! 独立的语言标准（`--cpp-std`）和独立的知识点映射。

use super::{LanguageBackend, ToolchainOverrides};
use crate::agent::progress::CancelToken;
use crate::agent::workflow::{
    CompiledSubmission, ExecutionLimits, ProgramInvocation, SubmissionTarget,
};
use crate::analysis::classifier::classify_compile_diagnostic;
use crate::analysis::error_parser::CompilerDiagnostic;
use crate::analysis::hint::diagnostic_direction;
use crate::analysis::native_parser::{hydrate_source_snippets, parse_native_diagnostics};
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::Diagnostic;
use crate::models::TestResult;
use crate::tools::compiler::CompileOutput;
use crate::tools::native::NativeCompilerTool;
use std::path::Path;

pub struct CppBackend {
    target: SubmissionTarget,
    limits: ExecutionLimits,
    toolchain: ToolchainOverrides,
    interactive: bool,
    cancel: Option<CancelToken>,
}

impl CppBackend {
    pub fn new(
        target: SubmissionTarget,
        limits: ExecutionLimits,
        toolchain: &ToolchainOverrides,
        interactive: bool,
        cancel: Option<CancelToken>,
    ) -> Self {
        Self {
            target,
            limits,
            toolchain: toolchain.clone(),
            interactive,
            cancel,
        }
    }

    fn compiler(&self) -> Result<NativeCompilerTool> {
        super::native_compiler_tool(
            Language::Cpp,
            self.toolchain.cxx.as_deref(),
            self.toolchain.cpp_std.as_deref(),
            self.toolchain.sanitize,
            &self.limits,
            self.interactive,
            self.cancel.as_ref(),
        )
    }

    fn source_base_dir(&self) -> Option<&Path> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => path.parent(),
            SubmissionTarget::CMakeProject { root, .. } => Some(root),
            _ => None,
        }
    }

    fn cmake(&self) -> crate::tools::native::CMakeTool {
        let mut tool = crate::tools::native::CMakeTool::new()
            .with_interactive(self.interactive)
            .with_timeout(self.limits.compile_timeout_secs)
            .with_toolchain(
                Language::Cpp,
                self.toolchain.cxx.as_deref(),
                self.toolchain.cpp_std.as_deref(),
            )
            .with_security(
                self.limits.sandbox,
                self.limits.max_output_bytes.saturating_mul(8),
                self.limits.compile_memory_bytes,
                None,
            );
        if let Some(cancel) = &self.cancel {
            tool = tool.with_cancel(cancel.clone());
        }
        tool
    }
}

impl LanguageBackend for CppBackend {
    fn language(&self) -> Language {
        Language::Cpp
    }

    fn check(&self) -> Result<CompileOutput> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => {
                if super::c_backend::is_header_file(path) {
                    self.compiler()?.syntax_check(path)
                } else {
                    let artifact_dir = tempfile::tempdir()?;
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                    let program = artifact_dir
                        .path()
                        .join(format!("pada-check-{stem}{}", std::env::consts::EXE_SUFFIX));
                    self.compiler()?.compile_file(path, &program)
                }
            }
            SubmissionTarget::CMakeProject {
                root,
                selected_target,
                ..
            } => {
                let build_dir = tempfile::tempdir()?;
                let cmake = self.cmake();
                let configure = cmake.configure(root, build_dir.path())?;
                if !configure.success {
                    return Ok(configure);
                }
                cmake.build(root, build_dir.path(), selected_target.as_deref())
            }
            other => Err(PadaError::Config(format!(
                "C++ 后端不支持该提交目标：{other:?}"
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
                let output = self.compiler()?.compile_file(path, &program)?;
                let runnable = output.success.then(|| ProgramInvocation::binary(program));
                Ok(CompiledSubmission {
                    output,
                    program: runnable,
                    build_dir: None,
                    keepalive: vec![std::sync::Arc::new(artifact_dir)],
                })
            }
            SubmissionTarget::CMakeProject {
                root,
                selected_target,
                ..
            } => {
                let build_dir = tempfile::tempdir()?;
                let build_path = build_dir.path().to_path_buf();
                let cmake = self.cmake();
                let configure = cmake.configure(root, &build_path)?;
                if !configure.success {
                    return Ok(CompiledSubmission {
                        output: configure,
                        program: None,
                        build_dir: Some(build_path),
                        keepalive: vec![std::sync::Arc::new(build_dir)],
                    });
                }
                let build = cmake.build(root, &build_path, selected_target.as_deref())?;
                if !build.success {
                    return Ok(CompiledSubmission {
                        output: build,
                        program: None,
                        build_dir: Some(build_path),
                        keepalive: vec![std::sync::Arc::new(build_dir)],
                    });
                }
                let program = super::c_backend::cmake_program(
                    &build_path,
                    selected_target.as_deref(),
                    root,
                    &build,
                    "--target",
                )?;
                Ok(CompiledSubmission {
                    output: build,
                    program: Some(ProgramInvocation::binary(program)),
                    build_dir: Some(build_path),
                    keepalive: vec![std::sync::Arc::new(build_dir)],
                })
            }
            other => Err(PadaError::Config(format!(
                "C++ 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn native_tests(&self) -> Result<Option<Vec<TestResult>>> {
        match &self.target {
            SubmissionTarget::CMakeProject { root, .. } => {
                let build_dir = tempfile::tempdir()?;
                let cmake = self.cmake();
                let configure = cmake.configure(root, build_dir.path())?;
                if !configure.success {
                    return Ok(None);
                }
                let build = cmake.build(root, build_dir.path(), None)?;
                if !build.success {
                    return Ok(None);
                }
                cmake.ctest(root, build_dir.path())
            }
            _ => Ok(None),
        }
    }

    fn native_tests_for(&self, compiled: &CompiledSubmission) -> Result<Option<Vec<TestResult>>> {
        if let SubmissionTarget::CMakeProject { root, .. } = &self.target
            && let Some(build_dir) = compiled.build_dir.as_deref()
            && build_dir.is_dir()
        {
            return self.cmake().ctest(root, build_dir);
        }
        self.native_tests()
    }

    fn parse_diagnostics(&self, output: &CompileOutput) -> Vec<CompilerDiagnostic> {
        let tool = self
            .compiler()
            .map(|tool| tool.compiler_name())
            .unwrap_or_else(|_| "clang++".into());
        let mut diags = parse_native_diagnostics(&output.diagnostic_output(), Language::Cpp, &tool);
        hydrate_source_snippets(&mut diags, self.source_base_dir());
        diags
    }

    fn classify(&self, diag: &CompilerDiagnostic) -> Diagnostic {
        classify_compile_diagnostic(diag)
    }

    fn direction(&self, diag: &CompilerDiagnostic) -> Option<String> {
        diagnostic_direction(diag)
    }

    fn source_context(&self) -> Result<String> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => Ok(std::fs::read_to_string(path)?),
            SubmissionTarget::CMakeProject { root, .. } => {
                crate::agent::context::project_sources_with_extensions(
                    root,
                    &["cc", "cpp", "cxx", "hpp", "hh", "hxx", "h"],
                )
            }
            other => Err(PadaError::Config(format!(
                "C++ 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn workdir(&self) -> Option<&Path> {
        self.target.project_root()
    }
}
