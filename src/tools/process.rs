//! 统一的受控子进程执行：持续排空管道、限制资源，并按策略启用 Linux 沙箱。
use crate::agent::progress::CancelToken;
use crate::error::{PadaError, Result};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::str::FromStr;
use std::sync::Once;
use std::time::{Duration, Instant};

pub const DEFAULT_OUTPUT_LIMIT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    /// 支持 bubblewrap 时隔离执行；环境不支持时明确警告并回退到资源限制。
    #[default]
    Auto,
    /// 必须成功进入沙箱，否则拒绝执行学生代码。
    Required,
    /// 关闭文件系统/网络隔离；超时、资源和输出限制仍然生效。
    Off,
}

impl std::fmt::Display for SandboxMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Auto => "auto",
            Self::Required => "required",
            Self::Off => "off",
        })
    }
}

impl FromStr for SandboxMode {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "required" => Ok(Self::Required),
            "off" => Ok(Self::Off),
            _ => Err("沙箱模式必须是 auto、required 或 off".into()),
        }
    }
}

/// 单次命令的安全边界。路径列表只用于 bubblewrap；资源限制在 Linux 上始终应用。
#[derive(Debug, Clone)]
pub struct CommandPolicy {
    pub timeout: Option<Duration>,
    pub max_output_bytes: usize,
    pub memory_limit_bytes: Option<u64>,
    pub process_limit: Option<u64>,
    pub sandbox: SandboxMode,
    pub read_only_paths: Vec<PathBuf>,
    pub writable_paths: Vec<PathBuf>,
    pub clear_environment: bool,
    pub cancel_token: Option<CancelToken>,
}

impl Default for CommandPolicy {
    fn default() -> Self {
        Self {
            timeout: None,
            max_output_bytes: DEFAULT_OUTPUT_LIMIT_BYTES,
            memory_limit_bytes: None,
            process_limit: None,
            sandbox: SandboxMode::Off,
            read_only_paths: Vec::new(),
            writable_paths: Vec::new(),
            clear_environment: false,
            cancel_token: None,
        }
    }
}

pub fn terminal_cancelled() -> bool {
    if !crate::agent::model_task::stdin_ready(0).unwrap_or(false) {
        return false;
    }
    let mut input = String::new();
    if std::io::stdin().read_line(&mut input).is_err() {
        return false;
    }
    matches!(
        input.trim().to_ascii_lowercase().as_str(),
        "q" | "quit" | "exit" | "cancel" | "取消"
    )
}

struct ManagedChild(Child);
impl Drop for ManagedChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.0.id() as i32), libc::SIGKILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Clone)]
struct CommandSpec {
    program: OsString,
    args: Vec<OsString>,
    envs: Vec<(OsString, Option<OsString>)>,
    current_dir: Option<PathBuf>,
}

impl CommandSpec {
    fn capture(command: &Command) -> Self {
        Self {
            program: command.get_program().to_owned(),
            args: command.get_args().map(OsStr::to_owned).collect(),
            envs: command
                .get_envs()
                .map(|(key, value)| (key.to_owned(), value.map(OsStr::to_owned)))
                .collect(),
            current_dir: command.get_current_dir().map(Path::to_path_buf),
        }
    }

    fn plain_command(&self, clear_environment: bool) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        if clear_environment {
            apply_safe_environment(&mut command);
        }
        for (key, value) in &self.envs {
            match value {
                Some(value) => {
                    command.env(key, value);
                }
                None => {
                    command.env_remove(key);
                }
            }
        }
        if let Some(dir) = &self.current_dir {
            command.current_dir(dir);
        }
        command
    }
}

/// 兼容原有库调用的执行入口：默认不改变命令环境，也不启用沙箱。
pub fn run_command(
    command: &mut Command,
    input: &[u8],
    timeout: Option<Duration>,
    cancelled: impl FnMut() -> bool,
) -> Result<Output> {
    run_command_with_policy(
        command,
        input,
        CommandPolicy {
            timeout,
            ..CommandPolicy::default()
        },
        cancelled,
    )
}

pub fn run_command_with_policy(
    command: &mut Command,
    input: &[u8],
    policy: CommandPolicy,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Output> {
    if policy
        .cancel_token
        .as_ref()
        .is_some_and(CancelToken::is_cancelled)
        || cancelled()
    {
        return Err(PadaError::Cancelled);
    }
    let spec = CommandSpec::capture(command);
    if policy.sandbox == SandboxMode::Off {
        return run_prepared_command(
            spec.plain_command(policy.clear_environment),
            input,
            &policy,
            &mut cancelled,
        );
    }

    let Some(sandboxed) = bubblewrap_command(&spec, &policy)? else {
        if policy.sandbox == SandboxMode::Required {
            return Err(PadaError::Run(
                "当前系统无法使用 bubblewrap，--sandbox required 拒绝执行学生代码".into(),
            ));
        }
        warn_sandbox_fallback("未找到可用的 bubblewrap");
        return run_prepared_command(
            spec.plain_command(policy.clear_environment),
            input,
            &policy,
            &mut cancelled,
        );
    };

    let output = run_prepared_command(sandboxed, input, &policy, &mut cancelled)?;
    if sandbox_start_failed(&output) {
        if policy.sandbox == SandboxMode::Required {
            return Err(PadaError::Run(format!(
                "无法启动执行沙箱: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        warn_sandbox_fallback("系统不允许创建隔离命名空间");
        return run_prepared_command(
            spec.plain_command(policy.clear_environment),
            input,
            &policy,
            &mut cancelled,
        );
    }
    Ok(output)
}

fn run_prepared_command(
    mut command: Command,
    input: &[u8],
    policy: &CommandPolicy,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<Output> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_child(&mut command, policy)?;
    let mut child = ManagedChild(command.spawn()?);
    let mut stdin = child.0.stdin.take();
    let mut stdout = child.0.stdout.take();
    let mut stderr = child.0.stderr.take();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        if let Some(stdin) = &mut stdin {
            let _ = stdin.write_all(&input);
        }
    });
    let output_limit = policy.max_output_bytes.max(1);
    let out = std::thread::spawn(move || read_bounded(&mut stdout, output_limit));
    let err = std::thread::spawn(move || read_bounded(&mut stderr, output_limit));
    let started = Instant::now();
    let result = loop {
        if policy
            .cancel_token
            .as_ref()
            .is_some_and(CancelToken::is_cancelled)
            || cancelled()
        {
            break Err(PadaError::Cancelled);
        }
        if policy
            .timeout
            .is_some_and(|limit| started.elapsed() >= limit)
        {
            break Err(PadaError::Run("子进程执行超时".into()));
        }
        match child.0.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => break Err(error.into()),
        }
    };
    drop(child);
    let _ = writer.join();
    let stdout = out
        .join()
        .map_err(|_| PadaError::Run("stdout 读取线程失败".into()))??;
    let stderr = err
        .join()
        .map_err(|_| PadaError::Run("stderr 读取线程失败".into()))??;
    Ok(Output {
        status: result?,
        stdout,
        stderr,
    })
}

fn read_bounded(stream: &mut Option<impl Read>, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut truncated = false;
    if let Some(stream) = stream {
        loop {
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            let remaining = limit.saturating_sub(kept.len());
            kept.extend_from_slice(&buffer[..count.min(remaining)]);
            truncated |= count > remaining;
        }
    }
    if truncated {
        kept.extend_from_slice(
            format!("\n[PADA: 输出已截断，单个流超过 {limit} 字节]\n").as_bytes(),
        );
    }
    Ok(kept)
}

fn apply_safe_environment(command: &mut Command) {
    let retained = ["PATH", "LANG", "LC_ALL", "RUSTC"]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name, value)))
        .collect::<Vec<_>>();
    let original_home = std::env::var_os("HOME").map(PathBuf::from);
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| original_home.as_ref().map(|home| home.join(".rustup")));
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| original_home.as_ref().map(|home| home.join(".cargo")));
    command.env_clear();
    command.envs(retained);
    if let Some(path) = rustup_home {
        command.env("RUSTUP_HOME", path);
    }
    if let Some(path) = cargo_home {
        command.env("CARGO_HOME", path);
    }
    // 回退到非 bubblewrap 执行时也必须指向已存在目录，避免 rustup 因 HOME 不存在而失败。
    command.env("HOME", std::env::temp_dir());
}

fn bubblewrap_command(spec: &CommandSpec, policy: &CommandPolicy) -> Result<Option<Command>> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (spec, policy);
        Ok(None)
    }
    #[cfg(target_os = "linux")]
    {
        let Some(bwrap) = find_on_path("bwrap") else {
            return Ok(None);
        };
        let mut command = Command::new(bwrap);
        command.args([
            "--die-with-parent",
            "--new-session",
            "--unshare-net",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
        ]);
        for private_root in [Path::new("/home"), Path::new("/root")] {
            if private_root.is_dir() {
                command.arg("--tmpfs").arg(private_root);
            }
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && home.is_absolute()
            && home.is_dir()
        {
            if !home.starts_with("/home") && !home.starts_with("/root") {
                command.arg("--tmpfs").arg(&home);
            }
            for tool_home in rust_tool_homes(&home) {
                command.arg("--ro-bind").arg(&tool_home).arg(&tool_home);
            }
        }
        for path in normalized_existing_paths(&policy.read_only_paths) {
            command.arg("--ro-bind").arg(&path).arg(&path);
        }
        for path in normalized_existing_paths(&policy.writable_paths) {
            command.arg("--bind").arg(&path).arg(&path);
        }
        command.args([
            "--dir",
            "/tmp/pada-home",
            "--setenv",
            "HOME",
            "/tmp/pada-home",
        ]);
        if let Some(dir) = &spec.current_dir {
            let resolved = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            command.arg("--chdir").arg(resolved);
        }
        command.arg("--").arg(&spec.program).args(&spec.args);
        if policy.clear_environment {
            apply_safe_environment(&mut command);
            command.env("HOME", "/tmp/pada-home");
        }
        for (key, value) in &spec.envs {
            match value {
                Some(value) => {
                    command.env(key, value);
                }
                None => {
                    command.env_remove(key);
                }
            }
        }
        Ok(Some(command))
    }
}

fn normalized_existing_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = paths
        .iter()
        .filter_map(|path| {
            let candidate = if path.as_os_str().is_empty() {
                std::env::current_dir().ok()?
            } else {
                path.clone()
            };
            candidate.exists().then_some(candidate)
        })
        .filter_map(|path| path.canonicalize().ok())
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    paths
}

fn rust_tool_homes(home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for value in [
        std::env::var_os("RUSTUP_HOME").map(PathBuf::from),
        std::env::var_os("CARGO_HOME").map(PathBuf::from),
        Some(home.join(".rustup")),
        Some(home.join(".cargo")),
    ]
    .into_iter()
    .flatten()
    {
        if value.exists() && !paths.contains(&value) {
            paths.push(value);
        }
    }
    paths
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

fn sandbox_start_failed(output: &Output) -> bool {
    if output.status.success() {
        return false;
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    // bubblewrap 自身的初始化错误统一带此前缀；内部命令的错误不能据此回退，
    // 否则学生程序可以通过构造 stderr 诱导重复执行。
    stderr.starts_with("bwrap:")
}

fn warn_sandbox_fallback(reason: &str) {
    static WARN: Once = Once::new();
    WARN.call_once(|| {
        eprintln!(
            "警告：{reason}，本次将仅使用超时和资源限制；如需拒绝非隔离执行，请使用 --sandbox required。"
        );
    });
}

#[cfg(target_os = "linux")]
fn configure_child(command: &mut Command, policy: &CommandPolicy) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let memory = policy.memory_limit_bytes;
    // RLIMIT_NPROC 按真实用户统计而非按子进程树统计。加上当前任务数，才不会在
    // IDE/并行测试已经拥有较多线程时让一个完全不创建子进程的 rustc 立即失败。
    // 再留出一倍余量：Cargo/编译工具链会并行派生多个 rustc/ld 子进程，
    // 每个都计入同一用户的任务数，紧贴当前值会让链接器线程创建失败。
    let processes = policy.process_limit.map(|additional| {
        current_user_task_count()
            .saturating_mul(2)
            .saturating_add(additional)
    });
    let cpu = policy.timeout.map(|value| value.as_secs().max(1) + 1);
    unsafe {
        command.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            set_limit(libc::RLIMIT_CORE, 0)?;
            set_limit(libc::RLIMIT_FSIZE, 64 * 1024 * 1024)?;
            set_limit(libc::RLIMIT_NOFILE, 256)?;
            if let Some(bytes) = memory {
                set_limit(libc::RLIMIT_AS, bytes)?;
            }
            if let Some(count) = processes {
                set_limit(libc::RLIMIT_NPROC, count)?;
            }
            if let Some(seconds) = cpu {
                set_limit(libc::RLIMIT_CPU, seconds)?;
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn current_user_task_count() -> u64 {
    let uid = unsafe { libc::geteuid() };
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return 0;
    };
    processes
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        })
        .filter(|entry| {
            std::fs::read_to_string(entry.path().join("status"))
                .ok()
                .and_then(|status| {
                    status
                        .lines()
                        .find(|line| line.starts_with("Uid:"))
                        .and_then(|line| line.split_whitespace().nth(1))
                        .and_then(|value| value.parse::<u32>().ok())
                })
                == Some(uid)
        })
        .map(|entry| {
            std::fs::read_dir(entry.path().join("task"))
                .map(|tasks| tasks.count() as u64)
                .unwrap_or(1)
        })
        .sum()
}

#[cfg(target_os = "linux")]
fn set_limit(resource: libc::__rlimit_resource_t, value: u64) -> std::io::Result<()> {
    let mut current = libc::rlimit {
        rlim_cur: value,
        rlim_max: value,
    };
    let clamped = if unsafe { libc::getrlimit(resource, &mut current) } == 0 {
        value.min(current.rlim_max)
    } else {
        value
    };
    let limit = libc::rlimit {
        rlim_cur: clamped,
        rlim_max: clamped,
    };
    if unsafe { libc::setrlimit(resource, &limit) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn configure_child(command: &mut Command, _policy: &CommandPolicy) -> Result<()> {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
    Ok(())
}

#[cfg(not(unix))]
fn configure_child(_command: &mut Command, _policy: &CommandPolicy) -> Result<()> {
    Ok(())
}
