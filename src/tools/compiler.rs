//! 编译工具（CompilerTool）
//!
//! 职责：
//! - 调用 `rustc` 编译单个 Rust 源文件
//! - 调用 `cargo check` / `cargo build` / `cargo test` 处理 Cargo 项目
//! - 从 Cargo JSON 消息中提取诊断和可执行产物
//! - 捕获编译输出（stdout / stderr / 退出码）
//!
//! 本模块只负责「触发编译并收集原始输出」，
//! 错误信息的解析与分类在 `analysis` 模块完成（开发计划第 5 步）。
//!
//! 设计原则：确定性逻辑由 Rust 完成，不依赖 LLM。

use crate::agent::progress::CancelToken;
use crate::error::{PadaError, Result};
use crate::models::TestResult;
use crate::tools::process::{CommandPolicy, DEFAULT_OUTPUT_LIMIT_BYTES, SandboxMode};
use std::path::{Path, PathBuf};

// ============================================================
// 编译输出
// ============================================================

/// 编译输出结果
///
/// 封装一次编译调用的全部原始信息。
/// 后续由错误解析模块（`analysis`）进一步处理。
#[derive(Debug, Clone)]
pub struct CompileOutput {
    /// 编译是否成功（退出码为 0 视为成功）
    pub success: bool,
    /// 标准输出
    pub stdout: String,
    /// 标准错误（rustc 的错误信息通常在此）
    pub stderr: String,
    /// 退出码；被信号杀死时为 None
    pub exit_code: Option<i32>,
}

impl CompileOutput {
    /// 合并 rustc stderr 和 Cargo stdout JSON，供诊断解析器统一处理。
    pub fn diagnostic_output(&self) -> String {
        if self.stdout.is_empty() {
            return self.stderr.clone();
        }
        if self.stderr.is_empty() {
            return self.stdout.clone();
        }
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// `cargo build` 产生的可执行目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoBinary {
    pub name: String,
    pub path: PathBuf,
}

/// Cargo 构建结果及可供 stdin/stdout 用例运行的二进制。
#[derive(Debug)]
pub struct CargoBuildOutput {
    pub compile: CompileOutput,
    pub binaries: Vec<CargoBinary>,
    /// 未显式设置 target dir 时，保证临时构建产物在调用方使用期间仍存在。
    _target_dir: Option<tempfile::TempDir>,
}

impl CargoBuildOutput {
    /// 取出临时构建目录的所有权，供调用方延长产物生命周期。
    pub fn take_target_dir(&mut self) -> Option<tempfile::TempDir> {
        self._target_dir.take()
    }
}

/// `cargo test` 的确定性执行结果。
#[derive(Debug, Clone)]
pub struct CargoTestOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub results: Vec<TestResult>,
}

// ============================================================
// 编译工具
// ============================================================

/// 编译工具
///
/// 封装 rustc / cargo 的调用细节，使上层无需关心命令行构造。
pub struct CompilerTool {
    interactive: bool,
    timeout_secs: Option<u64>,
    /// rustc 可执行文件路径，默认 "rustc"
    rustc_path: PathBuf,
    /// cargo 可执行文件路径，默认 "cargo"
    cargo_path: PathBuf,
    /// 编译使用的 edition，默认 "2021"
    edition: String,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
    target_dir: Option<PathBuf>,
    cancel: Option<CancelToken>,
}

impl Default for CompilerTool {
    fn default() -> Self {
        Self::new()
    }
}

impl CompilerTool {
    /// 创建默认配置的编译工具
    pub fn new() -> Self {
        Self {
            interactive: false,
            timeout_secs: None,
            rustc_path: PathBuf::from("rustc"),
            cargo_path: PathBuf::from("cargo"),
            edition: String::from("2021"),
            sandbox: SandboxMode::Off,
            max_output_bytes: 8 * DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
            target_dir: None,
            cancel: None,
        }
    }

    /// 绑定协作式取消令牌；设置后优先由令牌驱动取消，不再从 stdin 抢读输入。
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// 自定义 rustc 路径（便于测试或使用特定工具链）
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// 设置每个 rustc/cargo 子进程的最长执行时间。
    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    pub fn with_rustc(mut self, path: impl Into<PathBuf>) -> Self {
        self.rustc_path = path.into();
        self
    }

    /// 自定义 cargo 路径
    pub fn with_cargo(mut self, path: impl Into<PathBuf>) -> Self {
        self.cargo_path = path.into();
        self
    }

    /// 自定义 edition（如 "2021" / "2024"）
    pub fn with_edition(mut self, edition: impl Into<String>) -> Self {
        self.edition = edition.into();
        self
    }

    /// 为不可信提交启用文件系统/网络隔离及资源边界。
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

    /// 将 Cargo 构建产物放到隔离目录，避免污染学生项目。
    pub fn with_target_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.target_dir = Some(path.into());
        self
    }

    /// 使用 `rustc` 编译单个 Rust 源文件
    ///
    /// # 参数
    /// - `source`: 源文件路径（必须存在）
    /// - `output`: 可选输出二进制路径；为 None 时将临时产物写入自动清理的目录
    ///
    /// # 返回
    /// 编译的原始输出。调用方根据 `success` 判断是否继续。
    /// 注意：学生代码的编译错误不会作为 Err 返回，
    /// 而是体现在 `CompileOutput.success == false` 与 stderr 中。
    pub fn compile_file(&self, source: &Path, output: Option<&Path>) -> Result<CompileOutput> {
        if !source.is_file() {
            return Err(PadaError::FileNotFound(source.display().to_string()));
        }

        use std::process::Command;
        // 即使调用方只需要检查，rustc 默认也会在当前工作目录生成以
        // 源文件名命名的可执行文件。始终显式传入 -o，避免检查学生代码
        // 时污染项目目录；临时目录在本次调用结束（包括错误返回）后清理。
        let temporary_output_dir = if output.is_none() {
            Some(tempfile::tempdir()?)
        } else {
            None
        };
        let output_path = output.map(Path::to_path_buf).or_else(|| {
            temporary_output_dir.as_ref().map(|dir| {
                dir.path()
                    .join(format!("pada-check{}", std::env::consts::EXE_SUFFIX))
            })
        });

        let mut cmd = Command::new(&self.rustc_path);
        cmd.arg("--edition")
            .arg(&self.edition)
            .arg("--error-format=json")
            .arg(source);
        if let Some(output) = &output_path {
            cmd.arg("-o").arg(output);
        }

        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(
                source.parent(),
                output_path.as_deref().and_then(Path::parent),
            ),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;

        let success = output.status.success();
        let exit_code = output.status.code();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        let compile_output = CompileOutput {
            success,
            stdout,
            stderr,
            exit_code,
        };
        Ok(compile_output)
    }

    /// 使用 `cargo check` 检查 Cargo 项目
    ///
    /// # 参数
    /// - `project_dir`: Cargo 项目根目录（应包含 Cargo.toml）
    ///
    /// # 返回
    /// `cargo check` 的原始输出。退出码 0 视为通过。
    pub fn cargo_check(&self, project_dir: &Path) -> Result<CompileOutput> {
        if !project_dir.is_dir() {
            return Err(PadaError::FileNotFound(project_dir.display().to_string()));
        }
        let file = project_dir.join("Cargo.toml");
        if !file.is_file() {
            return Err(PadaError::FileNotFound(file.display().to_string()));
        }

        use std::process::Command;
        let temporary_target = self.temporary_target_dir()?;
        let target_dir = self
            .target_dir
            .as_deref()
            .unwrap_or(temporary_target.path());
        let mut cmd = Command::new(&self.cargo_path);

        cmd.arg("check")
            .args(["--color", "never", "--message-format", "json"])
            .env("CARGO_TARGET_DIR", target_dir)
            .current_dir(project_dir);

        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(project_dir), Some(target_dir)),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let command_stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let (_, rendered) = parse_cargo_build_messages(&stdout);
        Ok(CompileOutput {
            success: output.status.success(),
            exit_code: output.status.code(),
            stderr: combine_rendered_diagnostics(&rendered, &command_stderr),
            stdout,
        })
    }

    /// 构建 Cargo 项目并从 Cargo JSON 消息中取得二进制产物。
    pub fn cargo_build(
        &self,
        project_dir: &Path,
        selected_bin: Option<&str>,
    ) -> Result<CargoBuildOutput> {
        self.validate_cargo_project(project_dir)?;
        use std::process::Command;
        let temporary_target = if self.target_dir.is_none() {
            Some(tempfile::tempdir()?)
        } else {
            None
        };
        let target_dir = self
            .target_dir
            .as_deref()
            .or_else(|| temporary_target.as_ref().map(|dir| dir.path()))
            .ok_or_else(|| PadaError::Run("无法创建 Cargo 临时构建目录".into()))?;
        let mut cmd = Command::new(&self.cargo_path);
        cmd.args(["build", "--color", "never", "--message-format", "json"])
            .env("CARGO_TARGET_DIR", target_dir)
            .current_dir(project_dir);
        if let Some(name) = selected_bin {
            cmd.args(["--bin", name]);
        }
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(project_dir), Some(target_dir)),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let command_stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let (binaries, rendered) = parse_cargo_build_messages(&stdout);
        let stderr = combine_rendered_diagnostics(&rendered, &command_stderr);
        Ok(CargoBuildOutput {
            compile: CompileOutput {
                success: output.status.success(),
                stdout,
                stderr,
                exit_code: output.status.code(),
            },
            binaries,
            _target_dir: temporary_target,
        })
    }

    /// 运行 Cargo 原生测试，并把 test harness 行解析成统一测试结果。
    pub fn cargo_test(&self, project_dir: &Path) -> Result<CargoTestOutput> {
        self.validate_cargo_project(project_dir)?;
        use std::process::Command;
        let temporary_target = self.temporary_target_dir()?;
        let target_dir = self
            .target_dir
            .as_deref()
            .unwrap_or(temporary_target.path());
        let mut cmd = Command::new(&self.cargo_path);
        cmd.args(["test", "--no-fail-fast", "--color", "never"])
            .env("CARGO_TARGET_DIR", target_dir)
            .current_dir(project_dir);
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy(Some(project_dir), Some(target_dir)),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let mut results = parse_cargo_test_results(&stdout);
        if !output.status.success() && results.iter().all(|result| result.passed) {
            results.push(TestResult {
                name: "cargo_test".into(),
                passed: false,
                actual_output: stdout.clone(),
                expected_output: "cargo test 成功".into(),
                runtime_error: Some(if stderr.trim().is_empty() {
                    "cargo test 未正常完成".into()
                } else {
                    stderr.trim().to_owned()
                }),
            });
        }
        Ok(CargoTestOutput {
            success: output.status.success(),
            stdout,
            stderr,
            exit_code: output.status.code(),
            results,
        })
    }

    fn validate_cargo_project(&self, project_dir: &Path) -> Result<()> {
        if !project_dir.is_dir() {
            return Err(PadaError::FileNotFound(project_dir.display().to_string()));
        }
        let manifest = project_dir.join("Cargo.toml");
        if !manifest.is_file() {
            return Err(PadaError::FileNotFound(manifest.display().to_string()));
        }
        Ok(())
    }

    fn temporary_target_dir(&self) -> Result<tempfile::TempDir> {
        tempfile::tempdir().map_err(Into::into)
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

fn parse_cargo_build_messages(output: &str) -> (Vec<CargoBinary>, String) {
    let mut binaries = Vec::new();
    let mut rendered = Vec::new();
    for line in output.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match message.get("reason").and_then(serde_json::Value::as_str) {
            Some("compiler-artifact") => {
                let is_bin = message
                    .pointer("/target/kind")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("bin")));
                if !is_bin {
                    continue;
                }
                if let (Some(name), Some(path)) = (
                    message
                        .pointer("/target/name")
                        .and_then(serde_json::Value::as_str),
                    message
                        .get("executable")
                        .and_then(serde_json::Value::as_str),
                ) {
                    let binary = CargoBinary {
                        name: name.to_owned(),
                        path: PathBuf::from(path),
                    };
                    if !binaries.contains(&binary) {
                        binaries.push(binary);
                    }
                }
            }
            Some("compiler-message") => {
                if let Some(text) = message
                    .pointer("/message/rendered")
                    .and_then(serde_json::Value::as_str)
                {
                    rendered.push(text.trim_end().to_owned());
                }
            }
            _ => {}
        }
    }
    (binaries, rendered.join("\n"))
}

fn combine_rendered_diagnostics(rendered: &str, command_stderr: &str) -> String {
    if rendered.is_empty() {
        command_stderr.to_owned()
    } else if command_stderr.is_empty() {
        rendered.to_owned()
    } else {
        format!("{rendered}\n{command_stderr}")
    }
}

/// 解析 Rust test harness 的稳定文本行；ignored 用例不计入已执行结果。
pub fn parse_cargo_test_results(output: &str) -> Vec<TestResult> {
    let mut results = Vec::new();
    for line in output.lines().map(str::trim) {
        let Some(rest) = line.strip_prefix("test ") else {
            continue;
        };
        let Some((name, status)) = rest.rsplit_once(" ... ") else {
            continue;
        };
        let passed = match status.trim() {
            "ok" => true,
            "FAILED" => false,
            _ => continue,
        };
        results.push(TestResult {
            name: format!("cargo::{name}"),
            passed,
            actual_output: status.trim().to_owned(),
            expected_output: "ok".into(),
            runtime_error: None,
        });
    }
    results
}
