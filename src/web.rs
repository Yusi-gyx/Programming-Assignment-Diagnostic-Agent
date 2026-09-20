//! 本地 Web 界面。
//!
//! Web 层不复制诊断业务逻辑，而是为同一个 PADA 可执行文件提供受控的
//! stdin/stdout 会话适配。这样 CLI 新增的诊断、配置、历史和导师命令会自动
//! 在 Web 端可用，确定性判断仍只存在于 Rust 核心中。

use crate::agent::interaction::COMMAND_CATALOG;
use crate::config::model::{
    Config, MODEL_PRESETS, ModelConfig, OutputLimits, ReasoningProtocol, normalize_chat_endpoint,
};
use crate::error::{PadaError, Result};
use crate::memory::{KnowledgeProfile, now_timestamp};
use crate::storage::DataStore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
    config_operations: Mutex<()>,
}

struct WebSession {
    child: Child,
    stdin: Option<ChildStdin>,
    transcript: Arc<Mutex<Transcript>>,
    active_readers: Arc<AtomicUsize>,
    input_ready: Arc<AtomicBool>,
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

#[derive(Deserialize)]
struct SaveProfileRequest {
    #[serde(default)]
    original_name: Option<String>,
    profile_name: String,
    endpoint: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    clear_api_key: bool,
    model_name: String,
    context_length: usize,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    reasoning_protocol: ReasoningProtocol,
    #[serde(default)]
    output_limits: OutputLimits,
    input_price: f64,
    output_price: f64,
    #[serde(default)]
    activate: bool,
}

#[derive(Deserialize)]
struct ProfileNameRequest {
    profile_name: String,
}

#[derive(Serialize)]
struct WebProfile<'a> {
    name: String,
    active: bool,
    endpoint: &'a str,
    has_api_key: bool,
    model_name: &'a str,
    context_length: usize,
    reasoning: bool,
    reasoning_protocol: ReasoningProtocol,
    output_limits: &'a OutputLimits,
    input_price: f64,
    output_price: f64,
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
        config_operations: Mutex::new(()),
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
        ("GET", "/api/config") => match config_snapshot(state) {
            Ok(value) => respond_json(&mut stream, 200, &value),
            Err(error) => respond_error(&mut stream, 400, &error.to_string()),
        },
        ("GET", "/api/learning-progress") => match learning_progress(state) {
            Ok(value) => respond_json(&mut stream, 200, &value),
            Err(error) => respond_error(&mut stream, 400, &error.to_string()),
        },
        ("POST", "/api/config/profiles") => {
            let request: SaveProfileRequest = match serde_json::from_slice(&request.body) {
                Ok(request) => request,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match save_profile(state, request) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("POST", "/api/config/activate") => {
            let request: ProfileNameRequest = match serde_json::from_slice(&request.body) {
                Ok(request) => request,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match activate_profile(state, &request.profile_name) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("DELETE", "/api/config/profiles") => {
            let request: ProfileNameRequest = match serde_json::from_slice(&request.body) {
                Ok(request) => request,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match delete_profile(state, &request.profile_name) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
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
                session.input_ready.store(false, Ordering::Release);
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
                    "input_ready": status.is_none()
                        && session.input_ready.load(Ordering::Acquire),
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
            if request.input.contains(['\n', '\r']) {
                return respond_error(&mut stream, 400, "单次输入只能包含一行");
            }
            let mut sessions = lock(&state.sessions);
            let Some(session) = sessions.get_mut(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            if session.child.try_wait()?.is_some() {
                session.stdin.take();
                session.input_ready.store(false, Ordering::Release);
                return respond_error(&mut stream, 409, "会话已经结束");
            }
            if !session.input_ready.swap(false, Ordering::AcqRel) {
                return respond_error(
                    &mut stream,
                    409,
                    "当前会话尚未等待输入，请等待输入框重新启用",
                );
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
            session.input_ready.store(false, Ordering::Release);
            session.stdin.take();
            let _ = session.child.kill();
            let _ = session.child.wait();
            respond_json(&mut stream, 200, &json!({ "ok": true }))
        }
        _ => respond_error(&mut stream, 404, "页面不存在"),
    }
}

fn config_path(state: &ServerState) -> PathBuf {
    state.data_dir.join("config.toml")
}

fn learning_progress(state: &ServerState) -> Result<serde_json::Value> {
    let path = DataStore::new(state.data_dir.clone()).learning_profile_path();
    let profile = if path.is_file() {
        KnowledgeProfile::load(&path)?
    } else {
        KnowledgeProfile::default()
    };
    let progress = profile.progress_at(now_timestamp());
    Ok(json!({
        "points": progress.points,
        "weak_count": progress.weak_count,
    }))
}

fn load_config(state: &ServerState) -> Result<Config> {
    let path = config_path(state);
    if path.is_file() {
        Config::load(&path)
    } else {
        Ok(Config::new())
    }
}

fn validate_profile_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(PadaError::Config("Profile 名称不能为空".into()));
    }
    if name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(PadaError::Config(
            "Profile 名称不能超过 64 个字符或包含控制字符".into(),
        ));
    }
    Ok(name)
}

fn config_json(state: &ServerState, config: &Config) -> serde_json::Value {
    let profiles = config
        .profile_names()
        .into_iter()
        .filter_map(|name| {
            config.profiles.get(&name).map(|model| WebProfile {
                name: name.clone(),
                active: config.active_profile == name,
                endpoint: &model.endpoint,
                has_api_key: !model.api_key.is_empty(),
                model_name: &model.model_name,
                context_length: model.context_length,
                reasoning: model.reasoning,
                reasoning_protocol: model.reasoning_protocol,
                output_limits: &model.output_limits,
                input_price: model.input_price,
                output_price: model.output_price,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "active_profile": config.active_profile,
        "path": config_path(state).display().to_string(),
        "profiles": profiles,
        "presets": MODEL_PRESETS,
    })
}

fn config_snapshot(state: &ServerState) -> Result<serde_json::Value> {
    let _operation = lock(&state.config_operations);
    let config = load_config(state)?;
    Ok(config_json(state, &config))
}

fn save_profile(state: &ServerState, request: SaveProfileRequest) -> Result<serde_json::Value> {
    let _operation = lock(&state.config_operations);
    let mut config = load_config(state)?;
    let profile_name = validate_profile_name(&request.profile_name)?.to_owned();
    let original_name = request
        .original_name
        .as_deref()
        .map(validate_profile_name)
        .transpose()?
        .map(str::to_owned);
    if original_name.as_deref() != Some(profile_name.as_str())
        && config.profiles.contains_key(&profile_name)
    {
        return Err(PadaError::Config(format!(
            "profile '{profile_name}' 已存在，请换一个名称"
        )));
    }
    if let Some(original) = original_name.as_deref()
        && !config.profiles.contains_key(original)
    {
        return Err(PadaError::Config(format!("profile '{original}' 不存在")));
    }
    let previous = original_name
        .as_deref()
        .and_then(|name| config.profiles.get(name));
    let api_key = if request.clear_api_key {
        String::new()
    } else if let Some(value) = request.api_key.filter(|value| !value.is_empty()) {
        value
    } else {
        previous
            .map(|model| model.api_key.clone())
            .unwrap_or_default()
    };
    let model = ModelConfig {
        endpoint: normalize_chat_endpoint(&request.endpoint),
        api_key,
        model_name: request.model_name.trim().to_owned(),
        context_length: request.context_length,
        reasoning: request.reasoning,
        reasoning_protocol: request.reasoning_protocol,
        output_limits: request.output_limits,
        input_price: request.input_price,
        output_price: request.output_price,
    };
    model.validate()?;

    let renamed_active = original_name
        .as_deref()
        .is_some_and(|name| name != profile_name && config.active_profile == name);
    if let Some(original) = original_name.as_deref()
        && original != profile_name
    {
        config.remove_profile(original)?;
    }
    config.set_profile(&profile_name, model);
    if request.activate || renamed_active || config.active_profile.is_empty() {
        config.active_profile = profile_name;
    }
    config.save(&config_path(state))?;
    Ok(config_json(state, &config))
}

fn activate_profile(state: &ServerState, name: &str) -> Result<serde_json::Value> {
    let _operation = lock(&state.config_operations);
    let mut config = load_config(state)?;
    config.switch(validate_profile_name(name)?)?;
    config.save(&config_path(state))?;
    Ok(config_json(state, &config))
}

fn delete_profile(state: &ServerState, name: &str) -> Result<serde_json::Value> {
    let _operation = lock(&state.config_operations);
    let mut config = load_config(state)?;
    config.remove_profile(validate_profile_name(name)?)?;
    config.save(&config_path(state))?;
    Ok(config_json(state, &config))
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
    let input_ready = Arc::new(AtomicBool::new(false));
    if let Some(stdout) = child.stdout.take() {
        pump_output(
            stdout,
            Arc::clone(&transcript),
            Arc::clone(&active_readers),
            Some(Arc::clone(&input_ready)),
        );
    }
    if let Some(stderr) = child.stderr.take() {
        pump_output(
            stderr,
            Arc::clone(&transcript),
            Arc::clone(&active_readers),
            None,
        );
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
            input_ready,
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
    input_ready: Option<Arc<AtomicBool>>,
) {
    active_readers.fetch_add(1, Ordering::Release);
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        let mut prompt_tail = Vec::new();
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            if let Some(input_ready) = &input_ready {
                prompt_tail.extend_from_slice(&buffer[..count]);
                if prompt_tail.len() > 4096 {
                    prompt_tail.drain(..prompt_tail.len() - 4096);
                }
                if output_tail_accepts_input(&prompt_tail) {
                    input_ready.store(true, Ordering::Release);
                }
            }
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

/// 只观察 stdout 的尾部来识别 CLI 已经进入阻塞读输入的状态。stderr 可能由
/// 另一条线程稍后写入 transcript，因此不能用合并输出的“最后一行”判断。
fn output_tail_accepts_input(bytes: &[u8]) -> bool {
    let output = String::from_utf8_lossy(bytes);
    let tail = output
        .rsplit(['\n', '\r'])
        .next()
        .unwrap_or_default()
        .trim_start();
    if tail.starts_with("pada[") && tail.ends_with("]> ") {
        return true;
    }
    if matches!(tail, "题目文件 › " | "Rust 文件或 Cargo 项目 › ")
        || tail.starts_with("请选择会话序号：")
        || tail.ends_with("取消 > ")
        || matches!(tail, "是否覆盖已有文件？[y/N]: " | "请输入新的导出文件名: ")
    {
        return true;
    }
    const CONFIG_PROMPTS: &[&str] = &[
        "请选择",
        "Profile 名称",
        "API Endpoint",
        "API Key",
        "模型名称",
        "上下文长度",
        "启用 reasoning",
        "思考控制协议",
        "知识点映射输出上限",
        "Hint 3 知识点输出上限",
        "Hint 4 修改方向输出上限",
        "Hint 5 / 通用提示输出上限",
        "自动生成测试输出上限",
        "输入价格/百万 Token",
        "输出价格/百万 Token",
        "保存并立即启用",
        "确认删除 profile",
    ];
    tail.ends_with(": ") && CONFIG_PROMPTS.iter().any(|label| tail.starts_with(label))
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
    .learning-action { width:100%; display:flex; align-items:center; gap:10px; margin-top:9px; padding:11px 12px; border:1px solid var(--line-strong); border-radius:10px; color:var(--text); background:var(--surface-2); text-align:left; cursor:pointer }.learning-action:hover { border-color:var(--accent); background:var(--surface-3) }.learning-action .action-icon { color:var(--green) }.learning-action .action-copy { flex:1 }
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
    .font-size-control { display:flex; align-items:center; gap:2px; padding:2px; border:1px solid var(--line); border-radius:7px; background:#0e1013 }
    .font-size-control button { min-width:26px; padding:4px 6px; border:0; border-radius:5px; color:var(--subtle); background:transparent; font-size:10px; cursor:pointer }
    .font-size-control button:hover:not(:disabled) { color:var(--text); background:var(--surface-3) }
    .font-size-control button:disabled { opacity:.35; cursor:not-allowed }
    #font-size-value { min-width:38px; color:#c8cdd5 }
    .statistics-toggle { padding:5px 8px; border:1px solid var(--line); border-radius:7px; color:var(--subtle); background:#0e1013; font-size:10px; cursor:pointer }.statistics-toggle:hover,.statistics-toggle.active { color:var(--text); border-color:var(--line-strong); background:var(--surface-3) }.statistics-toggle:disabled { opacity:.4; cursor:not-allowed }
    .status-pill { display:inline-flex; align-items:center; gap:7px; padding:5px 9px; border:1px solid var(--line); border-radius:999px; color:var(--muted); background:#101216; font-size:11px }
    .status-dot { width:6px; height:6px; border-radius:50%; background:#626a76 }
    .status-pill[data-state="running"] { color:#b8e9ca; border-color:#284937; background:#102219 }
    .status-pill[data-state="running"] .status-dot { background:var(--green); box-shadow:0 0 0 4px rgba(102,198,140,.10); animation:pulse 1.8s infinite }
    .status-pill[data-state="error"] { color:#ffc0c0; border-color:#5c3030; background:#261414 }
    .status-pill[data-state="error"] .status-dot { background:var(--red) }
    @keyframes pulse { 50% { opacity:.45 } }
    .console-body { --statistics-width:270px; min-height:0; display:grid; grid-template-columns:minmax(0,1fr) 7px var(--statistics-width); overflow:hidden }
    .console-body.statistics-hidden { grid-template-columns:minmax(0,1fr) }.console-body.statistics-hidden .statistics-resizer,.console-body.statistics-hidden .statistics-panel { display:none }
    #terminal { --output-font-size:12px; min-width:0; min-height:0; overflow:auto; padding:24px 26px 34px; color:#d6dae0; background:radial-gradient(circle at 50% 0,rgba(255,255,255,.018),transparent 35%),#090a0c; scrollbar-color:#343a44 transparent }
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
    .history-group { display:grid; gap:9px; margin:5px 0 8px }.history-heading { margin:2px 0 3px; color:var(--text); font-size:13px; font-weight:700 }.history-card { display:grid; grid-template-columns:38px minmax(0,1fr); gap:11px; padding:13px; border:1px solid var(--line); border-radius:11px; background:var(--surface-2) }.history-number { display:grid; place-items:center; align-self:start; width:34px; height:34px; border-radius:9px; color:var(--accent); background:var(--accent-soft); font:750 12px/1 ui-monospace,SFMono-Regular,Menlo,monospace }.history-main { min-width:0 }.history-title { display:block; color:var(--text); font-size:13px; font-weight:700; overflow-wrap:anywhere }.history-id { display:block; margin-top:2px; color:var(--subtle); font:10px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace; overflow-wrap:anywhere }.history-meta { display:grid; grid-template-columns:40px minmax(0,1fr); gap:4px 8px; margin-top:10px; padding-top:9px; border-top:1px solid var(--line) }.history-key { color:var(--subtle); font-size:11px }.history-path { color:var(--blue); font:11px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace; overflow-wrap:anywhere }.history-description { color:var(--muted); font-size:11px; overflow-wrap:anywhere }.history-detail { color:var(--muted); font-size:11px; overflow-wrap:anywhere }.history-select { margin-top:2px; padding:8px 10px; border-left:2px solid var(--accent); color:var(--muted); background:var(--surface-2); font-size:11px }
    .trace-step { display:grid; grid-template-columns:42px minmax(0,1fr); gap:10px; padding:11px 12px; border:1px solid var(--line); border-radius:10px; background:var(--surface-2) }.trace-body { display:grid; gap:5px; min-width:0 }.trace-time { color:var(--subtle); font:10px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }.trace-row { display:grid; grid-template-columns:54px minmax(0,1fr); gap:7px; align-items:start }.trace-key { color:var(--subtle); font-size:10px }.trace-value { color:var(--muted); font:11px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace; overflow-wrap:anywhere }.trace-row.user .trace-value { color:var(--text); font-weight:650 }.trace-row.tool .trace-value { color:var(--blue) }.trace-row.decision .trace-value { color:var(--accent) }
    .output-line,.raw-output,.code-output { margin:0; font:12px/1.65 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; white-space:pre-wrap; overflow-wrap:anywhere }
    .output-line { color:#afb5bf; padding:0 2px }.output-line.meta { color:#777f8b }.output-line.heading { margin-top:5px; color:#e4e6e9; font-family:inherit; font-size:14px; font-weight:700 }.output-line.bullet { padding-left:17px; position:relative }.output-line.bullet::before { content:"•"; position:absolute; left:3px; color:var(--accent) }
    .output-line code,.diagnostic-value code,.diagnostic-summary code,.prompt-tail code { padding:1px 4px; border:1px solid #343942; border-radius:4px; color:#e8b59a; background:#1b1d22; font:11px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }.output-line strong,.diagnostic-value strong { color:#e2e5e9; font-weight:700 }
    .output-notice { display:flex; align-items:flex-start; gap:9px; padding:9px 11px; border:1px solid var(--line); border-radius:9px; background:#12151a; color:#aeb4bd; font-size:12px; white-space:pre-wrap }
    .output-notice::before { content:"●"; color:var(--blue); font-size:8px; margin-top:4px }.output-notice.success { border-color:#294335; background:#101a15; color:#b5ddc4 }.output-notice.success::before { color:var(--green) }.output-notice.warning { border-color:#4e4129; background:#1d1910; color:#e6cc91 }.output-notice.warning::before { color:#dcae50 }.output-notice.error { border-color:#542d30; background:#221315; color:#efb0b4 }.output-notice.error::before { color:var(--red) }
    .prompt-line { display:flex; align-items:baseline; gap:9px; margin:4px 0; padding:8px 10px; border-left:2px solid #74503e; border-radius:0 8px 8px 0; background:#151312 }
    .prompt-label { flex:0 0 auto; color:var(--accent); font:700 11px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace }.prompt-tail { color:#9fa5ae; font:12px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace; white-space:pre-wrap }
    .code-output { overflow:auto; padding:12px 14px; border:1px solid var(--line-strong); border-radius:9px; color:var(--text); background:var(--surface-2) }.code-language { display:block; margin-bottom:7px; color:var(--subtle); font-size:10px; text-transform:uppercase }
    .raw-output { color:#b7bdc6 }
    .output-stack,.raw-output { font-size:var(--output-font-size) }
    .section-divider,.diagnostic-summary,.diagnostic-value,.progress-label,.output-line,.raw-output,.code-output,.output-notice,.prompt-tail { font-size:var(--output-font-size) }
    .output-line.heading { font-size:calc(var(--output-font-size) + 2px) }
    .diagnostic-badge,.progress-count,.code-language { font-size:max(8px,calc(var(--output-font-size) - 2px)) }
.diagnostic-link { color:var(--accent,#7aa2f7); text-decoration:underline; word-break:break-all }
    .diagnostic-code,.diagnostic-key,.progress-detail,.summary-title,.summary-line,.prompt-label,.output-line code,.diagnostic-value code,.diagnostic-summary code,.prompt-tail code { font-size:max(9px,calc(var(--output-font-size) - 1px)) }
    .statistics-resizer { position:relative; min-height:0; cursor:col-resize; touch-action:none; background:var(--surface) }.statistics-resizer::after { content:""; position:absolute; top:0; bottom:0; left:3px; width:1px; background:var(--line) }.statistics-resizer:hover::after,.statistics-resizer.dragging::after,.statistics-resizer:focus-visible::after { left:2px; width:3px; background:var(--accent) }
    .statistics-panel { min-width:0; min-height:0; overflow:auto; padding:15px 13px; background:var(--surface); scrollbar-color:var(--line-strong) transparent }
    .statistics-heading { display:flex; align-items:baseline; justify-content:space-between; gap:8px; margin-bottom:10px }.statistics-heading strong { font-size:12px }.statistics-heading span { color:var(--subtle); font:9px/1 ui-monospace,SFMono-Regular,Menlo,monospace; text-transform:uppercase; letter-spacing:.08em }
    .statistics-list { display:grid; gap:9px }.statistics-empty { padding:18px 8px; border:1px dashed var(--line); border-radius:9px; color:var(--subtle); font-size:11px; line-height:1.55; text-align:center }
    .statistics-card { overflow:hidden; border:1px solid var(--line); border-radius:9px; background:var(--surface-2) }.statistics-title { padding:8px 9px; border-bottom:1px solid var(--line); color:var(--text); font-size:10px; font-weight:700 }.statistics-lines { display:grid; gap:6px; padding:9px }.statistics-line { color:var(--muted); font:10px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace; white-space:pre-wrap; overflow-wrap:anywhere }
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
    .session-context { margin-left:auto; color:var(--muted); font:10px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }.keyboard-hint { color:#525965; font:10px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace }
    .toast { position:fixed; right:24px; bottom:24px; z-index:20; max-width:380px; padding:11px 14px; border:1px solid #5c3030; border-radius:10px; color:#ffd0d0; background:#291719; box-shadow:var(--shadow); opacity:0; transform:translateY(8px); pointer-events:none; transition:opacity .18s,transform .18s }
    .toast.visible { opacity:1; transform:translateY(0) }
    .config-overlay { position:fixed; inset:0; z-index:30; display:grid; place-items:center; padding:24px; background:rgba(3,4,6,.76); backdrop-filter:blur(7px) }
    .config-panel { width:min(1120px,100%); max-height:min(820px,calc(100vh - 48px)); overflow:hidden; display:grid; grid-template-rows:auto minmax(0,1fr); border:1px solid var(--line-strong); border-radius:16px; background:var(--surface); box-shadow:0 30px 100px rgba(0,0,0,.55) }
    .config-header { min-height:66px; display:flex; align-items:center; gap:12px; padding:12px 18px; border-bottom:1px solid var(--line) }
    .config-header h2 { margin:0; font-size:16px }.config-header p { margin:2px 0 0; max-width:620px; overflow:hidden; color:var(--subtle); font:10px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace; text-overflow:ellipsis; white-space:nowrap }
    .config-close { margin-left:auto; width:32px; height:32px; border:1px solid var(--line); border-radius:8px; color:var(--muted); background:var(--surface-2); cursor:pointer }
    .config-layout { min-height:0; display:grid; grid-template-columns:350px minmax(0,1fr) }
    .profile-browser { min-height:0; overflow:auto; padding:16px; border-right:1px solid var(--line); background:#0d0f12 }
    .profile-toolbar { display:flex; align-items:center; justify-content:space-between; gap:10px; margin-bottom:12px }.profile-toolbar strong { font-size:13px }
    .add-profile,.config-primary,.config-secondary,.profile-action { border:1px solid var(--line-strong); border-radius:8px; padding:7px 10px; background:var(--surface-3); cursor:pointer }
    .add-profile,.config-primary { border-color:#965e43; color:#1c110c; background:linear-gradient(180deg,var(--accent-strong),var(--accent)); font-weight:700 }
    .profile-list { display:grid; gap:9px }
    .profile-empty { padding:30px 12px; border:1px dashed var(--line-strong); border-radius:11px; color:var(--subtle); font-size:12px; text-align:center }
    .profile-card { padding:12px; border:1px solid var(--line); border-radius:11px; background:var(--surface-2); transition:border-color .15s,background .15s }
    .profile-card.active { border-color:#5070b6; background:linear-gradient(145deg,#171f31,#15191f) }
    .profile-card-head { display:flex; align-items:flex-start; gap:9px }.profile-avatar { flex:0 0 auto; width:30px; height:30px; display:grid; place-items:center; border-radius:8px; color:#ffd5bf; background:#3a281f; font-weight:750 }.profile-identity { min-width:0; flex:1 }.profile-name { display:block; overflow:hidden; font-size:13px; text-overflow:ellipsis; white-space:nowrap }.profile-model { display:block; margin-top:2px; overflow:hidden; color:var(--muted); font-size:11px; text-overflow:ellipsis; white-space:nowrap }
    .profile-active-badge { padding:3px 6px; border-radius:999px; color:#a9c3ff; background:#1e3159; font-size:9px; font-weight:700 }
    .profile-endpoint { margin:9px 0; overflow:hidden; color:var(--subtle); font:10px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace; text-overflow:ellipsis; white-space:nowrap }
    .profile-meta { display:flex; gap:6px; flex-wrap:wrap }.profile-chip { padding:2px 6px; border:1px solid var(--line); border-radius:999px; color:var(--muted); font-size:9px }
    .profile-actions { display:flex; gap:6px; margin-top:10px }.profile-action { flex:1; padding:5px 7px; color:var(--muted); font-size:10px }.profile-action:hover:not(:disabled) { color:var(--text); border-color:var(--line-strong) }.profile-action:disabled { opacity:.4; cursor:not-allowed }.profile-action.danger:hover { color:#ffaaaa; border-color:#66383b; background:#2b1719 }
    .config-editor { min-height:0; overflow:auto; padding:20px 22px 24px }
    .config-editor-empty { min-height:100%; display:grid; place-content:center; justify-items:center; color:var(--subtle); text-align:center }.config-editor-empty strong { color:var(--text); font-size:15px }.config-editor-empty p { max-width:420px; margin:7px 0 0; font-size:12px }
    .config-form-title { display:flex; align-items:flex-end; justify-content:space-between; gap:12px; margin-bottom:17px }.config-form-title h3 { margin:0; font-size:15px }.config-form-title span { color:var(--subtle); font-size:11px }
    .config-form-grid { display:grid; grid-template-columns:1fr 1fr; gap:12px }.config-form-grid .field { margin:0 }.config-form-grid .wide { grid-column:1/-1 }
    .config-secret { display:grid; grid-template-columns:minmax(0,1fr) auto; align-items:end; gap:9px }.config-secret .field { min-width:0 }
    .config-note { margin:5px 1px 0; color:var(--subtle); font-size:10px }
    .checkbox-row { display:flex; align-items:center; gap:8px; min-height:39px; margin:0; color:var(--muted); font-size:11px; font-weight:500 }.checkbox-row input { width:auto; accent-color:var(--accent) }
    .config-advanced { margin-top:14px }.config-advanced summary { font-weight:650 }.output-limit-grid { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:10px; padding:0 11px 12px }
    .config-actions { display:flex; align-items:center; justify-content:flex-end; gap:8px; margin-top:17px; padding-top:15px; border-top:1px solid var(--line) }.config-secondary { color:var(--muted) }.config-primary { padding:8px 14px }
    .learning-panel { width:min(760px,100%); max-height:min(850px,calc(100vh - 48px)); overflow:hidden; display:grid; grid-template-rows:auto minmax(0,1fr); border:1px solid var(--line-strong); border-radius:16px; background:var(--surface); box-shadow:0 30px 100px rgba(0,0,0,.55) }.learning-body { min-height:0; overflow:auto; padding:20px }.learning-overview { display:flex; flex-wrap:wrap; gap:8px; margin-bottom:15px }.learning-chip { padding:6px 9px; border:1px solid var(--line); border-radius:7px; color:var(--muted); background:var(--surface-2); font-size:11px }.learning-chip strong { color:var(--text) }.learning-list { display:grid; gap:10px }.learning-point { padding:13px 14px; border:1px solid var(--line); border-radius:11px; background:var(--surface-2) }.learning-point.weak { border-color:color-mix(in srgb,var(--accent) 45%,var(--line)) }.learning-row { display:flex; align-items:baseline; justify-content:space-between; gap:12px }.learning-name { min-width:0; color:var(--text); font-size:13px; font-weight:700; overflow-wrap:anywhere }.learning-score { color:var(--green); font:750 17px/1 ui-monospace,SFMono-Regular,Menlo,monospace; white-space:nowrap }.learning-point.weak .learning-score { color:var(--accent) }.learning-track { height:8px; margin-top:10px; overflow:hidden; border-radius:999px; background:var(--surface-3) }.learning-fill { display:block; height:100%; border-radius:inherit; background:linear-gradient(90deg,var(--green),#99dfb0) }.learning-point.weak .learning-fill { background:linear-gradient(90deg,var(--accent),var(--accent-strong)) }.learning-foot { display:flex; flex-wrap:wrap; gap:5px 14px; margin-top:9px; color:var(--subtle); font-size:10px }.learning-empty { padding:36px 18px; border:1px dashed var(--line-strong); border-radius:11px; color:var(--muted); text-align:center; font-size:12px; line-height:1.7 }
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
    :root[data-theme="light"] .font-size-control { background:#ebe7e1 }
    :root[data-theme="light"] .font-size-control button:hover:not(:disabled) { color:#34312d; background:#fff }
    :root[data-theme="light"] #font-size-value { color:#5a5650 }
    :root[data-theme="light"] .statistics-toggle { background:#ebe7e1 }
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
    :root[data-theme="light"] .statistics-panel { background:#f7f5f2 }
    :root[data-theme="light"] .interaction { background:#f5f2ed }:root[data-theme="light"] .composer { background:#fff; box-shadow:0 8px 24px rgba(70,55,43,.08) }
    :root[data-theme="light"] #suggestions { background:#fff; box-shadow:0 18px 45px rgba(65,53,41,.16) }:root[data-theme="light"] .suggestion.selected,:root[data-theme="light"] .suggestion:hover { background:#f3eee8 }:root[data-theme="light"] .suggestion code { color:#a65030 }
    :root[data-theme="light"] .utility-button:hover { color:#403c37 }:root[data-theme="light"] .utility-button.danger:hover { color:#a83939; background:#fdeaea }
    :root[data-theme="light"] .toast { border-color:#dba8a8; color:#8d3434; background:#fff0f0 }
    :root[data-theme="light"] .config-overlay { background:rgba(75,68,60,.45) }:root[data-theme="light"] .profile-browser { background:#f5f2ed }:root[data-theme="light"] .profile-card.active { border-color:#7592cf; background:linear-gradient(145deg,#f2f6ff,#fff) }:root[data-theme="light"] .profile-avatar { color:#8b4428; background:#f3dfd2 }:root[data-theme="light"] .profile-active-badge { color:#315896; background:#e5edff }
    @media (max-width:960px) {
      .app-shell { padding:0 14px 16px }.topbar { height:66px }.workspace { grid-template-columns:1fr }.sidebar { max-height:none }.console-card { height:70vh; min-height:520px }
      .config-layout { grid-template-columns:300px minmax(0,1fr) }
    }
    @media (max-width:560px) {
      .app-shell { padding:0 8px 10px }.topbar-note { display:none }.theme-picker button { padding:5px 6px }.theme-label { display:none }.quick-grid,.field-row { grid-template-columns:1fr }.quick-action { min-height:52px }.console-card { height:72vh; min-height:480px }.console-header { padding:0 9px }.console-title { display:none }.console-body { grid-template-columns:1fr; grid-template-rows:minmax(0,1fr) auto }.statistics-resizer { display:none }#terminal { padding:17px 12px 26px }.statistics-panel { max-height:170px; border-top:1px solid var(--line) }.keyboard-hint { display:none }.session-context { max-width:48%; overflow:hidden; text-overflow:ellipsis; white-space:nowrap }.interaction { padding:9px }.suggestion { grid-template-columns:100px minmax(0,1fr) }.progress-row { grid-template-columns:38px minmax(0,1fr) }.progress-detail { display:none }.diagnostic-row { grid-template-columns:54px minmax(0,1fr) }
      .config-overlay { padding:0 }.config-panel,.learning-panel { max-height:100vh; height:100vh; border:0; border-radius:0 }.config-header { min-height:58px; padding:9px 12px }.config-layout { display:block; overflow:auto }.profile-browser { overflow:visible; border-right:0; border-bottom:1px solid var(--line) }.config-editor { overflow:visible; padding:17px 14px 24px }.config-form-grid,.output-limit-grid { grid-template-columns:1fr }.config-form-grid .wide { grid-column:auto }.config-secret { grid-template-columns:1fr }.config-editor-empty { min-height:260px }
    }
    @media (prefers-reduced-motion:reduce) { *,*::before,*::after { animation:none!important; transition:none!important } }
  </style>
</head>
<body>
<main class="app-shell">
  <header class="topbar">
    <div class="brand-mark" aria-hidden="true">P</div>
    <div class="brand-copy"><h1 class="brand">PADA</h1><p class="brand-subtitle">多语言编程作业诊断工作台</p></div>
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
          <button class="quick-action" onclick="start(['resume'])"><span class="action-icon">⌁</span><span class="action-copy"><strong>历史会话</strong><small>选择并继续</small></span></button>
          <button class="quick-action" onclick="start(['history'])"><span class="action-icon">≡</span><span class="action-copy"><strong>执行轨迹</strong><small>只读查看历史</small></span></button>
          <button class="quick-action" onclick="openModelConfig()"><span class="action-icon">◇</span><span class="action-copy"><strong>模型配置</strong><small>可视化管理 Profile</small></span></button>
          <button class="quick-action" onclick="start(['doctor'])"><span class="action-icon">✓</span><span class="action-copy"><strong>环境检查</strong><small>工具链与沙箱</small></span></button>
        </div>
        <button id="learning-open" class="learning-action" type="button" onclick="openLearningProfile()"><span class="action-icon">◫</span><span class="action-copy"><strong>当前学习进度</strong><small>查看知识点掌握度与练习记录</small></span><span aria-hidden="true">↗</span></button>
      </div>
      <div class="panel-section">
        <div class="section-heading"><h2>快速诊断</h2><span class="section-kicker">Rust / C / C++ / Python</span></div>
        <div class="field"><label for="problem">题目路径</label><input id="problem" spellcheck="false" placeholder="problem.md"></div>
        <div class="field"><label for="submission">提交路径</label><input id="submission" spellcheck="false" placeholder="main.rs / main.c / main.py 或项目目录"></div>
        <div class="field-row">
          <div class="field"><label for="language">语言</label><select id="language"><option value="auto">自动识别</option><option value="rust">Rust</option><option value="c">C</option><option value="cpp">C++</option><option value="python">Python</option></select></div>
          <div class="field"><label for="kind">提交类型</label><select id="kind"><option value="--code">单文件</option><option value="--project">项目目录</option></select></div>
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
            <p class="helper">支持预算、沙箱、effort、语言（--language/--entry/--target）、报告和回放等参数；不接受 web 与 --data-dir。</p>
          </div>
        </details>
      </div>
    </aside>
    <section class="console-card" aria-label="PADA 会话">
      <div class="console-header">
        <span class="traffic" aria-hidden="true"><i></i><i></i><i></i></span>
        <span class="console-title">pada / session</span><span id="session-label">idle</span>
        <span class="view-switch" aria-label="输出视图"><button id="rich-view" class="active" onclick="setView('rich')">格式化</button><button id="raw-view" onclick="setView('raw')">原始</button></span>
        <span class="font-size-control" role="group" aria-label="输出字体大小">
          <button id="font-size-decrease" type="button" onclick="changeOutputFontSize(-1)" aria-label="缩小输出字体" title="缩小输出字体">A−</button>
          <button id="font-size-value" type="button" onclick="resetOutputFontSize()" aria-label="重置输出字体大小" title="重置为默认字号">12 px</button>
          <button id="font-size-increase" type="button" onclick="changeOutputFontSize(1)" aria-label="放大输出字体" title="放大输出字体">A+</button>
        </span>
        <button id="statistics-toggle" class="statistics-toggle active" type="button" onclick="toggleStatistics()" aria-pressed="true" title="隐藏诊断统计">统计</button>
        <span id="status" class="status-pill" data-state="idle"><span class="status-dot"></span><span id="status-text">尚未启动</span></span>
      </div>
      <div class="console-body">
        <div id="terminal" role="log" aria-live="polite"><div class="empty-state"><div class="empty-glyph">P</div><h2>准备开始诊断</h2><p>从左侧创建诊断或恢复会话。PADA 会把编译错误、测试证据和分层提示整理到这里。</p></div></div>
        <div id="statistics-resizer" class="statistics-resizer" role="separator" aria-label="调整诊断统计宽度" aria-orientation="vertical" aria-valuemin="200" aria-valuemax="520" aria-valuenow="270" tabindex="0"></div>
        <aside id="statistics-panel" class="statistics-panel" aria-label="诊断统计">
          <div class="statistics-heading"><strong>诊断统计</strong><span>Metrics</span></div>
          <div id="statistics-list" class="statistics-list"><div class="statistics-empty">完成诊断或模型调用后，本轮耗时、Token 与成本会显示在这里。</div></div>
        </aside>
      </div>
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
          <span id="session-context" class="session-context">等待会话</span>
          <span class="keyboard-hint">/ 命令 · ↑↓ 选择 · Tab 补全</span>
        </div>
      </div>
    </section>
  </div>
</main>
<div id="learning-overlay" class="config-overlay" hidden>
  <section class="learning-panel" role="dialog" aria-modal="true" aria-labelledby="learning-title">
    <header class="config-header">
      <div><h2 id="learning-title">当前学习进度</h2><p>根据诊断证据与反馈计算；随时间衰减，表示当前掌握度而非作业分数。</p></div>
      <button class="config-close" type="button" onclick="closeLearningProfile()" aria-label="关闭学习进度">×</button>
    </header>
    <div class="learning-body">
      <div id="learning-overview" class="learning-overview"></div>
      <div id="learning-list" class="learning-list"></div>
    </div>
  </section>
</div>
<div id="model-config-overlay" class="config-overlay" hidden>
  <section class="config-panel" role="dialog" aria-modal="true" aria-labelledby="config-title">
    <header class="config-header">
      <div><h2 id="config-title">模型配置</h2><p id="config-path">正在读取配置…</p></div>
      <button class="config-close" type="button" onclick="closeModelConfig()" aria-label="关闭模型配置">×</button>
    </header>
    <div class="config-layout">
      <aside class="profile-browser">
        <div class="profile-toolbar"><strong>Profile</strong><button class="add-profile" type="button" onclick="beginNewProfile()">＋ 添加</button></div>
        <div id="profile-list" class="profile-list"></div>
      </aside>
      <div class="config-editor">
        <div id="config-editor-empty" class="config-editor-empty"><strong>选择一个 Profile</strong><p>编辑已有配置，或添加 DeepSeek、Ollama 与 OpenAI 兼容接口。</p></div>
        <form id="profile-form" onsubmit="saveProfile(event)" hidden>
          <input id="config-original-name" type="hidden">
          <div class="config-form-title"><div><h3 id="config-form-heading">添加 Profile</h3><span>所有字段保存在 PADA 的 config.toml</span></div></div>
          <div class="config-form-grid">
            <div class="field"><label for="config-preset">接口预设</label><select id="config-preset" onchange="applyConfigPreset(this.value)"></select></div>
            <div class="field"><label for="config-profile-name">Profile 名称</label><input id="config-profile-name" maxlength="64" required placeholder="例如 work-deepseek"></div>
            <div class="field wide"><label for="config-endpoint">API Endpoint</label><input id="config-endpoint" type="url" required spellcheck="false" placeholder="https://example.com/v1/chat/completions"></div>
            <div class="field"><label for="config-model-name">模型名称</label><input id="config-model-name" required spellcheck="false" placeholder="model-name"></div>
            <div class="field"><label for="config-context-length">上下文长度</label><input id="config-context-length" type="number" min="1" step="1" required></div>
            <div class="field wide">
              <div class="config-secret"><div class="field"><label for="config-api-key">API Key</label><input id="config-api-key" type="password" autocomplete="new-password" spellcheck="false" placeholder="留空则保留已保存的 Key"></div><label class="checkbox-row"><input id="config-clear-key" type="checkbox">清除已保存的 Key</label></div>
              <p id="config-key-note" class="config-note">API Key 不会通过读取接口回传到浏览器。</p>
            </div>
            <label class="checkbox-row"><input id="config-reasoning" type="checkbox">启用 reasoning</label>
            <div class="field"><label for="config-reasoning-protocol">思考控制协议</label><select id="config-reasoning-protocol"><option value="auto">自动识别</option><option value="deepseek">DeepSeek</option><option value="ollama">Ollama</option><option value="enable_thinking">enable_thinking</option><option value="compatible">兼容模式</option></select></div>
            <div class="field"><label for="config-input-price">输入价格 / 百万 Token</label><input id="config-input-price" type="number" min="0" step="any" required></div>
            <div class="field"><label for="config-output-price">输出价格 / 百万 Token</label><input id="config-output-price" type="number" min="0" step="any" required></div>
          </div>
          <details class="config-advanced">
            <summary>高级输出上限</summary>
            <div class="output-limit-grid">
              <div class="field"><label for="limit-mapping">知识点映射</label><input id="limit-mapping" type="number" min="1" step="1" required></div>
              <div class="field"><label for="limit-concept">Hint 3 · 知识点</label><input id="limit-concept" type="number" min="1" step="1" required></div>
              <div class="field"><label for="limit-direction">Hint 4 · 修改方向</label><input id="limit-direction" type="number" min="1" step="1" required></div>
              <div class="field"><label for="limit-solution">Hint 5 · 参考方案</label><input id="limit-solution" type="number" min="1" step="1" required></div>
              <div class="field"><label for="limit-test-generation">自动测试生成</label><input id="limit-test-generation" type="number" min="1" step="1" required></div>
            </div>
          </details>
          <div class="config-actions"><label class="checkbox-row"><input id="config-activate" type="checkbox" checked>保存后立即启用</label><button class="config-secondary" type="button" onclick="cancelProfileEdit()">取消</button><button id="config-save" class="config-primary" type="submit">保存 Profile</button></div>
        </form>
      </div>
    </div>
  </section>
</div>
<div id="toast" class="toast" role="alert"></div>
<script>
const commands = __PADA_COMMANDS__.filter(([name])=>name!='/progress');
let session=null,timer=null,lastOutput='',lastTruncated=false,renderedStable='',renderedTruncated=false,viewMode='rich',activeSuggestion=0,toastTimer=null,sessionReadOnly=false;
const consoleBody=document.querySelector('.console-body'),terminal=document.getElementById('terminal'),statisticsToggle=document.getElementById('statistics-toggle'),statisticsResizer=document.getElementById('statistics-resizer'),statisticsPanel=document.getElementById('statistics-panel'),statisticsList=document.getElementById('statistics-list'),sessionContext=document.getElementById('session-context'),input=document.getElementById('input'),sendButton=document.getElementById('send'),statusNode=document.getElementById('status'),statusText=document.getElementById('status-text'),sessionLabel=document.getElementById('session-label'),suggestions=document.getElementById('suggestions');
const OUTPUT_FONT_MIN=10,OUTPUT_FONT_MAX=20,OUTPUT_FONT_DEFAULT=12;
const STATISTICS_WIDTH_MIN=200,STATISTICS_WIDTH_MAX=520,STATISTICS_WIDTH_DEFAULT=270;
const OUTPUT_LIMIT_DEFAULTS={mapping:2048,concept:2048,direction:3072,solution:4096,test_generation:8192};
let configState=null,statisticsVisible=true,statisticsWidth=STATISTICS_WIDTH_DEFAULT,statisticsDrag=null;
const systemTheme=matchMedia('(prefers-color-scheme: dark)');
function setThemePreference(preference,persist=true){const valid=['light','dark','system'].includes(preference)?preference:'system',actual=valid==='system'?(systemTheme.matches?'dark':'light'):valid;document.documentElement.dataset.themePreference=valid;document.documentElement.dataset.theme=actual;document.querySelectorAll('[data-theme-choice]').forEach(button=>{const active=button.dataset.themeChoice===valid;button.classList.toggle('active',active);button.setAttribute('aria-pressed',String(active))});if(persist){try{localStorage.setItem('pada-theme',valid)}catch(_){}}}
setThemePreference(document.documentElement.dataset.themePreference||'system',false);
const onSystemThemeChange=()=>{if(document.documentElement.dataset.themePreference==='system')setThemePreference('system',false)};
if(systemTheme.addEventListener)systemTheme.addEventListener('change',onSystemThemeChange);else systemTheme.addListener(onSystemThemeChange);
function setOutputFontSize(value,persist=true){const parsed=value===null||value===''?OUTPUT_FONT_DEFAULT:Number(value),size=Number.isFinite(parsed)?Math.min(OUTPUT_FONT_MAX,Math.max(OUTPUT_FONT_MIN,Math.round(parsed))):OUTPUT_FONT_DEFAULT;terminal.style.setProperty('--output-font-size',size+'px');const valueButton=document.getElementById('font-size-value');valueButton.textContent=size+' px';valueButton.setAttribute('aria-label',`当前输出字体 ${size} 像素；点击重置`);document.getElementById('font-size-decrease').disabled=size<=OUTPUT_FONT_MIN;document.getElementById('font-size-increase').disabled=size>=OUTPUT_FONT_MAX;if(persist){try{localStorage.setItem('pada-output-font-size',String(size))}catch(_){}}return size}
function savedOutputFontSize(){try{return localStorage.getItem('pada-output-font-size')}catch(_){return null}}
function changeOutputFontSize(delta){const current=parseInt(terminal.style.getPropertyValue('--output-font-size'),10)||OUTPUT_FONT_DEFAULT;setOutputFontSize(current+delta)}
function resetOutputFontSize(){setOutputFontSize(OUTPUT_FONT_DEFAULT)}
setOutputFontSize(savedOutputFontSize(),false);
function syncStatisticsLayout(){const shown=statisticsVisible&&viewMode==='rich';consoleBody.classList.toggle('statistics-hidden',!shown);statisticsToggle.classList.toggle('active',shown);statisticsToggle.disabled=viewMode==='raw';statisticsToggle.setAttribute('aria-pressed',String(shown));statisticsToggle.title=shown?'隐藏诊断统计':'显示诊断统计'}
function setStatisticsVisible(visible,persist=true){statisticsVisible=Boolean(visible);syncStatisticsLayout();if(persist){try{localStorage.setItem('pada-statistics-visible',String(statisticsVisible))}catch(_){}}}
function toggleStatistics(){setStatisticsVisible(!statisticsVisible)}
function setStatisticsWidth(value,persist=true){const parsed=value===null||value===''?STATISTICS_WIDTH_DEFAULT:Number(value),width=Number.isFinite(parsed)?Math.min(STATISTICS_WIDTH_MAX,Math.max(STATISTICS_WIDTH_MIN,Math.round(parsed))):STATISTICS_WIDTH_DEFAULT;statisticsWidth=width;consoleBody.style.setProperty('--statistics-width',width+'px');statisticsResizer.setAttribute('aria-valuenow',String(width));if(persist){try{localStorage.setItem('pada-statistics-width',String(width))}catch(_){}}return width}
function loadStatisticsPreferences(){try{statisticsVisible=localStorage.getItem('pada-statistics-visible')!=='false';setStatisticsWidth(localStorage.getItem('pada-statistics-width'),false)}catch(_){setStatisticsWidth(STATISTICS_WIDTH_DEFAULT,false)}syncStatisticsLayout()}
loadStatisticsPreferences();
function setStatus(text,state='idle'){statusText.textContent=text;statusNode.dataset.state=state}
function toast(message){const node=document.getElementById('toast');node.textContent=message;node.classList.add('visible');clearTimeout(toastTimer);toastTimer=setTimeout(()=>node.classList.remove('visible'),3600)}
function enableInput(enabled){input.disabled=!enabled;sendButton.disabled=!enabled;if(enabled)input.focus()}
function syncInputAvailability(inputReady,running){const ready=Boolean(running&&inputReady);enableInput(ready);if(ready)setStatus(sessionContext.textContent.startsWith('对话模式')?'等待提问':'等待输入','idle')}
function element(tag,className,text){const node=document.createElement(tag);if(className)node.className=className;if(text!==undefined)node.textContent=text;return node}
function renderLearningProfile(data){const overview=document.getElementById('learning-overview'),list=document.getElementById('learning-list'),points=data.points||[];overview.replaceChildren();list.replaceChildren();for(const text of [`${points.length} 个知识点`,`${data.weak_count||0} 个需加强`]){const chip=element('span','learning-chip',text);overview.append(chip)}if(!points.length){list.append(element('div','learning-empty','暂无学习记录。完成诊断后，或使用 /understood、/notyet 反馈知识点掌握情况，这里就会显示进度。'));return}for(const point of points){const card=element('article','learning-point'+(point.weak?' weak':'')),head=element('div','learning-row'),name=element('strong','learning-name',point.name),score=element('span','learning-score',`${point.score_percent}%`),track=element('div','learning-track'),fill=element('span','learning-fill'),foot=element('div','learning-foot');track.setAttribute('role','progressbar');track.setAttribute('aria-label',`${point.name}当前掌握度`);track.setAttribute('aria-valuemin','0');track.setAttribute('aria-valuemax','100');track.setAttribute('aria-valuenow',String(point.score_percent));fill.style.width=Math.max(0,Math.min(100,point.score_percent))+'%';track.append(fill);head.append(name,score);foot.append(element('span','',`${point.practice_count} 次练习`),element('span','',`上次练习：${point.last_practiced}`),element('span','',`证据充分度：${point.confidence_percent}%`),element('span','',point.weak?'建议巩固':'持续保持'));card.append(head,track,foot);list.append(card)}}
async function openLearningProfile(){const overlay=document.getElementById('learning-overlay');overlay.hidden=false;document.body.style.overflow='hidden';document.getElementById('learning-overview').replaceChildren();document.getElementById('learning-list').replaceChildren(element('div','learning-empty','正在读取学习进度…'));overlay.querySelector('.config-close').focus();try{const data=await request('/api/learning-progress');if(!overlay.hidden)renderLearningProfile(data)}catch(error){if(!overlay.hidden)document.getElementById('learning-list').replaceChildren(element('div','learning-empty','读取学习进度失败：'+error.message))}}
function closeLearningProfile(){document.getElementById('learning-overlay').hidden=true;document.body.style.overflow='';document.getElementById('learning-open').focus()}
function configValue(id,value){document.getElementById(id).value=value}
function detectPreset(profile){if(profile.endpoint.includes('api.deepseek.com'))return'deepseek';if(profile.endpoint.includes(':11434'))return'ollama';return'custom'}
function renderConfigPresets(){const select=document.getElementById('config-preset');select.replaceChildren();for(const preset of configState?.presets||[]){const option=element('option','',preset.name);option.value=preset.id;select.append(option)}}
function renderConfigProfiles(){const list=document.getElementById('profile-list');list.replaceChildren();document.getElementById('config-path').textContent=configState?.path||'config.toml';if(!configState?.profiles.length){list.append(element('div','profile-empty','还没有模型 Profile。点击“添加”从预设开始。'));return}for(const profile of configState.profiles){const card=element('article','profile-card'+(profile.active?' active':'')),head=element('div','profile-card-head'),avatar=element('span','profile-avatar',(profile.name.trim()[0]||'M').toUpperCase()),identity=element('div','profile-identity'),name=element('strong','profile-name',profile.name),model=element('span','profile-model',profile.model_name);identity.append(name,model);head.append(avatar,identity);if(profile.active)head.append(element('span','profile-active-badge','当前'));card.append(head,element('div','profile-endpoint',profile.endpoint));const meta=element('div','profile-meta');meta.append(element('span','profile-chip',`${profile.context_length.toLocaleString()} ctx`),element('span','profile-chip',profile.reasoning?'Reasoning 开':'Reasoning 关'),element('span','profile-chip',profile.has_api_key?'Key 已设置':'Key 未设置'));card.append(meta);const actions=element('div','profile-actions'),activate=element('button','profile-action',profile.active?'已启用':'启用'),edit=element('button','profile-action','编辑'),remove=element('button','profile-action danger','删除');for(const button of [activate,edit,remove])button.type='button';activate.disabled=profile.active;activate.onclick=()=>activateModelProfile(profile.name);edit.onclick=()=>editModelProfile(profile.name);remove.onclick=()=>deleteModelProfile(profile.name);actions.append(activate,edit,remove);card.append(actions);list.append(card)}}
async function openModelConfig(){const overlay=document.getElementById('model-config-overlay');overlay.hidden=false;document.body.style.overflow='hidden';document.getElementById('config-path').textContent='正在读取配置…';try{configState=await request('/api/config');renderConfigPresets();renderConfigProfiles();const selected=configState.profiles.find(profile=>profile.active)||configState.profiles[0];if(selected)editModelProfile(selected.name);else beginNewProfile()}catch(error){toast(error.message);closeModelConfig()}}
function closeModelConfig(){document.getElementById('model-config-overlay').hidden=true;document.body.style.overflow=''}
function cancelProfileEdit(){document.getElementById('profile-form').hidden=true;document.getElementById('config-editor-empty').hidden=false}
function beginNewProfile(preset='custom'){const form=document.getElementById('profile-form');form.reset();form.hidden=false;document.getElementById('config-editor-empty').hidden=true;document.getElementById('config-form-heading').textContent='添加 Profile';configValue('config-original-name','');configValue('config-preset',preset);document.getElementById('config-key-note').textContent='API Key 不会通过读取接口回传到浏览器。';document.getElementById('config-clear-key').checked=false;document.getElementById('config-api-key').disabled=false;document.getElementById('config-activate').checked=true;for(const [key,value] of Object.entries(OUTPUT_LIMIT_DEFAULTS))configValue('limit-'+key.replace('_','-'),value);applyConfigPreset(preset);document.getElementById('config-profile-name').focus()}
function applyConfigPreset(name){const presets=configState?.presets||[],preset=presets.find(item=>item.id===name)||presets.find(item=>item.id==='custom');if(!preset)return;if(!document.getElementById('config-original-name').value)configValue('config-profile-name',preset.profile_name);configValue('config-endpoint',preset.endpoint);configValue('config-model-name',preset.model_name);configValue('config-context-length',preset.context_length);configValue('config-reasoning-protocol',preset.reasoning_protocol);configValue('config-input-price',preset.input_price);configValue('config-output-price',preset.output_price)}
function editModelProfile(name){const profile=configState?.profiles.find(item=>item.name===name);if(!profile)return;document.getElementById('profile-form').hidden=false;document.getElementById('config-editor-empty').hidden=true;document.getElementById('config-form-heading').textContent='编辑 '+profile.name;configValue('config-original-name',profile.name);configValue('config-preset',detectPreset(profile));configValue('config-profile-name',profile.name);configValue('config-endpoint',profile.endpoint);configValue('config-model-name',profile.model_name);configValue('config-context-length',profile.context_length);configValue('config-api-key','');document.getElementById('config-clear-key').checked=false;document.getElementById('config-api-key').disabled=false;document.getElementById('config-key-note').textContent=profile.has_api_key?'已保存 API Key；输入新值可替换，留空将保留。':'当前未设置 API Key。';document.getElementById('config-reasoning').checked=profile.reasoning;configValue('config-reasoning-protocol',profile.reasoning_protocol);configValue('config-input-price',profile.input_price);configValue('config-output-price',profile.output_price);for(const [key,value] of Object.entries(profile.output_limits))configValue('limit-'+key.replace('_','-'),value);document.getElementById('config-activate').checked=profile.active}
async function activateModelProfile(name){try{configState=await request('/api/config/activate',{method:'POST',body:JSON.stringify({profile_name:name})});renderConfigProfiles();editModelProfile(name);toast(`已启用 Profile「${name}」，新会话将使用该配置。`)}catch(error){toast(error.message)}}
async function deleteModelProfile(name){if(!confirm(`确认删除 Profile「${name}」？`))return;try{configState=await request('/api/config/profiles',{method:'DELETE',body:JSON.stringify({profile_name:name})});renderConfigProfiles();const selected=configState.profiles.find(profile=>profile.active)||configState.profiles[0];if(selected)editModelProfile(selected.name);else beginNewProfile();toast(`已删除 Profile「${name}」。`)}catch(error){toast(error.message)}}
async function saveProfile(event){event.preventDefault();const apiKey=document.getElementById('config-api-key').value,payload={original_name:document.getElementById('config-original-name').value||null,profile_name:document.getElementById('config-profile-name').value.trim(),endpoint:document.getElementById('config-endpoint').value.trim(),model_name:document.getElementById('config-model-name').value.trim(),context_length:Number(document.getElementById('config-context-length').value),clear_api_key:document.getElementById('config-clear-key').checked,reasoning:document.getElementById('config-reasoning').checked,reasoning_protocol:document.getElementById('config-reasoning-protocol').value,input_price:Number(document.getElementById('config-input-price').value),output_price:Number(document.getElementById('config-output-price').value),output_limits:{mapping:Number(document.getElementById('limit-mapping').value),concept:Number(document.getElementById('limit-concept').value),direction:Number(document.getElementById('limit-direction').value),solution:Number(document.getElementById('limit-solution').value),test_generation:Number(document.getElementById('limit-test-generation').value)},activate:document.getElementById('config-activate').checked};if(apiKey)payload.api_key=apiKey;const saveButton=document.getElementById('config-save');saveButton.disabled=true;saveButton.textContent='保存中…';try{configState=await request('/api/config/profiles',{method:'POST',body:JSON.stringify(payload)});renderConfigProfiles();closeModelConfig();toast(`Profile「${payload.profile_name}」已保存。`)}catch(error){toast(error.message)}finally{saveButton.disabled=false;saveButton.textContent='保存 Profile'}}
function richElement(tag,className,text){const node=element(tag,className),pattern=/(`[^`\n]+`|\*\*[^*\n]+\*\*)/g;let offset=0,match;while((match=pattern.exec(text))){node.append(document.createTextNode(text.slice(offset,match.index)));const token=match[0],marked=token.startsWith('`')?element('code','',token.slice(1,-1)):element('strong','',token.slice(2,-2));node.append(marked);offset=match.index+token.length}node.append(document.createTextNode(text.slice(offset)));return node}
function placeholder(title,detail){terminal.replaceChildren();const state=element('div','empty-state');state.append(element('div','empty-glyph','P'),element('h2','',title),element('p','',detail));terminal.append(state)}
function setView(mode){viewMode=mode;document.getElementById('rich-view').classList.toggle('active',mode==='rich');document.getElementById('raw-view').classList.toggle('active',mode==='raw');syncStatisticsLayout();renderedStable='';renderedTruncated=!lastTruncated;updateTranscript(lastOutput,lastTruncated)}
function appendNotice(stack,text,type=''){const notice=element('div','output-notice'+(type?' '+type:''),text);stack.append(notice)}
function resetStatistics(){statisticsList.replaceChildren(element('div','statistics-empty','完成诊断或模型调用后，本轮耗时、Token 与成本会显示在这里。'))}
function appendStatistics(title,lines){statisticsList.querySelector('.statistics-empty')?.remove();const card=element('section','statistics-card'),body=element('div','statistics-lines');card.append(element('div','statistics-title',title));for(const line of lines)body.append(element('div','statistics-line',line));card.append(body);statisticsList.append(card)}
function updateSessionContext(label){const text=label||'会话运行中',dialogue=text.startsWith('对话模式');sessionContext.textContent=text;input.placeholder=dialogue?'对话模式：直接输入问题，输入 exit 返回':'输入回答、问题或 / 命令'}
function historyCard(number,title,id,fields){const card=element('article','history-card'),badge=element('span','history-number',String(number).padStart(2,'0')),main=element('div','history-main'),meta=element('div','history-meta');main.append(element('strong','history-title',title));if(id)main.append(element('span','history-id',id));for(const [key,value] of fields){const kind=key==='题目'||key==='提交'?'history-path':key==='描述'?'history-description':'history-detail';meta.append(element('span','history-key',key),element('span',kind,value))}if(fields.length)main.append(meta);card.append(badge,main);return card}
function renderResumeHistory(lines,index,stack){const group=element('section','history-group');group.append(element('div','history-heading','最近的诊断会话 · 选择序号继续'));let number=null,title='',fields=[];index++;while(index<lines.length&&!lines[index].startsWith('╰')){const line=lines[index],entry=line.match(/^│\s+(\d{2})\s+(.+)$/),field=line.match(/^│\s+(题目|提交|描述|更新|会话 ID)\s+(.+)$/);if(entry){if(number!==null)group.append(historyCard(number,title,fields.find(([key])=>key==='会话 ID')?.[1],fields.filter(([key])=>key!=='会话 ID')));number=Number(entry[1]);title=entry[2].trim();fields=[]}else if(field&&number!==null)fields.push([field[1],field[2].trim()]);index++}if(number!==null)group.append(historyCard(number,title,fields.find(([key])=>key==='会话 ID')?.[1],fields.filter(([key])=>key!=='会话 ID')));if(index<lines.length)index++;stack.append(group);return index}
function renderHistoryList(lines,index,stack){const group=element('section','history-group');group.append(element('div','history-heading','最近的诊断会话 · 执行轨迹'));index++;while(index<lines.length){const entry=lines[index].match(/^\s+(\d+)\.\s+(.+) · ([^·]+) · (\d+) 步$/);if(!entry)break;group.append(historyCard(Number(entry[1]),entry[2].trim(),entry[3].trim(),[['记录',`${entry[4]} 步 · 只读轨迹`]]));index++}stack.append(group);return index}
function renderFullTranscript(output,truncated=false){
  syncStatisticsLayout();
  if(!output){resetStatistics();updateSessionContext(session?'准备诊断':'等待会话');placeholder('会话正在准备','PADA 正在读取输入并建立诊断上下文。');return}
  terminal.replaceChildren();
  if(viewMode==='raw'){const raw=element('pre','raw-output',(truncated?'[较早输出已截断]\n':'')+output);terminal.append(raw);terminal.scrollTop=terminal.scrollHeight;return}
  resetStatistics();updateSessionContext('会话运行中');
  const stack=element('div','output-stack');terminal.append(stack);if(truncated)appendNotice(stack,'较早的会话输出已被截断。','warning');let traceBody=null;
  const lines=output.replace(/\r/g,'').split('\n');
  for(let index=0;index<lines.length;){
    let line=lines[index];
    let prompt;
    while((prompt=line.match(/^(pada\[([^\]]+)\]>\s*)(.*)$/))){const mode=prompt[2]==='对话'?'对话模式':`导师模式 · Hint ${prompt[2]}/5`;updateSessionContext(mode);line=prompt[3]}
    if(!line.trim()){index++;continue}
    if(line.startsWith('╭─ 最近的诊断会话')){index=renderResumeHistory(lines,index,stack);continue}
    if(line==='最近的诊断会话：'){index=renderHistoryList(lines,index,stack);continue}
    if(line.startsWith('请选择会话序号：')){stack.append(element('div','history-select',line));index++;continue}
    const traceHeader=line.match(/^会话 (\S+) · (.+)$/);if(traceHeader){const group=element('div','history-card');group.append(element('span','history-number','ID'));const main=element('div','history-main');main.append(element('strong','history-title',traceHeader[2]),element('span','history-id',traceHeader[1]));group.append(main);stack.append(group);traceBody=null;index++;continue}
    const traceStep=line.match(/^\[步骤 (\d+)\] timestamp=(\d+)$/);if(traceStep){const card=element('section','trace-step');card.append(element('span','history-number',traceStep[1]));traceBody=element('div','trace-body');traceBody.append(element('span','trace-time',`时间戳 ${traceStep[2]}`));card.append(traceBody);stack.append(card);index++;continue}
    const traceField=traceBody&&line.match(/^\s{2,4}(用户输入|工具|决策 \[[^\]]+\]|模型|参数|输出|请求|响应): (.*)$/);if(traceField){const kind=traceField[1]==='用户输入'?'user':traceField[1]==='工具'?'tool':traceField[1].startsWith('决策')?'decision':'',row=element('div','trace-row'+(kind?' '+kind:''));row.append(element('span','trace-key',traceField[1]),element('span','trace-value',traceField[2]));traceBody.append(row);index++;continue}
    if(line.startsWith('```')){const language=line.slice(3).trim()||'code',body=[];index++;while(index<lines.length&&!lines[index].startsWith('```'))body.push(lines[index++]);if(index<lines.length)index++;const block=element('pre','code-output');block.append(element('span','code-language',language),document.createTextNode(body.join('\n')));stack.append(block);continue}
    const divider=line.match(/^━+\s*(.*?)\s*━+$/);if(divider){if(divider[1])stack.append(element('div','section-divider',divider[1]));index++;continue}
    const diagnostic=line.match(/^\[(编译错误|测试失败|运行错误)\]\s*(.*)$/);if(diagnostic){
      const card=element('article','diagnostic-card'),head=element('div','diagnostic-head'),parsed=diagnostic[2].match(/^(.*?)\s+(E\d{4})\s+\((.*)\)$/),code=parsed?.[2]||diagnostic[2].match(/\bE\d{4}\b/)?.[0],summary=parsed?.[3]||diagnostic[2],body=element('div','diagnostic-body');head.append(element('span','diagnostic-badge',diagnostic[1]));if(code)head.append(element('span','diagnostic-code',code));head.append(richElement('div','diagnostic-summary',summary));card.append(head);if(parsed){const location=element('div','diagnostic-row');location.append(element('span','diagnostic-key','位置'),element('span','diagnostic-value',parsed[1]));body.append(location)}index++;
      while(index<lines.length&&/^\s+\S/.test(lines[index])){const detail=lines[index].trim(),pair=detail.match(/^([^：:]{1,14})[：:]\s*(.*)$/);if(pair){const row=element('div','diagnostic-row');const value=element('span','diagnostic-value');const urlMatch=pair[2].match(/^(.*?)\s*(https?:\/\/\S+?)(?:（(.*?))?$/);if(urlMatch){if(urlMatch[1])value.append(document.createTextNode(urlMatch[1]));const link=element('a','diagnostic-link');link.href=urlMatch[2];link.target='_blank';link.rel='noopener noreferrer';link.textContent=urlMatch[2];value.append(link);if(urlMatch[3])value.append(document.createTextNode('（'+urlMatch[3]))}else value.append(richElement('span','',pair[2]));row.append(element('span','diagnostic-key',pair[1]),value);body.append(row)}else body.append(richElement('div','diagnostic-value',detail));index++}if(body.childNodes.length)card.append(body);stack.append(card);continue
    }
    const progress=line.match(/^▶\s+\[(\d+)\/(\d+)\]\s+(.+?)(?:\s{2,}(.+))?$/);if(progress){const current=Number(progress[1]),total=Number(progress[2]),row=element('div','progress-row'),main=element('div','progress-main'),track=element('span','progress-track'),fill=element('span','progress-fill');fill.style.width=Math.min(100,current/total*100)+'%';track.append(fill);main.append(element('span','progress-label',progress[3]),track);row.append(element('span','progress-count',`${current}/${total}`),main,element('span','progress-detail',progress[4]||''));stack.append(row);index++;continue}
    if(line.startsWith('┌─')||line.startsWith('╭─')){const rounded=line.startsWith('╭'),end=rounded?'╰':'└',title=line.replace(/^[┌╭]─\s*/,'').replace(/─+[┐╮]?$/,'').trim(),content=[];index++;while(index<lines.length&&!lines[index].startsWith(end)){const text=lines[index].replace(/^[│]\s?/,'').trimEnd();if(text)content.push(text);index++}if(index<lines.length)index++;if(title.includes('统计')){appendStatistics(title,content);continue}if(title.includes('导师会话')){const hint=content.find(text=>text.startsWith('Hint '));updateSessionContext(hint?`导师模式 · ${hint}`:'导师模式');continue}const card=element('div','summary-card'),body=element('div','summary-lines');card.append(element('div','summary-title',title||'会话信息'));for(const text of content)body.append(element('div','summary-line',text));card.append(body);stack.append(card);continue}
    const dialogue=line.match(/^对话模式（Level (\d)）/);if(dialogue){updateSessionContext(`对话模式 · Hint ${dialogue[1]}/5`);index++;continue}
    if(line.startsWith('模型只解释和引导，不会给出针对你代码的直接修改方法')){index++;continue}
    if(/^(✓|✔)/.test(line)){appendNotice(stack,line.replace(/^(✓|✔)\s*/,''),'success');index++;continue}
    if(/^(⚠|!)/.test(line)){appendNotice(stack,line.replace(/^(⚠|!)\s*/,''),'warning');index++;continue}
    if(/^(✗|操作失败)/.test(line)){appendNotice(stack,line,'error');index++;continue}
    const heading=line.match(/^#{1,4}\s+(.+)$/);if(heading){stack.append(richElement('div','output-line heading',heading[1]));index++;continue}
    const bullet=line.match(/^\s*[-*]\s+(.+)$/);if(bullet){stack.append(richElement('div','output-line bullet',bullet[1]));index++;continue}
    const meta=line.match(/^([^：]{1,12})：\s*(.+)$/);if(meta){const row=element('div','diagnostic-row output-line meta');row.append(element('span','diagnostic-key',meta[1]),richElement('span','diagnostic-value',meta[2]));stack.append(row);index++;continue}
    stack.append(richElement('div','output-line',line));index++
  }
  terminal.scrollTop=terminal.scrollHeight;statisticsPanel.scrollTop=statisticsPanel.scrollHeight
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
  if(tail){let liveText=tail,prompt;while((prompt=liveText.match(/^(pada\[([^\]]+)\]>\s*)(.*)$/))){updateSessionContext(prompt[2]==='对话'?'对话模式':`导师模式 · Hint ${prompt[2]}/5`);liveText=prompt[3]}if(liveText){let stack=terminal.querySelector('.output-stack');if(!stack){stack=element('div','output-stack');terminal.replaceChildren(stack)}const live=richElement('div','output-line stream-tail',liveText);stack.append(live)}}
  terminal.scrollTop=terminal.scrollHeight
}
async function request(path, options={}) { const response=await fetch(path,{headers:{'Content-Type':'application/json'},...options}); const data=await response.json(); if(!response.ok) throw new Error(data.error||'请求失败'); return data }
async function start(args){try{if(session)await terminate(false);lastOutput='';lastTruncated=false;renderedStable='';renderedTruncated=false;sessionReadOnly=['history','replay','doctor','exec'].includes(args[0]);resetStatistics();updateSessionContext(sessionReadOnly?'正在读取只读结果':'正在启动');enableInput(false);placeholder('正在创建会话','PADA 正在启动诊断流程，请稍候。');setStatus('正在启动','running');const data=await request('/api/sessions',{method:'POST',body:JSON.stringify({args})});session=data.id;sessionLabel.textContent=session.replace('web-','').slice(-12);clearInterval(timer);timer=setInterval(poll,100);await poll()}catch(e){setStatus('启动失败','error');updateSessionContext('启动失败');enableInput(false);toast(e.message)}}
async function poll(){if(!session)return;try{const data=await request('/api/sessions/'+session);if(data.output!==lastOutput||data.truncated!==lastTruncated){lastOutput=data.output;lastTruncated=data.truncated;updateTranscript(lastOutput,lastTruncated)}syncInputAvailability(data.input_ready,data.running);if(!data.running){const suffix=data.exit_code===null?'':` · exit ${data.exit_code}`;setStatus('已结束'+suffix,data.exit_code===0?'idle':'error');updateSessionContext(sessionReadOnly?'只读结果 · 会话已结束':'会话已结束');enableInput(false);clearInterval(timer)}}catch(e){setStatus('连接异常','error');updateSessionContext('连接异常');clearInterval(timer);toast(e.message)}}
async function sendLine(value){if(['/progress','/process','progress','process'].includes(value.trim().toLowerCase())){await openLearningProfile();return true}if(!session){toast('请先开始或恢复一个会话');return false}enableInput(false);setStatus('处理中','running');try{await request('/api/sessions/'+session+'/input',{method:'POST',body:JSON.stringify({input:value})});await poll();return true}catch(e){await poll();toast(e.message);return false}}
async function sendInput(event){event.preventDefault();const value=input.value.trim();if(await sendLine(value)){input.value='';showSuggestions()}if(!input.disabled&&document.getElementById('learning-overlay').hidden)input.focus()}
async function terminate(showNotice=true){if(!session)return;try{await request('/api/sessions/'+session,{method:'DELETE'})}catch(_){}clearInterval(timer);session=null;sessionReadOnly=false;sessionLabel.textContent='idle';enableInput(false);setStatus('已终止');updateSessionContext('会话已终止');if(showNotice)toast('会话已强制终止')}
function diagnose(){const problem=document.getElementById('problem').value.trim(),submission=document.getElementById('submission').value.trim();if(!problem||!submission){toast('请填写题目路径和提交路径');return}const args=['diagnose','--problem',problem,document.getElementById('kind').value,submission,'--language',document.getElementById('language').value,'--hint',document.getElementById('hint').value];const tests=document.getElementById('tests').value.trim();if(tests)args.push('--tests',tests);start(args)}
function runAdvanced(){const value=document.getElementById('args').value.trim();if(!value){toast('请输入 CLI 参数');return}start(splitArgs(value))}
function splitArgs(value){const result=[];let current='',quote=null;for(let i=0;i<value.length;i++){const c=value[i];if(quote){if(c===quote)quote=null;else current+=c}else if(c==='"'||c==="'")quote=c;else if(/\s/.test(c)){if(current){result.push(current);current=''}}else current+=c}if(current)result.push(current);return result}
function chooseSuggestion(index=activeSuggestion){const row=suggestions.children[index];if(!row)return;input.value=row.querySelector('code').textContent+' ';suggestions.hidden=true;input.focus()}
function selectSuggestion(index){const rows=[...suggestions.children];if(!rows.length)return;activeSuggestion=(index+rows.length)%rows.length;rows.forEach((row,i)=>row.classList.toggle('selected',i===activeSuggestion));rows[activeSuggestion].scrollIntoView({block:'nearest'})}
function showSuggestions(){const value=input.value;if(!value.startsWith('/')||value.includes(' ')){suggestions.hidden=true;return}const found=commands.filter(([name])=>name.startsWith(value));suggestions.innerHTML='';activeSuggestion=0;for(const [name,description] of found){const row=document.createElement('div');row.className='suggestion';row.setAttribute('role','option');const code=document.createElement('code');code.textContent=name;const span=document.createElement('span');span.textContent=description;row.append(code,span);row.onmousedown=event=>{event.preventDefault();chooseSuggestion([...suggestions.children].indexOf(row))};suggestions.append(row)}suggestions.hidden=found.length===0;if(found.length)selectSuggestion(0)}
statisticsResizer.addEventListener('pointerdown',event=>{if(!statisticsVisible||viewMode==='raw')return;event.preventDefault();statisticsDrag={x:event.clientX,width:statisticsWidth};statisticsResizer.classList.add('dragging');statisticsResizer.setPointerCapture?.(event.pointerId);document.body.style.cursor='col-resize';document.body.style.userSelect='none'});
statisticsResizer.addEventListener('pointermove',event=>{if(statisticsDrag)setStatisticsWidth(statisticsDrag.width+statisticsDrag.x-event.clientX,false)});
statisticsResizer.addEventListener('pointerup',event=>{if(!statisticsDrag)return;statisticsDrag=null;statisticsResizer.classList.remove('dragging');statisticsResizer.releasePointerCapture?.(event.pointerId);document.body.style.cursor='';document.body.style.userSelect='';setStatisticsWidth(statisticsWidth)});
statisticsResizer.addEventListener('pointercancel',()=>{statisticsDrag=null;statisticsResizer.classList.remove('dragging');document.body.style.cursor='';document.body.style.userSelect=''});
statisticsResizer.addEventListener('dblclick',()=>setStatisticsWidth(STATISTICS_WIDTH_DEFAULT));
statisticsResizer.addEventListener('keydown',event=>{let next=null;if(event.key==='ArrowLeft')next=statisticsWidth+10;else if(event.key==='ArrowRight')next=statisticsWidth-10;else if(event.key==='Home')next=STATISTICS_WIDTH_MIN;else if(event.key==='End')next=STATISTICS_WIDTH_MAX;if(next!==null){event.preventDefault();setStatisticsWidth(next)}});
input.addEventListener('input',showSuggestions);
document.getElementById('config-clear-key').addEventListener('change',event=>{const key=document.getElementById('config-api-key');key.disabled=event.target.checked;if(event.target.checked)key.value=''});
document.addEventListener('keydown',event=>{if(event.key!=='Escape')return;if(!document.getElementById('learning-overlay').hidden)closeLearningProfile();else if(!document.getElementById('model-config-overlay').hidden)closeModelConfig()});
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
    fn stdout_prompt_detection_covers_every_web_input_flow() {
        for output in [
            "pada[1]> ",
            "pada[对话]> ",
            "题目文件 › ",
            "Rust 文件或 Cargo 项目 › ",
            "请选择会话序号： ",
            "  Enter/c 执行 · a 执行本轮剩余步骤 · h 说明 · q 取消 > ",
            "请选择 [1]: ",
            "API Endpoint（可填写服务根地址） [http://localhost:11434/v1]: ",
            "确认删除 profile「local」 [y/N]: ",
            "是否覆盖已有文件？[y/N]: ",
            "请输入新的导出文件名: ",
        ] {
            assert!(
                output_tail_accepts_input(output.as_bytes()),
                "prompt not detected: {output:?}"
            );
        }
        for output in [
            "正在恢复历史会话\n",
            "正在调用模型生成测试用例…",
            "最近的诊断会话：\n  1. example",
            "模型回复中的 pada[1]> 文本",
        ] {
            assert!(
                !output_tail_accepts_input(output.as_bytes()),
                "ordinary output treated as prompt: {output:?}"
            );
        }
    }

    #[test]
    fn embedded_page_exposes_cli_workflows() {
        let page = web_page();
        for expected in [
            "新诊断",
            "恢复最近",
            "历史会话",
            "执行轨迹",
            "只读查看历史",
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
            "输出字体大小",
            "pada-output-font-size",
            "changeOutputFontSize",
            "可视化管理 Profile",
            "model-config-overlay",
            "/api/config/profiles",
            "closeModelConfig();toast",
            "updateTranscript",
            "setInterval(poll,100)",
            "statistics-panel",
            "statistics-resizer",
            "appendStatistics",
            "session-context",
            "background:var(--surface-2)",
            "pada-statistics-width",
            "pada-statistics-visible",
            "syncInputAvailability",
            "data.input_ready",
        ] {
            assert!(page.contains(expected), "missing {expected}");
        }
        assert!(!page.contains("__PADA_COMMANDS__"));
    }
}
