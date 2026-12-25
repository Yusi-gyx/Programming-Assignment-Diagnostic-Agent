//! 终端交互底层辅助：安全原始模式（修复 Ctrl+C 与 CSI 序列）、Slash 实时菜单、
//! 非阻塞 `kb sync` 取消监听（修复退出挂死）与智能启动向导。

use crate::agent::interaction::matching_commands;
use crate::error::{PadaError, Result};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_width::UnicodeWidthStr;

/// 交互式终端输入结果。
pub enum TerminalLine {
    Line(String),
    Eof,
    Interrupted,
}

#[cfg(unix)]
struct RawTerminalMode {
    original: libc::termios,
}

#[cfg(unix)]
impl RawTerminalMode {
    fn enable() -> io::Result<Self> {
        let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: 调用前已确认 stdin 为终端，original 指向合法的 termios 内存。
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: tcgetattr 成功后 original 已初始化。
        let original = unsafe { original.assume_init() };
        let mut raw = original;
        // 关闭 ICANON/ECHO 以及 ISIG，使 Ctrl+C (0x03) 作为字节被显式捕获，
        // 确保 Drop 总是恢复终端属性而不是把终端留在原始模式（B-23）。
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: raw 来自有效 termios。
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { original })
    }
}

#[cfg(unix)]
impl Drop for RawTerminalMode {
    fn drop(&mut self) {
        // SAFETY: original 来自同一终端描述符。
        let _ = unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original) };
    }
}

/// 读取一行导师/对话命令；在交互式 Unix 终端下支持 `/` 实时命令菜单与干净的 Ctrl+C。
pub fn read_tutor_line(prompt: &str) -> io::Result<TerminalLine> {
    #[cfg(unix)]
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        return read_tutor_line_raw(prompt);
    }

    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        Ok(TerminalLine::Eof)
    } else {
        Ok(TerminalLine::Line(line))
    }
}

#[cfg(unix)]
fn pending_canonical_eof() -> bool {
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd 指向有效的单个 pollfd 结构。
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    if rc <= 0 {
        return false;
    }
    if (pfd.revents & libc::POLLHUP) != 0 && (pfd.revents & libc::POLLIN) == 0 {
        return true;
    }
    if (pfd.revents & libc::POLLIN) != 0 {
        let mut avail: libc::c_int = 0;
        // SAFETY: STDIN_FILENO 为有效终端描述符，avail 为有效 c_int 指针。
        if unsafe { libc::ioctl(libc::STDIN_FILENO, libc::FIONREAD, &mut avail) } == 0 && avail == 0
        {
            return true;
        }
    }
    false
}

#[cfg(unix)]
fn read_tutor_line_raw(prompt: &str) -> io::Result<TerminalLine> {
    // 切换回原始模式（!ICANON）前先检查规范模式下是否已有待消费的 0 字节 EOF（例如 script
    // 在 stdin 关闭时向 PTY 写入的 ^D），否则 Linux n_tty 在 tcsetattr 时会丢弃该 EOF 边界。
    if pending_canonical_eof() {
        return Ok(TerminalLine::Eof);
    }
    let _raw_mode = RawTerminalMode::enable()?;
    let mut stdout = io::stdout().lock();
    let mut stdin = io::stdin().lock();
    let mut input = String::new();
    write!(stdout, "{prompt}")?;
    stdout.flush()?;

    loop {
        let mut byte = [0_u8; 1];
        if stdin.read(&mut byte)? == 0 {
            if input.starts_with('/') {
                finish_command_menu(&mut stdout, prompt, &input)?;
            } else {
                writeln!(stdout)?;
            }
            return Ok(TerminalLine::Eof);
        }
        match byte[0] {
            // Ctrl+C：安全退出当前输入并确保 RawTerminalMode Drop 恢复终端。
            3 => {
                if input.starts_with('/') {
                    write!(stdout, "\r\x1b[J{prompt}^C\r\n")?;
                } else {
                    writeln!(stdout, "^C")?;
                }
                stdout.flush()?;
                return Ok(TerminalLine::Interrupted);
            }
            b'\r' | b'\n' => {
                if input.starts_with('/') {
                    finish_command_menu(&mut stdout, prompt, &input)?;
                } else {
                    writeln!(stdout)?;
                }
                return Ok(TerminalLine::Line(input));
            }
            4 if input.is_empty() => {
                writeln!(stdout)?;
                return Ok(TerminalLine::Eof);
            }
            8 | 127 => {
                let was_command = input.starts_with('/');
                let removed_width = input
                    .pop()
                    .map(|character| UnicodeWidthStr::width(character.encode_utf8(&mut [0; 4])))
                    .unwrap_or(0);
                if was_command || input.starts_with('/') {
                    render_command_menu(&mut stdout, prompt, &input)?;
                } else {
                    for _ in 0..removed_width {
                        write!(stdout, "\x08 \x08")?;
                    }
                    stdout.flush()?;
                }
            }
            9 if input.starts_with('/') => {
                let matches = matching_commands(&input);
                if let [command] = matches.as_slice() {
                    input.clear();
                    input.push_str(command.name);
                    if matches!(
                        command.name,
                        "/hint"
                            | "/ask"
                            | "/test"
                            | "/effort"
                            | "/save"
                            | "/evidence"
                            | "/learn"
                            | "/notebook"
                            | "/practice"
                    ) {
                        input.push(' ');
                    }
                    render_command_menu(&mut stdout, prompt, &input)?;
                }
            }
            21 => {
                input.clear();
                render_command_menu(&mut stdout, prompt, &input)?;
            }
            // ESC：按 CSI / SS3 协议排空完整转义序列，避免多字节方向键/修饰键残留在输入中（B-23）。
            27 => {
                drain_escape_sequence(&mut stdin)?;
            }
            value if value >= 32 => {
                let mut bytes = vec![value];
                let expected = utf8_character_len(value);
                if expected > 1 {
                    let mut remaining = vec![0_u8; expected - 1];
                    stdin.read_exact(&mut remaining)?;
                    bytes.extend(remaining);
                }
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                input.push_str(text);
                if input.starts_with('/') {
                    render_command_menu(&mut stdout, prompt, &input)?;
                } else {
                    write!(stdout, "{text}")?;
                    stdout.flush()?;
                }
            }
            _ => {}
        }
    }
}

#[cfg(unix)]
fn drain_escape_sequence(stdin: &mut io::StdinLock<'_>) -> io::Result<()> {
    // 若后续 15ms 内无字节到来，说明用户只按了单独的 ESC 键。
    if !stdin_has_data(15) {
        return Ok(());
    }
    let mut next = [0_u8; 1];
    if stdin.read(&mut next)? == 0 {
        return Ok(());
    }
    match next[0] {
        // CSI 序列: ESC [ <param 0x30..=0x3F>* <interm 0x20..=0x2F>* <final 0x40..=0x7E>
        b'[' => {
            for _ in 0..32 {
                if !stdin_has_data(15) {
                    break;
                }
                let mut b = [0_u8; 1];
                if stdin.read(&mut b)? == 0 || (0x40..=0x7E).contains(&b[0]) {
                    break;
                }
            }
        }
        // SS3 序列: ESC O <final>
        b'O' if stdin_has_data(15) => {
            let mut b = [0_u8; 1];
            let _ = stdin.read(&mut b);
        }
        _ => {}
    }
    Ok(())
}

#[cfg(unix)]
pub fn stdin_has_data(timeout_ms: i32) -> bool {
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd 指向有效的单个 pollfd 结构。
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    rc > 0 && (pfd.revents & libc::POLLIN) != 0
}

#[cfg(unix)]
fn utf8_character_len(first: u8) -> usize {
    match first {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    }
}

#[cfg(unix)]
fn render_command_menu(writer: &mut impl Write, prompt: &str, input: &str) -> io::Result<()> {
    let matches = matching_commands(input);
    write!(writer, "\r\x1b[J{prompt}{input}")?;
    for command in &matches {
        write!(writer, "\r\n  {:<16} {}", command.name, command.description)?;
    }
    if !matches.is_empty() {
        write!(
            writer,
            "\x1b[{}A\r\x1b[{}C",
            matches.len(),
            UnicodeWidthStr::width(prompt) + UnicodeWidthStr::width(input)
        )?;
    }
    writer.flush()
}

#[cfg(unix)]
fn finish_command_menu(writer: &mut impl Write, prompt: &str, input: &str) -> io::Result<()> {
    write!(writer, "\r\x1b[J{prompt}{input}\r\n")?;
    writer.flush()
}

/// 启动非阻塞取消监听线程，供 `pada kb sync` 使用：同步完成后立即退出，不再挂死（B-03）。
pub struct NonBlockingCancelWatcher {
    done: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl NonBlockingCancelWatcher {
    pub fn spawn(cancel: Arc<AtomicBool>) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let interactive = io::stdin().is_terminal();
        if !interactive {
            return Self { done, handle: None };
        }
        let done_flag = Arc::clone(&done);
        let handle = std::thread::spawn(move || {
            #[cfg(unix)]
            {
                let mut line = String::new();
                while !done_flag.load(Ordering::Acquire) {
                    if !stdin_has_data(100) {
                        continue;
                    }
                    line.clear();
                    if io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let cmd = line.trim().to_ascii_lowercase();
                    if matches!(cmd.as_str(), "q" | "cancel" | "exit" | "取消") {
                        cancel.store(true, Ordering::Release);
                        eprintln!("已请求取消同步…");
                        break;
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = (done_flag, cancel);
            }
        });
        Self {
            done,
            handle: Some(handle),
        }
    }

    pub fn stop(mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for NonBlockingCancelWatcher {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 交互式启动向导：支持 Rust/C/C++/Python 单文件与项目，遇到 CMake/Python 目录智能补问。
pub struct StartupSelection {
    pub problem: PathBuf,
    pub code: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub language: String,
    pub entry: Option<PathBuf>,
}

pub fn prompt_startup_selection() -> Result<Option<StartupSelection>> {
    let colored = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let title = if colored {
        "\x1b[1;36mPADA\x1b[0m"
    } else {
        "PADA"
    };
    println!(
        "\n{title} · 多语言编程作业学习诊断助手（Rust / C / C++ / Python）\n\
         输入题目路径和代码文件/项目目录开始诊断（回车或 q 退出）。\n"
    );
    let Some(problem) = startup_path("题目文件")? else {
        return Ok(None);
    };
    let Some(submission) =
        startup_path("源码文件或项目目录（.rs/.c/.cpp/.py 或 Cargo/CMake/Python 目录）")?
    else {
        return Ok(None);
    };

    if submission.is_dir() {
        let mut language = "auto".to_owned();
        let mut entry = None;
        if submission.join("CMakeLists.txt").is_file() {
            print!("检测到 CMake 项目，请选择语言 [c/cpp]（默认 cpp） › ");
            io::stdout().flush()?;
            let mut lang_in = String::new();
            let _ = io::stdin().read_line(&mut lang_in)?;
            let choice = lang_in.trim().to_ascii_lowercase();
            language = if choice == "c" {
                "c".into()
            } else {
                "cpp".into()
            };
        } else if !submission.join("Cargo.toml").is_file() {
            // 扫描目录内 .py 候选入口，方便新手直接回车选择。
            let py_files = list_python_candidates(&submission);
            if !py_files.is_empty() {
                println!("检测到 Python 目录，候选入口文件：");
                for (i, path) in py_files.iter().enumerate() {
                    println!("  {}. {}", i + 1, path.display());
                }
                print!("请输入入口文件序号或路径（默认 1） › ");
                io::stdout().flush()?;
                let mut entry_in = String::new();
                let _ = io::stdin().read_line(&mut entry_in)?;
                let trimmed = entry_in.trim();
                let chosen = if trimmed.is_empty() {
                    py_files.first().cloned()
                } else if let Ok(idx) = trimmed.parse::<usize>() {
                    idx.checked_sub(1).and_then(|i| py_files.get(i)).cloned()
                } else {
                    Some(PathBuf::from(trimmed))
                };
                if let Some(chosen) = chosen {
                    language = "python".into();
                    entry = Some(chosen);
                }
            }
        }
        Ok(Some(StartupSelection {
            problem,
            code: None,
            project: Some(submission),
            language,
            entry,
        }))
    } else {
        Ok(Some(StartupSelection {
            problem,
            code: Some(submission),
            project: None,
            language: "auto".into(),
            entry: None,
        }))
    }
}

fn startup_path(label: &str) -> Result<Option<PathBuf>> {
    print!("{label} › ");
    io::stdout().flush()?;
    let mut value = String::new();
    if io::stdin().read_line(&mut value)? == 0 {
        return Ok(None);
    }
    let value = value.trim().trim_matches('"').trim_matches('\'');
    if value.is_empty() || matches!(value.to_ascii_lowercase().as_str(), "q" | "quit" | "exit") {
        return Ok(None);
    }
    let path = PathBuf::from(value);
    if !path.exists() {
        return Err(PadaError::FileNotFound(format!(
            "找不到路径：{}",
            path.display()
        )));
    }
    Ok(Some(path))
}

fn list_python_candidates(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("py") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}
