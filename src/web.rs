//! 本地 Web 界面。
//!
//! Web 层不复制诊断业务逻辑，而是为同一个 PADA 可执行文件提供受控的
//! stdin/stdout 会话适配。这样 CLI 新增的诊断、配置、历史和导师命令会自动
//! 在 Web 端可用，确定性判断仍只存在于 Rust 核心中。

use crate::agent::interaction::COMMAND_CATALOG;
use crate::error::{PadaError, Result};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_TRANSCRIPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_SESSIONS: usize = 32;

pub struct WebOptions {
    pub bind: SocketAddr,
    pub allow_remote: bool,
    pub executable: PathBuf,
    pub data_dir: PathBuf,
    pub working_directory: PathBuf,
}

struct ServerState {
    executable: PathBuf,
    data_dir: PathBuf,
    working_directory: PathBuf,
    next_id: AtomicU64,
    sessions: Mutex<HashMap<String, WebSession>>,
}

struct WebSession {
    child: Child,
    stdin: Option<ChildStdin>,
    transcript: Arc<Mutex<Transcript>>,
    active_readers: Arc<AtomicUsize>,
}

#[derive(Default)]
struct Transcript {
    bytes: Vec<u8>,
    truncated: bool,
}

#[derive(Deserialize, Default)]
struct StartSessionRequest {
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Deserialize)]
struct SessionInputRequest {
    input: String,
}

struct HttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

pub fn serve(options: WebOptions) -> Result<()> {
    if !options.bind.ip().is_loopback() && !options.allow_remote {
        return Err(PadaError::Config(format!(
            "拒绝监听非本机地址 {}；Web 界面没有身份认证，如确有需要请添加 --allow-remote",
            options.bind
        )));
    }
    let listener = TcpListener::bind(options.bind)?;
    let address = listener.local_addr()?;
    let state = Arc::new(ServerState {
        executable: options.executable,
        data_dir: options.data_dir,
        working_directory: options.working_directory,
        next_id: AtomicU64::new(1),
        sessions: Mutex::new(HashMap::new()),
    });
    println!("PADA Web 已启动：http://{address}");
    println!("按 Ctrl+C 停止服务。默认仅允许本机访问。");

    for connection in listener.incoming() {
        match connection {
            Ok(stream) => {
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(error) = handle_connection(stream, &state) {
                        eprintln!("Web 请求处理失败: {error}");
                    }
                });
            }
            Err(error) => eprintln!("Web 连接失败: {error}"),
        }
    }
    Ok(())
}

fn handle_connection(mut stream: TcpStream, state: &ServerState) -> io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let Some(request) = read_request(&mut stream)? else {
        return Ok(());
    };
    let path = request.path.split('?').next().unwrap_or(&request.path);
    match (request.method.as_str(), path) {
        ("GET", "/") => respond(&mut stream, 200, "text/html; charset=utf-8", &web_page()),
        ("GET", "/api/health") => respond_json(&mut stream, 200, &json!({ "ok": true })),
        ("POST", "/api/sessions") => {
            let request: StartSessionRequest = match serde_json::from_slice(&request.body) {
                Ok(request) => request,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match start_session(state, request.args) {
                Ok(id) => respond_json(&mut stream, 201, &json!({ "id": id })),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        _ if request.method == "GET" => {
            let Some(id) = session_id(path, "") else {
                return respond_error(&mut stream, 404, "页面不存在");
            };
            let mut sessions = lock(&state.sessions);
            let Some(session) = sessions.get_mut(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let status = session.child.try_wait()?;
            if status.is_some() {
                session.stdin.take();
            }
            let readers_active = session.active_readers.load(Ordering::Acquire) > 0;
            let transcript = lock(&session.transcript);
            let output = String::from_utf8_lossy(&transcript.bytes);
            respond_json(
                &mut stream,
                200,
                &json!({
                    "output": output,
                    "truncated": transcript.truncated,
                    "running": status.is_none() || readers_active,
                    "exit_code": status.and_then(|status| status.code()),
                }),
            )
        }
        _ if request.method == "POST" && path.ends_with("/input") => {
            let Some(id) = session_id(path, "/input") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let request: SessionInputRequest = match serde_json::from_slice(&request.body) {
                Ok(request) => request,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            if request.input.len() > 32 * 1024 {
                return respond_error(&mut stream, 413, "单次输入不能超过 32 KiB");
            }
            let mut sessions = lock(&state.sessions);
            let Some(session) = sessions.get_mut(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            if session.child.try_wait()?.is_some() {
                session.stdin.take();
                return respond_error(&mut stream, 409, "会话已经结束");
            }
            let Some(stdin) = session.stdin.as_mut() else {
                return respond_error(&mut stream, 409, "会话已经结束");
            };
            stdin.write_all(request.input.as_bytes())?;
            if !request.input.ends_with('\n') {
                stdin.write_all(b"\n")?;
            }
            stdin.flush()?;
            respond_json(&mut stream, 200, &json!({ "ok": true }))
        }
        _ if request.method == "DELETE" => {
            let Some(id) = session_id(path, "") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let mut sessions = lock(&state.sessions);
            let Some(mut session) = sessions.remove(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            session.stdin.take();
            let _ = session.child.kill();
            let _ = session.child.wait();
            respond_json(&mut stream, 200, &json!({ "ok": true }))
        }
        _ => respond_error(&mut stream, 404, "页面不存在"),
    }
}

fn start_session(state: &ServerState, args: Vec<String>) -> Result<String> {
    validate_args(&args)?;
    let mut sessions = lock(&state.sessions);
    if sessions.len() >= MAX_SESSIONS {
        return Err(PadaError::Config(format!(
            "Web 会话数量已达到上限 {MAX_SESSIONS}；请终止不再使用的会话"
        )));
    }

    let mut command = Command::new(&state.executable);
    command
        .arg("--data-dir")
        .arg(&state.data_dir)
        .arg("--force-interactive")
        .args(&args)
        .current_dir(&state.working_directory)
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdin = child.stdin.take();
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let active_readers = Arc::new(AtomicUsize::new(0));
    if let Some(stdout) = child.stdout.take() {
        pump_output(stdout, Arc::clone(&transcript), Arc::clone(&active_readers));
    }
    if let Some(stderr) = child.stderr.take() {
        pump_output(stderr, Arc::clone(&transcript), Arc::clone(&active_readers));
    }
    let sequence = state.next_id.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("web-{timestamp}-{sequence}");
    sessions.insert(
        id.clone(),
        WebSession {
            child,
            stdin,
            transcript,
            active_readers,
        },
    );
    Ok(id)
}

fn validate_args(args: &[String]) -> Result<()> {
    if args.len() > 64 || args.iter().any(|arg| arg.len() > 4096) {
        return Err(PadaError::Config("Web 启动参数过多或过长".into()));
    }
    if args.iter().any(|arg| {
        matches!(arg.as_str(), "web" | "--force-interactive" | "--data-dir")
            || arg.starts_with("--data-dir=")
            || arg.contains('\0')
    }) {
        return Err(PadaError::Config(
            "Web 会话不能覆盖数据目录、内部交互模式或递归启动 Web 服务".into(),
        ));
    }
    Ok(())
}

fn pump_output(
    mut reader: impl Read + Send + 'static,
    transcript: Arc<Mutex<Transcript>>,
    active_readers: Arc<AtomicUsize>,
) {
    active_readers.fetch_add(1, Ordering::Release);
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            let mut transcript = lock(&transcript);
            transcript.bytes.extend_from_slice(&buffer[..count]);
            if transcript.bytes.len() > MAX_TRANSCRIPT_BYTES {
                let remove = transcript.bytes.len() - MAX_TRANSCRIPT_BYTES;
                transcript.bytes.drain(..remove);
                transcript.truncated = true;
            }
        }
        active_readers.fetch_sub(1, Ordering::Release);
    });
}

fn session_id<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    let value = path.strip_prefix("/api/sessions/")?;
    let value = value.strip_suffix(suffix)?;
    (!value.is_empty() && !value.contains('/')).then_some(value)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read_request(stream: &mut TcpStream) -> io::Result<Option<HttpRequest>> {
    let mut bytes = Vec::new();
    let header_end = loop {
        if bytes.len() >= MAX_REQUEST_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP 请求超过大小限制",
            ));
        }
        let mut buffer = [0_u8; 4096];
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Ok(None);
        }
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = std::str::from_utf8(&bytes[..header_end])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "HTTP 请求头不是 UTF-8"))?;
    let mut lines = headers.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "缺少 HTTP 请求行"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    if method.is_empty() || path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP 请求行无效",
        ));
    }
    let content_length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.trim().parse::<usize>())
        .transpose()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Content-Length 无效"))?
        .unwrap_or(0);
    if header_end + content_length > MAX_REQUEST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP 请求超过大小限制",
        ));
    }
    while bytes.len() < header_end + content_length {
        let mut buffer = [0_u8; 4096];
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "HTTP 请求正文不完整",
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    Ok(Some(HttpRequest {
        method,
        path,
        body: bytes[header_end..header_end + content_length].to_vec(),
    }))
}

fn respond_json(stream: &mut TcpStream, status: u16, value: &serde_json::Value) -> io::Result<()> {
    respond(
        stream,
        status,
        "application/json; charset=utf-8",
        &value.to_string(),
    )
}

fn respond_error(stream: &mut TcpStream, status: u16, message: &str) -> io::Result<()> {
    respond_json(stream, status, &json!({ "error": message }))
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        _ => "Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

const WEB_PAGE: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>PADA Web</title>
  <script>
    (()=>{try{const saved=localStorage.getItem('pada-theme'),preference=['light','dark','system'].includes(saved)?saved:'system',dark=matchMedia('(prefers-color-scheme: dark)').matches;document.documentElement.dataset.themePreference=preference;document.documentElement.dataset.theme=preference==='system'?(dark?'dark':'light'):preference}catch(_){document.documentElement.dataset.theme='dark';document.documentElement.dataset.themePreference='system'}})();
  </script>
  <style>
    :root {
      color-scheme: dark;
      --canvas:#0a0b0d; --surface:#111317; --surface-2:#171a20; --surface-3:#1d2129;
      --line:#272c35; --line-strong:#353c48; --text:#f2f3f5; --muted:#9299a6;
      --subtle:#666e7a; --accent:#e99164; --accent-strong:#f2a175; --accent-soft:#2c201b;
      --blue:#8aacf8; --green:#66c68c; --red:#ef7d7d; --shadow:0 22px 70px rgba(0,0,0,.35);
      font-synthesis:none;
    }
    * { box-sizing:border-box }
    html,body { min-height:100%; }
    body {
      margin:0; color:var(--text); background:var(--canvas);
      font:14px/1.5 Inter,ui-sans-serif,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;
      -webkit-font-smoothing:antialiased;
    }
    body::before {
      content:""; position:fixed; inset:0; z-index:-1; pointer-events:none;
      background:radial-gradient(circle at 12% -10%,rgba(233,145,100,.10),transparent 32%),radial-gradient(circle at 88% 0,rgba(91,126,205,.08),transparent 28%);
    }
    button,input,select { font:inherit }
    button { color:inherit }
    button:focus-visible,input:focus-visible,select:focus-visible,summary:focus-visible { outline:2px solid var(--accent); outline-offset:2px }
    .app-shell { width:min(1480px,100%); min-height:100vh; margin:auto; padding:0 24px 24px }
    .topbar { height:76px; display:flex; align-items:center; gap:14px }
    .brand-mark { width:36px; height:36px; display:grid; place-items:center; border:1px solid #754a37; border-radius:10px; color:#ffd5bf; background:linear-gradient(145deg,#39251d,#201814); font:700 17px/1 ui-monospace,SFMono-Regular,Menlo,monospace; box-shadow:inset 0 1px rgba(255,255,255,.08) }
    .brand-copy { min-width:0 }
    .brand { margin:0; font-size:16px; line-height:1.2; letter-spacing:.01em }
    .brand-subtitle { margin:3px 0 0; color:var(--muted); font-size:12px }
    .topbar-note { margin-left:auto; color:var(--subtle); font-size:12px; display:flex; align-items:center; gap:7px }
    .lock { color:var(--green) }
    .theme-picker { display:flex; gap:2px; padding:3px; border:1px solid var(--line); border-radius:9px; background:var(--surface); box-shadow:inset 0 1px rgba(255,255,255,.025) }
    .theme-picker button { display:flex; align-items:center; gap:5px; padding:5px 7px; border:0; border-radius:6px; color:var(--subtle); background:transparent; font-size:11px; cursor:pointer }
    .theme-picker button:hover { color:var(--text); background:var(--surface-2) }.theme-picker button.active { color:var(--text); background:var(--surface-3); box-shadow:0 1px 3px rgba(0,0,0,.18) }
    .theme-icon { font-size:12px; line-height:1 }
    .workspace { display:grid; grid-template-columns:356px minmax(0,1fr); gap:18px; align-items:stretch }
    .sidebar,.console-card { border:1px solid var(--line); background:rgba(17,19,23,.92); box-shadow:var(--shadow) }
    .sidebar { max-height:calc(100vh - 100px); overflow:auto; border-radius:14px; padding:18px }
    .panel-section + .panel-section { margin-top:22px; padding-top:20px; border-top:1px solid var(--line) }
    .section-heading { display:flex; align-items:center; justify-content:space-between; gap:10px; margin-bottom:12px }
    .section-heading h2 { margin:0; font-size:13px; font-weight:650; letter-spacing:.02em }
    .section-kicker { color:var(--subtle); font:11px/1 ui-monospace,SFMono-Regular,Menlo,monospace; text-transform:uppercase; letter-spacing:.08em }
    .quick-grid { display:grid; grid-template-columns:1fr 1fr; gap:8px }
    .quick-action { min-height:62px; padding:10px 11px; display:flex; align-items:flex-start; gap:9px; text-align:left; border:1px solid var(--line); border-radius:10px; background:var(--surface-2); cursor:pointer; transition:border-color .16s,background .16s,transform .16s }
    .quick-action:hover { border-color:var(--line-strong); background:var(--surface-3); transform:translateY(-1px) }
    .quick-action.primary { border-color:#704733; background:linear-gradient(145deg,#33231c,#241b17) }
    .quick-action.primary:hover { border-color:#a86648 }
    .action-icon { color:var(--accent); font:600 15px/1.2 ui-monospace,SFMono-Regular,Menlo,monospace }
    .action-copy strong { display:block; font-size:13px; font-weight:600 }
    .action-copy small { display:block; margin-top:2px; color:var(--subtle); font-size:11px; line-height:1.35 }
    .field { margin-top:11px }
    .field-row { display:grid; grid-template-columns:1fr 1fr; gap:10px }
    label { display:block; margin-bottom:5px; color:#b9bec7; font-size:12px; font-weight:550 }
    input,select { width:100%; border:1px solid var(--line); border-radius:9px; padding:9px 10px; color:var(--text); background:#0d0f12; transition:border-color .16s,box-shadow .16s }
    input::placeholder { color:#555d69 }
    input:hover,select:hover { border-color:var(--line-strong) }
    input:focus,select:focus { border-color:#76503f; box-shadow:0 0 0 3px rgba(233,145,100,.08) }
    select { appearance:none; background-image:linear-gradient(45deg,transparent 50%,#727a86 50%),linear-gradient(135deg,#727a86 50%,transparent 50%); background-position:calc(100% - 15px) 14px,calc(100% - 10px) 14px; background-size:5px 5px,5px 5px; background-repeat:no-repeat }
    .run-button,.send-button { border:1px solid #965e43; border-radius:9px; color:#1c110c; background:linear-gradient(180deg,var(--accent-strong),var(--accent)); font-weight:700; cursor:pointer; box-shadow:inset 0 1px rgba(255,255,255,.22); transition:filter .16s,transform .16s }
    .run-button { width:100%; margin-top:14px; padding:10px 14px }
    .run-button:hover,.send-button:hover { filter:brightness(1.06); transform:translateY(-1px) }
    details { border:1px solid var(--line); border-radius:10px; background:#0e1013 }
    summary { padding:10px 11px; cursor:pointer; color:#c5cad2; font-size:12px; list-style:none }
    summary::-webkit-details-marker { display:none }
    summary::before { content:"›"; display:inline-block; margin-right:8px; color:var(--accent); transition:transform .15s }
    details[open] summary::before { transform:rotate(90deg) }
    .advanced-body { padding:0 11px 11px }
    .inline-run { display:flex; gap:7px; margin-top:8px }
    .inline-run button { flex:0 0 auto; border:1px solid var(--line-strong); border-radius:8px; padding:8px 12px; background:var(--surface-3); cursor:pointer }
    .helper { margin:9px 1px 0; color:var(--subtle); font-size:11px; line-height:1.45 }
    .console-card { height:calc(100vh - 100px); min-height:610px; overflow:hidden; border-radius:14px; display:grid; grid-template-rows:auto minmax(0,1fr) auto }
    .console-header { min-height:48px; display:flex; align-items:center; gap:10px; padding:0 15px; border-bottom:1px solid var(--line); background:linear-gradient(180deg,#171a1f,#131519) }
    .traffic { display:flex; gap:6px; margin-right:4px }
    .traffic i { width:8px; height:8px; border-radius:50%; background:#3a404a }
    .traffic i:first-child { background:#8c4e45 }.traffic i:nth-child(2) { background:#846d3b }.traffic i:last-child { background:#3e7454 }
    .console-title { font:600 12px/1 ui-monospace,SFMono-Regular,Menlo,monospace; color:#c8cdd5 }
    #session-label { color:var(--subtle); font:11px/1 ui-monospace,SFMono-Regular,Menlo,monospace }
    .view-switch { margin-left:auto; display:flex; gap:2px; padding:2px; border:1px solid var(--line); border-radius:7px; background:#0e1013 }
    .view-switch button { padding:4px 7px; border:0; border-radius:5px; color:var(--subtle); background:transparent; font-size:10px; cursor:pointer }
    .view-switch button.active { color:#d8dce2; background:var(--surface-3) }
    .status-pill { display:inline-flex; align-items:center; gap:7px; padding:5px 9px; border:1px solid var(--line); border-radius:999px; color:var(--muted); background:#101216; font-size:11px }
    .status-dot { width:6px; height:6px; border-radius:50%; background:#626a76 }
    .status-pill[data-state="running"] { color:#b8e9ca; border-color:#284937; background:#102219 }
    .status-pill[data-state="running"] .status-dot { background:var(--green); box-shadow:0 0 0 4px rgba(102,198,140,.10); animation:pulse 1.8s infinite }
    .status-pill[data-state="error"] { color:#ffc0c0; border-color:#5c3030; background:#261414 }
    .status-pill[data-state="error"] .status-dot { background:var(--red) }
    @keyframes pulse { 50% { opacity:.45 } }
    #terminal { min-height:0; overflow:auto; padding:24px 26px 34px; color:#d6dae0; background:radial-gradient(circle at 50% 0,rgba(255,255,255,.018),transparent 35%),#090a0c; scrollbar-color:#343a44 transparent }
    #terminal::selection { background:#513326; color:#fff }
    .output-stack { width:min(920px,100%); margin:0 auto; display:flex; flex-direction:column; gap:9px }
    .empty-state { min-height:100%; display:grid; place-content:center; justify-items:center; padding:30px; text-align:center }
    .empty-glyph { width:50px; height:50px; display:grid; place-items:center; margin-bottom:15px; border:1px solid #4d362b; border-radius:14px; color:var(--accent); background:var(--accent-soft); font:700 21px/1 ui-monospace,SFMono-Regular,Menlo,monospace }
    .empty-state h2 { margin:0; font-size:17px; font-weight:650 }.empty-state p { max-width:430px; margin:8px 0 0; color:var(--muted); font-size:13px }
    .section-divider { display:flex; align-items:center; gap:10px; margin:13px 0 3px; color:#f0c0a6; font-size:12px; font-weight:700; letter-spacing:.035em }
    .section-divider::after { content:""; height:1px; flex:1; background:linear-gradient(90deg,#4c3328,transparent) }
    .diagnostic-card { overflow:hidden; border:1px solid #3a3030; border-radius:11px; background:linear-gradient(145deg,#181416,#121316) }
    .diagnostic-head { display:flex; align-items:center; gap:9px; padding:11px 12px; border-bottom:1px solid #30282a }
    .diagnostic-badge { flex:0 0 auto; padding:3px 7px; border-radius:6px; color:#ffb6ad; background:#371d1e; font-size:10px; font-weight:750; letter-spacing:.04em }
    .diagnostic-code { color:#ff9f91; font:700 11px/1 ui-monospace,SFMono-Regular,Menlo,monospace }
    .diagnostic-summary { min-width:0; color:#d9dce1; font:12px/1.55 ui-monospace,SFMono-Regular,Menlo,monospace; overflow-wrap:anywhere }
    .diagnostic-body { display:grid; gap:7px; padding:10px 12px 12px }
    .diagnostic-row { display:grid; grid-template-columns:64px minmax(0,1fr); gap:9px; align-items:start }
    .diagnostic-key { color:var(--subtle); font-size:11px }.diagnostic-value { color:#c5cad2; font-size:12px; white-space:pre-wrap; overflow-wrap:anywhere }
    .progress-row { display:grid; grid-template-columns:42px 150px minmax(0,1fr); gap:10px; align-items:center; padding:9px 11px; border:1px solid #252e2a; border-radius:9px; background:#101714 }
    .progress-count { color:var(--green); font:700 10px/1 ui-monospace,SFMono-Regular,Menlo,monospace }
    .progress-main { min-width:0 }.progress-label { display:block; color:#d1d7d4; font-size:12px }.progress-track { display:block; height:3px; margin-top:5px; overflow:hidden; border-radius:2px; background:#27312c }.progress-fill { display:block; height:100%; border-radius:inherit; background:var(--green) }
    .progress-detail { color:#778079; font-size:11px; white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
    .summary-card { overflow:hidden; margin:4px 0; border:1px solid var(--line); border-radius:10px; background:#111419 }
    .summary-title { padding:9px 11px; border-bottom:1px solid var(--line); color:#bfc6d1; font-size:11px; font-weight:700 }
    .summary-lines { display:grid; gap:5px; padding:10px 11px }.summary-line { color:#9fa6b1; font:11px/1.6 ui-monospace,SFMono-Regular,Menlo,monospace; white-space:pre-wrap }
    .output-line,.raw-output,.code-output { margin:0; font:12px/1.65 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; white-space:pre-wrap; overflow-wrap:anywhere }
    .output-line { color:#afb5bf; padding:0 2px }.output-line.meta { color:#777f8b }.output-line.heading { margin-top:5px; color:#e4e6e9; font-family:inherit; font-size:14px; font-weight:700 }.output-line.bullet { padding-left:17px; position:relative }.output-line.bullet::before { content:"•"; position:absolute; left:3px; color:var(--accent) }
    .output-line code,.diagnostic-value code,.diagnostic-summary code,.prompt-tail code { padding:1px 4px; border:1px solid #343942; border-radius:4px; color:#e8b59a; background:#1b1d22; font:11px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }.output-line strong,.diagnostic-value strong { color:#e2e5e9; font-weight:700 }
    .output-notice { display:flex; align-items:flex-start; gap:9px; padding:9px 11px; border:1px solid var(--line); border-radius:9px; background:#12151a; color:#aeb4bd; font-size:12px; white-space:pre-wrap }
    .output-notice::before { content:"●"; color:var(--blue); font-size:8px; margin-top:4px }.output-notice.success { border-color:#294335; background:#101a15; color:#b5ddc4 }.output-notice.success::before { color:var(--green) }.output-notice.warning { border-color:#4e4129; background:#1d1910; color:#e6cc91 }.output-notice.warning::before { color:#dcae50 }.output-notice.error { border-color:#542d30; background:#221315; color:#efb0b4 }.output-notice.error::before { color:var(--red) }
    .prompt-line { display:flex; align-items:baseline; gap:9px; margin:4px 0; padding:8px 10px; border-left:2px solid #74503e; border-radius:0 8px 8px 0; background:#151312 }
    .prompt-label { flex:0 0 auto; color:var(--accent); font:700 11px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace }.prompt-tail { color:#9fa5ae; font:12px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace; white-space:pre-wrap }
    .code-output { overflow:auto; padding:12px 14px; border:1px solid var(--line); border-radius:9px; color:#d4d8de; background:#08090b }.code-language { display:block; margin-bottom:7px; color:var(--subtle); font-size:10px; text-transform:uppercase }
    .raw-output { color:#b7bdc6 }
    .interaction { position:relative; z-index:2; padding:12px 14px 13px; border-top:1px solid var(--line); background:#121419 }
    .composer { position:relative; display:grid; grid-template-columns:auto minmax(0,1fr) auto; align-items:center; gap:9px; padding:6px 6px 6px 12px; border:1px solid var(--line-strong); border-radius:12px; background:#0b0d10; box-shadow:0 8px 30px rgba(0,0,0,.2) }
    .prompt-mark { color:var(--accent); font:700 15px/1 ui-monospace,SFMono-Regular,Menlo,monospace }
    .composer input { min-width:0; padding:8px 0; border:0; background:transparent; box-shadow:none }
    .composer input:focus { outline:0; box-shadow:none }
    .composer input:disabled { cursor:not-allowed; opacity:.5 }
    .send-button { padding:8px 13px }
    .send-button:disabled { filter:grayscale(.65); opacity:.45; cursor:not-allowed; transform:none }
    #suggestions { position:absolute; left:0; right:0; bottom:calc(100% + 8px); max-height:310px; overflow:auto; padding:5px; border:1px solid var(--line-strong); border-radius:11px; background:#171a20; box-shadow:0 18px 45px rgba(0,0,0,.42) }
    .suggestion { display:grid; grid-template-columns:124px minmax(0,1fr); gap:12px; align-items:center; padding:8px 9px; border-radius:7px; cursor:pointer }
    .suggestion.selected,.suggestion:hover { background:#242933 }
    .suggestion code { color:#f2ad88; font:600 12px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }
    .suggestion span { overflow:hidden; color:var(--muted); font-size:12px; text-overflow:ellipsis; white-space:nowrap }
    .interaction-footer { min-height:28px; display:flex; align-items:end; gap:8px; padding:7px 2px 0 }
    .utility-button { padding:3px 7px; border:0; border-radius:6px; color:var(--subtle); background:transparent; font-size:11px; cursor:pointer }
    .utility-button:hover { color:#c7ccd4; background:var(--surface-3) }
    .utility-button.danger:hover { color:#ffaaaa; background:#2b1719 }
    .keyboard-hint { margin-left:auto; color:#525965; font:10px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }
    .toast { position:fixed; right:24px; bottom:24px; z-index:20; max-width:380px; padding:11px 14px; border:1px solid #5c3030; border-radius:10px; color:#ffd0d0; background:#291719; box-shadow:var(--shadow); opacity:0; transform:translateY(8px); pointer-events:none; transition:opacity .18s,transform .18s }
    .toast.visible { opacity:1; transform:translateY(0) }
    [hidden] { display:none!important }
    :root[data-theme="light"] {
      color-scheme:light;
      --canvas:#f5f3ef; --surface:#ffffff; --surface-2:#f7f5f2; --surface-3:#ebe7e1;
      --line:#ded9d1; --line-strong:#cbc4ba; --text:#24221f; --muted:#6e6a64;
      --subtle:#8d877f; --accent:#bd633d; --accent-strong:#cf7650; --accent-soft:#f8e8de;
      --blue:#456db2; --green:#397a52; --red:#bd4b4b; --shadow:0 20px 55px rgba(65,53,41,.12);
    }
    :root[data-theme="light"] body::before { background:radial-gradient(circle at 12% -10%,rgba(208,123,80,.13),transparent 32%),radial-gradient(circle at 88% 0,rgba(91,126,205,.07),transparent 28%) }
    :root[data-theme="light"] .brand-mark { border-color:#d9a98f; color:#8b4428; background:linear-gradient(145deg,#fff4ed,#f3dfd2); box-shadow:inset 0 1px #fff }
    :root[data-theme="light"] .sidebar,:root[data-theme="light"] .console-card { background:rgba(255,255,255,.92) }
    :root[data-theme="light"] .quick-action.primary { border-color:#dfb29c; background:linear-gradient(145deg,#fff5ef,#f8e7dc) }
    :root[data-theme="light"] .quick-action.primary:hover { border-color:#c8815f }
    :root[data-theme="light"] label { color:#5f5a54 }
    :root[data-theme="light"] input,:root[data-theme="light"] select { background:#fbfaf8 }
    :root[data-theme="light"] input::placeholder { color:#aaa39a }
    :root[data-theme="light"] input:focus,:root[data-theme="light"] select:focus { border-color:#c47a58; box-shadow:0 0 0 3px rgba(189,99,61,.10) }
    :root[data-theme="light"] .run-button,:root[data-theme="light"] .send-button { border-color:#a85231; color:#fff; background:linear-gradient(180deg,#cf7650,#b95d38) }
    :root[data-theme="light"] details { background:#faf9f7 }
    :root[data-theme="light"] summary { color:#514d47 }
    :root[data-theme="light"] .console-header { background:linear-gradient(180deg,#faf9f7,#f2efea) }
    :root[data-theme="light"] .console-title { color:#5a5650 }
    :root[data-theme="light"] .view-switch { background:#ebe7e1 }
    :root[data-theme="light"] .view-switch button.active { color:#34312d; background:#fff; box-shadow:0 1px 3px rgba(60,50,40,.12) }
    :root[data-theme="light"] .status-pill { background:#f8f6f2 }
    :root[data-theme="light"] .status-pill[data-state="running"] { color:#28633f; border-color:#b7d8c3; background:#eef8f1 }
    :root[data-theme="light"] .status-pill[data-state="error"] { color:#9f3939; border-color:#e0b4b4; background:#fff0f0 }
    :root[data-theme="light"] #terminal { color:#3d3935; background:radial-gradient(circle at 50% 0,rgba(152,116,92,.035),transparent 35%),#fbfaf8; scrollbar-color:#c9c2b8 transparent }
    :root[data-theme="light"] #terminal::selection { color:#31211a; background:#f3cbb7 }
    :root[data-theme="light"] .empty-glyph { border-color:#e1b9a4 }
    :root[data-theme="light"] .section-divider { color:#945036 }:root[data-theme="light"] .section-divider::after { background:linear-gradient(90deg,#d9b5a2,transparent) }
    :root[data-theme="light"] .diagnostic-card { border-color:#e1c4c0; background:linear-gradient(145deg,#fff8f7,#fff) }
    :root[data-theme="light"] .diagnostic-head { border-color:#eedbd8 }:root[data-theme="light"] .diagnostic-badge { color:#9f3838; background:#f9dfdd }:root[data-theme="light"] .diagnostic-code { color:#ac443d }:root[data-theme="light"] .diagnostic-summary { color:#3e3936 }
    :root[data-theme="light"] .diagnostic-value { color:#514d48 }
    :root[data-theme="light"] .progress-row { border-color:#cfe0d5; background:#f3faf5 }:root[data-theme="light"] .progress-label { color:#355141 }:root[data-theme="light"] .progress-track { background:#dcebe1 }:root[data-theme="light"] .progress-detail { color:#718078 }
    :root[data-theme="light"] .summary-card { background:#fff }:root[data-theme="light"] .summary-title { color:#59544e }:root[data-theme="light"] .summary-line { color:#66615b }
    :root[data-theme="light"] .output-line { color:#56514b }:root[data-theme="light"] .output-line.meta { color:#817b73 }:root[data-theme="light"] .output-line.heading { color:#302d29 }
    :root[data-theme="light"] .output-line code,:root[data-theme="light"] .diagnostic-value code,:root[data-theme="light"] .diagnostic-summary code,:root[data-theme="light"] .prompt-tail code { border-color:#dfd5cc; color:#9c4b2d; background:#f6ede7 }:root[data-theme="light"] .output-line strong,:root[data-theme="light"] .diagnostic-value strong { color:#302d29 }
    :root[data-theme="light"] .output-notice { color:#58534d; background:#fff }:root[data-theme="light"] .output-notice.success { border-color:#bcd8c6; color:#356849; background:#f1faf4 }:root[data-theme="light"] .output-notice.warning { border-color:#e3d09c; color:#80651f; background:#fff9e9 }:root[data-theme="light"] .output-notice.error { border-color:#e2b5b7; color:#a23f44; background:#fff2f2 }
    :root[data-theme="light"] .prompt-line { border-color:#cc8c6e; background:#faf1eb }:root[data-theme="light"] .prompt-tail { color:#67615b }
    :root[data-theme="light"] .raw-output { color:#4f4a45 }
    :root[data-theme="light"] .interaction { background:#f5f2ed }:root[data-theme="light"] .composer { background:#fff; box-shadow:0 8px 24px rgba(70,55,43,.08) }
    :root[data-theme="light"] #suggestions { background:#fff; box-shadow:0 18px 45px rgba(65,53,41,.16) }:root[data-theme="light"] .suggestion.selected,:root[data-theme="light"] .suggestion:hover { background:#f3eee8 }:root[data-theme="light"] .suggestion code { color:#a65030 }
    :root[data-theme="light"] .utility-button:hover { color:#403c37 }:root[data-theme="light"] .utility-button.danger:hover { color:#a83939; background:#fdeaea }
    :root[data-theme="light"] .toast { border-color:#dba8a8; color:#8d3434; background:#fff0f0 }
    @media (max-width:960px) {
      .app-shell { padding:0 14px 16px }.topbar { height:66px }.workspace { grid-template-columns:1fr }.sidebar { max-height:none }.console-card { height:70vh; min-height:520px }
    }
    @media (max-width:560px) {
      .app-shell { padding:0 8px 10px }.topbar-note { display:none }.theme-picker button { padding:5px 6px }.theme-label { display:none }.quick-grid,.field-row { grid-template-columns:1fr }.quick-action { min-height:52px }.console-card { height:72vh; min-height:480px }.console-header { padding:0 9px }.console-title { display:none }#terminal { padding:17px 12px 26px }.keyboard-hint { display:none }.interaction { padding:9px }.suggestion { grid-template-columns:100px minmax(0,1fr) }.progress-row { grid-template-columns:38px minmax(0,1fr) }.progress-detail { display:none }.diagnostic-row { grid-template-columns:54px minmax(0,1fr) }
    }
    @media (prefers-reduced-motion:reduce) { *,*::before,*::after { animation:none!important; transition:none!important } }
  </style>
</head>
<body>
<main class="app-shell">
  <header class="topbar">
    <div class="brand-mark" aria-hidden="true">P</div>
    <div class="brand-copy"><h1 class="brand">PADA</h1><p class="brand-subtitle">Rust 编程作业诊断工作台</p></div>
    <div class="topbar-note"><span class="lock">●</span>本地会话 · 代码不会上传到 Web 服务</div>
    <div class="theme-picker" role="group" aria-label="界面主题">
      <button data-theme-choice="light" onclick="setThemePreference('light')" title="浅色主题"><span class="theme-icon">☀</span><span class="theme-label">浅色</span></button>
      <button data-theme-choice="dark" onclick="setThemePreference('dark')" title="深色主题"><span class="theme-icon">☾</span><span class="theme-label">深色</span></button>
      <button data-theme-choice="system" onclick="setThemePreference('system')" title="跟随系统"><span class="theme-icon">◐</span><span class="theme-label">系统</span></button>
    </div>
  </header>
  <div class="workspace">
    <aside class="sidebar" aria-label="诊断控制台">
      <div class="panel-section">
        <div class="section-heading"><h2>开始工作</h2><span class="section-kicker">Session</span></div>
        <div class="quick-grid">
          <button class="quick-action primary" onclick="start([])"><span class="action-icon">＋</span><span class="action-copy"><strong>新诊断</strong><small>跟随向导开始</small></span></button>
          <button class="quick-action" onclick="start(['resume','--last'])"><span class="action-icon">↻</span><span class="action-copy"><strong>恢复最近</strong><small>继续上次进度</small></span></button>
          <button class="quick-action" onclick="start(['resume'])"><span class="action-icon">⌁</span><span class="action-copy"><strong>选择会话</strong><small>浏览历史记录</small></span></button>
          <button class="quick-action" onclick="start(['history'])"><span class="action-icon">≡</span><span class="action-copy"><strong>历史</strong><small>查看执行轨迹</small></span></button>
          <button class="quick-action" onclick="start(['config'])"><span class="action-icon">◇</span><span class="action-copy"><strong>配置</strong><small>模型与 Profile</small></span></button>
          <button class="quick-action" onclick="start(['doctor'])"><span class="action-icon">✓</span><span class="action-copy"><strong>环境检查</strong><small>工具链与沙箱</small></span></button>
        </div>
      </div>
      <div class="panel-section">
        <div class="section-heading"><h2>快速诊断</h2><span class="section-kicker">Rust</span></div>
        <div class="field"><label for="problem">题目路径</label><input id="problem" spellcheck="false" placeholder="problem.md"></div>
        <div class="field"><label for="submission">提交路径</label><input id="submission" spellcheck="false" placeholder="main.rs 或 Cargo 项目目录"></div>
        <div class="field-row">
          <div class="field"><label for="kind">提交类型</label><select id="kind"><option value="--code">Rust 单文件</option><option value="--project">Cargo 项目</option></select></div>
          <div class="field"><label for="hint">初始提示</label><select id="hint"><option value="1">Level 1 · 类别</option><option value="2">Level 2 · 位置</option><option value="3">Level 3 · 知识点</option><option value="4">Level 4 · 方向</option><option value="5">Level 5 · 参考</option></select></div>
        </div>
        <div class="field"><label for="tests">测试文件 <span class="section-kicker">可选</span></label><input id="tests" spellcheck="false" placeholder="tests.json"></div>
        <button class="run-button" onclick="diagnose()">开始诊断 →</button>
      </div>
      <div class="panel-section">
        <details>
          <summary>高级 CLI 参数</summary>
          <div class="advanced-body">
            <label for="args">参数</label>
            <div class="inline-run"><input id="args" spellcheck="false" placeholder="replay 1"><button onclick="runAdvanced()">运行</button></div>
            <p class="helper">支持预算、沙箱、effort、报告和回放等参数；不接受 web 与 --data-dir。</p>
          </div>
        </details>
      </div>
    </aside>
    <section class="console-card" aria-label="PADA 会话">
      <div class="console-header">
        <span class="traffic" aria-hidden="true"><i></i><i></i><i></i></span>
        <span class="console-title">pada / session</span><span id="session-label">idle</span>
        <span class="view-switch" aria-label="输出视图"><button id="rich-view" class="active" onclick="setView('rich')">格式化</button><button id="raw-view" onclick="setView('raw')">原始</button></span>
        <span id="status" class="status-pill" data-state="idle"><span class="status-dot"></span><span id="status-text">尚未启动</span></span>
      </div>
      <div id="terminal" role="log" aria-live="polite"><div class="empty-state"><div class="empty-glyph">P</div><h2>准备开始诊断</h2><p>从左侧创建诊断或恢复会话。PADA 会把编译错误、测试证据和分层提示整理到这里。</p></div></div>
      <div class="interaction">
        <form class="composer" onsubmit="sendInput(event)">
          <span class="prompt-mark" aria-hidden="true">›</span>
          <input id="input" autocomplete="off" spellcheck="false" aria-label="会话输入" placeholder="输入回答、问题或 / 命令" disabled>
          <button id="send" class="send-button" type="submit" disabled>发送</button>
          <div id="suggestions" role="listbox" aria-label="命令候选" hidden></div>
        </form>
        <div class="interaction-footer">
          <button class="utility-button" onclick="sendLine('q')">停止生成</button>
          <button class="utility-button" onclick="sendLine('/exit')">保存并退出</button>
          <button class="utility-button danger" onclick="terminate()">强制终止</button>
          <span class="keyboard-hint">/ 命令 · ↑↓ 选择 · Tab 补全</span>
        </div>
      </div>
    </section>
  </div>
</main>
<div id="toast" class="toast" role="alert"></div>
<script>
const commands = __PADA_COMMANDS__;
let session=null,timer=null,lastOutput='',lastTruncated=false,renderedStable='',renderedTruncated=false,viewMode='rich',activeSuggestion=0,toastTimer=null;
const terminal=document.getElementById('terminal'),input=document.getElementById('input'),sendButton=document.getElementById('send'),statusNode=document.getElementById('status'),statusText=document.getElementById('status-text'),sessionLabel=document.getElementById('session-label'),suggestions=document.getElementById('suggestions');
const systemTheme=matchMedia('(prefers-color-scheme: dark)');
function setThemePreference(preference,persist=true){const valid=['light','dark','system'].includes(preference)?preference:'system',actual=valid==='system'?(systemTheme.matches?'dark':'light'):valid;document.documentElement.dataset.themePreference=valid;document.documentElement.dataset.theme=actual;document.querySelectorAll('[data-theme-choice]').forEach(button=>{const active=button.dataset.themeChoice===valid;button.classList.toggle('active',active);button.setAttribute('aria-pressed',String(active))});if(persist){try{localStorage.setItem('pada-theme',valid)}catch(_){}}}
setThemePreference(document.documentElement.dataset.themePreference||'system',false);
const onSystemThemeChange=()=>{if(document.documentElement.dataset.themePreference==='system')setThemePreference('system',false)};
if(systemTheme.addEventListener)systemTheme.addEventListener('change',onSystemThemeChange);else systemTheme.addListener(onSystemThemeChange);
function setStatus(text,state='idle'){statusText.textContent=text;statusNode.dataset.state=state}
function toast(message){const node=document.getElementById('toast');node.textContent=message;node.classList.add('visible');clearTimeout(toastTimer);toastTimer=setTimeout(()=>node.classList.remove('visible'),3600)}
function enableInput(enabled){input.disabled=!enabled;sendButton.disabled=!enabled;if(enabled)input.focus()}
function element(tag,className,text){const node=document.createElement(tag);if(className)node.className=className;if(text!==undefined)node.textContent=text;return node}
function richElement(tag,className,text){const node=element(tag,className),pattern=/(`[^`\n]+`|\*\*[^*\n]+\*\*)/g;let offset=0,match;while((match=pattern.exec(text))){node.append(document.createTextNode(text.slice(offset,match.index)));const token=match[0],marked=token.startsWith('`')?element('code','',token.slice(1,-1)):element('strong','',token.slice(2,-2));node.append(marked);offset=match.index+token.length}node.append(document.createTextNode(text.slice(offset)));return node}
function placeholder(title,detail){terminal.replaceChildren();const state=element('div','empty-state');state.append(element('div','empty-glyph','P'),element('h2','',title),element('p','',detail));terminal.append(state)}
function setView(mode){viewMode=mode;document.getElementById('rich-view').classList.toggle('active',mode==='rich');document.getElementById('raw-view').classList.toggle('active',mode==='raw');renderedStable='';renderedTruncated=!lastTruncated;updateTranscript(lastOutput,lastTruncated)}
function appendNotice(stack,text,type=''){const notice=element('div','output-notice'+(type?' '+type:''),text);stack.append(notice)}
function renderFullTranscript(output,truncated=false){
  if(!output){placeholder('会话正在准备','PADA 正在读取输入并建立诊断上下文。');return}
  terminal.replaceChildren();
  if(viewMode==='raw'){const raw=element('pre','raw-output',(truncated?'[较早输出已截断]\n':'')+output);terminal.append(raw);terminal.scrollTop=terminal.scrollHeight;return}
  const stack=element('div','output-stack');terminal.append(stack);if(truncated)appendNotice(stack,'较早的会话输出已被截断。','warning');
  const lines=output.replace(/\r/g,'').split('\n');
  for(let index=0;index<lines.length;){
    const line=lines[index];
    if(!line.trim()){index++;continue}
    if(line.startsWith('```')){const language=line.slice(3).trim()||'code',body=[];index++;while(index<lines.length&&!lines[index].startsWith('```'))body.push(lines[index++]);if(index<lines.length)index++;const block=element('pre','code-output');block.append(element('span','code-language',language),document.createTextNode(body.join('\n')));stack.append(block);continue}
    const divider=line.match(/^━+\s*(.*?)\s*━+$/);if(divider){if(divider[1])stack.append(element('div','section-divider',divider[1]));index++;continue}
    const diagnostic=line.match(/^\[(编译错误|测试失败|运行错误)\]\s*(.*)$/);if(diagnostic){
      const card=element('article','diagnostic-card'),head=element('div','diagnostic-head'),parsed=diagnostic[2].match(/^(.*?)\s+(E\d{4})\s+\((.*)\)$/),code=parsed?.[2]||diagnostic[2].match(/\bE\d{4}\b/)?.[0],summary=parsed?.[3]||diagnostic[2],body=element('div','diagnostic-body');head.append(element('span','diagnostic-badge',diagnostic[1]));if(code)head.append(element('span','diagnostic-code',code));head.append(richElement('div','diagnostic-summary',summary));card.append(head);if(parsed){const location=element('div','diagnostic-row');location.append(element('span','diagnostic-key','位置'),element('span','diagnostic-value',parsed[1]));body.append(location)}index++;
      while(index<lines.length&&/^\s+\S/.test(lines[index])){const detail=lines[index].trim(),pair=detail.match(/^([^：:]{1,14})[：:]\s*(.*)$/);if(pair){const row=element('div','diagnostic-row');row.append(element('span','diagnostic-key',pair[1]),richElement('span','diagnostic-value',pair[2]));body.append(row)}else body.append(richElement('div','diagnostic-value',detail));index++}if(body.childNodes.length)card.append(body);stack.append(card);continue
    }
    const progress=line.match(/^▶\s+\[(\d+)\/(\d+)\]\s+(.+?)(?:\s{2,}(.+))?$/);if(progress){const current=Number(progress[1]),total=Number(progress[2]),row=element('div','progress-row'),main=element('div','progress-main'),track=element('span','progress-track'),fill=element('span','progress-fill');fill.style.width=Math.min(100,current/total*100)+'%';track.append(fill);main.append(element('span','progress-label',progress[3]),track);row.append(element('span','progress-count',`${current}/${total}`),main,element('span','progress-detail',progress[4]||''));stack.append(row);index++;continue}
    if(line.startsWith('┌─')||line.startsWith('╭─')){const rounded=line.startsWith('╭'),end=rounded?'╰':'└',title=line.replace(/^[┌╭]─\s*/,'').replace(/─+[┐╮]?$/,'').trim(),card=element('div','summary-card');card.append(element('div','summary-title',title||'会话信息'));const body=element('div','summary-lines');index++;while(index<lines.length&&!lines[index].startsWith(end)){const text=lines[index].replace(/^[│]\s?/,'').trimEnd();if(text)body.append(element('div','summary-line',text));index++}if(index<lines.length)index++;card.append(body);stack.append(card);continue}
    const prompt=line.match(/^(pada\[[^\]]+\]>\s*)(.*)$/);if(prompt){const row=element('div','prompt-line');row.append(element('span','prompt-label',prompt[1].trim()),richElement('span','prompt-tail',prompt[2]));stack.append(row);index++;continue}
    if(/^(✓|✔)/.test(line)){appendNotice(stack,line.replace(/^(✓|✔)\s*/,''),'success');index++;continue}
    if(/^(⚠|!)/.test(line)){appendNotice(stack,line.replace(/^(⚠|!)\s*/,''),'warning');index++;continue}
    if(/^(✗|操作失败)/.test(line)){appendNotice(stack,line,'error');index++;continue}
    const heading=line.match(/^#{1,4}\s+(.+)$/);if(heading){stack.append(richElement('div','output-line heading',heading[1]));index++;continue}
    const bullet=line.match(/^\s*[-*]\s+(.+)$/);if(bullet){stack.append(richElement('div','output-line bullet',bullet[1]));index++;continue}
    const meta=line.match(/^([^：]{1,12})：\s*(.+)$/);if(meta){const row=element('div','diagnostic-row output-line meta');row.append(element('span','diagnostic-key',meta[1]),richElement('span','diagnostic-value',meta[2]));stack.append(row);index++;continue}
    stack.append(richElement('div','output-line',line));index++
  }
  terminal.scrollTop=terminal.scrollHeight
}
function updateTranscript(output,truncated=false){
  if(!output){placeholder(session?'会话正在准备':'准备开始诊断',session?'PADA 正在读取输入并建立诊断上下文。':'从左侧创建诊断或恢复之前的会话。');return}
  if(viewMode==='raw'){renderFullTranscript(output,truncated);return}
  const boundary=output.lastIndexOf('\n')+1,stable=output.slice(0,boundary),tail=output.slice(boundary);
  if(stable!==renderedStable||truncated!==renderedTruncated){
    if(stable)renderFullTranscript(stable,truncated);else terminal.replaceChildren(element('div','output-stack'));
    renderedStable=stable;renderedTruncated=truncated
  }
  terminal.querySelector('.stream-tail')?.remove();
  if(tail){let stack=terminal.querySelector('.output-stack');if(!stack){stack=element('div','output-stack');terminal.replaceChildren(stack)}const live=richElement('div','output-line stream-tail',tail);stack.append(live)}
  terminal.scrollTop=terminal.scrollHeight
}
async function request(path, options={}) { const response=await fetch(path,{headers:{'Content-Type':'application/json'},...options}); const data=await response.json(); if(!response.ok) throw new Error(data.error||'请求失败'); return data }
async function start(args){try{if(session)await terminate(false);lastOutput='';lastTruncated=false;renderedStable='';renderedTruncated=false;placeholder('正在创建会话','PADA 正在启动诊断流程，请稍候。');setStatus('正在启动','running');const data=await request('/api/sessions',{method:'POST',body:JSON.stringify({args})});session=data.id;sessionLabel.textContent=session.replace('web-','').slice(-12);enableInput(true);clearInterval(timer);timer=setInterval(poll,100);await poll()}catch(e){setStatus('启动失败','error');enableInput(false);toast(e.message)}}
async function poll(){if(!session)return;try{const data=await request('/api/sessions/'+session);if(data.output!==lastOutput||data.truncated!==lastTruncated){lastOutput=data.output;lastTruncated=data.truncated;updateTranscript(lastOutput,lastTruncated)}if(!data.running){const suffix=data.exit_code===null?'':` · exit ${data.exit_code}`;setStatus('已结束'+suffix,data.exit_code===0?'idle':'error');enableInput(false);clearInterval(timer)}}catch(e){setStatus('连接异常','error');clearInterval(timer);toast(e.message)}}
async function sendLine(value){if(!session){toast('请先开始或恢复一个会话');return}try{await request('/api/sessions/'+session+'/input',{method:'POST',body:JSON.stringify({input:value})});await poll()}catch(e){toast(e.message)}}
async function sendInput(event){event.preventDefault();const value=input.value.trim();if(!value)return;input.value='';showSuggestions();await sendLine(value);if(!input.disabled)input.focus()}
async function terminate(showNotice=true){if(!session)return;try{await request('/api/sessions/'+session,{method:'DELETE'})}catch(_){}clearInterval(timer);session=null;sessionLabel.textContent='idle';enableInput(false);setStatus('已终止');if(showNotice)toast('会话已强制终止')}
function diagnose(){const problem=document.getElementById('problem').value.trim(),submission=document.getElementById('submission').value.trim();if(!problem||!submission){toast('请填写题目路径和提交路径');return}const args=['diagnose','--problem',problem,document.getElementById('kind').value,submission,'--hint',document.getElementById('hint').value];const tests=document.getElementById('tests').value.trim();if(tests)args.push('--tests',tests);start(args)}
function runAdvanced(){const value=document.getElementById('args').value.trim();if(!value){toast('请输入 CLI 参数');return}start(splitArgs(value))}
function splitArgs(value){const result=[];let current='',quote=null;for(let i=0;i<value.length;i++){const c=value[i];if(quote){if(c===quote)quote=null;else current+=c}else if(c==='"'||c==="'")quote=c;else if(/\s/.test(c)){if(current){result.push(current);current=''}}else current+=c}if(current)result.push(current);return result}
function chooseSuggestion(index=activeSuggestion){const row=suggestions.children[index];if(!row)return;input.value=row.querySelector('code').textContent+' ';suggestions.hidden=true;input.focus()}
function selectSuggestion(index){const rows=[...suggestions.children];if(!rows.length)return;activeSuggestion=(index+rows.length)%rows.length;rows.forEach((row,i)=>row.classList.toggle('selected',i===activeSuggestion));rows[activeSuggestion].scrollIntoView({block:'nearest'})}
function showSuggestions(){const value=input.value;if(!value.startsWith('/')||value.includes(' ')){suggestions.hidden=true;return}const found=commands.filter(([name])=>name.startsWith(value));suggestions.innerHTML='';activeSuggestion=0;for(const [name,description] of found){const row=document.createElement('div');row.className='suggestion';row.setAttribute('role','option');const code=document.createElement('code');code.textContent=name;const span=document.createElement('span');span.textContent=description;row.append(code,span);row.onmousedown=event=>{event.preventDefault();chooseSuggestion([...suggestions.children].indexOf(row))};suggestions.append(row)}suggestions.hidden=found.length===0;if(found.length)selectSuggestion(0)}
input.addEventListener('input',showSuggestions);
input.addEventListener('keydown',event=>{if(suggestions.hidden)return;if(event.key==='ArrowDown'){event.preventDefault();selectSuggestion(activeSuggestion+1)}else if(event.key==='ArrowUp'){event.preventDefault();selectSuggestion(activeSuggestion-1)}else if(event.key==='Tab'){event.preventDefault();chooseSuggestion()}else if(event.key==='Enter'&&input.value.startsWith('/')&&!input.value.includes(' ')){const selected=suggestions.children[activeSuggestion]?.querySelector('code')?.textContent;if(input.value!==selected){event.preventDefault();chooseSuggestion()}else{suggestions.hidden=true}}else if(event.key==='Escape'){suggestions.hidden=true}});
</script></body></html>"#;

fn web_page() -> String {
    let commands = COMMAND_CATALOG
        .iter()
        .map(|command| json!([command.name, command.description]))
        .collect::<Vec<_>>();
    WEB_PAGE.replace(
        "__PADA_COMMANDS__",
        &serde_json::Value::Array(commands).to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_routes_extract_only_one_identifier() {
        assert_eq!(session_id("/api/sessions/abc", ""), Some("abc"));
        assert_eq!(session_id("/api/sessions/abc/input", "/input"), Some("abc"));
        assert_eq!(session_id("/api/sessions/a/b", ""), None);
    }

    #[test]
    fn internal_or_recursive_arguments_are_rejected() {
        assert!(validate_args(&["diagnose".into()]).is_ok());
        assert!(validate_args(&["web".into()]).is_err());
        assert!(validate_args(&["--data-dir=/tmp/other".into()]).is_err());
        assert!(validate_args(&["--force-interactive".into()]).is_err());
    }

    #[test]
    fn embedded_page_exposes_cli_workflows() {
        let page = web_page();
        for expected in [
            "新诊断",
            "恢复最近",
            "历史",
            "配置",
            "环境检查",
            "/config",
            "console-card",
            "status-pill",
            "aria-live",
            "renderFullTranscript",
            "diagnostic-card",
            "格式化",
            "原始",
            "浅色",
            "深色",
            "跟随系统",
            "pada-theme",
            "prefers-color-scheme",
            "updateTranscript",
            "setInterval(poll,100)",
        ] {
            assert!(page.contains(expected), "missing {expected}");
        }
        assert!(!page.contains("__PADA_COMMANDS__"));
    }
}
