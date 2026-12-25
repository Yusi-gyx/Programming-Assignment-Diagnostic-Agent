//! 语言后端：把语言特有逻辑集中在各自模块中。
//!
//! 每个 [`LanguageBackend`] 覆盖：工具链探测、语法/编译检查、构建、
//! 可执行目标发现、原生测试、诊断解析、知识点映射、修改方向和
//! 源码上下文收集。诊断工作流（`agent::workflow`）对所有语言共用，
//! 不包含 `if language == ...` 分支。

pub mod c_backend;
pub mod cpp_backend;
pub mod python_backend;
pub mod rust_backend;

use crate::agent::progress::CancelToken;
use crate::agent::workflow::{CompiledSubmission, DiagnosisRequest};
use crate::analysis::error_parser::CompilerDiagnostic;
use crate::error::Result;
use crate::language::Language;
use crate::models::Diagnostic;
use crate::models::TestResult;
use crate::tools::compiler::CompileOutput;
use crate::tools::native::NativeCompilerTool;
use crate::tools::python::PythonTool;
use std::path::{Path, PathBuf};

/// 语言后端统一接口；实现保证各语言能力边界一致。
pub trait LanguageBackend {
    /// 后端归属语言。
    fn language(&self) -> Language;

    /// 语法 / 编译检查，不要求产出可执行程序。
    fn check(&self) -> Result<CompileOutput>;

    /// 构建产出可执行调用；解释型语言返回解释器调用。
    fn build(&self) -> Result<CompiledSubmission>;

    /// 原生测试（cargo test / ctest / pytest）；不支持或未启用返回 None。
    fn native_tests(&self) -> Result<Option<Vec<TestResult>>>;

    /// 使用已构建的编译产物运行原生测试，避免 CMake 项目重复构建。
    fn native_tests_for(&self, _compiled: &CompiledSubmission) -> Result<Option<Vec<TestResult>>> {
        self.native_tests()
    }

    /// 解析检查/构建输出为结构化诊断。
    fn parse_diagnostics(&self, output: &CompileOutput) -> Vec<CompilerDiagnostic>;

    /// 单条诊断的知识点映射。
    fn classify(&self, diag: &CompilerDiagnostic) -> Diagnostic;

    /// 修改方向（Level 4 基础提示）。
    fn direction(&self, diag: &CompilerDiagnostic) -> Option<String>;

    /// 供模型使用的源码上下文。
    fn source_context(&self) -> Result<String>;

    /// 外部用例执行的工作目录；None 表示当前目录。
    fn workdir(&self) -> Option<&Path>;
}

/// 工具链覆盖配置（CLI / 配置文件传入；None 时按语言探测）。
#[derive(Debug, Clone, Default)]
pub struct ToolchainOverrides {
    pub cc: Option<PathBuf>,
    pub cxx: Option<PathBuf>,
    pub python: Option<PathBuf>,
    pub c_std: Option<String>,
    pub cpp_std: Option<String>,
    /// C / C++ 单文件编译运行期的 Sanitizer 策略（默认 `Auto` 启用轻量 UBSan）。
    pub sanitize: crate::tools::native::SanitizerMode,
    /// 是否要求运行 Python 原生测试（pytest）。
    pub run_pytest: bool,
}

/// 为诊断请求选择语言后端。
pub fn backend_for(
    request: &DiagnosisRequest,
    interactive: bool,
) -> Result<Box<dyn LanguageBackend>> {
    backend_for_with_cancel(request, interactive, None)
}

/// 为诊断请求选择语言后端，并绑定协作式取消令牌。
pub fn backend_for_with_cancel(
    request: &DiagnosisRequest,
    interactive: bool,
    cancel: Option<CancelToken>,
) -> Result<Box<dyn LanguageBackend>> {
    let target = request.target.clone();
    match &target {
        crate::agent::workflow::SubmissionTarget::SingleFile { language, .. }
        | crate::agent::workflow::SubmissionTarget::CMakeProject { language, .. } => match language
        {
            Language::Rust => Ok(Box::new(rust_backend::RustBackend::new(
                target,
                request.limits.clone(),
                interactive,
                cancel,
            ))),
            Language::C => Ok(Box::new(c_backend::CBackend::new(
                target,
                request.limits.clone(),
                &request.toolchain,
                interactive,
                cancel,
            ))),
            Language::Cpp => Ok(Box::new(cpp_backend::CppBackend::new(
                target,
                request.limits.clone(),
                &request.toolchain,
                interactive,
                cancel,
            ))),
            Language::Python => Ok(Box::new(python_backend::PythonBackend::new(
                target,
                request.limits.clone(),
                &request.toolchain,
                interactive,
                cancel,
            ))),
        },
        crate::agent::workflow::SubmissionTarget::CargoProject { .. } => Ok(Box::new(
            rust_backend::RustBackend::new(target, request.limits.clone(), interactive, cancel),
        )),
        crate::agent::workflow::SubmissionTarget::PythonProject { .. } => {
            Ok(Box::new(python_backend::PythonBackend::new(
                target,
                request.limits.clone(),
                &request.toolchain,
                interactive,
                cancel,
            )))
        }
    }
}

/// 按 `ExecutionLimits` 构造原生编译工具。
pub(crate) fn native_compiler_tool(
    language: Language,
    compiler: Option<&Path>,
    standard: Option<&str>,
    sanitizer: crate::tools::native::SanitizerMode,
    limits: &crate::agent::workflow::ExecutionLimits,
    interactive: bool,
    cancel: Option<&CancelToken>,
) -> Result<NativeCompilerTool> {
    let mut tool = match compiler {
        Some(path) => NativeCompilerTool::new(language, path),
        None => NativeCompilerTool::detect(language)?,
    };
    tool = tool
        .with_interactive(interactive)
        .with_timeout(limits.compile_timeout_secs)
        .with_standard(standard)
        .with_sanitizer(sanitizer)
        .with_security(
            limits.sandbox,
            limits.max_output_bytes.saturating_mul(8),
            limits.compile_memory_bytes,
            None,
        );
    if let Some(cancel) = cancel {
        tool = tool.with_cancel(cancel.clone());
    }
    Ok(tool)
}

/// 按 `ExecutionLimits` 构造 Python 解释器工具。
pub(crate) fn python_tool(
    interpreter: Option<&Path>,
    limits: &crate::agent::workflow::ExecutionLimits,
    interactive: bool,
    cancel: Option<&CancelToken>,
) -> Result<PythonTool> {
    let mut tool = match interpreter {
        Some(path) => PythonTool::new(path),
        None => PythonTool::detect()?,
    };
    tool = tool
        .with_interactive(interactive)
        .with_timeout(limits.compile_timeout_secs)
        .with_security(
            limits.sandbox,
            limits.max_output_bytes.saturating_mul(8),
            limits.compile_memory_bytes,
            None,
        );
    if let Some(cancel) = cancel {
        tool = tool.with_cancel(cancel.clone());
    }
    Ok(tool)
}
