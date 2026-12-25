//! 本地 Web 服务入口（事件流 SSE + CSRF 安全边界 + 进程内会话架构）。

pub mod api;
pub mod assets;
pub mod security;
pub mod sse;

use crate::agent::interaction::COMMAND_CATALOG;
use crate::error::{PadaError, Result};
use api::{
    CommandRequest, KbSyncRequest, LearnExperimentRequest, NotebookNoteRequest,
    PracticeCheckRequest, PracticeStartRequest, ProfileNameRequest, SaveProfileRequest,
    SaveSettingsRequest, ServerState, StartSessionRequest, lock, reap_expired_sessions,
};
use security::{generate_csrf_token, validate_host, validate_mutation_request};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const MAX_REQUEST_BYTES: usize = 256 * 1024;

pub struct WebOptions {
    pub bind: SocketAddr,
    pub allow_remote: bool,
    pub executable: PathBuf,
    pub data_dir: PathBuf,
    pub working_directory: PathBuf,
}

/// 进程内嵌入式 Web 服务启动配置（供 Tauri 2 桌面端及集成测试直接复用）。
pub struct EmbeddedWebOptions {
    pub bind: SocketAddr,
    pub allow_remote: bool,
    pub data_dir: PathBuf,
    pub working_directory: PathBuf,
    pub desktop_mode: bool,
}

/// 进程内运行的嵌入式本地 HTTP/SSE 服务句柄；Drop 或调用 `shutdown()` 时平滑回收全部会话。
pub struct EmbeddedServer {
    addr: SocketAddr,
    csrf_token: String,
    state: Arc<ServerState>,
    shutdown: Arc<AtomicBool>,
    accept_handle: Option<std::thread::JoinHandle<()>>,
}

impl EmbeddedServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }

    pub fn is_running(&self) -> bool {
        self.accept_handle.is_some() && !self.shutdown.load(Ordering::Acquire)
    }

    pub fn shutdown(&mut self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        api::shutdown_all_sessions(&self.state);
        // 主动建立一次回环短连接唤醒阻塞中的 accept()，三端通用且零轮询开销。
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(300));
        if let Some(handle) = self.accept_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EmbeddedServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 在后台线程中启动进程内 Web 服务（支持 `127.0.0.1:0` 自动分配随机空闲端口）。
pub fn start_embedded_server(options: EmbeddedWebOptions) -> Result<EmbeddedServer> {
    if !options.bind.ip().is_loopback() && !options.allow_remote {
        return Err(PadaError::Config(format!(
            "拒绝监听非本机地址 {}；Web 界面没有身份认证，如确有需要请添加 --allow-remote",
            options.bind
        )));
    }
    let listener = TcpListener::bind(options.bind)?;
    let address = listener.local_addr()?;
    let csrf_token = generate_csrf_token();
    let state = Arc::new(ServerState {
        data_dir: options.data_dir,
        working_directory: options.working_directory,
        csrf_token: csrf_token.clone(),
        bound_addr: address,
        allow_remote: options.allow_remote,
        desktop_mode: options.desktop_mode,
        next_id: AtomicU64::new(1),
        sessions: std::sync::Mutex::new(HashMap::new()),
        config_operations: std::sync::Mutex::new(()),
        kb_sync_running: AtomicBool::new(false),
    });
    let shutdown = Arc::new(AtomicBool::new(false));

    // 后台定时回收过期/已结束会话（B-21），收到 shutdown 信号时立即退出。
    let reaper_state = Arc::clone(&state);
    let reaper_shutdown = Arc::clone(&shutdown);
    std::thread::spawn(move || {
        let mut ticks = 0u32;
        while !reaper_shutdown.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_secs(1));
            ticks += 1;
            if ticks >= 60 {
                ticks = 0;
                reap_expired_sessions(&reaper_state);
            }
        }
    });

    let accept_state = Arc::clone(&state);
    let accept_shutdown = Arc::clone(&shutdown);
    let accept_handle = std::thread::spawn(move || {
        for connection in listener.incoming() {
            if accept_shutdown.load(Ordering::Acquire) {
                break;
            }
            match connection {
                Ok(stream) => {
                    let state = Arc::clone(&accept_state);
                    std::thread::spawn(move || {
                        if let Err(error) = handle_connection(stream, state) {
                            eprintln!("Web 请求处理失败: {error}");
                        }
                    });
                }
                Err(error) => {
                    if accept_shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    eprintln!("Web 连接失败: {error}");
                }
            }
        }
    });

    Ok(EmbeddedServer {
        addr: address,
        csrf_token,
        state,
        shutdown,
        accept_handle: Some(accept_handle),
    })
}

struct HttpRequest {
    method: String,
    raw_path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

pub fn serve(options: WebOptions) -> Result<()> {
    let mut server = start_embedded_server(EmbeddedWebOptions {
        bind: options.bind,
        allow_remote: options.allow_remote,
        data_dir: options.data_dir,
        working_directory: options.working_directory,
        desktop_mode: false,
    })?;

    println!("PADA Web 已启动：{}", server.url());
    println!("按 Ctrl+C 停止服务。默认仅允许本机访问（已启用 CSRF 令牌与 SSE 事件流）。");

    if let Some(handle) = server.accept_handle.take() {
        let _ = handle.join();
    }
    Ok(())
}

fn handle_connection(mut stream: TcpStream, state: Arc<ServerState>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let Some(request) = read_request(&mut stream)? else {
        return Ok(());
    };
    let (path, query_str) = request
        .raw_path
        .split_once('?')
        .unwrap_or((&request.raw_path, ""));
    let query = parse_query_params(query_str);

    // 所有 GET 请求仍校验 Host，防止 DNS 重绑定。
    if let Err(reason) = validate_host(&request.headers, state.bound_addr, state.allow_remote) {
        return respond_error(&mut stream, 403, reason);
    }

    // 所有非 GET/HEAD 写操作强制校验 CSRF Token + Origin/Sec-Fetch-Site + Content-Type（B-09）。
    if !matches!(request.method.as_str(), "GET" | "HEAD")
        && let Err(reason) = validate_mutation_request(
            &request.headers,
            &state.csrf_token,
            state.bound_addr,
            state.allow_remote,
            !request.body.is_empty(),
        )
    {
        return respond_error(&mut stream, 403, reason);
    }

    let desktop_mode = state.desktop_mode;
    match (request.method.as_str(), path) {
        ("GET", "/") => {
            let commands = serde_json::to_string(
                &COMMAND_CATALOG
                    .iter()
                    .map(|c| json!({ "name": c.name, "description": c.description }))
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|_| "[]".into());
            let html = assets::render_index_html(&state.csrf_token, &commands);
            respond_with_csp(
                &mut stream,
                200,
                "text/html; charset=utf-8",
                &html,
                desktop_mode,
            )
        }
        ("GET", asset_path) if asset_path.starts_with("/assets/") => {
            if let Some((content_type, body)) = assets::resolve_asset(asset_path) {
                respond_with_csp(&mut stream, 200, content_type, body, desktop_mode)
            } else {
                respond_error(&mut stream, 404, "静态资源不存在")
            }
        }
        ("GET", "/api/health") => respond_json(
            &mut stream,
            200,
            &json!({ "ok": true, "desktop": desktop_mode }),
        ),
        ("GET", "/api/doctor") => respond_json(&mut stream, 200, &api::doctor_json(&state)),
        ("GET", "/api/config") => match api::config_snapshot(&state) {
            Ok(value) => respond_json(&mut stream, 200, &value),
            Err(error) => respond_error(&mut stream, 400, &error.to_string()),
        },
        ("POST", "/api/config/profiles") => {
            let req: SaveProfileRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::save_profile(&state, req) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("POST", "/api/config/activate") => {
            let req: ProfileNameRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::activate_profile(&state, &req.profile_name) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("DELETE", "/api/config/profiles") => {
            let req: ProfileNameRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::delete_profile(&state, &req.profile_name) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("POST", "/api/config/settings") => {
            let req: SaveSettingsRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::save_settings(&state, req) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/learning-progress") => {
            let lang = query.get("language").map(String::as_str);
            match api::learning_progress(&state, lang) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/history") => match api::history_list(&state) {
            Ok(value) => respond_json(&mut stream, 200, &value),
            Err(error) => respond_error(&mut stream, 400, &error.to_string()),
        },
        ("GET", p) if p.starts_with("/api/history/") => {
            let id = p.trim_start_matches("/api/history/");
            let full = query
                .get("full")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            match api::history_detail(&state, id, full) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 404, &error.to_string()),
            }
        }
        ("GET", p) if p.starts_with("/api/replay/") => {
            let id = p.trim_start_matches("/api/replay/");
            match api::replay_detail(&state, id) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 404, &error.to_string()),
            }
        }
        ("GET", "/api/fs/list") => {
            let dir = query.get("path").map(String::as_str);
            match api::list_filesystem(&state, dir) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/kb/status") => match api::kb_status(&state) {
            Ok(value) => respond_json(&mut stream, 200, &value),
            Err(error) => respond_error(&mut stream, 400, &error.to_string()),
        },
        ("GET", "/api/learn/topics") => {
            let lang = query.get("language").map(String::as_str);
            let q = query.get("q").map(String::as_str);
            respond_json(&mut stream, 200, &api::learn_topics(lang, q))
        }
        ("GET", "/api/learn/path") => {
            let lang = query.get("language").map(String::as_str);
            match api::learn_path(&state, lang) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/learn/lesson") => {
            let topic = query.get("topic").map(String::as_str).unwrap_or("");
            let lang = query.get("language").map(String::as_str);
            match api::learn_lesson(&state, topic, lang) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 404, &error.to_string()),
            }
        }
        ("POST", "/api/learn/experiment") => {
            let req: LearnExperimentRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::learn_experiment(&state, req) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/notebook") => {
            let lang = query.get("language").map(String::as_str);
            let status = query.get("status").map(String::as_str);
            let point = query.get("point").map(String::as_str);
            match api::notebook_list(&state, lang, status, point) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/notebook/export") => {
            let lang = query.get("language").map(String::as_str);
            match api::notebook_export(&state, lang) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("POST", "/api/notebook/backfill") => match api::notebook_backfill(&state) {
            Ok(value) => respond_json(&mut stream, 200, &value),
            Err(error) => respond_error(&mut stream, 400, &error.to_string()),
        },
        ("POST", p) if p.starts_with("/api/notebook/") && p.ends_with("/note") => {
            let id = p
                .trim_start_matches("/api/notebook/")
                .trim_end_matches("/note");
            let req: NotebookNoteRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::notebook_save_note(&state, id, &req.note) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/practice/queue") => {
            let lang = query.get("language").map(String::as_str);
            match api::practice_queue(&state, lang) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/practice/drills") => {
            let lang = query.get("language").map(String::as_str);
            respond_json(&mut stream, 200, &api::practice_drills(lang))
        }
        ("POST", "/api/practice/start") => {
            let req: PracticeStartRequest = if request.body.is_empty() {
                PracticeStartRequest::default()
            } else {
                match serde_json::from_slice(&request.body) {
                    Ok(v) => v,
                    Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
                }
            };
            match api::practice_start(&state, req) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("POST", "/api/practice/check") => {
            let req: PracticeCheckRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::practice_check(&state, req) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("GET", "/api/kb/search") => {
            let q = query.get("q").map(String::as_str).unwrap_or("");
            let lang = query.get("language").map(String::as_str);
            match api::kb_search(&state, q, lang) {
                Ok(value) => respond_json(&mut stream, 200, &value),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        ("POST", "/api/kb/sync") => {
            let req: KbSyncRequest = if request.body.is_empty() {
                KbSyncRequest::default()
            } else {
                match serde_json::from_slice(&request.body) {
                    Ok(v) => v,
                    Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
                }
            };
            match api::trigger_kb_sync(Arc::clone(&state), req.source) {
                Ok(value) => respond_json(&mut stream, 202, &value),
                Err(error) => respond_error(&mut stream, 409, &error.to_string()),
            }
        }
        ("POST", "/api/sessions") => {
            let req: StartSessionRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            match api::start_session(&state, req) {
                Ok(summary) => respond_json(&mut stream, 201, &json!(summary)),
                Err(error) => respond_error(&mut stream, 400, &error.to_string()),
            }
        }
        // SSE 事件流：`GET /api/sessions/{id}/events`（支持 `Last-Event-ID` 或 `?last_event_id=`）
        ("GET", p) if p.ends_with("/events") => {
            let Some(id) = session_id(p, "/events") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let ring = {
                let sessions = lock(&state.sessions);
                sessions.get(id).map(|s| Arc::clone(&s.ring))
            };
            let Some(ring) = ring else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let last_id = request
                .headers
                .get("last-event-id")
                .or_else(|| query.get("last_event_id"))
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            sse::serve_sse_stream(stream, ring, last_id)
        }
        // 获取当前会话提交文件的最新修改时间：`GET /api/sessions/{id}/file-mtime`
        ("GET", p) if p.ends_with("/file-mtime") => {
            let Some(id) = session_id(p, "/file-mtime") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let submission_path = {
                let sessions = lock(&state.sessions);
                let Some(session) = sessions.get(id) else {
                    return respond_error(&mut stream, 404, "会话不存在");
                };
                session.submission_path.clone()
            };
            let mtime_ms = submission_path
                .as_deref()
                .and_then(api::submission_mtime_ms);
            respond_json(
                &mut stream,
                200,
                &json!({
                    "mtime_ms": mtime_ms,
                    "path": submission_path.as_deref().map(api::clean_display_path),
                }),
            )
        }
        // 获取会话元数据快照：`GET /api/sessions/{id}`
        ("GET", p) if p.starts_with("/api/sessions/") => {
            let Some(id) = session_id(p, "") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let sessions = lock(&state.sessions);
            let Some(session) = sessions.get(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            respond_json(&mut stream, 200, &json!(session.snapshot()))
        }
        // 提交命令或追问：`POST /api/sessions/{id}/commands`（兼容 `/input`）
        ("POST", p) if p.ends_with("/commands") || p.ends_with("/input") => {
            let suffix = if p.ends_with("/commands") {
                "/commands"
            } else {
                "/input"
            };
            let Some(id) = session_id(p, suffix) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let req: CommandRequest = match serde_json::from_slice(&request.body) {
                Ok(v) => v,
                Err(error) => return respond_error(&mut stream, 400, &error.to_string()),
            };
            if req.input.len() > 32 * 1024 {
                return respond_error(&mut stream, 413, "单次输入不能超过 32 KiB");
            }
            if req.input.contains(['\n', '\r']) {
                return respond_error(&mut stream, 400, "单次输入只能包含一行");
            }
            let sessions = lock(&state.sessions);
            let Some(session) = sessions.get(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            match session.send_command(req.input) {
                Ok(()) => respond_json(&mut stream, 200, &json!({ "ok": true })),
                Err(error) => respond_error(&mut stream, 409, &error.to_string()),
            }
        }
        // 带外取消当前运行中的编译/测试/LLM：`POST /api/sessions/{id}/cancel`（B-02）
        ("POST", p) if p.ends_with("/cancel") => {
            let Some(id) = session_id(p, "/cancel") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let sessions = lock(&state.sessions);
            let Some(session) = sessions.get(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            session.cancel_active_task();
            respond_json(&mut stream, 200, &json!({ "ok": true, "cancelled": true }))
        }
        // 终止并移除会话：`DELETE /api/sessions/{id}`
        ("DELETE", p) if p.starts_with("/api/sessions/") => {
            let Some(id) = session_id(p, "") else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            let mut sessions = lock(&state.sessions);
            let Some(session) = sessions.remove(id) else {
                return respond_error(&mut stream, 404, "会话不存在");
            };
            session.shutdown();
            respond_json(&mut stream, 200, &json!({ "ok": true }))
        }
        _ => respond_error(&mut stream, 404, "接口或页面不存在"),
    }
}

pub fn session_id<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    let value = path.strip_prefix("/api/sessions/")?;
    let value = value.strip_suffix(suffix)?;
    (!value.is_empty() && !value.contains('/')).then_some(value)
}

fn parse_query_params(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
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
    let head = std::str::from_utf8(&bytes[..header_end])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "HTTP 请求头不是 UTF-8"))?;
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "缺少 HTTP 请求行"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let raw_path = parts.next().unwrap_or_default().to_owned();
    if method.is_empty() || raw_path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP 请求行无效",
        ));
    }
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .map(|v| v.parse::<usize>())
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
        raw_path,
        headers,
        body: bytes[header_end..header_end + content_length].to_vec(),
    }))
}

fn respond_json(stream: &mut TcpStream, status: u16, value: &Value) -> io::Result<()> {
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
    respond_with_csp(stream, status, content_type, body, false)
}

fn respond_with_csp(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
    desktop_mode: bool,
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let csp = if desktop_mode {
        "default-src 'self'; style-src 'self'; script-src 'self'; connect-src 'self' ipc: http://ipc.localhost https://ipc.localhost"
    } else {
        "default-src 'self'; style-src 'self'; script-src 'self'; connect-src 'self'"
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {csp}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_routes_extract_only_one_identifier() {
        assert_eq!(session_id("/api/sessions/abc", ""), Some("abc"));
        assert_eq!(
            session_id("/api/sessions/abc/events", "/events"),
            Some("abc")
        );
        assert_eq!(
            session_id("/api/sessions/abc/commands", "/commands"),
            Some("abc")
        );
        assert_eq!(
            session_id("/api/sessions/abc/cancel", "/cancel"),
            Some("abc")
        );
        assert_eq!(session_id("/api/sessions/a/b", ""), None);
    }

    #[test]
    fn query_parser_decodes_utf8_and_spaces() {
        let params = parse_query_params("q=%E6%89%80%E6%9C%89%E6%9D%83+move&language=rust");
        assert_eq!(params.get("q").map(String::as_str), Some("所有权 move"));
        assert_eq!(params.get("language").map(String::as_str), Some("rust"));
    }
}
