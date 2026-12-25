//! 确定性诊断引擎：统一编译、测试和重复验证，不负责 CLI 展示或模型调用。
//!
//! 引擎本身是语言无关的；语言特有逻辑委托给 [`crate::languages`] 中
//! 对应的 [`LanguageBackend`](crate::languages::LanguageBackend)。

use crate::agent::progress::CancelToken;
use crate::analysis::classifier::classify_compile_diagnostics;
use crate::analysis::error_parser::{CompilerDiagnostic, Severity};
use crate::analysis::hint::generate_compile_hint;
use crate::config::effort::EffortPolicy;
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::languages::ToolchainOverrides;
use crate::models::{Diagnostic, HintLevel, TestResult};
use crate::report::{CompileReportEntry, DiagnosticReport};
use crate::tools::compiler::CompileOutput;
use crate::tools::process::SandboxMode;
use crate::tools::runner::{Runner, TestCase, TestRunner};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// 学生提交目标；单文件带语言，项目按构建系统区分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmissionTarget {
    /// 单文件提交；语言由扩展名识别或显式指定。
    SingleFile { language: Language, path: PathBuf },
    /// Cargo 多文件项目。
    CargoProject {
        root: PathBuf,
        selected_bin: Option<String>,
    },
    /// CMake 项目；C 与 C++ 是不同语言模式。
    CMakeProject {
        language: Language,
        root: PathBuf,
        selected_target: Option<String>,
    },
    /// Python 项目；必须显式指定入口文件。
    PythonProject { root: PathBuf, entry: PathBuf },
}

impl SubmissionTarget {
    /// 确定性识别提交目标。
    ///
    /// - 单文件按扩展名识别语言；未知扩展名且未显式指定语言时报错。
    /// - 目录按清单文件识别：Cargo.toml → Cargo 项目；
    ///   CMakeLists.txt → CMake 项目（需显式 C 或 C++）；
    ///   其他目录视为 Python 项目，需显式入口文件。
    pub fn detect(
        code: Option<&Path>,
        project: Option<&Path>,
        language: Option<Language>,
        entry: Option<&Path>,
        target: Option<&str>,
    ) -> Result<Self> {
        match (code, project) {
            (Some(path), None) => {
                if path.is_dir() {
                    return Self::detect_directory(path, language, entry, target);
                }
                let resolved = match language {
                    Some(language) => {
                        let extension = path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .unwrap_or_default();
                        if !language.matches_extension(extension) {
                            return Err(PadaError::Config(format!(
                                "文件扩展名 .{extension} 与指定的语言 {language} 不一致"
                            )));
                        }
                        language
                    }
                    None => crate::language::detect_single_file_language(path).ok_or_else(
                        || {
                            PadaError::Config(format!(
                                "无法从文件 {} 的扩展名识别语言；请使用 --language rust|c|cpp|python 指定",
                                path.display()
                            ))
                        },
                    )?,
                };
                Ok(Self::SingleFile {
                    language: resolved,
                    path: path.to_path_buf(),
                })
            }
            (None, Some(root)) => {
                let root = if root.is_file() {
                    match root.parent() {
                        Some(parent) if !parent.as_os_str().is_empty() => parent,
                        _ => Path::new("."),
                    }
                } else {
                    root
                };
                Self::detect_directory(root, language, entry, target)
            }
            _ => Err(PadaError::Config(
                "必须且只能提供一个源码文件或项目目录".into(),
            )),
        }
    }

    fn detect_directory(
        root: &Path,
        language: Option<Language>,
        entry: Option<&Path>,
        target: Option<&str>,
    ) -> Result<Self> {
        if !root.is_dir() {
            return Err(PadaError::FileNotFound(root.display().to_string()));
        }
        if root.join("Cargo.toml").is_file() {
            if let Some(language) = language
                && language != Language::Rust
            {
                return Err(PadaError::Config(format!(
                    "Cargo 项目仅支持 Rust，与指定的 --language {language} 不一致"
                )));
            }
            return Ok(Self::CargoProject {
                root: root.to_path_buf(),
                selected_bin: target.map(str::to_owned),
            });
        }
        if root.join("CMakeLists.txt").is_file() {
            let language = language.ok_or_else(|| {
                PadaError::Config(
                    "CMake 项目无法从清单唯一判断 C 还是 C++；请使用 --language c 或 --language cpp 指定"
                        .into(),
                )
            })?;
            if !matches!(language, Language::C | Language::Cpp) {
                return Err(PadaError::Config(format!(
                    "CMake 项目只支持 C 或 C++，不支持 {language}"
                )));
            }
            return Ok(Self::CMakeProject {
                language,
                root: root.to_path_buf(),
                selected_target: target.map(str::to_owned),
            });
        }
        if let Some(language) = language
            && language != Language::Python
        {
            return Err(PadaError::Config(format!(
                "目录 {} 未找到 {} 项目清单（Cargo.toml / CMakeLists.txt）；请检查目录或改用 --code 传入单文件",
                root.display(),
                language
            )));
        }
        // Python 项目：显式入口文件
        let entry = entry.ok_or_else(|| {
            PadaError::Config(
                "无法唯一判断该项目的入口文件；请使用 --entry <main.py> 指定，或直接用 --code 传入单文件"
                    .into(),
            )
        })?;
        let entry_path = if entry.is_absolute() {
            entry.to_path_buf()
        } else {
            root.join(entry)
        };
        if !entry_path.is_file() {
            return Err(PadaError::FileNotFound(entry_path.display().to_string()));
        }
        if entry_path.extension().and_then(|ext| ext.to_str()) != Some("py") {
            return Err(PadaError::Config(format!(
                "Python 项目入口必须是 .py 文件：{}",
                entry_path.display()
            )));
        }
        Ok(Self::PythonProject {
            root: root.to_path_buf(),
            entry: entry_path,
        })
    }

    /// 兼容旧调用：按 Rust 单文件 / Cargo 项目解析。
    pub fn from_paths(
        code: Option<&Path>,
        project: Option<&Path>,
        selected_bin: Option<&str>,
    ) -> Result<Self> {
        match (code, project) {
            (Some(path), None) => Ok(Self::SingleFile {
                language: Language::Rust,
                path: path.to_path_buf(),
            }),
            (None, Some(root)) => Ok(Self::CargoProject {
                root: root.to_path_buf(),
                selected_bin: selected_bin.map(str::to_owned),
            }),
            _ => Err(PadaError::Config(
                "必须且只能提供一个 Rust 单文件或 Cargo 项目".into(),
            )),
        }
    }

    /// 目标语言。
    pub fn language(&self) -> Language {
        match self {
            Self::SingleFile { language, .. } | Self::CMakeProject { language, .. } => *language,
            Self::CargoProject { .. } => Language::Rust,
            Self::PythonProject { .. } => Language::Python,
        }
    }

    pub fn project_root(&self) -> Option<&Path> {
        match self {
            Self::SingleFile { .. } => None,
            Self::CargoProject { root, .. }
            | Self::CMakeProject { root, .. }
            | Self::PythonProject { root, .. } => Some(root),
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
    /// 编译器 / 解释器路径与语言标准覆盖。
    pub toolchain: ToolchainOverrides,
}

/// 外部用例的可执行调用；解释型语言是解释器 + 入口参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramInvocation {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl ProgramInvocation {
    pub fn binary(path: impl Into<PathBuf>) -> Self {
        Self {
            program: path.into(),
            args: Vec::new(),
        }
    }
}

pub struct CompiledSubmission {
    pub output: CompileOutput,
    pub program: Option<ProgramInvocation>,
    /// CMake 项目构建目录，供 `native_tests_for` 复用避免二次构建。
    pub(crate) build_dir: Option<PathBuf>,
    /// 保证临时产物在调用方使用期间仍存在（RAII 字段，不直接读取）。
    #[allow(dead_code)]
    pub(crate) keepalive: Vec<std::sync::Arc<tempfile::TempDir>>,
}

#[derive(Debug)]
pub struct CompileAnalysis {
    pub diagnostics: Vec<CompilerDiagnostic>,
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
    cancel: Option<CancelToken>,
    backend: Box<dyn crate::languages::LanguageBackend>,
}

impl DiagnosticEngine {
    /// 构造诊断引擎；工具链不可用时返回环境错误。
    pub fn try_new(request: DiagnosisRequest) -> Result<Self> {
        let interactive = std::io::stdin().is_terminal();
        let backend = crate::languages::backend_for_with_cancel(&request, interactive, None)?;
        Ok(Self {
            request,
            interactive,
            cancel: None,
            backend,
        })
    }

    pub fn new(request: DiagnosisRequest) -> Self {
        let interactive = std::io::stdin().is_terminal();
        let backend = crate::languages::backend_for_with_cancel(&request, interactive, None)
            .expect("语言后端构造失败在 try_new 中以错误返回");
        Self {
            request,
            interactive,
            cancel: None,
            backend,
        }
    }

    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        let backend = crate::languages::backend_for_with_cancel(
            &self.request,
            interactive,
            self.cancel.clone(),
        )
        .expect("语言后端构造失败在 try_new 中以错误返回");
        self.backend = backend;
        self
    }

    /// 绑定协作式取消令牌（用于 Web SSE 带外取消与 CLI 统一取消）。
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel.clone());
        let backend = crate::languages::backend_for_with_cancel(
            &self.request,
            self.interactive,
            Some(cancel),
        )
        .expect("语言后端构造失败在 try_new 中以错误返回");
        self.backend = backend;
        self
    }

    pub fn request(&self) -> &DiagnosisRequest {
        &self.request
    }

    pub fn language(&self) -> Language {
        self.request.target.language()
    }

    pub fn check_toolchain(&self) -> Result<()> {
        crate::languages::backend_for(&self.request, self.interactive)?;
        Ok(())
    }

    pub fn compile(&self, needs_binary: bool) -> Result<CompiledSubmission> {
        if needs_binary {
            self.backend.build()
        } else {
            Ok(CompiledSubmission {
                output: self.backend.check()?,
                program: None,
                build_dir: None,
                keepalive: Vec::new(),
            })
        }
    }

    /// 以显式覆盖的目标构建（CMake/Cargo 目标选择后重新构建）。
    pub fn compile_with_target(
        &self,
        target: &str,
        needs_binary: bool,
    ) -> Result<CompiledSubmission> {
        let mut request = self.request.clone();
        match &mut request.target {
            SubmissionTarget::CargoProject { selected_bin, .. } => {
                *selected_bin = Some(target.to_owned());
            }
            SubmissionTarget::CMakeProject {
                selected_target, ..
            } => {
                *selected_target = Some(target.to_owned());
            }
            _ => return self.compile(needs_binary),
        }
        let backend = crate::languages::backend_for_with_cancel(
            &request,
            self.interactive,
            self.cancel.clone(),
        )?;
        if needs_binary {
            backend.build()
        } else {
            Ok(CompiledSubmission {
                output: backend.check()?,
                program: None,
                build_dir: None,
                keepalive: Vec::new(),
            })
        }
    }

    pub fn analyze_compile(&self, output: &CompileOutput) -> Result<CompileAnalysis> {
        if output.success {
            return Ok(CompileAnalysis {
                diagnostics: Vec::new(),
                classified: Vec::new(),
            });
        }
        let diagnostics = self.backend.parse_diagnostics(output);
        if diagnostics.is_empty() {
            let detail = if output.stderr.trim().is_empty() {
                String::from("工具未返回错误详情")
            } else {
                output.stderr.trim().chars().take(500).collect()
            };
            return Err(PadaError::Run(format!(
                "编译工具异常退出（退出码：{}），且没有可解析的诊断：{detail}",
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
        let mut report = DiagnosticReport::new().with_language(self.language());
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
                references: Vec::new(),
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
        if let Some(native) = self.backend.native_tests_for(compiled)? {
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
        let invocation = compiled.program.as_ref().ok_or_else(|| {
            PadaError::Config("没有可运行程序，无法执行 stdin/stdout 测试".into())
        })?;
        let limits = &self.request.limits;
        // 显式启用 ASan 时，Linux x86_64 影子内存需要超大虚拟地址空间映射，
        // 仅放宽 RLIMIT_AS，保留超时、RLIMIT_CPU、RLIMIT_FSIZE、进程数与沙箱隔离。
        let run_memory = if matches!(self.language(), Language::C | Language::Cpp)
            && self.request.toolchain.sanitize == crate::tools::native::SanitizerMode::Address
        {
            None
        } else {
            limits.run_memory_bytes
        };
        let mut runner = Runner::new()
            .with_interactive(self.interactive)
            .with_timeout(limits.run_timeout_secs)
            .with_security(
                limits.sandbox,
                limits.max_output_bytes,
                run_memory,
                limits.process_limit,
            );
        if let Some(cancel) = &self.cancel {
            runner = runner.with_cancel(cancel.clone());
        }
        if let Some(workdir) = self.backend.workdir() {
            runner = runner.with_workdir(workdir);
        }
        results.extend(TestRunner::with_runner(runner).run_tests_with_progress(
            invocation,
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
            let compile_consistent = compile_signature(&compiled.output, self.backend.as_ref())
                == compile_signature(baseline_compile, self.backend.as_ref());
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

    /// 供模型使用的源码上下文（按语言后端收集）。
    pub fn source_context(&self) -> Result<String> {
        self.backend.source_context()
    }
}

fn compile_signature(
    output: &CompileOutput,
    backend: &dyn crate::languages::LanguageBackend,
) -> Vec<String> {
    if output.success {
        return vec!["success".into()];
    }
    backend
        .parse_diagnostics(output)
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

// 兼容旧测试与调用点的导出。
pub use crate::tools::compiler::{CargoBinary, CargoBuildOutput};
