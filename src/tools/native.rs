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

use crate::agent::progress::CancelToken;
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::TestResult;
use crate::tools::process::{CommandPolicy, DEFAULT_OUTPUT_LIMIT_BYTES, SandboxMode};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// C / C++ 单文件编译运行期的 Sanitizer 策略。
///
/// - `Auto`（默认）：尝试启用轻量 UBSan（`-fsanitize=undefined -fno-sanitize-recover=all`），
///   完全兼容 `RLIMIT_AS=256MiB`；若编译器缺少 libubsan 则静默降级为普通 `-g` 编译。
/// - `Ubsan`：显式启用 UBSan。
/// - `Address`：启用 ASan + UBSan（并在运行测试时放宽 `RLIMIT_AS` 以允许 ASan 影子内存映射）。
/// - `Off`：关闭 Sanitizer。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum SanitizerMode {
    #[default]
    Auto,
    Ubsan,
    Address,
    Off,
}

impl std::fmt::Display for SanitizerMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Ubsan => "ubsan",
            Self::Address => "address",
            Self::Off => "off",
        })
    }
}

/// 按语言探测系统中的原生编译器；都不存在时返回 None。
///
/// Windows 上优先选择自包含的 MinGW `gcc`/`g++`（无需额外 `vcvars` 环境即可链接），
/// 类 Unix 平台保持优先 Clang、其次 GCC。
pub fn detect_native_compiler(language: Language) -> Option<PathBuf> {
    #[cfg(windows)]
    let candidates: &[&str] = match language {
        Language::C => &["gcc", "clang", "cc"],
        Language::Cpp => &["g++", "clang++", "c++"],
        _ => return None,
    };
    #[cfg(not(windows))]
    let candidates: &[&str] = match language {
        Language::C => &["clang", "gcc", "cc"],
        Language::Cpp => &["clang++", "g++", "c++"],
        _ => return None,
    };
    candidates
        .iter()
        .find(|candidate| {
            let mut cmd = std::process::Command::new(candidate);
            cmd.arg("--version");
            super::process::hide_console_window(&mut cmd);
            cmd.output().is_ok_and(|output| output.status.success())
        })
        .map(PathBuf::from)
}

/// 探测当前默认 C / C++ 编译器是否支持链接并运行 UBSan（`-fsanitize=undefined`）。
pub fn ubsan_supported(language: Language) -> bool {
    let Ok(tool) = NativeCompilerTool::detect(language) else {
        return false;
    };
    let Ok(dir) = tempfile::tempdir() else {
        return false;
    };
    let ext = match language {
        Language::Cpp => "cpp",
        Language::C => "c",
        _ => return false,
    };
    let src = dir.path().join(format!("probe.{ext}"));
    let bin = dir
        .path()
        .join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    if std::fs::write(&src, "int main(void) { return 0; }\n").is_err() {
        return false;
    }
    tool.with_sanitizer(SanitizerMode::Ubsan)
        .with_timeout(15)
        .compile_file(&src, &bin)
        .is_ok_and(|out| out.success && bin.is_file())
}

/// 探测系统是否安装了 CMake。
pub fn detect_cmake() -> bool {
    let mut cmd = std::process::Command::new("cmake");
    cmd.arg("--version");
    super::process::hide_console_window(&mut cmd);
    cmd.output().is_ok_and(|output| output.status.success())
}

/// Clang / GCC 编译工具。
pub struct NativeCompilerTool {
    interactive: bool,
    timeout_secs: Option<u64>,
    language: Language,
    compiler: PathBuf,
    standard: Option<String>,
    sanitizer: SanitizerMode,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
    cancel: Option<CancelToken>,
}

impl NativeCompilerTool {
    pub fn new(language: Language, compiler: impl Into<PathBuf>) -> Self {
        Self {
            interactive: false,
            timeout_secs: None,
            language,
            compiler: compiler.into(),
            standard: None,
            sanitizer: SanitizerMode::Off,
            sandbox: SandboxMode::Off,
            max_output_bytes: 8 * DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
            cancel: None,
        }
    }

    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel);
        self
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

    /// 设置运行期 Sanitizer 策略（仅影响 `compile_file` 产物）。
    pub fn with_sanitizer(mut self, sanitizer: SanitizerMode) -> Self {
        self.sanitizer = sanitizer;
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

    fn language_flag(&self) -> &'static str {
        match self.language {
            Language::Cpp => "c++",
            _ => "c",
        }
    }

    fn default_standard(&self) -> &'static str {
        match self.language {
            Language::Cpp => "c++17",
            _ => "c11",
        }
    }

    /// 只做语法检查（`-fsyntax-only`），不产出文件。
    ///
    /// 显式传递 `-x c` / `-x c++`，使无扩展名或 `.h` 头文件也能按指定语言检查。
    pub fn syntax_check(&self, source: &Path) -> Result<CompileOutput> {
        if !source.is_file() {
            return Err(PadaError::FileNotFound(source.display().to_string()));
        }
        let mut cmd = std::process::Command::new(&self.compiler);
        cmd.arg("-fsyntax-only")
            .arg("-x")
            .arg(self.language_flag())
            .arg(source);
        if self.is_clang() {
            cmd.arg("-fno-color-diagnostics");
        }
        let standard = self
            .standard
            .as_deref()
            .unwrap_or_else(|| self.default_standard());
        cmd.arg(format!("-std={standard}"));
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(source.parent()),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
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
        let sanitizer_flags: &[&str] = match self.sanitizer {
            SanitizerMode::Auto | SanitizerMode::Ubsan => &[
                "-g",
                "-fno-omit-frame-pointer",
                "-fsanitize=undefined",
                "-fno-sanitize-recover=all",
            ],
            SanitizerMode::Address => &[
                "-g",
                "-fno-omit-frame-pointer",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
            ],
            SanitizerMode::Off => &["-g"],
        };
        let first = self.run_compile_with_flags(source, output, sanitizer_flags)?;
        if !first.success
            && self.sanitizer == SanitizerMode::Auto
            && sanitizer_toolchain_unsupported(&first.stderr)
        {
            return self.run_compile_with_flags(source, output, &["-g"]);
        }
        Ok(first)
    }

    fn run_compile_with_flags(
        &self,
        source: &Path,
        output: &Path,
        extra_flags: &[&str],
    ) -> Result<CompileOutput> {
        let mut cmd = std::process::Command::new(&self.compiler);
        cmd.arg("-x")
            .arg(self.language_flag())
            .arg(source)
            .args(extra_flags)
            .arg("-o")
            .arg(output);
        if self.is_clang() {
            cmd.arg("-fno-color-diagnostics");
        }
        let standard = self
            .standard
            .as_deref()
            .unwrap_or_else(|| self.default_standard());
        cmd.arg(format!("-std={standard}"));
        let run = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy_with_writable(source.parent(), output.parent()),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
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
            cancel_token: self.cancel.clone(),
        }
    }
}

/// CMake 配置 / 构建 / CTest 工具。
pub struct CMakeTool {
    interactive: bool,
    timeout_secs: Option<u64>,
    cmake: PathBuf,
    language: Option<Language>,
    compiler: Option<PathBuf>,
    standard: Option<String>,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
    cancel: Option<CancelToken>,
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
            language: None,
            compiler: None,
            standard: None,
            sandbox: SandboxMode::Off,
            max_output_bytes: 8 * DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
            cancel: None,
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

    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel);
        self
    }

    pub fn with_toolchain(
        mut self,
        language: Language,
        compiler: Option<&Path>,
        standard: Option<&str>,
    ) -> Self {
        self.language = Some(language);
        self.compiler = compiler.map(Path::to_path_buf);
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

    fn ensure_available(&self) -> Result<()> {
        if self.cmake == Path::new("cmake") && !detect_cmake() {
            return Err(PadaError::Config(
                "未找到 cmake；诊断 C/C++ CMake 项目需要先安装 CMake".into(),
            ));
        }
        Ok(())
    }

    /// `cmake -S <root> -B <build_dir>`；返回配置阶段原始输出。
    pub fn configure(&self, root: &Path, build_dir: &Path) -> Result<CompileOutput> {
        self.ensure_available()?;
        let mut cmd = std::process::Command::new(&self.cmake);
        cmd.args(["-S"]).arg(root).arg("-B").arg(build_dir);
        if let (Some(language), Some(compiler)) = (self.language, self.compiler.as_deref()) {
            let var = match language {
                Language::Cpp => "CMAKE_CXX_COMPILER",
                _ => "CMAKE_C_COMPILER",
            };
            cmd.arg(format!("-D{var}={}", compiler.display()));
        }
        if let (Some(language), Some(standard)) = (self.language, self.standard.as_deref())
            && let Some(numeric) = cmake_standard_value(standard)
        {
            let var = match language {
                Language::Cpp => "CMAKE_CXX_STANDARD",
                _ => "CMAKE_C_STANDARD",
            };
            cmd.arg(format!("-D{var}={numeric}"));
        }
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(root), Some(build_dir)),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;
        Ok(CompileOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    /// `cmake --build <build_dir> [--target <target>]`；沙箱内同时挂载源码根目录 `root`。
    pub fn build(
        &self,
        root: &Path,
        build_dir: &Path,
        target: Option<&str>,
    ) -> Result<CompileOutput> {
        self.ensure_available()?;
        let mut cmd = std::process::Command::new(&self.cmake);
        cmd.args(["--build"]).arg(build_dir);
        if let Some(target) = target {
            cmd.arg("--target").arg(target);
        }
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(root), Some(build_dir)),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;
        Ok(CompileOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    /// 运行 CTest 并解析结果；构建目录没有测试时返回 None。
    pub fn ctest(&self, root: &Path, build_dir: &Path) -> Result<Option<Vec<TestResult>>> {
        self.ensure_available()?;
        let mut cmd = std::process::Command::new(&self.cmake);
        cmd.arg("--build")
            .arg(build_dir)
            .arg("--target")
            .arg("test");
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(root), Some(build_dir)),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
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
            cancel_token: self.cancel.clone(),
        }
    }
}

fn cmake_standard_value(standard: &str) -> Option<&str> {
    let trimmed = standard.trim();
    let numeric = trimmed
        .strip_prefix("gnu++")
        .or_else(|| trimmed.strip_prefix("c++"))
        .or_else(|| trimmed.strip_prefix("gnu"))
        .or_else(|| trimmed.strip_prefix('c'))
        .unwrap_or(trimmed);
    (!numeric.is_empty() && numeric.chars().all(|c| c.is_ascii_digit())).then_some(numeric)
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
                if !meta.is_file() {
                    return false;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    (meta.permissions().mode() & 0o111) != 0
                }
                #[cfg(not(unix))]
                {
                    name.to_ascii_lowercase().ends_with(".exe")
                }
            });
            let lower_name = name.to_ascii_lowercase();
            let is_artifact = [
                ".so",
                ".dylib",
                ".dll",
                ".lib",
                ".pdb",
                ".exp",
                ".ilk",
                ".obj",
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
            .any(|ext| lower_name.ends_with(ext))
                || lower_name.contains(".so.");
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
        // 形如 `    1/2 Test #1: sum_tests ........................   Passed    0.00 sec`
        // 或   `    2/2 Test #2: bad_case .........................***Failed    0.01 sec`
        let Some((_, rest)) = line.split_once(" Test #") else {
            continue;
        };
        let Some((_, after_id)) = rest.split_once(':') else {
            continue;
        };
        let after_id = after_id.trim();
        let (name, tail) = if let Some(dots) = after_id.find("...") {
            (
                after_id[..dots].trim(),
                after_id[dots..].trim_start_matches('.').trim(),
            )
        } else if let Some((name, tail)) = after_id.split_once(char::is_whitespace) {
            (name.trim(), tail.trim())
        } else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let status_token = tail.split_whitespace().next().unwrap_or("");
        let passed = status_token == "Passed";
        let failed = status_token.contains("Failed")
            || status_token.contains("Timeout")
            || status_token.starts_with("***");
        if !passed && !failed {
            continue;
        }
        results.push(TestResult {
            name: format!("ctest::{name}"),
            passed,
            actual_output: if passed {
                "Passed".into()
            } else {
                status_token.trim_start_matches('*').to_owned()
            },
            expected_output: "Passed".into(),
            runtime_error: (!passed).then(|| tail.to_owned()),
        });
    }
    results
}

// CompileOutput 在 tools::compiler 定义；此处复用同一类型避免重复。
pub use super::compiler::CompileOutput;

fn sanitizer_toolchain_unsupported(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("unrecognized command-line option")
        || lower.contains("unrecognized option")
        || lower.contains("unsupported option")
        || lower.contains("cannot find -lubsan")
        || lower.contains("libubsan")
        || lower.contains("clang_rt.ubsan")
        || lower.contains("__ubsan")
        || lower.contains("not supported on target")
        || lower.contains("is not supported for target")
        || lower.contains("sanitize=undefined")
        || lower.contains("sanitizer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ctest_names_and_statuses_without_confusing_name_for_status() {
        let output = "\
    1/2 Test #1: sum_tests ........................   Passed    0.00 sec
    2/2 Test #2: test_passed_case .................***Failed    0.01 sec
";
        let results = parse_ctest_results(output);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].name, "ctest::sum_tests");
        assert!(results[0].passed);
        assert_eq!(results[1].name, "ctest::test_passed_case");
        assert!(!results[1].passed);
        assert!(results[1].runtime_error.is_some());
    }

    #[test]
    fn detects_windows_mingw_and_clang_missing_ubsan_errors() {
        assert!(sanitizer_toolchain_unsupported(
            "ld.exe: cannot find -lubsan: No such file or directory"
        ));
        assert!(sanitizer_toolchain_unsupported(
            "clang: error: unsupported option '-fsanitize=undefined' for target 'x86_64-pc-windows-gnu'"
        ));
        assert!(sanitizer_toolchain_unsupported(
            "undefined reference to `__ubsan_handle_out_of_bounds'"
        ));
        assert!(!sanitizer_toolchain_unsupported(
            "main.c:4:5: error: expected ';' before 'return'"
        ));
    }
}
