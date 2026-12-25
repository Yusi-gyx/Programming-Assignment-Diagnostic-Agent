//! C 语言后端：单文件（Clang/GCC）与 CMake 项目。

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
use crate::tools::compiler::CompileOutput;
use crate::tools::native::{CMakeTool, NativeCompilerTool, cmake_executables};

use crate::models::TestResult;
use std::path::{Path, PathBuf};

pub struct CBackend {
    target: SubmissionTarget,
    limits: ExecutionLimits,
    toolchain: ToolchainOverrides,
    interactive: bool,
    cancel: Option<CancelToken>,
}

impl CBackend {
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
            Language::C,
            self.toolchain.cc.as_deref(),
            self.toolchain.c_std.as_deref(),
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

    fn cmake(&self) -> CMakeTool {
        let mut tool = CMakeTool::new()
            .with_interactive(self.interactive)
            .with_timeout(self.limits.compile_timeout_secs)
            .with_toolchain(
                Language::C,
                self.toolchain.cc.as_deref(),
                self.toolchain.c_std.as_deref(),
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

pub(crate) fn is_header_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "h" | "hh" | "hpp" | "hxx"
            )
        })
}

impl LanguageBackend for CBackend {
    fn language(&self) -> Language {
        Language::C
    }

    fn check(&self) -> Result<CompileOutput> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => {
                if is_header_file(path) {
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
                "C 后端不支持该提交目标：{other:?}"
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
                let program = cmake_program(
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
                "C 后端不支持该提交目标：{other:?}"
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
            .unwrap_or_else(|_| "clang".into());
        let mut diags = parse_native_diagnostics(&output.diagnostic_output(), Language::C, &tool);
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
                crate::agent::context::project_sources_with_extensions(root, &["c", "h"])
            }
            other => Err(PadaError::Config(format!(
                "C 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn workdir(&self) -> Option<&Path> {
        self.target.project_root()
    }
}

/// 从 CMake 构建目录中选择可执行目标；有歧义时要求显式指定。
pub(crate) fn cmake_program(
    build_dir: &Path,
    selected: Option<&str>,
    root: &Path,
    build_output: &CompileOutput,
    flag: &str,
) -> Result<PathBuf> {
    if let Some(name) = selected {
        let direct = build_dir.join(name);
        if direct.is_file() {
            return Ok(direct);
        }
        let found = cmake_executables(build_dir)
            .into_iter()
            .find(|path| path.file_stem().map(|stem| stem == name).unwrap_or(false));
        return found.ok_or_else(|| {
            PadaError::Config(format!(
                "CMake 项目中未找到名为 {name} 的可执行目标；请检查 CMakeLists.txt 或改用其他 --target"
            ))
        });
    }
    let executables = cmake_executables(build_dir);
    match executables.as_slice() {
        [single] => Ok(single.clone()),
        [] => Err(PadaError::Config(format!(
            "CMake 项目构建成功但没有可执行目标；无法执行 stdin/stdout 测试（构建输出末尾：{}）",
            build_output
                .stdout
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("无")
        ))),
        many => {
            let names = many
                .iter()
                .map(|path| {
                    path.strip_prefix(build_dir)
                        .unwrap_or(path)
                        .display()
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join(", ");
            Err(PadaError::Config(format!(
                "CMake 项目包含多个可执行目标（{names}）；项目根目录 {} 请使用 {flag} <名称> 显式选择",
                root.display()
            )))
        }
    }
}

// 保留对 SandboxMode/CommandPolicy 的引用，避免未来扩展时误删导入约束。
