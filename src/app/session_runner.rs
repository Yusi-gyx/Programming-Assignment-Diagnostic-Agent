//! 进程内诊断与导师会话引擎（CLI 与 Web SSE 共享的单一事实来源）。
//!
//! 职责：
//! - 确定性执行编译/语法检查、原生与外部测试、差异分析、二次验证
//! - 管理提示等级、严格逐级隐藏披露模式（默认 Progressive）、知识库延迟检索、
//!   学习画像正负证据更新（含 `/recheck` 解决正反馈）与历史轨迹持久化
//! - 统一处理所有导师模式命令与对话追问，并通过 [`EventSink`] 推送强类型事件
//! - 所有耗时子进程和模型请求均绑定协作式 [`CancelToken`]，支持 Web 端带外取消

use crate::agent::dialogue::{
    DialogueSetup, DialogueStreamRenderer, context_user_message, dialogue_available,
    dialogue_system_prompt_for_language, guard_dialogue_reply_for_language,
    resembles_submission_for_language,
};
use crate::agent::interaction::{
    InteractiveCommand, command_suggestion, help_text, parse_command, reset_hint_for_new_tests,
};
use crate::agent::llm::{ChatMessage, LlmClient, ModelTaskKind};
use crate::agent::model_task::{
    FailedModelCall, ModelTaskOutcome, run_recorded_model_task_with_cancel,
};
use crate::agent::progress::CancelToken;
use crate::agent::solution::{HintStreamEvent, SolutionHintService};
use crate::agent::test_analysis::TestKnowledgeMapper;
use crate::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use crate::analysis::classifier::classify_test_result_for_language;
use crate::analysis::diff::DiagnosisSnapshot;
use crate::analysis::hint::{
    generate_compile_hint, generate_test_result_hint, hint_level_as_number, hint_level_from_number,
    knowledge_point_text, next_hint_level,
};
use crate::config::effort::{EffortMode, EffortPolicy, EffortSignals};
use crate::config::model::{Config, ModelConfig};
use crate::error::{PadaError, Result};
use crate::history::{
    AgentDecision, LlmExchange, Session, SessionContext, SessionStep, StepBuilder, ToolCall,
};
use crate::kb::{KbQuery, KbStore};
use crate::language::Language;
use crate::languages::ToolchainOverrides;
use crate::memory::{KnowledgeProfile, now_timestamp};
use crate::models::{Assignment, HintLevel, KnowledgePoint};
use crate::report::{
    DiagnosticReport, DisclosureMode, KbRecommendation, TestReportEntry, format_test_run_for_level,
};
use crate::storage::DataStore;
use crate::telemetry::{UsageRecord, UsageTracker};
use crate::tools::process::SandboxMode;
use crate::tools::runner::TestCase;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use super::events::{
    EventSink, InputMode, ModelCallSummary, NoticeLevel, SessionEvent, TimingsSnapshot,
    build_report_ready_event_with_inputs, structured_test_run_items,
};

pub const DEFAULT_COMPILE_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_RUN_TIMEOUT_SECS: u64 = 5;
pub const DEFAULT_COMPILE_MEMORY_MIB: u64 = 4_096;
pub const DEFAULT_RUN_MEMORY_MIB: u64 = 256;
pub const DEFAULT_PROCESS_LIMIT: u64 = 64;
pub const DEFAULT_MAX_OUTPUT_KIB: usize = 64;

/// 启动诊断会话的全部选项（CLI `diagnose`/`exec`/`resume` 与 Web `POST /api/sessions` 共用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionOptions {
    pub problem: PathBuf,
    pub code: Option<PathBuf>,
    pub project: Option<PathBuf>,
    #[serde(default = "default_language_arg")]
    pub language: String,
    pub entry: Option<PathBuf>,
    pub target: Option<String>,
    pub bin: Option<String>,
    pub cc: Option<PathBuf>,
    pub cxx: Option<PathBuf>,
    pub python: Option<PathBuf>,
    pub c_std: Option<String>,
    pub cpp_std: Option<String>,
    /// C / C++ 单文件编译运行期 Sanitizer 策略（None 时采用 config.toml 默认值或 Auto）。
    #[serde(default)]
    pub sanitize: Option<crate::tools::native::SanitizerMode>,
    #[serde(default)]
    pub native_tests: bool,
    #[serde(default = "default_compile_timeout")]
    pub compile_timeout: u64,
    #[serde(default = "default_run_timeout")]
    pub run_timeout: u64,
    #[serde(default)]
    pub sandbox: SandboxMode,
    #[serde(default = "default_compile_memory")]
    pub compile_memory_mib: u64,
    #[serde(default = "default_run_memory")]
    pub run_memory_mib: u64,
    #[serde(default = "default_process_limit")]
    pub process_limit: u64,
    #[serde(default = "default_max_output_kib")]
    pub max_output_kib: usize,
    pub tests: Option<PathBuf>,
    #[serde(default)]
    pub generate_tests: bool,
    #[serde(default = "default_hint")]
    pub hint: u8,
    #[serde(default)]
    pub show_evidence: bool,
    pub profile: Option<String>,
    pub budget: Option<usize>,
    pub period_budget: Option<usize>,
    #[serde(default)]
    pub effort: EffortMode,
    pub report: Option<PathBuf>,
    pub history: Option<PathBuf>,
    pub save: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub memory: Option<PathBuf>,
    /// 是否由交互终端驱动（影响取消提示与是否打开标准输入取消监听）。
    #[serde(default)]
    pub interactive: bool,
    /// 是否允许通过 stdin 取消监听（Web SSE 模式下为 false，改用带外 CancelToken）。
    #[serde(default)]
    pub stdin_cancel_listener: bool,
}

fn default_language_arg() -> String {
    "auto".into()
}
fn default_compile_timeout() -> u64 {
    DEFAULT_COMPILE_TIMEOUT_SECS
}
fn default_run_timeout() -> u64 {
    DEFAULT_RUN_TIMEOUT_SECS
}
fn default_compile_memory() -> u64 {
    DEFAULT_COMPILE_MEMORY_MIB
}
fn default_run_memory() -> u64 {
    DEFAULT_RUN_MEMORY_MIB
}
fn default_process_limit() -> u64 {
    DEFAULT_PROCESS_LIMIT
}
fn default_max_output_kib() -> usize {
    DEFAULT_MAX_OUTPUT_KIB
}
fn default_hint() -> u8 {
    1
}

impl SessionOptions {
    /// 从已保存的会话上下文重建恢复选项（默认重置为 Hint 1，且不自动触发生成测试）。
    pub fn from_resume(
        context: SessionContext,
        history_path: PathBuf,
        effort_override: Option<EffortMode>,
        show_evidence: bool,
        interactive: bool,
        stdin_cancel_listener: bool,
    ) -> Self {
        Self {
            problem: context.problem,
            code: context.code,
            project: context.project,
            language: context.language.unwrap_or_else(default_language_arg),
            entry: context.entry,
            target: context.target,
            bin: context.bin,
            cc: context.cc,
            cxx: context.cxx,
            python: context.python,
            c_std: context.c_std,
            cpp_std: context.cpp_std,
            sanitize: None,
            native_tests: context.native_tests.unwrap_or(false),
            compile_timeout: context
                .compile_timeout_secs
                .unwrap_or(DEFAULT_COMPILE_TIMEOUT_SECS),
            run_timeout: context.run_timeout_secs.unwrap_or(DEFAULT_RUN_TIMEOUT_SECS),
            sandbox: context.sandbox,
            compile_memory_mib: context
                .compile_memory_mib
                .unwrap_or(DEFAULT_COMPILE_MEMORY_MIB),
            run_memory_mib: context.run_memory_mib.unwrap_or(DEFAULT_RUN_MEMORY_MIB),
            process_limit: context.process_limit.unwrap_or(DEFAULT_PROCESS_LIMIT),
            max_output_kib: context.max_output_kib.unwrap_or(DEFAULT_MAX_OUTPUT_KIB),
            tests: context.tests,
            generate_tests: false,
            hint: 1,
            show_evidence: show_evidence || context.show_evidence,
            profile: context.profile,
            budget: context.budget,
            period_budget: context.period_budget,
            effort: effort_override.unwrap_or(context.effort),
            report: None,
            history: Some(history_path),
            save: None,
            config: context.config,
            memory: context.memory,
            interactive,
            stdin_cancel_listener,
        }
    }
}

/// 命令执行后的会话流程控制。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionFlow {
    Continue,
    /// CLI 收到 `/config` 或 `/model` 时，由终端运行交互式向导后再调用 `reload_model_config`。
    NeedConfigWizard,
    /// 用户请求 `/exit` 或会话终止。
    Exited,
}

/// 进程内导师会话状态机。
pub struct TutorSession {
    options: SessionOptions,
    store: DataStore,
    engine: DiagnosticEngine,
    assignment: Assignment,
    session: Session,
    tracker: UsageTracker,
    usage_history_path: PathBuf,
    knowledge: KnowledgeProfile,
    memory_path: PathBuf,
    model_config: Option<(String, ModelConfig)>,
    requested_effort: EffortMode,
    effective_policy: EffortPolicy,
    level: HintLevel,
    disclosure: DisclosureMode,
    tests: Vec<TestCase>,
    source_context: String,
    report: DiagnosticReport,
    solution_hints: SolutionHintService,
    test_mapper: TestKnowledgeMapper,
    previous_snapshot: Option<DiagnosisSnapshot>,
    previous_failing_points: HashSet<KnowledgePoint>,
    max_hint_reached: u8,
    in_dialogue: bool,
    dialogue_history: Vec<ChatMessage>,
    kb_unsynced_notified: bool,
    persistence_announced: bool,
    input_ms: u64,
    cancel: CancelToken,
}

impl TutorSession {
    /// 初始化并执行首轮诊断。
    pub fn start(
        mut options: SessionOptions,
        store: DataStore,
        cancel: CancelToken,
        sink: &mut dyn EventSink,
    ) -> Result<Self> {
        let reading_started = Instant::now();
        options.problem = absolute_path(&options.problem)?;
        if let Some(path) = &options.code {
            options.code = Some(absolute_path(path)?);
        }
        if let Some(path) = &options.project {
            options.project = Some(absolute_path(path)?);
        }
        if let Some(path) = &options.tests {
            options.tests = Some(absolute_path(path)?);
        }
        if let Some(path) = &options.config {
            options.config = Some(absolute_path(path)?);
        }
        if let Some(path) = &options.memory {
            options.memory = Some(absolute_path(path)?);
        }
        options.config = store.resolve_config_path(options.config.as_deref());

        let assignment = read_assignment(&options.problem)?;
        let level = hint_level_from_number(options.hint)
            .ok_or_else(|| PadaError::Parse("hint 必须在 1-5 之间".into()))?;
        let disclosure = if options.show_evidence {
            DisclosureMode::FullEvidence
        } else {
            DisclosureMode::Progressive
        };
        let requested_effort = options.effort;
        let effective_policy = requested_effort.initial_policy();

        // 读取配置文件（包括模型 profile、[toolchain] 与 [budget] 默认值）。
        let loaded_config = match options.config.as_deref() {
            Some(path) if path.is_file() => Some(Config::load(path)?),
            Some(path) => {
                return Err(PadaError::Config(format!(
                    "找不到配置文件: {}",
                    path.display()
                )));
            }
            None => None,
        };
        if let Some(cfg) = loaded_config.as_ref() {
            if options.cc.is_none() {
                options.cc = cfg.toolchain.cc.clone();
            }
            if options.cxx.is_none() {
                options.cxx = cfg.toolchain.cxx.clone();
            }
            if options.python.is_none() {
                options.python = cfg.toolchain.python.clone();
            }
            if options.c_std.is_none() {
                options.c_std = cfg.toolchain.c_std.clone();
            }
            if options.cpp_std.is_none() {
                options.cpp_std = cfg.toolchain.cpp_std.clone();
            }
            if options.sanitize.is_none() {
                options.sanitize = cfg.toolchain.sanitize;
            }
        }
        let model_config =
            resolve_active_profile(loaded_config.as_ref(), options.profile.as_deref())?;

        let memory_path = options
            .memory
            .clone()
            .unwrap_or_else(|| store.learning_profile_path());
        let knowledge = if memory_path.is_file() {
            KnowledgeProfile::load(&memory_path)?
        } else {
            KnowledgeProfile::default()
        };

        let mut tests = match &options.tests {
            Some(path) => load_tests(path)?,
            None => Vec::new(),
        };

        let mut session = match &options.history {
            Some(path) => {
                let loaded = Session::load(path)?;
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "已加载历史会话：{}（题目：{}）",
                        loaded.display_title(),
                        loaded.problem_path_text()
                    ),
                });
                loaded
            }
            None => Session::new(&assignment.title),
        };
        session.set_context(SessionContext {
            problem: options.problem.clone(),
            code: options.code.clone(),
            project: options.project.clone(),
            language: Some(options.language.clone()),
            entry: options.entry.clone(),
            target: options.target.clone(),
            bin: options.bin.clone(),
            cc: options.cc.clone(),
            cxx: options.cxx.clone(),
            python: options.python.clone(),
            c_std: options.c_std.clone(),
            cpp_std: options.cpp_std.clone(),
            native_tests: Some(options.native_tests),
            compile_timeout_secs: Some(options.compile_timeout),
            run_timeout_secs: Some(options.run_timeout),
            sandbox: options.sandbox,
            compile_memory_mib: Some(options.compile_memory_mib),
            run_memory_mib: Some(options.run_memory_mib),
            process_limit: Some(options.process_limit),
            max_output_kib: Some(options.max_output_kib),
            tests: options.tests.clone(),
            config: options.config.clone(),
            profile: options.profile.clone(),
            memory: options.memory.clone(),
            hint: options.hint,
            budget: options.budget,
            period_budget: options.period_budget,
            generate_tests: options.generate_tests,
            effort: requested_effort,
            show_evidence: options.show_evidence,
        });
        session.add_step(
            StepBuilder::new(session.step_count())
                .user_input(&assignment.description)
                .decision(AgentDecision::new("reading_input", "读取题目与提交路径"))
                .build(),
        );

        let usage_history_path = store.usage_history_path();
        let mut tracker = if usage_history_path.is_file() {
            UsageTracker::load_history(&usage_history_path)?
        } else {
            UsageTracker::new()
        };
        if let Some(budget) = options.budget {
            tracker.set_session_budget(budget);
        }
        if let Some(period_budget) = options.period_budget {
            tracker.set_period_budget(period_budget);
        }
        if let Some(cfg) = loaded_config.as_ref() {
            tracker.apply_budget_config(&cfg.budget);
        }

        let explicit_language = crate::language::resolve_language_arg(&options.language)?;
        let target = SubmissionTarget::detect(
            options.code.as_deref(),
            options.project.as_deref(),
            explicit_language,
            options.entry.as_deref(),
            options.target.as_deref().or(options.bin.as_deref()),
        )?;
        let engine = DiagnosticEngine::new(DiagnosisRequest {
            target: target.clone(),
            limits: ExecutionLimits {
                sandbox: options.sandbox,
                compile_timeout_secs: options.compile_timeout,
                run_timeout_secs: options.run_timeout,
                compile_memory_bytes: Some(options.compile_memory_mib * 1024 * 1024),
                run_memory_bytes: Some(options.run_memory_mib * 1024 * 1024),
                process_limit: Some(options.process_limit),
                max_output_bytes: options.max_output_kib * 1024,
            },
            toolchain: ToolchainOverrides {
                cc: options.cc.clone(),
                cxx: options.cxx.clone(),
                python: options.python.clone(),
                c_std: options.c_std.clone(),
                cpp_std: options.cpp_std.clone(),
                sanitize: options
                    .sanitize
                    .unwrap_or(crate::tools::native::SanitizerMode::Auto),
                run_pytest: options.native_tests,
            },
        })
        .with_interactive(options.stdin_cancel_listener)
        .with_cancel(cancel.clone());

        let language = engine.language();
        let submission_path = match &target {
            SubmissionTarget::SingleFile { path, .. } => path.display().to_string(),
            SubmissionTarget::CargoProject { root, .. }
            | SubmissionTarget::CMakeProject { root, .. }
            | SubmissionTarget::PythonProject { root, .. } => root.display().to_string(),
        };
        sink.emit(SessionEvent::SessionStarted {
            session_id: session.id.clone(),
            title: assignment.title.clone(),
            language,
            hint_level: hint_level_as_number(level),
            disclosure,
            effort: requested_effort,
            model_profile: model_config.as_ref().map(|(name, _)| name.clone()),
            problem_path: options.problem.display().to_string(),
            submission_path,
            tests_path: options.tests.as_ref().map(|p| p.display().to_string()),
            sandbox: Some(options.sandbox.to_string()),
            native_tests: options.native_tests,
        });

        let solution_hints = SolutionHintService::with_effort(
            model_config.as_ref().map(|(_, config)| config.clone()),
            effective_policy,
        )
        .with_language(language)
        .with_cancel(cancel.clone());
        let test_mapper = TestKnowledgeMapper::with_effort(
            model_config.as_ref().map(|(_, config)| config.clone()),
            effective_policy,
        )
        .with_language(language)
        .with_interactive(options.stdin_cancel_listener)
        .with_cancel(cancel.clone());

        store.save_auto_session(&session)?;
        let input_ms = reading_started.elapsed().as_millis() as u64;

        // 可选：首轮前生成边界测试。
        if options.generate_tests {
            let (_, config) = model_config.as_ref().ok_or_else(|| {
                PadaError::Config("--generate-tests 需要模型配置；请先运行 `pada config`".into())
            })?;
            if !tracker.check_budget() {
                return Err(PadaError::Llm("Token 预算已用尽，未生成测试".into()));
            }
            sink.emit(SessionEvent::StageProgress {
                stage: 0,
                total: 3,
                label: "生成边界测试".into(),
                detail: format!("调用模型为 {} 题目生成额外边界输入", language),
            });
            let profile_summary = knowledge.prompt_summary_for(language, now_timestamp());
            let messages = crate::tools::test_gen::build_prompt_with_profile_for_language(
                &assignment,
                &profile_summary,
                language,
            );
            let outcome = run_recorded_model_task_with_cancel(
                Arc::new(LlmClient::with_effort(config.clone(), effective_policy)),
                &messages,
                options.stdin_cancel_listener,
                Some(cancel.clone()),
                ModelTaskKind::TestGeneration,
                &mut session,
                |_| {},
            );
            store.save_auto_session(&session)?;
            let response = match outcome {
                ModelTaskOutcome::Completed(result) => result?,
                ModelTaskOutcome::Cancelled => return Err(PadaError::Cancelled),
            };
            let usage = UsageRecord::from_response(&response, config);
            tracker.record(&response, config);
            session.record_usage(usage.clone());
            tracker.persist(&usage_history_path)?;
            session.add_step(
                StepBuilder::new(session.step_count())
                    .llm_exchange(LlmExchange {
                        messages,
                        response: response.clone(),
                        usage: Some(usage),
                    })
                    .decision(AgentDecision::new(
                        "test_case_generation",
                        "生成边界测试并记录模型耗时与用量",
                    ))
                    .build(),
            );
            store.save_auto_session(&session)?;
            response.ensure_complete()?;
            tests.extend(crate::tools::test_gen::parse_test_cases(&response.content)?);
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Success,
                message: format!("已生成 {} 个边界测试。", tests.len()),
            });
        }

        sink.emit(SessionEvent::Notice {
            level: NoticeLevel::Info,
            message: format!(
                "诊断语言：{} · 执行保护：sandbox={}，编译内存={} MiB，运行内存={} MiB，进程≤{}，单流输出≤{} KiB",
                language,
                options.sandbox,
                options.compile_memory_mib,
                options.run_memory_mib,
                options.process_limit,
                options.max_output_kib
            ),
        });

        let mut runner = Self {
            options,
            store,
            engine,
            assignment,
            session,
            tracker,
            usage_history_path,
            knowledge,
            memory_path,
            model_config,
            requested_effort,
            effective_policy,
            level,
            disclosure,
            tests,
            source_context: String::new(),
            report: DiagnosticReport::new()
                .with_disclosure(disclosure)
                .with_language(language),
            solution_hints,
            test_mapper,
            previous_snapshot: None,
            previous_failing_points: HashSet::new(),
            max_hint_reached: hint_level_as_number(level),
            in_dialogue: false,
            dialogue_history: Vec::new(),
            kb_unsynced_notified: false,
            persistence_announced: false,
            input_ms,
            cancel,
        };
        runner.run_diagnosis_round(false, sink)?;
        if runner.options.interactive {
            runner.emit_awaiting_input(sink);
        } else {
            sink.emit(SessionEvent::SessionEnded {
                reason: "单次诊断完成".into(),
                exit_code: 0,
            });
        }
        Ok(runner)
    }

    pub fn session_id(&self) -> &str {
        &self.session.id
    }

    pub fn language(&self) -> Language {
        self.engine.language()
    }

    pub fn hint_level(&self) -> HintLevel {
        self.level
    }

    pub fn disclosure(&self) -> DisclosureMode {
        self.disclosure
    }

    pub fn effort(&self) -> EffortMode {
        self.requested_effort
    }

    pub fn in_dialogue(&self) -> bool {
        self.in_dialogue
    }

    pub fn active_profile_name(&self) -> Option<&str> {
        self.model_config.as_ref().map(|(name, _)| name.as_str())
    }

    pub fn config_path(&self) -> Option<&Path> {
        self.options.config.as_deref()
    }

    pub fn report(&self) -> &DiagnosticReport {
        &self.report
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// 导出报告到指定路径（供 `--report` 使用）。
    pub fn save_report_if_requested(&self) -> Result<Option<PathBuf>> {
        let Some(name) = self.options.report.as_deref() else {
            return Ok(None);
        };
        let saved = self.store.save_report(name, &self.report.to_markdown())?;
        Ok(Some(saved))
    }

    /// 运行完整一轮确定性诊断（编译 → 测试 → 差异/正反馈 → 二次验证 → KB 推荐 → 模型提示增强）。
    pub fn run_diagnosis_round(
        &mut self,
        compare_with_previous: bool,
        sink: &mut dyn EventSink,
    ) -> Result<()> {
        self.cancel.reset();
        let llm_step_start = self.session.step_count();
        self.source_context = self.engine.source_context()?;
        let discovery_policy = self.requested_effort.initial_policy();
        let submission_key = stable_evidence_key(&self.source_context);
        let test_suite_key = stable_evidence_key(
            &serde_json::to_string(&self.tests)
                .map_err(|error| PadaError::Parse(error.to_string()))?,
        );

        sink.emit(SessionEvent::StageProgress {
            stage: 1,
            total: 3,
            label: "编译检查".into(),
            detail: format!("正在使用 {} 工具链检查提交", self.engine.language()),
        });
        let compile_started = Instant::now();
        let compiled = self.engine.compile(!self.tests.is_empty())?;
        let compile_ms = compile_started.elapsed().as_millis() as u64;
        let output = &compiled.output;

        self.session.add_step(
            StepBuilder::new(self.session.step_count())
                .tool_call(ToolCall::new(
                    format!("{}_check", self.engine.language().label().to_lowercase()),
                    serde_json::json!({
                        "language": self.engine.language().label(),
                        "target": self.options.code.as_ref().or(self.options.project.as_ref()),
                        "bin": self.options.bin,
                        "timeout_secs": self.options.compile_timeout,
                        "build_binary": !self.tests.is_empty(),
                    })
                    .to_string(),
                    format!("success={}, elapsed_ms={compile_ms}", output.success),
                ))
                .build(),
        );

        sink.emit(SessionEvent::StageProgress {
            stage: 2,
            total: 3,
            label: "分析错误与测试".into(),
            detail: "正在收集编译器与测试确定性证据".into(),
        });
        let analysis_started = Instant::now();
        let compile_analysis = self.engine.analyze_compile(output)?;
        let timestamp = now_timestamp();
        let mut current_failing_points: HashSet<KnowledgePoint> = HashSet::new();
        for point in compile_analysis
            .classified
            .iter()
            .flat_map(|d| d.knowledge_points.iter())
            .copied()
        {
            current_failing_points.insert(point);
            self.knowledge.record_diagnostic_once(
                point,
                false,
                format!("{submission_key}:{point:?}:failed"),
                timestamp,
            );
        }

        let mut report = self
            .engine
            .build_compile_report(&compile_analysis, self.level)
            .with_disclosure(self.disclosure);

        let mut test_results = None;
        if output.success
            && (!self.tests.is_empty() || self.options.project.is_some())
            && !discovery_policy.run_tests
        {
            let msg = if self.options.project.is_some() {
                format!(
                    "思考模式 {} 已跳过 {} 项目原生测试和 {} 个外部测试；使用 effort medium 或更高模式可执行测试。",
                    self.requested_effort,
                    self.engine.language(),
                    self.tests.len()
                )
            } else {
                format!(
                    "思考模式 {} 已跳过 {} 个测试；使用 effort medium 或更高模式可执行测试。",
                    self.requested_effort,
                    self.tests.len()
                )
            };
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Info,
                message: msg,
            });
        } else if output.success
            && discovery_policy.run_tests
            && (!self.tests.is_empty() || self.options.project.is_some())
        {
            if self.options.project.is_some() {
                sink.emit(SessionEvent::StageProgress {
                    stage: 2,
                    total: 3,
                    label: "运行原生测试".into(),
                    detail: format!("正在运行 {} 项目原生测试…", self.engine.language()),
                });
            }
            let execution =
                self.engine
                    .run_tests(&compiled, &self.tests, |current, total, test| {
                        sink.emit(SessionEvent::StageProgress {
                            stage: 2,
                            total: 3,
                            label: "运行外部测试".into(),
                            detail: format!("正在运行外部测试 {current}/{total}：{}", test.name),
                        });
                    })?;
            if self.options.project.is_some() {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "{} 项目原生测试完成：{}/{} 通过。",
                        self.engine.language(),
                        execution.native_passed,
                        execution.native_total
                    ),
                });
            }
            let results = execution.results;
            self.session.add_step(
                StepBuilder::new(self.session.step_count())
                    .tool_call(ToolCall::new(
                        "test_suite",
                        serde_json::json!({
                            "project": self.options.project,
                            "native_total": execution.native_total,
                            "external_cases": self.tests,
                            "run_timeout_secs": self.options.run_timeout,
                        })
                        .to_string(),
                        serde_json::to_string(&results)
                            .map_err(|error| PadaError::Parse(error.to_string()))?,
                    ))
                    .decision(AgentDecision::new(
                        "testing",
                        "运行项目原生测试和/或外部 stdin/stdout 用例并保存逐项结果",
                    ))
                    .build(),
            );
            let passed = results.iter().filter(|r| r.passed).count();
            report.set_test_run(results.len(), passed);
            let formatted = format_test_run_for_level(&results, self.level, self.disclosure, false);
            let items = structured_test_run_items(&results, self.level, self.disclosure);
            sink.emit(SessionEvent::TestRunSummary {
                total: results.len(),
                passed,
                disclosure: self.disclosure,
                hint_level: hint_level_as_number(self.level),
                cases: items,
                formatted,
            });
            test_results = Some(results);
        }

        let failed_tests = test_results
            .as_ref()
            .map(|results| results.iter().filter(|r| !r.passed).count())
            .unwrap_or(0);
        let has_runtime_error = test_results
            .as_ref()
            .is_some_and(|results| results.iter().any(|r| r.runtime_error.is_some()));
        let resolved_policy = self.requested_effort.resolve(EffortSignals {
            error_count: compile_analysis.diagnostics.len(),
            file_count: crate::agent::context::source_file_count(&self.source_context),
            failed_tests,
            has_runtime_error,
            source_bytes: self.source_context.len(),
        });
        if self.requested_effort == EffortMode::Auto || resolved_policy != self.effective_policy {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Info,
                message: format!(
                    "思考策略：请求 {} → 实际 {}",
                    self.requested_effort, resolved_policy.mode
                ),
            });
        }
        self.effective_policy = resolved_policy;
        self.rebuild_model_services();

        if let Some(results) = &test_results {
            let failures: Vec<_> = results.iter().filter(|r| !r.passed).cloned().collect();
            let language = self.engine.language();
            let mapped = if matches!(
                self.level,
                HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
            ) {
                match self.test_mapper.map_failures(
                    &self.assignment,
                    &self.source_context,
                    &failures,
                    &mut self.tracker,
                    &mut self.session,
                ) {
                    Ok(mapped) => mapped,
                    Err(PadaError::Cancelled) => return Err(PadaError::Cancelled),
                    Err(error) => {
                        sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Warning,
                            message: format!("测试知识点映射失败，将保留基础分类: {error}"),
                        });
                        failures
                            .iter()
                            .map(|r| classify_test_result_for_language(r, language))
                            .collect()
                    }
                }
            } else {
                failures
                    .iter()
                    .map(|r| classify_test_result_for_language(r, language))
                    .collect()
            };
            let mut mapped_points = HashSet::new();
            for (result, classified) in failures.into_iter().zip(mapped) {
                let hint = generate_test_result_hint(&result, &classified, self.level);
                mapped_points.extend(classified.knowledge_points.iter().copied());
                report.add_test(TestReportEntry {
                    result,
                    classified,
                    hint,
                    references: Vec::new(),
                });
            }
            for point in mapped_points {
                current_failing_points.insert(point);
                self.knowledge.record_diagnostic_once(
                    point,
                    false,
                    format!("{submission_key}:{test_suite_key}:test:{point:?}:failed"),
                    timestamp,
                );
            }
        }

        // 前后轮差异与 `/recheck` 解决正反馈（B-20）。
        let snapshot = DiagnosisSnapshot::capture(&report, test_results.as_deref());
        if compare_with_previous && let Some(previous) = self.previous_snapshot.as_ref() {
            let changes = previous.compare(&snapshot);
            if !changes.resolved.is_empty() || !changes.tests_improved.is_empty() {
                for resolved_point in self
                    .previous_failing_points
                    .difference(&current_failing_points)
                {
                    self.knowledge.record_resolved(
                        *resolved_point,
                        self.max_hint_reached,
                        timestamp,
                    );
                }
            }
            self.session.add_step(
                StepBuilder::new(self.session.step_count())
                    .tool_call(ToolCall::new(
                        "diagnostic_diff",
                        "previous_round -> current_round",
                        changes.to_text(),
                    ))
                    .decision(AgentDecision::new(
                        "recheck_diff",
                        "使用错误码、消息、文件和测试名称比较前后两轮确定性证据",
                    ))
                    .build(),
            );
            report.set_changes(changes);
        }
        self.previous_snapshot = Some(snapshot);
        self.previous_failing_points = current_failing_points;

        // Rust 官方知识库推荐（Level 3+，覆盖编译错误与测试失败）。
        self.populate_kb_references(&mut report, self.level, sink)?;

        let analysis_ms = analysis_started.elapsed().as_millis() as u64;
        let verification_started = Instant::now();
        let verification = self.engine.verify(
            &self.tests,
            output,
            test_results.as_deref(),
            self.effective_policy,
            |pass, total| {
                sink.emit(SessionEvent::StageProgress {
                    stage: 2,
                    total: 3,
                    label: "二次验证".into(),
                    detail: format!("正在进行二次验证 {pass}/{total}…"),
                });
            },
        )?;
        for outcome in verification {
            let consistent = outcome.compile_consistent && outcome.tests_consistent;
            self.session.add_step(
                StepBuilder::new(self.session.step_count())
                    .tool_call(ToolCall::new(
                        "secondary_verification",
                        format!(
                            "effort={}, pass={}",
                            self.effective_policy.mode, outcome.pass
                        ),
                        format!(
                            "compile_consistent={}, tests_consistent={}",
                            outcome.compile_consistent, outcome.tests_consistent
                        ),
                    ))
                    .decision(AgentDecision::new(
                        "verification",
                        if consistent {
                            "重复编译与测试结果一致"
                        } else {
                            "重复执行结果不一致，提示用户检查非确定性行为"
                        },
                    ))
                    .build(),
            );
            if !consistent {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message: "⚠ 二次验证结果不一致；程序可能依赖时间、随机数或外部状态。".into(),
                });
            }
        }
        let verification_ms = verification_started.elapsed().as_millis() as u64;

        sink.emit(SessionEvent::StageProgress {
            stage: 3,
            total: 3,
            label: "生成诊断报告".into(),
            detail: "正在整理最终输出".into(),
        });

        let report_started = Instant::now();
        let streamed = self.solution_hints.enrich_with_events(
            &mut report,
            &self.assignment,
            &self.source_context,
            &self.knowledge,
            &mut self.tracker,
            &mut self.session,
            self.options.stdin_cancel_listener,
            &mut |ev| match ev {
                HintStreamEvent::Start {
                    entry_kind,
                    index,
                    prefix,
                } => sink.emit(SessionEvent::HintStreamStart {
                    entry_kind: entry_kind.to_owned(),
                    index,
                    prefix,
                }),
                HintStreamEvent::Delta {
                    entry_kind,
                    index,
                    chunk,
                } => sink.emit(SessionEvent::HintStreamDelta {
                    entry_kind: entry_kind.to_owned(),
                    index,
                    chunk,
                }),
                HintStreamEvent::End {
                    entry_kind,
                    index,
                    references,
                } => sink.emit(SessionEvent::HintStreamEnd {
                    entry_kind: entry_kind.to_owned(),
                    index,
                    references,
                }),
                HintStreamEvent::Status(message) => sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message,
                }),
            },
        );
        let report_ms = report_started.elapsed().as_millis() as u64;

        self.report = report;
        // 自动同步到个人错题本：有新错误则收录，/recheck 解决则记录修复后代码与 Diff。
        self.sync_notebook(compare_with_previous);
        if let Some(saved) = self.save_report_if_requested()? {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Success,
                message: format!("Markdown 报告已保存：{}", saved.display()),
            });
        }

        sink.emit(build_report_ready_event_with_inputs(
            &self.report,
            self.level,
            streamed.compile,
            streamed.tests,
            &self.tests,
        ));

        self.session.add_step(
            StepBuilder::new(self.session.step_count())
                .tool_call(ToolCall::new(
                    "diagnostic_report",
                    format!("hint={}", hint_level_as_number(self.level)),
                    self.report.to_full_text(),
                ))
                .decision(AgentDecision::new(
                    "reporting",
                    format!(
                        "使用 {} 思考策略生成 Level {} 提示，共 {} 个问题",
                        self.effective_policy.mode,
                        hint_level_as_number(self.level),
                        self.report.compile_entries.len() + self.report.test_entries.len()
                    ),
                ))
                .build(),
        );

        self.persist_state(sink)?;
        self.emit_stats(
            Some(TimingsSnapshot {
                input_ms: self.input_ms,
                compile_ms,
                analysis_ms,
                verification_ms,
                report_ms,
            }),
            llm_step_start,
            sink,
        );
        Ok(())
    }

    /// 处理一条用户输入（导师命令、自然语言追问、或在对话模式中的连续追问）。
    pub fn handle_command(
        &mut self,
        raw_input: &str,
        sink: &mut dyn EventSink,
    ) -> Result<SessionFlow> {
        self.cancel.reset();
        let trimmed = raw_input.trim();

        // 若已在对话模式，先按对话规则解析（退出命令返回导师模式，Slash 命令给出引导，其余继续追问）。
        if self.in_dialogue {
            return self.handle_dialogue_turn(trimmed, sink);
        }

        let command = parse_command(trimmed);
        if !trimmed.is_empty() {
            self.session.add_step(
                StepBuilder::new(self.session.step_count())
                    .user_input(trimmed)
                    .decision(AgentDecision::new(
                        "interaction",
                        format!("解析用户输入为命令：{command:?}"),
                    ))
                    .build(),
            );
        }

        let flow = match command {
            InteractiveCommand::Next => {
                if let Some(next) = next_hint_level(self.level) {
                    self.set_level_and_render(next, sink)?;
                } else {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Info,
                        message: "已经是最高提示等级（Level 5）。".into(),
                    });
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Hint(Some(n)) => match hint_level_from_number(n) {
                Some(next) => {
                    self.set_level_and_render(next, sink)?;
                    SessionFlow::Continue
                }
                None => {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Warning,
                        message: "提示等级必须是 1 到 5。".into(),
                    });
                    SessionFlow::Continue
                }
            },
            InteractiveCommand::Hint(None) => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!("当前提示等级: {}", hint_level_as_number(self.level)),
                });
                SessionFlow::Continue
            }
            InteractiveCommand::HintInvalid(raw) => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message: format!("无效提示等级「{raw}」，请输入 1 到 5 之间的数字。"),
                });
                SessionFlow::Continue
            }
            InteractiveCommand::Evidence(explicit) => {
                let next = match explicit {
                    Some(true) => DisclosureMode::FullEvidence,
                    Some(false) => DisclosureMode::Progressive,
                    None => match self.disclosure {
                        DisclosureMode::Progressive => DisclosureMode::FullEvidence,
                        DisclosureMode::FullEvidence => DisclosureMode::Progressive,
                    },
                };
                self.disclosure = next;
                self.report.set_disclosure(next);
                if let Some(ctx) = &mut self.session.context {
                    ctx.show_evidence = next == DisclosureMode::FullEvidence;
                }
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "已切换证据显示模式：{}",
                        match next {
                            DisclosureMode::Progressive => "逐级隐藏（默认）",
                            DisclosureMode::FullEvidence => "完整证据",
                        }
                    ),
                });
                self.render_current_level(sink)?;
                SessionFlow::Continue
            }
            InteractiveCommand::Show => {
                self.render_current_level(sink)?;
                SessionFlow::Continue
            }
            InteractiveCommand::Recheck => {
                self.run_diagnosis_round(true, sink)?;
                SessionFlow::Continue
            }
            InteractiveCommand::Usage => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: self.tracker.summary(),
                });
                SessionFlow::Continue
            }
            InteractiveCommand::Status => {
                let model_desc = self
                    .model_config
                    .as_ref()
                    .map(|(name, cfg)| format!("{name} ({})", cfg.model_name))
                    .unwrap_or_else(|| "未配置".into());
                let evidence_desc = match self.disclosure {
                    DisclosureMode::Progressive => "逐级隐藏",
                    DisclosureMode::FullEvidence => "完整证据",
                };
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "会话      {}\n题目      {}\n语言      {}\n提示      Level {}/5（{}）\n思考模式  {}（实际 {}）\n模型      {}\n{}",
                        self.session.id,
                        self.assignment.title,
                        self.engine.language(),
                        hint_level_as_number(self.level),
                        evidence_desc,
                        self.requested_effort,
                        self.effective_policy.mode,
                        model_desc,
                        self.tracker.summary()
                    ),
                });
                SessionFlow::Continue
            }
            InteractiveCommand::Effort(value) => {
                match value {
                    None => sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Info,
                        message: format!(
                            "当前思考模式：{}（实际执行 {}）\n可选：auto / low / medium / high / xhigh / max",
                            self.requested_effort, self.effective_policy.mode
                        ),
                    }),
                    Some(raw) => match raw.parse::<EffortMode>() {
                        Ok(mode) => {
                            self.requested_effort = mode;
                            if let Some(ctx) = &mut self.session.context {
                                ctx.effort = mode;
                            }
                            sink.emit(SessionEvent::Notice {
                                level: NoticeLevel::Success,
                                message: format!(
                                    "思考模式已切换为 {mode}，将在下次诊断生效（输入 /recheck 立即应用）。"
                                ),
                            });
                        }
                        Err(_) => sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Warning,
                            message: format!(
                                "未知思考模式「{raw}」；可选：auto / low / medium / high / xhigh / max"
                            ),
                        }),
                    },
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Progress => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: self.knowledge.summary_at(now_timestamp()),
                });
                SessionFlow::Continue
            }
            InteractiveCommand::Feedback(understood) => {
                let points = collect_report_knowledge_points(&self.report);
                if points.is_empty() {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Warning,
                        message: "当前报告暂无可记录的知识点。".into(),
                    });
                } else {
                    let ts = now_timestamp();
                    for point in &points {
                        self.knowledge.record_feedback(*point, understood, ts);
                    }
                    let names: Vec<_> = points.iter().map(knowledge_point_text).collect();
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Success,
                        message: format!(
                            "已记录「{}」：{}",
                            if understood {
                                "已理解"
                            } else {
                                "尚未掌握"
                            },
                            names.join("、")
                        ),
                    });
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Save(path) => {
                let requested = path
                    .map(PathBuf::from)
                    .or_else(|| self.options.save.clone())
                    .unwrap_or_else(|| PathBuf::from(format!("{}.json", self.session.id)));
                match self.store.export_session(&requested, &self.session) {
                    Ok(saved) => sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Success,
                        message: format!("会话已导出：{}", saved.display()),
                    }),
                    Err(error) => sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Error,
                        message: format!("导出会话失败：{error}"),
                    }),
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Tests(path) => {
                let Some(path) = path else {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Warning,
                        message: "用法: /test <file.json>".into(),
                    });
                    self.persist_state(sink)?;
                    self.emit_awaiting_input(sink);
                    return Ok(SessionFlow::Continue);
                };
                match absolute_path(Path::new(&path)).and_then(|p| Ok((p.clone(), load_tests(&p)?)))
                {
                    Ok((resolved, cases)) => {
                        let count = cases.len();
                        reset_hint_for_new_tests(&mut self.level);
                        self.tests = cases;
                        self.options.tests = Some(resolved.clone());
                        if let Some(ctx) = &mut self.session.context {
                            ctx.tests = Some(resolved.clone());
                            ctx.hint = 1;
                        }
                        sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Success,
                            message: format!(
                                "已加载 {count} 个测试用例: {}\n测试文件已应用，将从 Hint 1 重新诊断。",
                                resolved.display()
                            ),
                        });
                        self.run_diagnosis_round(false, sink)?;
                    }
                    Err(error) => sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Error,
                        message: format!("加载测试文件失败: {error}"),
                    }),
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Case => {
                self.generate_case_file(sink)?;
                SessionFlow::Continue
            }
            InteractiveCommand::Ask(first_question) => {
                self.enter_dialogue(first_question, sink)?;
                SessionFlow::Continue
            }
            InteractiveCommand::Config => SessionFlow::NeedConfigWizard,
            InteractiveCommand::Learn(topic) => {
                let lang = self.engine.language();
                let show_concept = self.disclosure == DisclosureMode::FullEvidence
                    || matches!(
                        self.level,
                        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
                    );
                let query = match topic {
                    Some(t) => Some(t),
                    None if show_concept => self.active_learning_query(),
                    None => None,
                };
                if let Some(q) = query {
                    if let Some(lesson) = crate::learn::find_lesson(&q, Some(lang))
                        .or_else(|| crate::learn::find_lesson(&q, None))
                    {
                        let refs =
                            crate::learn::enrich_lesson_with_kb(lesson, &self.store.kb_dir());
                        let detail = crate::learn::LessonDetail {
                            knowledge_point_name: knowledge_point_text(&lesson.knowledge_point),
                            references: refs,
                            lesson: lesson.clone(),
                        };
                        let mut card = crate::learn::format_lesson_card(&detail);
                        card.push_str(&format!(
                            "\n交互沙箱实验：在终端运行 `pada learn lab {}`",
                            lesson.id
                        ));
                        sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Info,
                            message: card,
                        });
                    } else {
                        sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Info,
                            message: format!(
                                "未找到与「{q}」精确匹配的课程；可运行 `pada learn --language {}` 浏览该语言全部课程。",
                                lang.cli_name()
                            ),
                        });
                    }
                } else {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Info,
                        message: format!(
                            "当前处于逐级提示第 {} 级（知识点尚未解锁）。可先输入 `/next` 解锁知识点后自动匹配课程，或运行 `/learn <主题>` / `pada path --language {}`。",
                            hint_level_as_number(self.level),
                            lang.cli_name()
                        ),
                    });
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Notebook(note) => {
                let nb_path = self.store.notebook_path();
                match note {
                    Some(text) => {
                        match crate::notebook::NotebookStore::load(&nb_path).and_then(|mut nb| {
                            let id = nb.set_note(None, &text)?.id.clone();
                            nb.save(&nb_path)?;
                            Ok(id)
                        }) {
                            Ok(id) => sink.emit(SessionEvent::Notice {
                                level: NoticeLevel::Success,
                                message: format!("已为错题 {id} 保存反思笔记。"),
                            }),
                            Err(error) => sink.emit(SessionEvent::Notice {
                                level: NoticeLevel::Warning,
                                message: format!("保存笔记失败：{error}"),
                            }),
                        }
                    }
                    None => match crate::notebook::NotebookStore::load(&nb_path) {
                        Ok(nb) => sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Info,
                            message: nb.format_list(Some(self.engine.language()), None),
                        }),
                        Err(error) => sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Warning,
                            message: format!("读取错题本失败：{error}"),
                        }),
                    },
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Practice(topic) => {
                let lang = self.engine.language();
                let show_concept = self.disclosure == DisclosureMode::FullEvidence
                    || matches!(
                        self.level,
                        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
                    );
                let query = match topic {
                    Some(t) => Some(t),
                    None if show_concept => self.active_knowledge_point_query(),
                    None => None,
                };
                if let Some(q) = query {
                    let matching: Vec<_> = crate::practice::drills_for_language(Some(lang))
                        .into_iter()
                        .filter(|d| {
                            let ql = q.to_ascii_lowercase();
                            d.id.to_ascii_lowercase().contains(&ql)
                                || d.knowledge_point.label().to_ascii_lowercase().contains(&ql)
                                || knowledge_point_text(&d.knowledge_point)
                                    .to_ascii_lowercase()
                                    .contains(&ql)
                                || d.title.to_ascii_lowercase().contains(&ql)
                        })
                        .collect();
                    if !matching.is_empty() {
                        let mut msg = format!(
                            "已为当前知识点匹配 {} 道 {} 隔离微练习（不修改原作业）：\n",
                            matching.len(),
                            lang.label()
                        );
                        for d in matching.iter().take(4) {
                            msg.push_str(&format!(
                                "  - {}  [{}]  运行：`pada practice start {}`\n",
                                d.id, d.title, d.id
                            ));
                        }
                        sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Info,
                            message: msg.trim_end().to_owned(),
                        });
                    } else {
                        sink.emit(SessionEvent::Notice {
                            level: NoticeLevel::Info,
                            message: format!(
                                "暂无「{q}」的直接配套微练习；运行 `pada practice list --language {}` 浏览该语言题库。",
                                lang.cli_name()
                            ),
                        });
                    }
                } else {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Info,
                        message: format!(
                            "运行 `pada practice start --language {}` 开启推荐练习（升级到第 3 级后输入 `/practice` 将自动匹配当前错误知识点）。",
                            lang.cli_name()
                        ),
                    });
                }
                SessionFlow::Continue
            }
            InteractiveCommand::Help => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: help_text().to_owned(),
                });
                SessionFlow::Continue
            }
            InteractiveCommand::Exit => {
                self.persist_state(sink)?;
                sink.emit(SessionEvent::SessionEnded {
                    reason: "用户退出会话".into(),
                    exit_code: 0,
                });
                return Ok(SessionFlow::Exited);
            }
            InteractiveCommand::Prompt(value) if value.is_empty() => SessionFlow::Continue,
            InteractiveCommand::Prompt(value) => {
                let msg = if let Some(suggestion) = command_suggestion(&value) {
                    format!("未知命令「{value}」。你是不是想输入 {suggestion}？")
                } else {
                    format!("未知命令「{value}」。输入 / 查看可用命令。")
                };
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message: msg,
                });
                SessionFlow::Continue
            }
        };

        self.persist_state(sink)?;
        if flow == SessionFlow::Continue {
            self.emit_awaiting_input(sink);
        }
        Ok(flow)
    }

    /// 当配置被修改（CLI 向导或 Web 配置面板）后重新加载模型配置。
    pub fn reload_model_config(
        &mut self,
        config_path: Option<PathBuf>,
        profile_name: Option<String>,
        re_diagnose: bool,
        sink: &mut dyn EventSink,
    ) -> Result<()> {
        if let Some(path) = config_path {
            self.options.config = Some(path);
        } else if self.options.config.is_none() {
            self.options.config = Some(self.store.config_path());
        }
        self.options.profile = profile_name;
        let loaded = self
            .options
            .config
            .as_deref()
            .filter(|p| p.is_file())
            .map(Config::load)
            .transpose()?;
        self.model_config =
            resolve_active_profile(loaded.as_ref(), self.options.profile.as_deref())?;
        if let Some(cfg) = loaded.as_ref() {
            self.tracker.apply_budget_config(&cfg.budget);
        }
        self.rebuild_model_services();
        if let Some(ctx) = &mut self.session.context {
            ctx.config = self.options.config.clone();
            ctx.profile = self.options.profile.clone();
        }
        self.store.save_auto_session(&self.session)?;
        if re_diagnose {
            self.run_diagnosis_round(false, sink)?;
        }
        self.emit_awaiting_input(sink);
        Ok(())
    }

    fn set_level_and_render(&mut self, next: HintLevel, sink: &mut dyn EventSink) -> Result<()> {
        self.level = next;
        self.max_hint_reached = self.max_hint_reached.max(hint_level_as_number(next));
        if let Some(ctx) = &mut self.session.context {
            ctx.hint = hint_level_as_number(next);
        }
        self.render_current_level(sink)
    }

    fn render_current_level(&mut self, sink: &mut dyn EventSink) -> Result<()> {
        let llm_step_start = self.session.step_count();
        let level = self.level;

        // Level 3+ 且测试条目尚未映射知识点时，延迟触发模型知识点映射。
        if matches!(
            level,
            HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
        ) && self
            .report
            .test_entries
            .iter()
            .any(|entry| entry.classified.knowledge_points.is_empty())
        {
            let failures: Vec<_> = self
                .report
                .test_entries
                .iter()
                .map(|entry| entry.result.clone())
                .collect();
            match self.test_mapper.map_failures(
                &self.assignment,
                &self.source_context,
                &failures,
                &mut self.tracker,
                &mut self.session,
            ) {
                Ok(mapped) => {
                    let timestamp = now_timestamp();
                    let evidence_key = stable_evidence_key(&format!(
                        "{}:{}",
                        self.source_context,
                        serde_json::to_string(&failures)
                            .map_err(|error| PadaError::Parse(error.to_string()))?
                    ));
                    for (entry, classified) in self.report.test_entries.iter_mut().zip(mapped) {
                        for point in &classified.knowledge_points {
                            self.previous_failing_points.insert(*point);
                            self.knowledge.record_diagnostic_once(
                                *point,
                                false,
                                format!("{evidence_key}:test:{point:?}:failed"),
                                timestamp,
                            );
                        }
                        entry.classified = classified;
                    }
                }
                Err(PadaError::Cancelled) => {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Warning,
                        message: "已取消测试知识点映射。".into(),
                    });
                }
                Err(error) => {
                    sink.emit(SessionEvent::Notice {
                        level: NoticeLevel::Warning,
                        message: format!("测试知识点映射失败，将保留基础分类: {error}"),
                    });
                }
            }
        }

        let mut rendered = self.report.clone();
        rendered.set_disclosure(self.disclosure);
        for entry in &mut rendered.compile_entries {
            entry.hint = generate_compile_hint(&entry.diag, &entry.classified, level);
        }
        for entry in &mut rendered.test_entries {
            entry.hint = generate_test_result_hint(&entry.result, &entry.classified, level);
        }

        // B-07: Level 3+ 延迟补充 KB 官方资料推荐（含 Rust 测试失败）；降级到 Level 1-2 时清空。
        self.populate_kb_references(&mut rendered, level, sink)?;

        let streamed = self.solution_hints.enrich_with_events(
            &mut rendered,
            &self.assignment,
            &self.source_context,
            &self.knowledge,
            &mut self.tracker,
            &mut self.session,
            self.options.stdin_cancel_listener,
            &mut |ev| match ev {
                HintStreamEvent::Start {
                    entry_kind,
                    index,
                    prefix,
                } => sink.emit(SessionEvent::HintStreamStart {
                    entry_kind: entry_kind.to_owned(),
                    index,
                    prefix,
                }),
                HintStreamEvent::Delta {
                    entry_kind,
                    index,
                    chunk,
                } => sink.emit(SessionEvent::HintStreamDelta {
                    entry_kind: entry_kind.to_owned(),
                    index,
                    chunk,
                }),
                HintStreamEvent::End {
                    entry_kind,
                    index,
                    references,
                } => sink.emit(SessionEvent::HintStreamEnd {
                    entry_kind: entry_kind.to_owned(),
                    index,
                    references,
                }),
                HintStreamEvent::Status(message) => sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message,
                }),
            },
        );
        self.report = rendered;

        sink.emit(build_report_ready_event_with_inputs(
            &self.report,
            level,
            streamed.compile,
            streamed.tests,
            &self.tests,
        ));

        // B-32: 升级提示等级后把最新报告写入轨迹，确保 replay 能回放最新等级。
        self.session.add_step(
            StepBuilder::new(self.session.step_count())
                .tool_call(ToolCall::new(
                    "diagnostic_report",
                    format!("hint={}", hint_level_as_number(level)),
                    self.report.to_full_text(),
                ))
                .decision(AgentDecision::new(
                    "hint_upgrade",
                    format!(
                        "切换到 Level {} 提示并记录诊断报告",
                        hint_level_as_number(level)
                    ),
                ))
                .build(),
        );

        self.emit_stats(None, llm_step_start, sink);
        Ok(())
    }

    fn populate_kb_references(
        &mut self,
        report: &mut DiagnosticReport,
        level: HintLevel,
        sink: &mut dyn EventSink,
    ) -> Result<()> {
        let references_level = matches!(
            level,
            HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
        );
        if !references_level {
            for entry in &mut report.compile_entries {
                entry.references.clear();
            }
            for entry in &mut report.test_entries {
                entry.references.clear();
            }
            return Ok(());
        }
        if report.compile_entries.is_empty() && report.test_entries.is_empty() {
            return Ok(());
        }

        let lang = self.engine.language();
        let source_id = crate::kb::source_id_for_language(lang);
        let kb = KbStore::new(self.store.kb_dir());
        let lang_status = kb.status_for_language(lang)?;
        if !lang_status.synced {
            if !self.kb_unsynced_notified {
                self.kb_unsynced_notified = true;
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "提示：{} 官方知识库尚未同步；运行 `pada kb sync {source_id}` 后，Level 3 及以上提示会附带官方文档推荐。",
                        lang.label()
                    ),
                });
            }
            return Ok(());
        }

        for entry in &mut report.compile_entries {
            if !entry.references.is_empty() {
                continue;
            }
            let query = KbQuery {
                language: lang,
                error_code: entry.diag.code.clone(),
                knowledge_points: entry.classified.knowledge_points.clone(),
                text: Some(entry.diag.message.clone()),
            };
            let hits = kb.search(&query)?;
            entry.references = hits
                .iter()
                .map(|hit| KbRecommendation {
                    title: hit.title.clone(),
                    section: hit.section.clone(),
                    url: hit.url.clone(),
                    reason: hit.reason.clone(),
                    source_name: hit.source_name.clone(),
                    version: hit.version.clone(),
                })
                .collect();
            if !hits.is_empty() {
                record_kb_search_step(
                    &mut self.session,
                    lang,
                    entry.diag.code.as_deref(),
                    &entry.classified.knowledge_points,
                    &entry.diag.message,
                    &hits,
                );
            }
        }

        for entry in &mut report.test_entries {
            if !entry.references.is_empty() || entry.classified.knowledge_points.is_empty() {
                continue;
            }
            let runtime_error_code = entry
                .result
                .runtime_error
                .as_deref()
                .and_then(|err| crate::report::extract_runtime_evidence(lang, err))
                .and_then(|ev| ev.exception_kind);
            let query_text = entry
                .result
                .runtime_error
                .clone()
                .unwrap_or_else(|| entry.result.name.clone());
            let query = KbQuery {
                language: lang,
                error_code: runtime_error_code.clone(),
                knowledge_points: entry.classified.knowledge_points.clone(),
                text: Some(query_text.clone()),
            };
            let hits = kb.search(&query)?;
            entry.references = hits
                .iter()
                .map(|hit| KbRecommendation {
                    title: hit.title.clone(),
                    section: hit.section.clone(),
                    url: hit.url.clone(),
                    reason: hit.reason.clone(),
                    source_name: hit.source_name.clone(),
                    version: hit.version.clone(),
                })
                .collect();
            if !hits.is_empty() {
                record_kb_search_step(
                    &mut self.session,
                    lang,
                    runtime_error_code.as_deref(),
                    &entry.classified.knowledge_points,
                    &query_text,
                    &hits,
                );
            }
        }
        Ok(())
    }

    fn enter_dialogue(
        &mut self,
        first_question: Option<String>,
        sink: &mut dyn EventSink,
    ) -> Result<()> {
        if !dialogue_available(self.level) {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "ask 需要先查看 Level 3/4/5 提示；输入 /hint 3 或 /next 升级后再来追问。"
                    .into(),
            });
            return Ok(());
        }
        if self.model_config.is_none() {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "尚未配置模型；请先输入 /config 或在配置面板中配置模型。".into(),
            });
            return Ok(());
        }
        if !self.tracker.check_budget() {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "Token 预算已用尽，无法进入对话。".into(),
            });
            return Ok(());
        }
        self.in_dialogue = true;
        self.dialogue_history.clear();
        sink.emit(SessionEvent::Notice {
            level: NoticeLevel::Info,
            message: format!(
                "已进入对话模式（Level {}）：可以围绕当前诊断继续提问，输入 exit / 返回 可回到导师模式。",
                hint_level_as_number(self.level)
            ),
        });
        if let Some(question) = first_question.filter(|q| !q.trim().is_empty()) {
            self.answer_dialogue_question(&question, sink)?;
        }
        Ok(())
    }

    fn handle_dialogue_turn(
        &mut self,
        input: &str,
        sink: &mut dyn EventSink,
    ) -> Result<SessionFlow> {
        let lower = input.to_ascii_lowercase();
        if input.is_empty() {
            // 空行忽略
        } else if matches!(
            lower.as_str(),
            "exit" | "quit" | "q" | "/exit" | "/quit" | "\\exit" | "退出" | "返回"
        ) {
            self.in_dialogue = false;
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Info,
                message: "已退出对话模式，返回导师模式。".into(),
            });
        } else if matches!(lower.as_str(), "/ask" | "\\ask" | "ask") {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Info,
                message: "已经在对话模式中，直接输入问题即可（输入 exit 返回导师模式）。".into(),
            });
        } else if input.starts_with('/') {
            if let Some(rest) = input
                .strip_prefix("/ask ")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.answer_dialogue_question(rest, sink)?;
            } else {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "对话模式不会把 Slash 命令「{input}」发送给模型；请先输入 exit 返回导师模式再执行命令。"
                    ),
                });
            }
        } else {
            self.answer_dialogue_question(input, sink)?;
        }
        self.persist_state(sink)?;
        self.emit_awaiting_input(sink);
        Ok(SessionFlow::Continue)
    }

    fn answer_dialogue_question(&mut self, question: &str, sink: &mut dyn EventSink) -> Result<()> {
        let Some((_, config)) = self.model_config.clone() else {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "尚未配置模型，无法继续追问。".into(),
            });
            return Ok(());
        };
        if !self.tracker.check_budget() {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "Token 预算已用尽，对话已暂停。".into(),
            });
            return Ok(());
        }
        let llm_step_start = self.session.step_count();
        let language = self.engine.language();
        let level_num = hint_level_as_number(self.level);
        let profile_summary = self.knowledge.prompt_summary_for(language, now_timestamp());
        let model: Arc<dyn crate::agent::llm::ChatModel> = Arc::new(LlmClient::with_effort(
            config.clone(),
            self.effective_policy,
        ));
        let setup = DialogueSetup {
            level: self.level,
            language,
            assignment: &self.assignment,
            source_context: &self.source_context,
            report: &self.report,
            profile_summary: profile_summary.clone(),
            policy: self.effective_policy,
            model: Arc::clone(&model),
            model_config: &config,
            interactive: self.options.stdin_cancel_listener,
            colored: false,
            cancel: Some(self.cancel.clone()),
            first_question: None,
        };
        let mut messages = vec![
            ChatMessage::system(dialogue_system_prompt_for_language(
                self.level,
                language,
                &profile_summary,
            )),
            context_user_message(&setup),
        ];
        messages.extend(self.dialogue_history.iter().cloned());
        messages.push(ChatMessage::user(question));

        sink.emit(SessionEvent::DialogueStarted {
            level: level_num,
            question: question.to_owned(),
        });

        let resembles = resembles_submission_for_language(&self.source_context, language);
        let mut sink_writer = DialogueDeltaWriter { sink };
        let outcome = {
            let mut renderer = DialogueStreamRenderer::new(&mut sink_writer, false, &resembles);
            let result = run_recorded_model_task_with_cancel(
                model,
                &messages,
                self.options.stdin_cancel_listener,
                Some(self.cancel.clone()),
                ModelTaskKind::General,
                &mut self.session,
                |chunk| renderer.push(chunk),
            );
            let _ = renderer.finish();
            result
        };

        match outcome {
            ModelTaskOutcome::Completed(Ok(response)) => {
                let guarded = guard_dialogue_reply_for_language(
                    &response.content,
                    &self.source_context,
                    language,
                );
                let usage = UsageRecord::from_response(&response, &config);
                self.tracker.record(&response, &config);
                self.session.record_usage(usage.clone());
                self.session.add_step(
                    StepBuilder::new(self.session.step_count())
                        .user_input(question)
                        .llm_exchange(LlmExchange {
                            messages,
                            response: response.clone(),
                            usage: Some(usage.clone()),
                        })
                        .decision(AgentDecision::new(
                            "error_dialogue",
                            format!(
                                "Level {level_num} 错误追问回复（拦截 {} 处直接修复代码）",
                                guarded.redactions
                            ),
                        ))
                        .build(),
                );
                self.dialogue_history.push(ChatMessage::user(question));
                self.dialogue_history
                    .push(ChatMessage::assistant(guarded.content));
                if self.dialogue_history.len() > 16 {
                    let excess = self.dialogue_history.len() - 16;
                    self.dialogue_history.drain(..excess);
                }
                let call_summary = model_summary_from_response(&response, Some(&usage));
                sink.emit(SessionEvent::DialogueFinished {
                    level: level_num,
                    redactions: guarded.redactions,
                    stats: Some(call_summary),
                });
                self.emit_stats(None, llm_step_start, sink);
            }
            ModelTaskOutcome::Completed(Err(error)) => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Error,
                    message: format!("模型调用失败：{error}"),
                });
                sink.emit(SessionEvent::DialogueFinished {
                    level: level_num,
                    redactions: 0,
                    stats: None,
                });
            }
            ModelTaskOutcome::Cancelled => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message: "■ 已取消本轮追问。".into(),
                });
                sink.emit(SessionEvent::DialogueFinished {
                    level: level_num,
                    redactions: 0,
                    stats: None,
                });
            }
        }
        Ok(())
    }

    fn generate_case_file(&mut self, sink: &mut dyn EventSink) -> Result<()> {
        let llm_step_start = self.session.step_count();
        let Some((_, config)) = self.model_config.clone() else {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "尚未配置模型；请先配置模型后再生成测试用例。".into(),
            });
            return Ok(());
        };
        if !self.tracker.check_budget() {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Warning,
                message: "Token 预算已用尽，未生成测试用例。".into(),
            });
            return Ok(());
        }
        let language = self.engine.language();
        let profile_summary = self.knowledge.prompt_summary_for(language, now_timestamp());
        let messages = crate::tools::test_gen::build_prompt_with_profile_for_language(
            &self.assignment,
            &profile_summary,
            language,
        );
        sink.emit(SessionEvent::StageProgress {
            stage: 1,
            total: 1,
            label: "生成边界测试".into(),
            detail: format!("正在调用模型为 {} 题目生成边界测试用例…", language),
        });
        let client = Arc::new(LlmClient::with_effort(
            config.clone(),
            self.effective_policy,
        ));
        let response = match run_recorded_model_task_with_cancel(
            client,
            &messages,
            self.options.stdin_cancel_listener,
            Some(self.cancel.clone()),
            ModelTaskKind::TestGeneration,
            &mut self.session,
            |_| {},
        ) {
            ModelTaskOutcome::Completed(Ok(response)) => response,
            ModelTaskOutcome::Completed(Err(error)) => {
                self.session.add_step(
                    StepBuilder::new(self.session.step_count())
                        .tool_call(ToolCall::new(
                            "test_case_generation",
                            "stream=true",
                            error.to_string(),
                        ))
                        .decision(AgentDecision::new(
                            "test_case_generation_failed",
                            "模型请求或响应读取失败，尚未进入 JSON 用例校验",
                        ))
                        .build(),
                );
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Error,
                    message: format!("生成测试用例失败：{error}"),
                });
                return Ok(());
            }
            ModelTaskOutcome::Cancelled => {
                sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message: "■ 已取消测试用例生成。".into(),
                });
                return Ok(());
            }
        };

        let usage = UsageRecord::from_response(&response, &config);
        self.tracker.record(&response, &config);
        self.session.record_usage(usage.clone());
        self.session.add_step(
            StepBuilder::new(self.session.step_count())
                .llm_exchange(LlmExchange {
                    messages,
                    response: response.clone(),
                    usage: Some(usage),
                })
                .decision(AgentDecision::new(
                    "test_case_generation",
                    "根据当前题目与学习画像生成测试用例，并由 Rust 校验 JSON 结构",
                ))
                .build(),
        );
        self.emit_stats(None, llm_step_start, sink);
        if let Err(error) = response.ensure_complete() {
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Error,
                message: format!("生成的测试用例不完整：{error}"),
            });
            return Ok(());
        }
        match crate::tools::test_gen::parse_test_cases(&response.content).and_then(|cases| {
            let path =
                crate::tools::test_gen::save_generated_test_cases(&self.options.problem, &cases)?;
            Ok((cases.len(), path))
        }) {
            Ok((count, path)) => sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Success,
                message: format!(
                    "已生成 {count} 个测试用例并保存到: {}\n输入 /test {} 可立即用于当前代码。",
                    path.display(),
                    path.display()
                ),
            }),
            Err(error) => sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Error,
                message: format!("解析或保存测试用例失败：{error}"),
            }),
        }
        Ok(())
    }

    fn sync_notebook(&self, is_recheck: bool) {
        let nb_path = self.store.notebook_path();
        let Ok(mut nb) = crate::notebook::NotebookStore::load(&nb_path) else {
            return;
        };
        let lang = self.engine.language();
        let problem_str = self.options.problem.display().to_string();
        let submission_str = self
            .options
            .code
            .as_ref()
            .or(self.options.project.as_ref())
            .map(|p| p.display().to_string());
        if !self.report.is_empty() {
            nb.capture_report(
                &self.session.id,
                lang,
                &self.assignment.title,
                Some(&problem_str),
                submission_str.as_deref(),
                &self.source_context,
                self.max_hint_reached,
                &self.report,
            );
        }
        if is_recheck || self.report.is_empty() {
            let open_fps =
                crate::notebook::report_fingerprints(lang, &self.assignment.title, &self.report);
            nb.mark_resolved_by_fingerprints(
                &self.session.id,
                &self.assignment.title,
                &open_fps,
                &self.source_context,
                self.max_hint_reached,
            );
        }
        let _ = nb.save(&nb_path);
    }

    fn rebuild_model_services(&mut self) {
        let model = self.model_config.as_ref().map(|(_, cfg)| cfg.clone());
        self.solution_hints =
            SolutionHintService::with_effort(model.clone(), self.effective_policy)
                .with_language(self.engine.language())
                .with_cancel(self.cancel.clone());
        self.test_mapper = TestKnowledgeMapper::with_effort(model, self.effective_policy)
            .with_language(self.engine.language())
            .with_interactive(self.options.stdin_cancel_listener)
            .with_cancel(self.cancel.clone());
    }

    fn persist_state(&mut self, sink: &mut dyn EventSink) -> Result<()> {
        if let Some(save_name) = self.options.save.as_deref()
            && !self.persistence_announced
        {
            match self.store.export_session(save_name, &self.session) {
                Ok(path) => sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Info,
                    message: format!("会话已导出：{}", path.display()),
                }),
                Err(error) => sink.emit(SessionEvent::Notice {
                    level: NoticeLevel::Warning,
                    message: format!("导出会话失败：{error}"),
                }),
            }
        }
        self.knowledge.save(&self.memory_path)?;
        self.tracker.persist(&self.usage_history_path)?;
        let auto_path = self.store.save_auto_session(&self.session)?;
        if !self.persistence_announced {
            self.persistence_announced = true;
            sink.emit(SessionEvent::Notice {
                level: NoticeLevel::Info,
                message: format!("会话已保存：{}", auto_path.display()),
            });
        }
        Ok(())
    }

    fn active_learning_query(&self) -> Option<String> {
        if let Some(entry) = self.report.compile_entries.first() {
            if let Some(code) = &entry.diag.code {
                return Some(code.clone());
            }
            if let Some(kp) = entry.classified.knowledge_points.first() {
                return Some(kp.label());
            }
        }
        if let Some(entry) = self.report.test_entries.first()
            && let Some(kp) = entry.classified.knowledge_points.first()
        {
            return Some(kp.label());
        }
        None
    }

    fn active_knowledge_point_query(&self) -> Option<String> {
        if let Some(entry) = self.report.compile_entries.first()
            && let Some(kp) = entry.classified.knowledge_points.first()
        {
            return Some(kp.label());
        }
        if let Some(entry) = self.report.test_entries.first()
            && let Some(kp) = entry.classified.knowledge_points.first()
        {
            return Some(kp.label());
        }
        None
    }

    fn emit_awaiting_input(&self, sink: &mut dyn EventSink) {
        sink.emit(SessionEvent::AwaitingInput {
            mode: if self.in_dialogue {
                InputMode::Dialogue
            } else {
                InputMode::Tutor
            },
            hint_level: hint_level_as_number(self.level),
            disclosure: self.disclosure,
            effort: self.requested_effort,
            model_profile: self.model_config.as_ref().map(|(name, _)| name.clone()),
            language: self.engine.language(),
        });
    }

    fn emit_stats(
        &self,
        timings: Option<TimingsSnapshot>,
        since_step: usize,
        sink: &mut dyn EventSink,
    ) {
        let model_calls = collect_model_call_summaries(&self.session.steps[since_step..]);
        let session_usage = self.tracker.session();
        let history = self.tracker.history();
        sink.emit(SessionEvent::StatsUpdated {
            timings,
            model_calls,
            session_input_tokens: session_usage.total_input_tokens,
            session_output_tokens: session_usage.total_output_tokens,
            session_cost: session_usage.total_cost,
            history_tokens: history.total_input_tokens + history.total_output_tokens,
            history_cost: history.total_cost,
        });
    }
}

fn read_assignment(path: &Path) -> Result<Assignment> {
    let description = std::fs::read_to_string(path)
        .map_err(|e| PadaError::FileNotFound(format!("{}: {e}", path.display())))?;
    let title = description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.trim_start_matches('#').trim().to_owned())
        .filter(|line| !line.is_empty())
        .or_else(|| path.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
        .unwrap_or_else(|| "未命名题目".into());
    Ok(Assignment { title, description })
}

fn load_tests(path: &Path) -> Result<Vec<TestCase>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| PadaError::FileNotFound(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text).map_err(|e| PadaError::Parse(format!("测试文件格式错误: {e}")))
}

fn resolve_active_profile(
    config: Option<&Config>,
    requested: Option<&str>,
) -> Result<Option<(String, ModelConfig)>> {
    let Some(config) = config else {
        if requested.is_some() {
            return Err(PadaError::Config(
                "找不到模型配置；请先运行 `pada config`".into(),
            ));
        }
        return Ok(None);
    };
    if requested.is_none() && config.profiles.is_empty() {
        return Ok(None);
    }
    let name = requested.unwrap_or(&config.active_profile);
    if name.is_empty() {
        return Ok(None);
    }
    let model = config
        .profiles
        .get(name)
        .ok_or_else(|| PadaError::Config(format!("profile 不存在: {name}")))?;
    Ok(Some((name.to_owned(), model.clone())))
}

fn collect_report_knowledge_points(report: &DiagnosticReport) -> Vec<KnowledgePoint> {
    let mut seen = HashSet::new();
    let mut points = Vec::new();
    for point in report
        .compile_entries
        .iter()
        .flat_map(|e| &e.classified.knowledge_points)
        .chain(
            report
                .test_entries
                .iter()
                .flat_map(|e| &e.classified.knowledge_points),
        )
    {
        if seen.insert(*point) {
            points.push(*point);
        }
    }
    points
}

fn record_kb_search_step(
    session: &mut Session,
    language: Language,
    error_code: Option<&str>,
    points: &[KnowledgePoint],
    message: &str,
    hits: &[crate::kb::KbHit],
) {
    session.add_step(
        StepBuilder::new(session.step_count())
            .tool_call(ToolCall::new(
                "kb_search",
                serde_json::json!({
                    "language": language.label(),
                    "error_code": error_code,
                    "knowledge_points": points.iter().map(KnowledgePoint::label).collect::<Vec<_>>(),
                    "message": message,
                })
                .to_string(),
                serde_json::json!({
                    "hits": hits.iter().map(|hit| serde_json::json!({
                        "doc_id": hit.doc_id,
                        "score": hit.score,
                        "url": hit.url,
                        "version": hit.version,
                    })).collect::<Vec<_>>()
                })
                .to_string(),
            ))
            .decision(AgentDecision::new(
                "knowledge_base",
                "从本地官方知识库检索与当前诊断相关的资料并校验来源",
            ))
            .build(),
    );
}

fn model_summary_from_response(
    response: &crate::agent::llm::LlmResponse,
    usage: Option<&UsageRecord>,
) -> ModelCallSummary {
    ModelCallSummary {
        model: if response.model.is_empty() {
            "未知模型".into()
        } else {
            response.model.clone()
        },
        input_tokens: response.input_tokens,
        output_tokens: response.output_tokens,
        cost: usage.map(|u| u.cost).unwrap_or(0.0),
        prompt_build_ms: response.timings.prompt_build_ms,
        api_ttft_ms: response.timings.api_ttft_ms,
        total_ms: response.timings.total_ms,
        api_first_event_ms: response.timings.api_first_event_ms,
        api_first_reasoning_ms: response.timings.api_first_reasoning_ms,
        reasoning_tokens: response.details.reasoning_tokens,
        finish_reason: response.details.finish_reason.clone(),
        json_fallback: response.timings.json_fallback,
        cancelled: false,
        failed: false,
    }
}

fn collect_model_call_summaries(steps: &[SessionStep]) -> Vec<ModelCallSummary> {
    let mut out = Vec::new();
    for step in steps {
        if let Some(exchange) = &step.llm_exchange {
            out.push(model_summary_from_response(
                &exchange.response,
                exchange.usage.as_ref(),
            ));
        }
        for call in &step.tool_calls {
            if call.tool == "llm_failed_call"
                && let Ok(failure) = serde_json::from_str::<FailedModelCall>(&call.output)
            {
                out.push(ModelCallSummary {
                    model: "未知模型".into(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cost: 0.0,
                    prompt_build_ms: 0,
                    api_ttft_ms: None,
                    total_ms: failure.total_ms,
                    api_first_event_ms: None,
                    api_first_reasoning_ms: None,
                    reasoning_tokens: None,
                    finish_reason: None,
                    json_fallback: false,
                    cancelled: failure.cancelled,
                    failed: !failure.cancelled,
                });
            }
        }
    }
    out
}

pub fn absolute_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

struct DialogueDeltaWriter<'a> {
    sink: &'a mut dyn EventSink,
}

impl std::io::Write for DialogueDeltaWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let chunk = String::from_utf8_lossy(buf).into_owned();
        if !chunk.is_empty() {
            self.sink.emit(SessionEvent::DialogueDelta { chunk });
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn stable_evidence_key(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}
