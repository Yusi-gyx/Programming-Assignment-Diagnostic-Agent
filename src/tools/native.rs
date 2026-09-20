//! C / C++ 工具链调用（Clang / GCC / CMake / CTest）
//!
//! 职责：
//! - 探测系统中的 C / C++ 编译器（优先 Clang，其次 GCC）
//! - 对单个 C / C++ 源文件做语法检查与编译
//! - 对 CMake 项目执行配置、构建、目标发现和 CTest
//!
//! 本模块只触发工具并收集原始输出；诊断解析在 `analysis::native_parser`，
//! 分类在 `analysis::classifier`。所有子进程都经过 `tools::process` 的
//! 超时、取消、输出限制和沙箱层。

use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::TestResult;
use crate::tools::process::{CommandPolicy, DEFAULT_OUTPUT_LIMIT_BYTES, SandboxMode};
use std::path::{Path, PathBuf};

/// 按语言探测系统中的原生编译器；都不存在时返回 None。
pub fn detect_native_compiler(language: Language) -> Option<PathBuf> {
    let candidates: &[&str] = match language {
        Language::C => &["clang", "gcc", "cc"],
        Language::Cpp => &["clang++", "g++", "c++"],
        _ => return None,
    };
    candidates
        .iter()
        .find(|candidate| {
            std::process::Command::new(candidate)
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success())
        })
        .map(PathBuf::from)
}

/// Clang / GCC 编译工具。
pub struct NativeCompilerTool {
    interactive: bool,
    timeout_secs: Option<u64>,
    #[allow(dead_code)]
    language: Language,
    compiler: PathBuf,
    standard: Option<String>,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
}

impl NativeCompilerTool {
    pub fn new(language: Language, compiler: impl Into<PathBuf>) -> Self {
        Self {
            interactive: false,
            timeout_secs: None,
            language,
            compiler: compiler.into(),
            standard: None,
            sandbox: SandboxMode::Off,
            max_output_bytes: 8 * DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
        }
    }

    /// 按语言探测默认编译器；不可用时返回环境错误。
    pub fn detect(language: Language) -> Result<Self> {
        let compiler = detect_native_compiler(language).ok_or_else(|| {
            PadaError::Config(format!(
                "未找到 {} 编译器（已探测 clang/gcc）；请安装 Clang 或 GCC，或使用 --{} 指定路径",
                language,
                match language {
                    Language::C => "cc",
                    _ => "cxx",
                }
            ))
        })?;
        Ok(Self::new(language, compiler))
    }

    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    /// 设置语言标准（如 `c11`、`c++17`）。
    pub fn with_standard(mut self, standard: Option<&str>) -> Self {
        self.standard = standard.map(str::to_owned);
        self
    }

    pub fn with_security(
        mut self,
        sandbox: SandboxMode,
        max_output_bytes: usize,
        memory_limit_bytes: Option<u64>,
        process_limit: Option<u64>,
    ) -> Self {
        self.sandbox = sandbox;
        self.max_output_bytes = max_output_bytes.max(1);
        self.memory_limit_bytes = memory_limit_bytes;
        self.process_limit = process_limit;
        self
    }

    /// Clang 与 GCC 的参数差异检测：clang 支持 -fno-color-diagnostics。
    fn is_clang(&self) -> bool {
        self.compiler_name().starts_with("clang")
    }

    pub fn compiler_name(&self) -> String {
        self.compiler
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.compiler.display().to_string())
    }

    /// 只做语法检查（`-fsyntax-only`），不产出文件。
    pub fn syntax_check(&self, source: &Path) -> Result<CompileOutput> {
        if !source.is_file() {
            return Err(PadaError::FileNotFound(source.display().to_string()));
        }
        let mut cmd = std::process::Command::new(&self.compiler);
        cmd.arg("-fsyntax-only").arg(source);
        if self.is_clang() {
            cmd.arg("-fno-color-diagnostics");
        }
        if let Some(standard) = &self.standard {
            cmd.arg(format!("-std={standard}"));
        }
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(source.parent()),
            || self.interactive && super::process::terminal_cancelled(),
        )?;
        Ok(CompileOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    /// 编译单文件并输出到指定路径。
    pub fn compile_file(&self, source: &Path, output: &Path) -> Result<CompileOutput> {
        if !source.is_file() {
            return Err(PadaError::FileNotFound(source.display().to_string()));
        }
        let mut cmd = std::process::Command::new(&self.compiler);
        cmd.arg(source).arg("-o").arg(output);
        if self.is_clang() {
            cmd.arg("-fno-color-diagnostics");
        }
        if let Some(standard) = &self.standard {
            cmd.arg(format!("-std={standard}"));
        }
        let run = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy_with_writable(source.parent(), output.parent()),
            || self.interactive && super::process::terminal_cancelled(),
        )?;
        Ok(CompileOutput {
            success: run.status.success(),
            stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
            exit_code: run.status.code(),
        })
    }

    fn command_policy(&self, read_only: Option<&Path>) -> CommandPolicy {
        self.command_policy_with_writable(read_only, None)
    }

    /// 编译输出目录需要可写（链接器在其中产出二进制）。
    fn command_policy_with_writable(
        &self,
        read_only: Option<&Path>,
        writable: Option<&Path>,
    ) -> CommandPolicy {
        CommandPolicy {
            timeout: self.timeout_secs.map(std::time::Duration::from_secs),
            max_output_bytes: self.max_output_bytes,
            memory_limit_bytes: self.memory_limit_bytes,
            process_limit: self.process_limit,
            sandbox: self.sandbox,
            read_only_paths: read_only.into_iter().map(Path::to_path_buf).collect(),
            writable_paths: writable.into_iter().map(Path::to_path_buf).collect(),
            clear_environment: self.sandbox != SandboxMode::Off,
        }
    }
}

/// CMake 配置 / 构建 / CTest 工具。
pub struct CMakeTool {
    interactive: bool,
    timeout_secs: Option<u64>,
    cmake: PathBuf,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
}

impl Default for CMakeTool {
    fn default() -> Self {
        Self::new()
    }
}

impl CMakeTool {
    pub fn new() -> Self {
        Self {
            interactive: false,
            timeout_secs: None,
            cmake: PathBuf::from("cmake"),
            sandbox: SandboxMode::Off,
            max_output_bytes: 8 * DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
        }
    }

    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    pub fn with_security(
        mut self,
        sandbox: SandboxMode,
        max_output_bytes: usize,
        memory_limit_bytes: Option<u64>,
        process_limit: Option<u64>,
    ) -> Self {
        self.sandbox = sandbox;
        self.max_output_bytes = max_output_bytes.max(1);
        self.memory_limit_bytes = memory_limit_bytes;
        self.process_limit = process_limit;
        self
    }

    /// `cmake -S <root> -B <build_dir>`；返回配置阶段原始输出。
    pub fn configure(&self, root: &Path, build_dir: &Path) -> Result<CompileOutput> {
        let mut cmd = std::process::Command::new(&self.cmake);
        cmd.args(["-S"]).arg(root).arg("-B").arg(build_dir);
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(root), Some(build_dir)),
            || self.interactive && super::process::terminal_cancelled(),
        )?;
        Ok(CompileOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    /// `cmake --build <build_dir> [--target <target>]`。
    pub fn build(&self, build_dir: &Path, target: Option<&str>) -> Result<CompileOutput> {
        let mut cmd = std::process::Command::new(&self.cmake);
        cmd.args(["--build"]).arg(build_dir);
        if let Some(target) = target {
            cmd.arg("--target").arg(target);
        }
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(build_dir), Some(build_dir)),
            || self.interactive && super::process::terminal_cancelled(),
        )?;
        Ok(CompileOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    /// 运行 CTest 并解析结果；构建目录没有测试时返回 None。
    pub fn ctest(&self, build_dir: &Path) -> Result<Option<Vec<TestResult>>> {
        let mut cmd = std::process::Command::new(&self.cmake);
        cmd.arg("--build")
            .arg(build_dir)
            .arg("--target")
            .arg("test");
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(build_dir), Some(build_dir)),
            || self.interactive && super::process::terminal_cancelled(),
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let results = parse_ctest_results(&stdout);
        Ok((!results.is_empty()).then_some(results))
    }

    fn command_policy(&self, read_only: Option<&Path>, writable: Option<&Path>) -> CommandPolicy {
        CommandPolicy {
            timeout: self.timeout_secs.map(std::time::Duration::from_secs),
            max_output_bytes: self.max_output_bytes,
            memory_limit_bytes: self.memory_limit_bytes,
            process_limit: self.process_limit,
            sandbox: self.sandbox,
            read_only_paths: read_only.into_iter().map(Path::to_path_buf).collect(),
            writable_paths: writable.into_iter().map(Path::to_path_buf).collect(),
            clear_environment: self.sandbox != SandboxMode::Off,
        }
    }
}

/// 扫描 CMake 构建目录中的可执行目标；跳过 CMake 内部目录与中间产物。
pub fn cmake_executables(build_dir: &Path) -> Vec<PathBuf> {
    fn visit(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if !matches!(
                    name.as_ref(),
                    "CMakeFiles" | "CMakeTmp" | ".git" | "Testing"
                ) {
                    visit(&path, out);
                }
                continue;
            }
            if name.starts_with('.') {
                continue;
            }
            let executable = entry.metadata().is_ok_and(|meta| {
                use std::os::unix::fs::PermissionsExt;
                meta.is_file() && (meta.permissions().mode() & 0o111) != 0
            });
            let is_artifact = [
                ".so",
                ".a",
                ".o",
                ".mod",
                ".mod.o",
                ".cmake",
                ".ninja",
                ".ninja_deps",
                ".ninja_log",
                ".txt",
            ]
            .iter()
            .any(|ext| name.ends_with(ext))
                || name.contains(".so.");
            if executable && !is_artifact {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    visit(build_dir, &mut out);
    out.sort();
    out.dedup();
    out
}

/// 解析 CTest 的稳定文本行。
pub fn parse_ctest_results(output: &str) -> Vec<TestResult> {
    let mut results = Vec::new();
    for line in output.lines() {
        // 形如 `    1/2 Test #1: sum_tests ...   Passed    0.00 sec`
        let Some((_, rest)) = line.split_once(" Test #") else {
            continue;
        };
        let Some((name_part, status_part)) = rest.split_once(':') else {
            continue;
        };
        let name = name_part
            .rsplit_once(' ')
            .map(|(_, name)| name)
            .unwrap_or(name_part)
            .trim();
        let passed = status_part.contains("Passed");
        let failed = status_part.contains("Failed");
        if !passed && !failed {
            continue;
        }
        results.push(TestResult {
            name: format!("ctest::{name}"),
            passed,
            actual_output: if passed {
                "Passed".into()
            } else {
                "Failed".into()
            },
            expected_output: "Passed".into(),
            runtime_error: (!passed).then(|| status_part.trim().to_owned()),
        });
    }
    results
}

// CompileOutput 在 tools::compiler 定义；此处复用同一类型避免重复。
pub use super::compiler::CompileOutput;
