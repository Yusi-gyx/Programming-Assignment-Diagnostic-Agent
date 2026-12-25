//! Python 语言后端：单文件语法检查 / 运行，项目入口与可选 pytest。

use super::{LanguageBackend, ToolchainOverrides};
use crate::agent::progress::CancelToken;
use crate::agent::workflow::{
    CompiledSubmission, ExecutionLimits, ProgramInvocation, SubmissionTarget,
};
use crate::analysis::classifier::classify_compile_diagnostic;
use crate::analysis::error_parser::CompilerDiagnostic;
use crate::analysis::hint::diagnostic_direction;
use crate::analysis::python_parser::parse_python_diagnostics;
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::Diagnostic;
use crate::models::TestResult;
use crate::tools::compiler::CompileOutput;
use std::path::Path;

pub struct PythonBackend {
    target: SubmissionTarget,
    limits: ExecutionLimits,
    toolchain: ToolchainOverrides,
    interactive: bool,
    cancel: Option<CancelToken>,
}

impl PythonBackend {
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

    fn interpreter_tool(&self) -> Result<crate::tools::python::PythonTool> {
        super::python_tool(
            self.toolchain.python.as_deref(),
            &self.limits,
            self.interactive,
            self.cancel.as_ref(),
        )
    }

    fn entry(&self) -> Result<&Path> {
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => Ok(path),
            SubmissionTarget::PythonProject { entry, .. } => Ok(entry),
            other => Err(PadaError::Config(format!(
                "Python 后端不支持该提交目标：{other:?}"
            ))),
        }
    }
}

impl LanguageBackend for PythonBackend {
    fn language(&self) -> Language {
        Language::Python
    }

    fn check(&self) -> Result<CompileOutput> {
        let tool = self.interpreter_tool()?;
        match &self.target {
            SubmissionTarget::SingleFile { path, .. } => tool.syntax_check(path),
            SubmissionTarget::PythonProject { root, entry } => {
                let mut files = crate::agent::context::collect_project_files(root, &["py"])?;
                if !files.iter().any(|path| path == entry) {
                    files.insert(0, entry.clone());
                }
                tool.syntax_check_many(&files)
            }
            other => Err(PadaError::Config(format!(
                "Python 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn build(&self) -> Result<CompiledSubmission> {
        // 解释型语言：语法检查通过后直接由解释器以 -B 模式运行入口文件，避免污染 __pycache__。
        let output = self.check()?;
        if !output.success {
            return Ok(CompiledSubmission {
                output,
                program: None,
                build_dir: None,
                keepalive: Vec::new(),
            });
        }
        let interpreter = self.interpreter_tool()?;
        let mut invocation = ProgramInvocation::binary(interpreter.interpreter().to_path_buf());
        invocation.args.push("-B".into());
        // runner 以项目根为工作目录；入口在项目内时传相对路径。
        let entry = self.entry()?;
        let entry_arg = match self.target.project_root() {
            Some(root) => entry
                .strip_prefix(root)
                .ok()
                .filter(|relative| !relative.as_os_str().is_empty())
                .map(|relative| relative.display().to_string())
                .unwrap_or_else(|| entry.display().to_string()),
            None => entry.display().to_string(),
        };
        invocation.args.push(entry_arg);
        Ok(CompiledSubmission {
            output,
            program: Some(invocation),
            build_dir: None,
            keepalive: Vec::new(),
        })
    }

    fn native_tests(&self) -> Result<Option<Vec<TestResult>>> {
        let project_root = match &self.target {
            SubmissionTarget::PythonProject { root, .. } => root,
            _ => return Ok(None),
        };
        let user_requested = self.toolchain.run_pytest;
        let project_declares = project_declares_pytest(project_root);
        if !user_requested && !project_declares {
            return Ok(None);
        }
        let interpreter = self.interpreter_tool()?;
        if !interpreter.pytest_available(project_root) {
            let hint = format!(
                "检测到该项目{}，但当前 Python 环境（{}）没有安装 pytest；\
                 可运行 `{} -m pip install pytest` 后重试，或忽略原生测试",
                if user_requested {
                    "被要求运行 pytest"
                } else {
                    "声明了 pytest 测试"
                },
                interpreter.interpreter().display(),
                interpreter.interpreter().display(),
            );
            eprintln!("⚠ {hint}");
            return Ok(None);
        }
        Ok(Some(interpreter.run_pytest(project_root)?))
    }

    fn parse_diagnostics(&self, output: &CompileOutput) -> Vec<CompilerDiagnostic> {
        let tool = self
            .interpreter_tool()
            .map(|tool| {
                tool.interpreter()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "python3".into())
            })
            .unwrap_or_else(|_| "python3".into());
        let mut diags = parse_python_diagnostics(&output.diagnostic_output(), &tool);
        let base_dir = match &self.target {
            SubmissionTarget::SingleFile { path, .. } => path.parent(),
            SubmissionTarget::PythonProject { root, .. } => Some(root.as_path()),
            _ => None,
        };
        crate::analysis::native_parser::hydrate_source_snippets(&mut diags, base_dir);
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
            SubmissionTarget::PythonProject { root, .. } => {
                crate::agent::context::project_sources_with_extensions(root, &["py"])
            }
            other => Err(PadaError::Config(format!(
                "Python 后端不支持该提交目标：{other:?}"
            ))),
        }
    }

    fn workdir(&self) -> Option<&Path> {
        self.target.project_root()
    }
}

/// 项目是否声明了 pytest 测试：pytest.ini / pyproject [tool.pytest] / tests 目录。
fn project_declares_pytest(root: &Path) -> bool {
    if root.join("pytest.ini").is_file() || root.join("tox.ini").is_file() {
        return true;
    }
    if let Ok(content) = std::fs::read_to_string(root.join("pyproject.toml"))
        && (content.contains("[tool.pytest.ini_options]") || content.contains("[tool.pytest]"))
    {
        return true;
    }
    root.join("tests").is_dir()
}
