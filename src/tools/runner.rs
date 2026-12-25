//! 程序运行器（Runner / TestRunner）
//!
//! 职责：
//! - 运行编译后的可执行文件并传入标准输入
//! - 批量运行测试用例并判定通过 / 失败
//!
//! 与 `CompilerTool` 配合使用：
//!   CompilerTool 产出二进制 → Runner 运行 → TestRunner 判定
//!
//! 设计原则：运行结果判断是确定性逻辑，由 Rust 完成，不依赖 LLM。

use crate::agent::progress::CancelToken;
use crate::error::{PadaError, Result};
use crate::models::TestResult;
use crate::tools::process::{CommandPolicy, DEFAULT_OUTPUT_LIMIT_BYTES, SandboxMode};
use std::path::{Path, PathBuf};

// ============================================================
// 测试用例定义
// ============================================================

/// 单个测试用例定义
///
/// 描述「给定输入应当产生期望输出」的判定契约。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TestCase {
    /// 用例名称
    pub name: String,
    /// 标准输入内容
    pub input: String,
    /// 期望的标准输出
    pub expected_output: String,
}

impl TestCase {
    /// 快速构造测试用例
    pub fn new(
        name: impl Into<String>,
        input: impl Into<String>,
        expected_output: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            input: input.into(),
            expected_output: expected_output.into(),
        }
    }
}

// ============================================================
// 单次运行结果
// ============================================================

/// 单次运行的可观察结果
///
/// 由 [`Runner::run`] 返回，记录程序运行的全部可观察信息。
#[derive(Debug, Clone)]
pub struct RunOutput {
    /// 程序是否正常退出（退出码 0）
    pub success: bool,
    /// 标准输出
    pub stdout: String,
    /// 标准错误
    pub stderr: String,
    /// 退出码；被信号杀死时为 None
    pub exit_code: Option<i32>,
}

// ============================================================
// 程序运行器
// ============================================================

/// 程序运行器：运行单个可执行文件
///
/// 负责将输入喂给程序并捕获其输出。
/// 支持显式超时及终端协作式取消。
pub struct Runner {
    interactive: bool,
    /// 运行超时时间（秒），None 表示不限制
    timeout_secs: Option<u64>,
    /// 工作目录，None 表示继承当前进程
    workdir: Option<PathBuf>,
    sandbox: SandboxMode,
    max_output_bytes: usize,
    memory_limit_bytes: Option<u64>,
    process_limit: Option<u64>,
    cancel: Option<CancelToken>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    /// 创建默认运行器（无超时、无自定义工作目录）
    pub fn new() -> Self {
        Self {
            interactive: false,
            timeout_secs: None,
            workdir: None,
            sandbox: SandboxMode::Off,
            max_output_bytes: DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
            cancel: None,
        }
    }

    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// 允许终端输入取消命令；库调用默认关闭。
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// 设置运行超时（秒）。
    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    /// 设置程序运行的工作目录
    pub fn with_workdir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workdir = Some(dir.into());
        self
    }

    /// 为不可信程序设置隔离、输出及资源限制。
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

    /// 运行 `program`，将 `input` 写入其标准输入
    ///
    /// 返回程序的完整输出；超时或取消时终止并回收子进程。
    pub fn run(&self, program: &Path, input: &str) -> Result<RunOutput> {
        self.run_invocation(
            &crate::agent::workflow::ProgramInvocation::binary(program),
            input,
        )
    }

    /// 运行一次可执行调用（程序 + 参数），将 `input` 写入其标准输入。
    pub fn run_invocation(
        &self,
        invocation: &crate::agent::workflow::ProgramInvocation,
        input: &str,
    ) -> Result<RunOutput> {
        let program = resolve_program(&invocation.program)?;
        let program = program.as_deref().unwrap_or(&invocation.program);

        use std::process::{Command, Stdio};
        let mut cmd = Command::new(program);
        cmd.args(&invocation.args);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &self.workdir {
            cmd.current_dir(dir);
        } //如果有工作目录就设置

        let output = super::process::run_command_with_policy(
            &mut cmd,
            input.as_bytes(),
            CommandPolicy {
                timeout: self.timeout_secs.map(std::time::Duration::from_secs),
                max_output_bytes: self.max_output_bytes,
                memory_limit_bytes: self.memory_limit_bytes,
                process_limit: self.process_limit,
                sandbox: self.sandbox,
                read_only_paths: self
                    .workdir
                    .iter()
                    .cloned()
                    .chain(std::iter::once(program.to_path_buf()))
                    // 解释型语言：入口文件也必须对沙箱可读。
                    .chain(invocation.args.iter().filter_map(|arg| {
                        let path = Path::new(arg);
                        path.is_file().then(|| path.to_path_buf())
                    }))
                    .collect(),
                writable_paths: Vec::new(),
                clear_environment: self.sandbox != SandboxMode::Off,
                cancel_token: self.cancel.clone(),
            },
            || self.cancel.is_none() && self.interactive && super::process::terminal_cancelled(),
        )?;

        Ok(RunOutput {
            success: output.status.success(),
            exit_code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}

/// 解释器可能以 PATH 中的名称（如 `python3` / `python`）调用；既不是文件时查 PATH（Windows 兼容 `.exe` 与 `PATHEXT`）。
fn resolve_program(program: &Path) -> Result<Option<PathBuf>> {
    if program.is_file() {
        return Ok(None);
    }
    #[cfg(windows)]
    if program.extension().is_none() {
        let with_exe = program.with_extension("exe");
        if with_exe.is_file() {
            return Ok(Some(with_exe));
        }
    }
    if program.components().count() > 1 {
        // 相对/绝对路径但不存在
        return Err(PadaError::FileNotFound(program.display().to_string()));
    }
    let name = program.to_string_lossy();
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name.as_ref());
            if candidate.is_file() {
                return Ok(Some(candidate));
            }
            #[cfg(windows)]
            if program.extension().is_none() {
                let pathext =
                    std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
                for ext in pathext.split(';').filter(|e| !e.trim().is_empty()) {
                    let ext_clean = ext.trim().trim_start_matches('.');
                    let candidate_ext = dir.join(format!("{name}.{ext_clean}"));
                    if candidate_ext.is_file() {
                        return Ok(Some(candidate_ext));
                    }
                }
            }
        }
    }
    Err(PadaError::FileNotFound(name.into_owned()))
}

fn normalize_line_endings(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') {
        std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

// ============================================================
// 测试运行器
// ============================================================

/// 测试运行器：对同一程序批量运行测试用例
///
/// 复用 [`Runner`] 逐个执行用例，并将结果归一化为 [`TestResult`]。
pub struct TestRunner {
    runner: Runner,
}

impl Default for TestRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl TestRunner {
    /// 创建默认测试运行器
    pub fn new() -> Self {
        Self {
            runner: Runner::new(),
        }
    }

    /// 指定底层 Runner（用于复用超时 / 工作目录等配置）
    pub fn with_runner(runner: Runner) -> Self {
        Self { runner }
    }

    /// 运行全部测试用例，返回每个用例的结果
    ///
    /// 判定通过条件：
    /// - 程序正常退出（exit code 0）
    /// - stdout 去除首尾空白后等于 expected_output 去除首尾空白
    ///
    /// 若程序运行失败（非零退出），该用例 passed = false，
    /// stdout 仍保存在 actual_output，运行错误单独保存在 runtime_error。
    pub fn run_tests(
        &self,
        invocation: &crate::agent::workflow::ProgramInvocation,
        tests: &[TestCase],
    ) -> Result<Vec<TestResult>> {
        self.run_tests_with_progress(invocation, tests, |_, _, _| {})
    }

    /// 运行测试并在每个用例开始前报告当前位置。
    pub fn run_tests_with_progress(
        &self,
        invocation: &crate::agent::workflow::ProgramInvocation,
        tests: &[TestCase],
        mut on_case: impl FnMut(usize, usize, &TestCase),
    ) -> Result<Vec<TestResult>> {
        let mut vec: Vec<TestResult> = Vec::new();
        for (index, test) in tests.iter().enumerate() {
            on_case(index + 1, tests.len(), test);
            let run = match self.runner.run_invocation(invocation, &test.input) {
                Ok(result) => result,
                Err(e) => match e {
                    PadaError::Cancelled => return Err(PadaError::Cancelled),
                    PadaError::FileNotFound(message) => {
                        return Err(PadaError::FileNotFound(message));
                    }
                    _ => {
                        vec.push(TestResult {
                            name: test.name.clone(),
                            passed: false,
                            actual_output: "".to_string(),
                            expected_output: test.expected_output.clone(),
                            runtime_error: Some(e.to_string()),
                        });
                        continue;
                    }
                },
            };
            let passed = run.success
                && normalize_line_endings(run.stdout.trim())
                    == normalize_line_endings(test.expected_output.trim());
            let runtime_error = (!run.success).then(|| {
                if run.stderr.trim().is_empty() {
                    format!(
                        "程序异常退出（退出码：{}）",
                        run.exit_code
                            .map(|code| code.to_string())
                            .unwrap_or_else(|| "信号终止".into())
                    )
                } else {
                    run.stderr.trim().to_owned()
                }
            });
            vec.push(TestResult {
                name: test.name.clone(),
                passed,
                actual_output: run.stdout,
                expected_output: test.expected_output.clone(),
                runtime_error,
            });
        }
        Ok(vec)
    }
}
