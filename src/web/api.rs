//! Web REST 与进程内会话控制 API。
//!
//! 职责：
//! - 直接在进程内运行 [`TutorSession`] 工作线程，通过 [`EventRingBuffer`] 推送 SSE
//! - 带外取消：`POST /api/sessions/{id}/cancel` 直接翻转 [`CancelToken`]，无需等待 stdin 就绪
//! - 会话生命周期清理：自动回收超时/已结束会话，释放内存（B-21）
//! - 配置管理：模型 Profile CRUD（更改 endpoint 主机时拒绝静默继承旧 api_key）、`[toolchain]`/`[budget]`
//! - 环境诊断、学习画像、历史轨迹与回放、本地安全目录浏览、离线知识库状态/同步/检索

use super::security::endpoint_origin_changed;
use super::sse::{EventRingBuffer, RingEventSink};
use crate::agent::progress::CancelToken;
use crate::app::doctor::run_doctor_checks;
use crate::app::events::{InputMode, NoticeLevel, SessionEvent};
use crate::app::session_runner::{
    DEFAULT_COMPILE_MEMORY_MIB, DEFAULT_COMPILE_TIMEOUT_SECS, DEFAULT_MAX_OUTPUT_KIB,
    DEFAULT_PROCESS_LIMIT, DEFAULT_RUN_MEMORY_MIB, DEFAULT_RUN_TIMEOUT_SECS, SessionFlow,
    SessionOptions, TutorSession,
};
use crate::config::effort::EffortMode;
use crate::config::model::{
    BudgetConfig, Config, MODEL_PRESETS, ModelConfig, OutputLimits, ReasoningProtocol,
    ToolchainConfig, normalize_chat_endpoint,
};
use crate::error::{PadaError, Result};
use crate::history::Session;
use crate::kb::{ALL_SOURCES, KbStore, SOURCE_ALL, SOURCE_RUST_OFFICIAL, parse_search_query};
use crate::language::Language;
use crate::memory::{KnowledgeProfile, now_timestamp};
use crate::report::DisclosureMode;
use crate::storage::DataStore;
use crate::tools::process::SandboxMode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_SESSIONS: usize = 32;
const FINISHED_SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const IDLE_SESSION_TTL: Duration = Duration::from_secs(60 * 60);

pub struct ServerState {
    pub data_dir: PathBuf,
    pub working_directory: PathBuf,
    pub csrf_token: String,
    pub bound_addr: std::net::SocketAddr,
    pub allow_remote: bool,
    pub desktop_mode: bool,
    pub next_id: AtomicU64,
    pub sessions: Mutex<HashMap<String, ManagedWebSession>>,
    pub config_operations: Mutex<()>,
    pub kb_sync_running: AtomicBool,
}

enum WorkerCommand {
    Input(String),
    ReloadConfig {
        config_path: Option<PathBuf>,
        profile_name: Option<String>,
        re_diagnose: bool,
    },
    Shutdown,
}

#[derive(Clone, Serialize)]
pub struct WebSessionSummary {
    pub id: String,
    pub running: bool,
    pub awaiting_input: bool,
    pub input_mode: InputMode,
    pub hint_level: u8,
    pub disclosure: DisclosureMode,
    pub effort: EffortMode,
    pub language: Language,
    pub title: String,
    pub model_profile: Option<String>,
    pub exit_code: Option<i32>,
    pub latest_event_id: u64,
}

pub struct ManagedWebSession {
    pub ring: Arc<EventRingBuffer>,
    pub cancel: CancelToken,
    pub submission_path: Option<PathBuf>,
    sender: mpsc::Sender<WorkerCommand>,
    status: Arc<Mutex<WebSessionSummary>>,
    last_activity: Arc<Mutex<Instant>>,
    finished_at: Arc<Mutex<Option<Instant>>>,
}

impl ManagedWebSession {
    pub fn snapshot(&self) -> WebSessionSummary {
        let mut summary = lock(&self.status).clone();
        summary.latest_event_id = self.ring.latest_id();
        summary
    }

    pub fn send_command(&self, input: String) -> Result<()> {
        *lock(&self.last_activity) = Instant::now();
        let mut status = lock(&self.status);
        if !status.running {
            return Err(PadaError::Config("会话已经结束".into()));
        }
        if !status.awaiting_input {
            return Err(PadaError::Config(
                "当前正在执行任务，请等待完成或点击「停止」后再输入".into(),
            ));
        }
        status.awaiting_input = false;
        drop(status);
        self.sender
            .send(WorkerCommand::Input(input))
            .map_err(|_| PadaError::Config("会话工作线程已关闭".into()))
    }

    pub fn cancel_active_task(&self) {
        *lock(&self.last_activity) = Instant::now();
        self.cancel.cancel();
    }

    pub fn reload_config(&self, config_path: Option<PathBuf>, profile_name: Option<String>) {
        let _ = self.sender.send(WorkerCommand::ReloadConfig {
            config_path,
            profile_name,
            re_diagnose: false,
        });
    }

    pub fn shutdown(&self) {
        self.cancel.cancel();
        let _ = self.sender.send(WorkerCommand::Shutdown);
        self.ring.close();
    }
}

/// 启动会话请求体：支持结构化 JSON 字段或兼容旧式 `args` 参数数组。
#[derive(Debug, Deserialize, Default)]
pub struct StartSessionRequest {
    pub problem: Option<PathBuf>,
    pub code: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub language: Option<String>,
    pub entry: Option<PathBuf>,
    pub target: Option<String>,
    pub tests: Option<PathBuf>,
    pub hint: Option<u8>,
    pub show_evidence: Option<bool>,
    pub effort: Option<EffortMode>,
    pub sandbox: Option<SandboxMode>,
    pub sanitize: Option<crate::tools::native::SanitizerMode>,
    pub profile: Option<String>,
    pub budget: Option<usize>,
    pub period_budget: Option<usize>,
    pub native_tests: Option<bool>,
    pub generate_tests: Option<bool>,
    /// 恢复已有自动会话 ID 或序号。
    pub resume: Option<String>,
    /// 兼容旧式 CLI 参数数组（仅支持 `diagnose` / `resume`）。
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Deserialize)]
pub struct CommandRequest {
    pub input: String,
}

#[derive(Deserialize)]
pub struct SaveProfileRequest {
    #[serde(default)]
    pub original_name: Option<String>,
    pub profile_name: String,
    pub endpoint: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    pub model_name: String,
    pub context_length: usize,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub reasoning_protocol: ReasoningProtocol,
    #[serde(default)]
    pub output_limits: OutputLimits,
    pub input_price: f64,
    pub output_price: f64,
    #[serde(default)]
    pub activate: bool,
}

#[derive(Deserialize)]
pub struct ProfileNameRequest {
    pub profile_name: String,
}

#[derive(Deserialize, Default)]
pub struct SaveSettingsRequest {
    pub toolchain: Option<ToolchainConfig>,
    pub budget: Option<BudgetConfig>,
}

#[derive(Deserialize, Default)]
pub struct KbSyncRequest {
    pub source: Option<String>,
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

pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 优雅关闭全部活跃 Web 会话（供嵌入式 Tauri 桌面应用退出时清理子进程与工作线程）。
pub fn shutdown_all_sessions(state: &ServerState) {
    let drained: Vec<ManagedWebSession> = {
        let mut sessions = lock(&state.sessions);
        sessions.drain().map(|(_, s)| s).collect()
    };
    for session in drained {
        session.shutdown();
    }
}

/// 计算单文件或项目源码树的最新修改时间（UNIX 毫秒），用于桌面端/网页端“源码已保存”轻量提醒。
pub fn submission_mtime_ms(path: &Path) -> Option<u64> {
    fn to_ms(meta: &std::fs::Metadata) -> Option<u64> {
        let modified = meta.modified().ok()?;
        let dur = modified.duration_since(UNIX_EPOCH).ok()?;
        u64::try_from(dur.as_millis()).ok()
    }

    fn walk_dir(dir: &Path, depth: usize, max_ms: &mut Option<u64>) {
        if depth > 6 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                if matches!(
                    name.as_ref(),
                    "target" | "build" | "node_modules" | "__pycache__" | "dist"
                ) || name.starts_with("cmake-build-")
                {
                    continue;
                }
                walk_dir(&path, depth + 1, max_ms);
                continue;
            }
            let is_source = matches!(
                name.as_ref(),
                "Cargo.toml" | "CMakeLists.txt" | "pyproject.toml"
            ) || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "py"
                    )
                });
            if is_source
                && let Ok(meta) = entry.metadata()
                && let Some(ms) = to_ms(&meta)
            {
                *max_ms = Some(max_ms.map_or(ms, |prev| prev.max(ms)));
            }
        }
    }

    if path.is_file() {
        return std::fs::metadata(path).ok().and_then(|m| to_ms(&m));
    }
    if path.is_dir() {
        let mut max_ms = None;
        walk_dir(path, 0, &mut max_ms);
        return max_ms;
    }
    None
}

/// 定期清理已结束或长期空闲的会话，防止内存与线程泄漏（B-21）。
pub fn reap_expired_sessions(state: &ServerState) {
    let now = Instant::now();
    let mut sessions = lock(&state.sessions);
    let expired: Vec<String> = sessions
        .iter()
        .filter_map(|(id, session)| {
            let finished = *lock(&session.finished_at);
            let idle = now.saturating_duration_since(*lock(&session.last_activity));
            let should_remove = finished
                .is_some_and(|done| now.saturating_duration_since(done) >= FINISHED_SESSION_TTL)
                || idle >= IDLE_SESSION_TTL;
            should_remove.then(|| id.clone())
        })
        .collect();
    for id in expired {
        if let Some(session) = sessions.remove(&id) {
            session.shutdown();
        }
    }
}

pub fn start_session(
    state: &ServerState,
    request: StartSessionRequest,
) -> Result<WebSessionSummary> {
    reap_expired_sessions(state);
    {
        let sessions = lock(&state.sessions);
        if sessions.len() >= MAX_SESSIONS {
            return Err(PadaError::Config(format!(
                "Web 会话数量已达到上限 {MAX_SESSIONS}；请关闭不再使用的会话"
            )));
        }
    }

    let store = DataStore::new(state.data_dir.clone());
    let options = resolve_session_options(request, &store, &state.working_directory)?;
    let submission_path = options.code.clone().or_else(|| options.project.clone());

    let seq = state.next_id.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("web-{ts}-{seq}");

    let ring = Arc::new(EventRingBuffer::new());
    let cancel = CancelToken::new();
    let (tx, rx) = mpsc::channel::<WorkerCommand>();
    let summary = WebSessionSummary {
        id: id.clone(),
        running: true,
        awaiting_input: false,
        input_mode: InputMode::Tutor,
        hint_level: options.hint,
        disclosure: if options.show_evidence {
            DisclosureMode::FullEvidence
        } else {
            DisclosureMode::Progressive
        },
        effort: options.effort,
        language: Language::Rust,
        title: options
            .problem
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("诊断会话")
            .to_owned(),
        model_profile: options.profile.clone(),
        exit_code: None,
        latest_event_id: 0,
    };
    let status = Arc::new(Mutex::new(summary.clone()));
    let last_activity = Arc::new(Mutex::new(Instant::now()));
    let finished_at = Arc::new(Mutex::new(None));

    let worker_ring = Arc::clone(&ring);
    let worker_cancel = cancel.clone();
    let worker_status = Arc::clone(&status);
    let worker_activity = Arc::clone(&last_activity);
    let worker_finished = Arc::clone(&finished_at);

    std::thread::spawn(move || {
        let status_observer = Arc::clone(&worker_status);
        let activity_observer = Arc::clone(&worker_activity);
        let mut sink = RingEventSink::with_observer(Arc::clone(&worker_ring), move |event| {
            *lock(&activity_observer) = Instant::now();
            let mut st = lock(&status_observer);
            match event {
                SessionEvent::SessionStarted {
                    title,
                    language,
                    hint_level,
                    disclosure,
                    effort,
                    model_profile,
                    ..
                } => {
                    st.title = title.clone();
                    st.language = *language;
                    st.hint_level = *hint_level;
                    st.disclosure = *disclosure;
                    st.effort = *effort;
                    st.model_profile = model_profile.clone();
                }
                SessionEvent::AwaitingInput {
                    mode,
                    hint_level,
                    disclosure,
                    effort,
                    model_profile,
                    language,
                } => {
                    st.awaiting_input = true;
                    st.input_mode = *mode;
                    st.hint_level = *hint_level;
                    st.disclosure = *disclosure;
                    st.effort = *effort;
                    st.model_profile = model_profile.clone();
                    st.language = *language;
                }
                SessionEvent::SessionEnded { exit_code, .. } => {
                    st.running = false;
                    st.awaiting_input = false;
                    st.exit_code = Some(*exit_code);
                }
                _ => {}
            }
        });

        let mut tutor = match TutorSession::start(options, store, worker_cancel, &mut sink) {
            Ok(tutor) => tutor,
            Err(error) => {
                let (level, code) = if matches!(error, PadaError::Cancelled) {
                    (NoticeLevel::Warning, 130)
                } else {
                    (NoticeLevel::Error, 1)
                };
                sink.emit_notice(level, error.to_string());
                sink.emit_ended(error.to_string(), code);
                *lock(&worker_finished) = Some(Instant::now());
                worker_ring.close();
                return;
            }
        };

        while let Ok(cmd) = rx.recv() {
            match cmd {
                WorkerCommand::Input(input) => match tutor.handle_command(&input, &mut sink) {
                    Ok(SessionFlow::Continue) => {}
                    Ok(SessionFlow::NeedConfigWizard) => {
                        sink.emit_notice(
                            NoticeLevel::Info,
                            "请点击顶部「模型配置」按钮管理模型 Profile。".into(),
                        );
                        let mut st = lock(&worker_status);
                        st.awaiting_input = true;
                    }
                    Ok(SessionFlow::Exited) => break,
                    Err(PadaError::Cancelled) => {
                        sink.emit_notice(NoticeLevel::Warning, "■ 已取消当前操作。".into());
                        let mut st = lock(&worker_status);
                        st.awaiting_input = true;
                    }
                    Err(error) => {
                        sink.emit_notice(NoticeLevel::Error, format!("执行失败：{error}"));
                        let mut st = lock(&worker_status);
                        st.awaiting_input = true;
                    }
                },
                WorkerCommand::ReloadConfig {
                    config_path,
                    profile_name,
                    re_diagnose,
                } => {
                    if let Err(error) =
                        tutor.reload_model_config(config_path, profile_name, re_diagnose, &mut sink)
                    {
                        sink.emit_notice(NoticeLevel::Warning, format!("重载配置失败：{error}"));
                    }
                }
                WorkerCommand::Shutdown => {
                    sink.emit_ended("会话已终止".into(), 0);
                    break;
                }
            }
        }
        {
            let mut st = lock(&worker_status);
            st.running = false;
            st.awaiting_input = false;
            if st.exit_code.is_none() {
                st.exit_code = Some(0);
            }
        }
        *lock(&worker_finished) = Some(Instant::now());
        worker_ring.close();
    });

    let managed = ManagedWebSession {
        ring,
        cancel,
        submission_path,
        sender: tx,
        status,
        last_activity,
        finished_at,
    };
    lock(&state.sessions).insert(id, managed);
    Ok(summary)
}

trait SinkHelpers {
    fn emit_notice(&mut self, level: NoticeLevel, message: String);
    fn emit_ended(&mut self, reason: String, exit_code: i32);
}

impl SinkHelpers for RingEventSink {
    fn emit_notice(&mut self, level: NoticeLevel, message: String) {
        use crate::app::events::EventSink;
        self.emit(SessionEvent::Notice { level, message });
    }
    fn emit_ended(&mut self, reason: String, exit_code: i32) {
        use crate::app::events::EventSink;
        self.emit(SessionEvent::SessionEnded { reason, exit_code });
    }
}

fn resolve_session_options(
    req: StartSessionRequest,
    store: &DataStore,
    cwd: &Path,
) -> Result<SessionOptions> {
    if !req.args.is_empty() {
        return parse_legacy_args(&req.args, store, cwd);
    }
    if let Some(resume_ref) = req.resume.as_deref() {
        return build_resume_options(
            store,
            resume_ref,
            req.effort,
            req.show_evidence.unwrap_or(false),
        );
    }
    let problem = req
        .problem
        .ok_or_else(|| PadaError::Config("缺少题目文件路径（problem）".into()))?;
    if req.code.is_none() && req.project.is_none() {
        return Err(PadaError::Config(
            "必须提供源码文件（code）或项目目录（project）".into(),
        ));
    }
    let resolve = |p: PathBuf| if p.is_absolute() { p } else { cwd.join(p) };
    Ok(SessionOptions {
        problem: resolve(problem),
        code: req.code.map(resolve),
        project: req.project.map(resolve),
        language: req.language.unwrap_or_else(|| "auto".into()),
        entry: req.entry,
        target: req.target,
        bin: None,
        cc: None,
        cxx: None,
        python: None,
        c_std: None,
        cpp_std: None,
        sanitize: req.sanitize,
        native_tests: req.native_tests.unwrap_or(false),
        compile_timeout: DEFAULT_COMPILE_TIMEOUT_SECS,
        run_timeout: DEFAULT_RUN_TIMEOUT_SECS,
        sandbox: req.sandbox.unwrap_or(SandboxMode::Auto),
        compile_memory_mib: DEFAULT_COMPILE_MEMORY_MIB,
        run_memory_mib: DEFAULT_RUN_MEMORY_MIB,
        process_limit: DEFAULT_PROCESS_LIMIT,
        max_output_kib: DEFAULT_MAX_OUTPUT_KIB,
        tests: req.tests.map(resolve),
        generate_tests: req.generate_tests.unwrap_or(false),
        hint: req.hint.unwrap_or(1).clamp(1, 5),
        show_evidence: req.show_evidence.unwrap_or(false),
        profile: req.profile,
        budget: req.budget,
        period_budget: req.period_budget,
        effort: req.effort.unwrap_or(EffortMode::Medium),
        report: None,
        history: None,
        save: None,
        config: None,
        memory: None,
        interactive: true,
        stdin_cancel_listener: false,
    })
}

fn build_resume_options(
    store: &DataStore,
    choice: &str,
    effort_override: Option<EffortMode>,
    show_evidence: bool,
) -> Result<SessionOptions> {
    let sessions = store.recent_sessions()?;
    if sessions.is_empty() {
        return Err(PadaError::FileNotFound("还没有可恢复的自动会话".into()));
    }
    let selected = if choice == "last" || choice == "--last" {
        &sessions[0]
    } else {
        choice
            .parse::<usize>()
            .ok()
            .and_then(|idx| idx.checked_sub(1))
            .and_then(|idx| sessions.get(idx))
            .or_else(|| sessions.iter().find(|s| s.session.id == choice))
            .ok_or_else(|| PadaError::FileNotFound(format!("找不到会话：{choice}")))?
    };
    let context = selected
        .session
        .context
        .clone()
        .ok_or_else(|| PadaError::Config("该历史会话缺少启动上下文，无法恢复".into()))?;
    Ok(SessionOptions::from_resume(
        context,
        selected.path.clone(),
        effort_override,
        show_evidence,
        true,
        false,
    ))
}

fn parse_legacy_args(args: &[String], store: &DataStore, cwd: &Path) -> Result<SessionOptions> {
    if args.iter().any(|arg| {
        matches!(arg.as_str(), "web" | "--force-interactive" | "--data-dir")
            || arg.starts_with("--data-dir=")
            || arg.contains('\0')
    }) {
        return Err(PadaError::Config(
            "Web 会话不能覆盖数据目录、内部交互模式或递归启动 Web 服务".into(),
        ));
    }
    let sub = args.first().map(String::as_str).unwrap_or("");
    if sub == "resume" {
        let choice = args
            .iter()
            .skip(1)
            .find(|a| !a.starts_with("--"))
            .map(String::as_str)
            .unwrap_or("last");
        return build_resume_options(store, choice, None, false);
    }
    if sub != "diagnose" {
        return Err(PadaError::Config(format!(
            "Web 会话启动仅支持结构化诊断参数或 diagnose/resume，不支持子命令「{sub}」"
        )));
    }
    let mut req = StartSessionRequest::default();
    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize| -> Result<String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| PadaError::Parse(format!("参数 {flag} 缺少值")))
        };
        match flag {
            "--problem" => req.problem = Some(PathBuf::from(next_val(&mut i)?)),
            "--code" => req.code = Some(PathBuf::from(next_val(&mut i)?)),
            "--project" => req.project = Some(PathBuf::from(next_val(&mut i)?)),
            "--language" => req.language = Some(next_val(&mut i)?),
            "--entry" => req.entry = Some(PathBuf::from(next_val(&mut i)?)),
            "--target" | "--bin" => req.target = Some(next_val(&mut i)?),
            "--tests" | "--test" => req.tests = Some(PathBuf::from(next_val(&mut i)?)),
            "--hint" => {
                req.hint = Some(
                    next_val(&mut i)?
                        .parse()
                        .map_err(|_| PadaError::Parse("无效的 --hint".into()))?,
                );
            }
            "--show-evidence" => req.show_evidence = Some(true),
            "--native-tests" => req.native_tests = Some(true),
            "--generate-tests" => req.generate_tests = Some(true),
            "--sandbox" => {
                req.sandbox = Some(next_val(&mut i)?.parse().map_err(PadaError::Parse)?);
            }
            "--effort" => {
                req.effort = Some(
                    next_val(&mut i)?
                        .parse()
                        .map_err(|_| PadaError::Parse("无效的 --effort".into()))?,
                );
            }
            "--profile" => req.profile = Some(next_val(&mut i)?),
            _ => {}
        }
        i += 1;
    }
    resolve_session_options(req, store, cwd)
}

// ============================================================
// 配置管理（含主机变更保护 API Key、toolchain、budget）
// ============================================================

fn config_path(state: &ServerState) -> PathBuf {
    state.data_dir.join("config.toml")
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

fn config_json(state: &ServerState, config: &Config) -> Value {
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
        "toolchain": config.toolchain,
        "budget": config.budget,
    })
}

pub fn config_snapshot(state: &ServerState) -> Result<Value> {
    let _op = lock(&state.config_operations);
    let config = load_config(state)?;
    Ok(config_json(state, &config))
}

pub fn save_profile(state: &ServerState, request: SaveProfileRequest) -> Result<Value> {
    let _op = lock(&state.config_operations);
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
    let normalized_endpoint = normalize_chat_endpoint(&request.endpoint);

    // B-09 安全保护：修改 endpoint 指向不同主机时，拒绝静默继承原 API Key，防止密钥外泄。
    let api_key = if request.clear_api_key {
        String::new()
    } else if let Some(value) = request.api_key.filter(|value| !value.is_empty()) {
        value
    } else if let Some(prev) = previous {
        if !prev.api_key.is_empty() && endpoint_origin_changed(&prev.endpoint, &normalized_endpoint)
        {
            return Err(PadaError::Config(
                "修改 API Endpoint 指向新主机时不能自动沿用旧 API Key；请重新输入新 Key 或勾选清空 API Key"
                    .into(),
            ));
        }
        prev.api_key.clone()
    } else {
        String::new()
    };

    let model = ModelConfig {
        endpoint: normalized_endpoint,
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
    let path = config_path(state);
    config.save(&path)?;
    notify_sessions_config_changed(state, &path, &config.active_profile);
    Ok(config_json(state, &config))
}

pub fn activate_profile(state: &ServerState, name: &str) -> Result<Value> {
    let _op = lock(&state.config_operations);
    let mut config = load_config(state)?;
    config.switch(validate_profile_name(name)?)?;
    let path = config_path(state);
    config.save(&path)?;
    notify_sessions_config_changed(state, &path, &config.active_profile);
    Ok(config_json(state, &config))
}

pub fn delete_profile(state: &ServerState, name: &str) -> Result<Value> {
    let _op = lock(&state.config_operations);
    let mut config = load_config(state)?;
    config.remove_profile(validate_profile_name(name)?)?;
    let path = config_path(state);
    config.save(&path)?;
    notify_sessions_config_changed(state, &path, &config.active_profile);
    Ok(config_json(state, &config))
}

pub fn save_settings(state: &ServerState, request: SaveSettingsRequest) -> Result<Value> {
    let _op = lock(&state.config_operations);
    let mut config = load_config(state)?;
    if let Some(tc) = request.toolchain {
        config.toolchain = tc;
    }
    if let Some(budget) = request.budget {
        config.budget = budget;
    }
    let path = config_path(state);
    config.save(&path)?;
    notify_sessions_config_changed(state, &path, &config.active_profile);
    Ok(config_json(state, &config))
}

fn notify_sessions_config_changed(state: &ServerState, path: &Path, active: &str) {
    let sessions = lock(&state.sessions);
    let profile = (!active.is_empty()).then(|| active.to_owned());
    for session in sessions.values() {
        session.reload_config(Some(path.to_path_buf()), profile.clone());
    }
}

// ============================================================
// 学习画像、环境检查、历史/回放、目录浏览、知识库
// ============================================================

pub fn learning_progress(state: &ServerState, language_filter: Option<&str>) -> Result<Value> {
    let path = DataStore::new(state.data_dir.clone()).learning_profile_path();
    let profile = if path.is_file() {
        KnowledgeProfile::load(&path)?
    } else {
        KnowledgeProfile::default()
    };
    let lang = language_filter.and_then(Language::from_cli);
    let now = now_timestamp();
    let progress = profile.progress_for_language(lang, now);
    let due = profile.due_for_review(lang, now);
    Ok(json!({
        "points": progress.points,
        "weak_count": progress.weak_count,
        "due_review": due,
    }))
}

pub fn doctor_json(state: &ServerState) -> Value {
    let store = DataStore::new(state.data_dir.clone());
    let report = run_doctor_checks(&store);
    serde_json::to_value(report).unwrap_or_else(|_| json!({}))
}

pub fn history_list(state: &ServerState) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let sessions = store.recent_sessions()?;
    let items: Vec<Value> = sessions
        .iter()
        .enumerate()
        .map(|(index, stored)| {
            json!({
                "index": index + 1,
                "id": stored.session.id,
                "title": stored.session.display_title(),
                "problem": stored.session.problem_path_text(),
                "submission": stored.session.submission_path_text(),
                "language": stored.session.context.as_ref().and_then(|c| c.language.clone()).unwrap_or_else(|| "auto".into()),
                "description": stored.session.description_preview(160),
                "steps": stored.session.step_count(),
                "updated_at": stored.session.updated_at,
                "updated_text": crate::memory::elapsed_text(stored.session.updated_at, now_timestamp()),
                "resumable": stored.session.context.is_some(),
            })
        })
        .collect();
    Ok(json!({ "sessions": items }))
}

pub fn history_detail(state: &ServerState, id: &str, full: bool) -> Result<Value> {
    let session = find_saved_session(state, id)?;
    Ok(json!({
        "id": session.id,
        "title": session.display_title(),
        "problem": session.problem_path_text(),
        "submission": session.submission_path_text(),
        "created_at": session.created_at,
        "updated_at": session.updated_at,
        "trace": session.format_trace(full),
        "steps": session.steps,
    }))
}

pub fn replay_detail(state: &ServerState, id: &str) -> Result<Value> {
    let session = find_saved_session(state, id)?;
    let reports: Vec<&str> = session.replay_reports();
    Ok(json!({
        "id": session.id,
        "title": session.display_title(),
        "reports": reports,
    }))
}

fn find_saved_session(state: &ServerState, id: &str) -> Result<Session> {
    let store = DataStore::new(state.data_dir.clone());
    let sessions = store.recent_sessions()?;
    id.parse::<usize>()
        .ok()
        .and_then(|idx| idx.checked_sub(1))
        .and_then(|idx| sessions.get(idx))
        .or_else(|| sessions.iter().find(|s| s.session.id == id))
        .map(|stored| stored.session.clone())
        .ok_or_else(|| PadaError::FileNotFound(format!("找不到历史会话：{id}")))
}

/// 去除 Windows `canonicalize()` 附带的 `\\?\` 逐字路径前缀，提升跨平台展示与工具链兼容性。
pub fn clean_display_path(path: &Path) -> String {
    let raw = path.display().to_string();
    strip_windows_verbatim_prefix(&raw).to_owned()
}

fn strip_windows_verbatim_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        // 避免返回不合法路径，仅在有 UNC 共享路径时保留原始表示
        let _ = rest;
        raw
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest
    } else {
        raw
    }
}

/// 只读列出本地目录内容，供 Web 路径选择器使用（不读取任何文件内容）。
pub fn list_filesystem(state: &ServerState, requested: Option<&str>) -> Result<Value> {
    let target = match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let p = PathBuf::from(raw);
            if p.is_absolute() {
                p
            } else {
                state.working_directory.join(p)
            }
        }
        None => state.working_directory.clone(),
    };
    let canonical = target
        .canonicalize()
        .map_err(|e| PadaError::FileNotFound(format!("目录不存在或不可访问: {e}")))?;
    if !canonical.is_dir() {
        return Err(PadaError::Config("只能浏览目录路径".into()));
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&canonical)
        .map_err(|e| PadaError::Config(format!("读取目录失败: {e}")))?
        .flatten()
    {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let display_path = clean_display_path(&path);
        if path.is_dir() {
            dirs.push(json!({ "name": name, "path": display_path, "kind": "dir" }));
        } else if path.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            files.push(json!({
                "name": name,
                "path": display_path,
                "kind": "file",
                "ext": ext,
            }));
        }
    }
    dirs.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    files.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let mut entries = dirs;
    entries.extend(files);
    Ok(json!({
        "cwd": clean_display_path(&canonical),
        "parent": canonical.parent().map(clean_display_path),
        "entries": entries,
    }))
}

#[derive(Deserialize)]
pub struct LearnExperimentRequest {
    pub lesson_id: Option<String>,
    pub challenge_id: Option<String>,
    pub choice: Option<usize>,
    pub language: Option<String>,
    pub code: Option<String>,
    #[serde(default)]
    pub stdin: String,
    pub sandbox: Option<SandboxMode>,
}

pub fn learn_topics(language_filter: Option<&str>, query_filter: Option<&str>) -> Value {
    let lang = language_filter.and_then(Language::from_cli);
    let q = query_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());
    let items: Vec<Value> = crate::learn::lessons_for_language(lang)
        .into_iter()
        .filter(|l| {
            let Some(ref needle) = q else {
                return true;
            };
            let kp_name = crate::analysis::hint::knowledge_point_text(&l.knowledge_point);
            l.id.to_ascii_lowercase().contains(needle)
                || l.title.to_ascii_lowercase().contains(needle)
                || l.summary.to_ascii_lowercase().contains(needle)
                || kp_name.to_ascii_lowercase().contains(needle)
                || l.knowledge_point
                    .label()
                    .to_ascii_lowercase()
                    .contains(needle)
                || l.error_codes
                    .iter()
                    .any(|c| c.to_ascii_lowercase().contains(needle))
        })
        .map(|l| {
            json!({
                "id": l.id,
                "language": l.language,
                "knowledge_point": l.knowledge_point.label(),
                "knowledge_point_name": crate::analysis::hint::knowledge_point_text(&l.knowledge_point),
                "title": l.title,
                "summary": l.summary,
                "error_codes": l.error_codes,
                "challenge_count": l.challenges.len(),
            })
        })
        .collect();
    json!({ "topics": items })
}

pub fn learn_path(state: &ServerState, language_filter: Option<&str>) -> Result<Value> {
    let language = language_filter
        .and_then(Language::from_cli)
        .unwrap_or(Language::Rust);
    let store = DataStore::new(state.data_dir.clone());
    let profile_path = store.learning_profile_path();
    let profile = if profile_path.is_file() {
        KnowledgeProfile::load(&profile_path)?
    } else {
        KnowledgeProfile::default()
    };
    let path = crate::learn::build_learning_path_now(language, &profile);
    Ok(serde_json::to_value(path).unwrap_or_else(|_| json!({})))
}

pub fn learn_lesson(
    state: &ServerState,
    topic: &str,
    language_filter: Option<&str>,
) -> Result<Value> {
    let lang = language_filter.and_then(Language::from_cli);
    let lesson = crate::learn::find_lesson(topic, lang)
        .ok_or_else(|| PadaError::FileNotFound(format!("未找到课程：{topic}")))?;
    let kb_dir = DataStore::new(state.data_dir.clone()).kb_dir();
    let detail = crate::learn::LessonDetail {
        knowledge_point_name: crate::analysis::hint::knowledge_point_text(&lesson.knowledge_point),
        references: crate::learn::enrich_lesson_with_kb(lesson, &kb_dir),
        lesson: lesson.clone(),
    };
    Ok(serde_json::to_value(detail).unwrap_or_else(|_| json!({})))
}

pub fn learn_experiment(state: &ServerState, req: LearnExperimentRequest) -> Result<Value> {
    let sandbox = req.sandbox.unwrap_or(SandboxMode::Auto);
    let store = DataStore::new(state.data_dir.clone());
    if let (Some(lesson_id), Some(challenge_id), Some(choice)) = (
        req.lesson_id.as_deref(),
        req.challenge_id.as_deref(),
        req.choice,
    ) {
        let lesson = crate::learn::find_lesson(lesson_id, None)
            .ok_or_else(|| PadaError::FileNotFound(format!("未找到课程：{lesson_id}")))?;
        let challenge = lesson
            .challenges
            .iter()
            .find(|c| c.id == challenge_id)
            .ok_or_else(|| PadaError::FileNotFound(format!("未找到实验：{challenge_id}")))?;
        let outcome = crate::learn::run_predict_experiment(
            lesson,
            challenge,
            choice,
            sandbox,
            Some(&store.learning_profile_path()),
        )?;
        return Ok(serde_json::to_value(outcome).unwrap_or_else(|_| json!({})));
    }
    let language = req
        .language
        .as_deref()
        .and_then(Language::from_cli)
        .ok_or_else(|| PadaError::Config("自由实验必须指定语言（rust/c/cpp/python）".into()))?;
    let code = req
        .code
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| PadaError::Config("实验代码不能为空".into()))?;
    if code.len() > 32 * 1024 {
        return Err(PadaError::Config("实验代码不能超过 32 KiB".into()));
    }
    let outcome = crate::learn::run_free_experiment(language, code, &req.stdin, sandbox)?;
    Ok(serde_json::to_value(outcome).unwrap_or_else(|_| json!({})))
}

#[derive(Deserialize)]
pub struct NotebookNoteRequest {
    pub note: String,
}

#[derive(Deserialize, Default)]
pub struct PracticeStartRequest {
    pub topic: Option<String>,
    pub language: Option<String>,
}

#[derive(Deserialize)]
pub struct PracticeCheckRequest {
    pub drill_id: String,
    pub code: String,
    #[serde(default = "default_hint_used")]
    pub hint_level: u8,
    pub sandbox: Option<SandboxMode>,
}

fn default_hint_used() -> u8 {
    1
}

pub fn notebook_list(
    state: &ServerState,
    language_filter: Option<&str>,
    status_filter: Option<&str>,
    point_filter: Option<&str>,
) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let nb = crate::notebook::NotebookStore::load(&store.notebook_path())?;
    let lang = language_filter.and_then(Language::from_cli);
    let status = status_filter.and_then(|s| match s.to_ascii_lowercase().as_str() {
        "open" => Some(crate::notebook::MistakeStatus::Open),
        "resolved" => Some(crate::notebook::MistakeStatus::Resolved),
        _ => None,
    });
    let entries: Vec<Value> = nb
        .filter(lang, point_filter, status)
        .into_iter()
        .map(|e| {
            let kp_names: Vec<&str> = e
                .knowledge_points
                .iter()
                .map(crate::analysis::hint::knowledge_point_text)
                .collect();
            let kp_keys: Vec<String> = e.knowledge_points.iter().map(|p| p.label()).collect();
            json!({
                "id": e.id,
                "language": e.language,
                "assignment_title": e.assignment_title,
                "error_category": e.error_category,
                "error_code": e.error_code,
                "error_summary": e.error_summary,
                "knowledge_points": kp_names,
                "knowledge_point_keys": kp_keys,
                "before_code": e.before_code,
                "after_code": e.after_code,
                "code_diff": e.code_diff,
                "max_hint_level": e.max_hint_level,
                "status": e.status,
                "personal_note": e.personal_note,
                "occurrences": e.occurrences,
                "updated_at": e.updated_at,
                "updated_text": crate::memory::elapsed_text(e.updated_at, now_timestamp()),
            })
        })
        .collect();
    Ok(json!({
        "stats": nb.stats(),
        "entries": entries,
    }))
}

pub fn notebook_save_note(state: &ServerState, id: &str, note: &str) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let path = store.notebook_path();
    let mut nb = crate::notebook::NotebookStore::load(&path)?;
    let entry_id = nb.set_note(Some(id), note)?.id.clone();
    nb.save(&path)?;
    Ok(json!({ "ok": true, "id": entry_id }))
}

pub fn notebook_export(state: &ServerState, language_filter: Option<&str>) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let nb = crate::notebook::NotebookStore::load(&store.notebook_path())?;
    let lang = language_filter.and_then(Language::from_cli);
    Ok(json!({ "markdown": nb.export_markdown(lang, None) }))
}

pub fn notebook_backfill(state: &ServerState) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let path = store.notebook_path();
    let mut nb = crate::notebook::NotebookStore::load(&path)?;
    let imported = nb.backfill_from_sessions(&store)?;
    nb.save(&path)?;
    Ok(json!({ "imported": imported, "total": nb.entries.len() }))
}

pub fn practice_queue(state: &ServerState, language_filter: Option<&str>) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let lang = language_filter.and_then(Language::from_cli);
    let due = crate::practice::review_queue(&store, lang)?;
    Ok(json!({ "due": due }))
}

pub fn practice_drills(language_filter: Option<&str>) -> Value {
    let lang = language_filter.and_then(Language::from_cli);
    let drills: Vec<Value> = crate::practice::drills_for_language(lang)
        .into_iter()
        .map(|d| {
            json!({
                "id": d.id,
                "language": d.language,
                "knowledge_point": d.knowledge_point.label(),
                "knowledge_point_name": crate::analysis::hint::knowledge_point_text(&d.knowledge_point),
                "title": d.title,
                "difficulty": d.difficulty,
                "prompt": d.prompt,
                "starter_code": d.starter_code,
                "hints": d.hints,
                "test_count": d.test_cases.len(),
            })
        })
        .collect();
    json!({ "drills": drills })
}

pub fn practice_start(state: &ServerState, req: PracticeStartRequest) -> Result<Value> {
    let store = DataStore::new(state.data_dir.clone());
    let lang = req.language.as_deref().and_then(Language::from_cli);
    let profile_path = store.learning_profile_path();
    let profile = if profile_path.is_file() {
        KnowledgeProfile::load(&profile_path)?
    } else {
        KnowledgeProfile::default()
    };
    let drill = crate::practice::pick_recommended_drill(
        &profile,
        lang,
        req.topic.as_deref(),
        now_timestamp(),
    )
    .ok_or_else(|| PadaError::FileNotFound("未找到匹配的离线微练习".into()))?;
    let active = crate::practice::start_practice_workspace(&store, drill)?;
    Ok(json!({
        "active": active,
        "drill": {
            "id": drill.id,
            "language": drill.language,
            "knowledge_point": drill.knowledge_point.label(),
            "knowledge_point_name": crate::analysis::hint::knowledge_point_text(&drill.knowledge_point),
            "title": drill.title,
            "difficulty": drill.difficulty,
            "prompt": drill.prompt,
            "starter_code": drill.starter_code,
            "hints": drill.hints,
            "test_count": drill.test_cases.len(),
        }
    }))
}

pub fn practice_check(state: &ServerState, req: PracticeCheckRequest) -> Result<Value> {
    if req.code.len() > 32 * 1024 {
        return Err(PadaError::Config("提交代码不能超过 32 KiB".into()));
    }
    let store = DataStore::new(state.data_dir.clone());
    let drill = crate::practice::find_drill(&req.drill_id, None)
        .ok_or_else(|| PadaError::FileNotFound(format!("未找到练习题：{}", req.drill_id)))?;
    let result = crate::practice::submit_practice_code(
        &store,
        drill,
        &req.code,
        req.hint_level.clamp(1, 5),
        req.sandbox.unwrap_or(SandboxMode::Auto),
    )?;
    Ok(serde_json::to_value(result).unwrap_or_else(|_| json!({})))
}

pub fn kb_status(state: &ServerState) -> Result<Value> {
    let kb = KbStore::new(DataStore::new(state.data_dir.clone()).kb_dir());
    let status = kb.status()?;
    Ok(json!({
        "synced": status.synced,
        "total_chunks": status.total_chunks,
        "root": status.root.display().to_string(),
        "sources": status.sources,
        "languages": status.languages,
        "syncing": state.kb_sync_running.load(Ordering::Acquire),
    }))
}

pub fn kb_search(
    state: &ServerState,
    raw_query: &str,
    language_filter: Option<&str>,
) -> Result<Value> {
    let kb = KbStore::new(DataStore::new(state.data_dir.clone()).kb_dir());
    let language = match language_filter {
        Some(raw) if !raw.trim().is_empty() => {
            crate::language::resolve_language_arg(raw)?.unwrap_or(Language::Rust)
        }
        _ => Language::Rust,
    };
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return Ok(json!({ "language": language, "hits": [] }));
    }
    let query = parse_search_query(language, trimmed);
    let hits = kb.search(&query)?;
    let items: Vec<Value> = hits
        .into_iter()
        .map(|h| {
            json!({
                "doc_id": h.doc_id,
                "title": h.title,
                "section": h.section,
                "url": h.url,
                "reason": h.reason,
                "source_name": h.source_name,
                "version": h.version,
                "license": h.license,
                "score": h.score,
                "summary": h.summary,
            })
        })
        .collect();
    Ok(json!({ "language": language, "hits": items }))
}

pub fn trigger_kb_sync(state: Arc<ServerState>, source: Option<String>) -> Result<Value> {
    let source = source.unwrap_or_else(|| SOURCE_RUST_OFFICIAL.to_owned());
    let valid = source == SOURCE_ALL || ALL_SOURCES.contains(&source.as_str());
    if !valid {
        return Err(PadaError::Config(format!(
            "未知知识库来源「{source}」；当前支持：{}、{SOURCE_ALL}",
            ALL_SOURCES.join("、")
        )));
    }
    if state
        .kb_sync_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(PadaError::Config("知识库同步已在后台进行中".into()));
    }
    let started_source = source.clone();
    std::thread::spawn(move || {
        let kb = KbStore::new(DataStore::new(state.data_dir.clone()).kb_dir());
        let cancel = AtomicBool::new(false);
        let _ = kb.sync(&source, &mut |_| {}, &cancel);
        state.kb_sync_running.store(false, Ordering::Release);
    });
    Ok(json!({ "started": true, "source": started_source }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_windows_verbatim_prefix_cleans_local_drive_paths_only() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Users\alice\hw\main.c"),
            r"C:\Users\alice\hw\main.c"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\main.c"),
            r"\\?\UNC\server\share\main.c"
        );
        assert_eq!(
            strip_windows_verbatim_prefix("/home/alice/main.rs"),
            "/home/alice/main.rs"
        );
    }
}
