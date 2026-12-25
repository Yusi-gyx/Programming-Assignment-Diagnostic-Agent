//! Python 解释器调用（py_compile 语法检查、入口运行、pytest）
//!
//! 所有子进程都经过 `tools::process` 的超时、取消、输出限制和沙箱层。
//! 语法检查在临时目录中的副本上进行，避免 `__pycache__` 污染学生目录。

use crate::agent::progress::CancelToken;
use crate::error::{PadaError, Result};
use crate::tools::compiler::CompileOutput;
use crate::tools::process::{CommandPolicy, DEFAULT_OUTPUT_LIMIT_BYTES, SandboxMode};
use std::path::{Path, PathBuf};

/// 探测系统中的 Python 3 解释器；验证主版本为 3 并优先返回其真实绝对路径（避免 Windows Store 空壳 stub 与 PATH 歧义）。
pub fn detect_python_interpreter() -> Option<PathBuf> {
    for candidate in ["python3", "python"] {
        let mut cmd = std::process::Command::new(candidate);
        cmd.args([
            "-c",
            "import sys; assert sys.version_info[0] == 3; print(sys.executable)",
        ]);
        super::process::hide_console_window(&mut cmd);
        if let Ok(output) = cmd.output()
            && output.status.success()
        {
            let resolved = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !resolved.is_empty() && Path::new(&resolved).is_file() {
                return Some(PathBuf::from(resolved));
            }
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

/// Python 解释器工具。
pub struct PythonTool {
    interactive: bool,
    timeout_secs: Option<u64>,
    interpreter: PathBuf,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
    cancel: Option<CancelToken>,
}

impl PythonTool {
    pub fn new(interpreter: impl Into<PathBuf>) -> Self {
        Self {
            interactive: false,
            timeout_secs: None,
            interpreter: interpreter.into(),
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

    /// 探测默认解释器；不可用时返回环境错误。
    pub fn detect() -> Result<Self> {
        let interpreter = detect_python_interpreter().ok_or_else(|| {
            PadaError::Config(
                "未找到 Python 解释器（已探测 python3/python）；请安装 Python 3，或使用 --python 指定路径"
                    .into(),
            )
        })?;
        Ok(Self::new(interpreter))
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

    pub fn interpreter(&self) -> &Path {
        &self.interpreter
    }

    /// 用 `py_compile` 做真实语法检查。
    ///
    /// 在临时目录中的副本上执行，避免在学生源码旁生成 `__pycache__`。
    pub fn syntax_check(&self, source: &Path) -> Result<CompileOutput> {
        if !source.is_file() {
            return Err(PadaError::FileNotFound(source.display().to_string()));
        }
        let scratch = tempfile::tempdir()?;
        let copy = scratch.path().join(
            source
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        );
        std::fs::copy(source, &copy)?;
        let mut cmd = std::process::Command::new(&self.interpreter);
        cmd.args(["-B", "-m", "py_compile"]).arg(&copy);
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            self.command_policy_writable(scratch.path()),
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;
        let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        // py_compile 报告的是临时副本路径；换回学生源文件名，保证诊断位置可理解。
        let temp_name = copy.display().to_string();
        if stderr.contains(&temp_name) {
            stderr = stderr.replace(&temp_name, &source.display().to_string());
        }
        Ok(CompileOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr,
            exit_code: output.status.code(),
        })
    }

    /// 批量检查项目内多个 Python 文件语法，汇总全部失败输出。
    pub fn syntax_check_many(&self, files: &[PathBuf]) -> Result<CompileOutput> {
        let mut all_stdout = Vec::new();
        let mut all_stderr = Vec::new();
        let mut success = true;
        let mut exit_code = Some(0);
        for file in files {
            let output = self.syntax_check(file)?;
            if !output.stdout.trim().is_empty() {
                all_stdout.push(output.stdout);
            }
            if !output.stderr.trim().is_empty() {
                all_stderr.push(output.stderr);
            }
            if !output.success {
                success = false;
                exit_code = output.exit_code.or(Some(1));
            }
        }
        Ok(CompileOutput {
            success,
            stdout: all_stdout.join("\n"),
            stderr: all_stderr.join("\n"),
            exit_code,
        })
    }

    /// 检测 pytest 是否可用（在 `workdir` 下运行，尊重项目本地环境）。
    pub fn pytest_available(&self, workdir: &Path) -> bool {
        let mut cmd = std::process::Command::new(&self.interpreter);
        cmd.args(["-B", "-m", "pytest", "--version"])
            .current_dir(workdir);
        let Ok(output) = crate::tools::process::run_command_with_policy(
            &mut cmd,
            &[],
            CommandPolicy {
                timeout: self.timeout_secs.map(std::time::Duration::from_secs),
                max_output_bytes: self.max_output_bytes,
                memory_limit_bytes: self.memory_limit_bytes,
                process_limit: self.process_limit,
                sandbox: self.sandbox,
                read_only_paths: vec![workdir.to_path_buf()],
                writable_paths: Vec::new(),
                clear_environment: self.sandbox != SandboxMode::Off,
                cancel_token: self.cancel.clone(),
            },
            || false,
        ) else {
            return false;
        };
        output.status.success()
    }

    /// 运行 pytest 并把逐项结果归一化为 [`TestResult`]。
    ///
    /// 通过 `-B` 与临时 `cache_dir` 避免污染学生项目目录，并兼容只读沙箱挂载。
    pub fn run_pytest(&self, workdir: &Path) -> Result<Vec<crate::models::TestResult>> {
        let cache_dir = tempfile::tempdir()?;
        let mut cmd = std::process::Command::new(&self.interpreter);
        cmd.args(["-B", "-m", "pytest", "--tb=no", "-q", "-rA"])
            .arg("-o")
            .arg(format!("cache_dir={}", cache_dir.path().display()))
            .current_dir(workdir);
        let output = super::process::run_command_with_policy(
            &mut cmd,
            &[],
            CommandPolicy {
                timeout: self.timeout_secs.map(std::time::Duration::from_secs),
                max_output_bytes: self.max_output_bytes,
                memory_limit_bytes: self.memory_limit_bytes,
                process_limit: self.process_limit,
                sandbox: self.sandbox,
                read_only_paths: vec![workdir.to_path_buf()],
                writable_paths: vec![cache_dir.path().to_path_buf()],
                clear_environment: self.sandbox != SandboxMode::Off,
                cancel_token: self.cancel.clone(),
            },
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let mut results = parse_pytest_results(&stdout);
        if results.is_empty() && !output.status.success() {
            let reason = if stderr.trim().is_empty() {
                stdout.trim().to_owned()
            } else {
                stderr.trim().to_owned()
            };
            results.push(crate::models::TestResult {
                name: "pytest".into(),
                passed: false,
                actual_output: stdout,
                expected_output: "pytest 成功".into(),
                runtime_error: Some(reason),
            });
        }
        Ok(results)
    }

    /// 语法检查的临时目录需要可写（py_compile 产出 `__pycache__`）。
    fn command_policy_writable(&self, writable: &Path) -> CommandPolicy {
        CommandPolicy {
            timeout: self.timeout_secs.map(std::time::Duration::from_secs),
            max_output_bytes: self.max_output_bytes,
            memory_limit_bytes: self.memory_limit_bytes,
            process_limit: self.process_limit,
            sandbox: self.sandbox,
            read_only_paths: Vec::new(),
            writable_paths: vec![writable.to_path_buf()],
            clear_environment: self.sandbox != SandboxMode::Off,
            cancel_token: self.cancel.clone(),
        }
    }
}

/// 解析 `pytest -q -rA --tb=no` 输出的 PASSED / FAILED / ERROR 行。
pub fn parse_pytest_results(output: &str) -> Vec<crate::models::TestResult> {
    let mut results = Vec::new();
    for line in output.lines() {
        let line = line.trim_end();
        let (status, rest) = if let Some(rest) = line.strip_prefix("PASSED ") {
            (true, rest)
        } else if let Some(rest) = line.strip_prefix("FAILED ") {
            (false, rest)
        } else if let Some(rest) = line.strip_prefix("ERROR ") {
            (false, rest)
        } else {
            continue;
        };
        let (name, reason) = rest
            .split_once(" - ")
            .map(|(name, reason)| (name.trim(), Some(reason.trim())))
            .unwrap_or((rest.trim(), None));
        if name.is_empty() {
            continue;
        }
        results.push(crate::models::TestResult {
            name: format!("pytest::{name}"),
            passed: status,
            actual_output: if status {
                "passed".into()
            } else {
                "failed".into()
            },
            expected_output: "passed".into(),
            runtime_error: reason.map(|reason| reason.to_owned()),
        });
    }
    results
}
