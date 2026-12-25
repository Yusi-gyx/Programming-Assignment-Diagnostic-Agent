//! R5 会话历史与轨迹持久化（开发计划第 14 步）
//!
//! 职责：
//! - 记录诊断会话的每一步输入、工具调用及参数、工具输出、Agent 决策依据
//! - 支持会话保存为 JSON 文件、从文件加载、回放
//! - 供 CLI 命令 `\save <file>` / `--history <file>` 使用
//!
//! 设计原则（AGENTS.md R5 / DESIGN.md §8.7）：
//! - 用户能够查看历史任务列表、查看单次会话的完整工作流程
//! - 轨迹应至少记录：每一步的输入、调用的工具与参数、工具输出、Agent 决策依据
//! - 不把 Agent 当作黑盒，便于用户与开发者审计和回放
//!
//! # 数据结构
//!
//! 一个会话由若干步骤组成，每步记录：
//! - 输入（用户提交的代码 / 题目 / 反馈）
//! - 工具调用（工具名 + 参数 + 输出）
//! - Agent 决策（如选择编译路径还是测试路径）
//!
//! 保存为 JSON 文件，格式参见 [`Session`] 的序列化。

use crate::agent::llm::{ChatMessage, LlmResponse};
use crate::config::effort::EffortMode;
use crate::telemetry::UsageRecord;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// ============================================================
// 轨迹记录
// ============================================================

/// 一次工具调用的轨迹记录。
///
/// 记录调用了哪个工具、传入了什么参数、得到了什么输出。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    /// 工具名称（如 `"compile_file"`、`"run_tests"`、`"llm_chat"`）
    pub tool: String,
    /// 参数摘要（JSON 字符串，便于序列化）
    pub params: String,
    /// 输出摘要
    pub output: String,
    /// 调用时的时间戳（Unix 秒）
    pub timestamp: u64,
}

impl ToolCall {
    /// 创建一条工具调用记录。
    pub fn new(
        tool: impl Into<String>,
        params: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self {
            tool: tool.into(),
            params: params.into(),
            output: output.into(),
            timestamp: now_ts(),
        }
    }
}

/// Agent 的一次决策记录。
///
/// 记录为何选择某条路径（如编译失败→分析错误，而非运行测试）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDecision {
    /// 决策描述
    pub reasoning: String,
    /// 决策时的阶段
    pub stage: String,
    /// 时间戳
    pub timestamp: u64,
}

impl AgentDecision {
    pub fn new(stage: impl Into<String>, reasoning: impl Into<String>) -> Self {
        Self {
            reasoning: reasoning.into(),
            stage: stage.into(),
            timestamp: now_ts(),
        }
    }
}

/// 会话中的一个步骤。
///
/// 一个步骤可能包含：用户输入、工具调用、Agent 决策、LLM 响应。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStep {
    /// 步骤序号（从 0 开始）
    pub index: usize,
    /// 用户输入（如有）
    pub user_input: Option<String>,
    /// 工具调用（如有）
    pub tool_calls: Vec<ToolCall>,
    /// Agent 决策（如有）
    pub decisions: Vec<AgentDecision>,
    /// LLM 调用的消息与响应（如有）
    pub llm_exchange: Option<LlmExchange>,
    /// 时间戳
    pub timestamp: u64,
}

/// LLM 的一次交互（请求消息 + 响应）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmExchange {
    /// 发送给 LLM 的消息
    pub messages: Vec<ChatMessage>,
    /// LLM 的响应
    pub response: LlmResponse,
    /// token 用量记录
    pub usage: Option<UsageRecord>,
}

// ============================================================
// 会话
// ============================================================

/// 完整的诊断会话，包含全部步骤与用量统计。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// 会话 ID
    pub id: String,
    /// 题目标题
    pub title: String,
    /// 创建时间戳
    pub created_at: u64,
    /// 最后更新时间戳
    pub updated_at: u64,
    /// 全部步骤
    pub steps: Vec<SessionStep>,
    /// 会话内的 token 用量记录
    pub usage_records: Vec<UsageRecord>,
    /// 恢复会话所需的启动上下文。旧版会话没有此字段时仍可加载和回放。
    #[serde(default)]
    pub context: Option<SessionContext>,
}

/// `resume` 重建诊断命令所需的信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionContext {
    pub problem: PathBuf,
    pub code: Option<PathBuf>,
    pub project: Option<PathBuf>,
    /// 诊断语言参数（`auto` / `rust` / `c` / `cpp` / `python`）；旧会话为空时按 auto 处理。
    #[serde(default)]
    pub language: Option<String>,
    /// Python 项目入口文件。
    #[serde(default)]
    pub entry: Option<PathBuf>,
    /// Cargo 二进制目标或 CMake 可执行目标。
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub bin: Option<String>,
    /// C / C++ / Python 工具链覆盖；None 时按语言探测。
    #[serde(default)]
    pub cc: Option<PathBuf>,
    #[serde(default)]
    pub cxx: Option<PathBuf>,
    #[serde(default)]
    pub python: Option<PathBuf>,
    #[serde(default)]
    pub c_std: Option<String>,
    #[serde(default)]
    pub cpp_std: Option<String>,
    /// 是否要求运行原生测试（pytest 等）。
    #[serde(default)]
    pub native_tests: Option<bool>,
    #[serde(default)]
    pub compile_timeout_secs: Option<u64>,
    #[serde(default)]
    pub run_timeout_secs: Option<u64>,
    #[serde(default)]
    pub sandbox: crate::tools::process::SandboxMode,
    #[serde(default)]
    pub compile_memory_mib: Option<u64>,
    #[serde(default)]
    pub run_memory_mib: Option<u64>,
    #[serde(default)]
    pub process_limit: Option<u64>,
    #[serde(default)]
    pub max_output_kib: Option<usize>,
    pub tests: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub profile: Option<String>,
    pub memory: Option<PathBuf>,
    pub hint: u8,
    pub budget: Option<usize>,
    #[serde(default)]
    pub period_budget: Option<usize>,
    pub generate_tests: bool,
    #[serde(default)]
    pub effort: EffortMode,
    /// 是否默认展示完整证据（对应 `--show-evidence` / `/evidence`）。
    #[serde(default)]
    pub show_evidence: bool,
}

impl Session {
    /// 创建新会话。
    pub fn new(title: impl Into<String>) -> Self {
        let ts = now_ts();
        Self {
            id: format!("session_{}", now_id()),
            title: title.into(),
            created_at: ts,
            updated_at: ts,
            steps: Vec::new(),
            usage_records: Vec::new(),
            context: None,
        }
    }

    pub fn set_context(&mut self, context: SessionContext) {
        self.context = Some(context);
        self.updated_at = now_ts();
    }

    /// 添加一个步骤并更新时间戳。
    pub fn add_step(&mut self, step: SessionStep) {
        self.updated_at = now_ts();
        self.steps.push(step);
    }

    /// 记录一次 LLM 用量。
    pub fn record_usage(&mut self, record: UsageRecord) {
        self.usage_records.push(record);
    }

    /// 获取步骤数。
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// 保存为 JSON 文件（原子写入，防止半写入破坏历史会话）。
    pub fn save(&self, path: &Path) -> crate::error::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| crate::error::PadaError::Parse(format!("序列化会话失败: {}", e)))?;
        crate::storage::atomic_write(path, json.as_bytes())
            .map_err(|e| crate::error::PadaError::Config(format!("写入会话文件失败: {}", e)))?;
        Ok(())
    }

    /// 从 JSON 文件加载会话。
    pub fn load(path: &Path) -> crate::error::Result<Self> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| crate::error::PadaError::Config(format!("读取会话文件失败: {}", e)))?;
        let session: Session = serde_json::from_str(&content)
            .map_err(|e| crate::error::PadaError::Parse(format!("解析会话 JSON 失败: {}", e)))?;
        Ok(session)
    }

    /// 生成会话摘要（用于历史列表）。
    pub fn summary(&self) -> String {
        format!(
            "[{}] {} ({} 步, {} 条用量记录, 创建于 {})\n{}",
            self.id,
            self.title,
            self.step_count(),
            self.usage_records.len(),
            self.created_at,
            self.problem_summary()
        )
    }

    pub fn problem_summary(&self) -> String {
        let path = self
            .context
            .as_ref()
            .map(|c| c.problem.display().to_string())
            .unwrap_or_else(|| "旧版记录未保存题目路径".into());
        let description = self
            .steps
            .iter()
            .find(|step| step.decisions.iter().any(|d| d.stage == "reading_input"))
            .and_then(|step| step.user_input.as_deref())
            .unwrap_or("旧版记录未保存题目描述");
        let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
        let preview: String = description.chars().take(240).collect();
        format!(
            "题目位置: {path}\n题目描述: {preview}{}",
            if description.chars().count() > 240 {
                "…"
            } else {
                ""
            }
        )
    }

    pub fn problem_path_text(&self) -> String {
        self.context
            .as_ref()
            .map(|context| context.problem.display().to_string())
            .unwrap_or_else(|| "旧版记录未保存".into())
    }

    pub fn submission_path_text(&self) -> String {
        self.context
            .as_ref()
            .and_then(|context| context.code.as_ref().or(context.project.as_ref()))
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "旧版记录未保存".into())
    }

    pub fn description_preview(&self, limit: usize) -> String {
        let description = self
            .steps
            .iter()
            .find(|step| {
                step.decisions
                    .iter()
                    .any(|decision| decision.stage == "reading_input")
            })
            .and_then(|step| step.user_input.as_deref())
            .unwrap_or("旧版记录未保存题目描述");
        let normalized = description.split_whitespace().collect::<Vec<_>>().join(" ");
        let preview = normalized.chars().take(limit).collect::<String>();
        if normalized.chars().count() > limit {
            format!("{preview}…")
        } else {
            preview
        }
    }

    pub fn display_title(&self) -> String {
        if !matches!(
            self.title.trim().to_ascii_lowercase().as_str(),
            "problem" | "题目" | "未命名题目"
        ) {
            return self.title.clone();
        }
        self.steps
            .iter()
            .find(|step| {
                step.decisions
                    .iter()
                    .any(|decision| decision.stage == "reading_input")
            })
            .and_then(|step| step.user_input.as_deref())
            .and_then(|description| {
                description
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
            })
            .map(|line| line.trim_start_matches('#').trim().to_owned())
            .filter(|line| !line.is_empty())
            .unwrap_or_else(|| self.title.clone())
    }

    /// 格式化可审计轨迹；默认截断大段输入和输出，避免终端被源码淹没。
    pub fn format_trace(&self, full: bool) -> String {
        let mut output = format!(
            "会话 {} · {}\n创建 {} · 更新 {} · {} 个步骤\n",
            self.id,
            self.display_title(),
            self.created_at,
            self.updated_at,
            self.steps.len()
        );
        for step in &self.steps {
            output.push_str(&format!(
                "\n[步骤 {}] timestamp={}\n",
                step.index + 1,
                step.timestamp
            ));
            if let Some(input) = &step.user_input {
                output.push_str(&format!("  用户输入: {}\n", trace_value(input, full)));
            }
            for call in &step.tool_calls {
                output.push_str(&format!(
                    "  工具: {}\n    参数: {}\n    输出: {}\n",
                    call.tool,
                    trace_value(&call.params, full),
                    trace_value(&call.output, full)
                ));
            }
            for decision in &step.decisions {
                output.push_str(&format!(
                    "  决策 [{}]: {}\n",
                    decision.stage,
                    trace_value(&decision.reasoning, full)
                ));
            }
            if let Some(exchange) = &step.llm_exchange {
                output.push_str(&format!(
                    "  模型: {} · input={} output={}\n",
                    exchange.response.model,
                    exchange.response.input_tokens,
                    exchange.response.output_tokens
                ));
                if full {
                    output.push_str(&format!(
                        "    请求: {}\n    响应: {}\n",
                        trace_value(
                            &serde_json::to_string(&exchange.messages).unwrap_or_default(),
                            true
                        ),
                        trace_value(&exchange.response.content, true)
                    ));
                }
            }
        }
        output
    }

    /// 返回已保存的最终诊断报告，用于不执行编译和测试的回放。
    pub fn replay_reports(&self) -> Vec<&str> {
        self.steps
            .iter()
            .flat_map(|step| &step.tool_calls)
            .filter(|call| call.tool == "diagnostic_report")
            .map(|call| call.output.as_str())
            .collect()
    }
}

fn trace_value(value: &str, full: bool) -> String {
    let normalized = value.replace('\n', "\\n");
    if full || normalized.chars().count() <= 320 {
        return normalized;
    }
    format!("{}…", normalized.chars().take(320).collect::<String>())
}

// ============================================================
// 步骤构建器
// ============================================================

/// 用于逐步构建 [`SessionStep`]。
pub struct StepBuilder {
    index: usize,
    user_input: Option<String>,
    tool_calls: Vec<ToolCall>,
    decisions: Vec<AgentDecision>,
    llm_exchange: Option<LlmExchange>,
}

impl StepBuilder {
    /// 创建步骤构建器。
    pub fn new(index: usize) -> Self {
        Self {
            index,
            user_input: None,
            tool_calls: Vec::new(),
            decisions: Vec::new(),
            llm_exchange: None,
        }
    }

    /// 设置用户输入。
    pub fn user_input(mut self, input: impl Into<String>) -> Self {
        self.user_input = Some(input.into());
        self
    }

    /// 添加工具调用。
    pub fn tool_call(mut self, call: ToolCall) -> Self {
        self.tool_calls.push(call);
        self
    }

    /// 添加 Agent 决策。
    pub fn decision(mut self, decision: AgentDecision) -> Self {
        self.decisions.push(decision);
        self
    }

    /// 设置 LLM 交互。
    pub fn llm_exchange(mut self, exchange: LlmExchange) -> Self {
        self.llm_exchange = Some(exchange);
        self
    }

    /// 构建步骤。
    pub fn build(self) -> SessionStep {
        SessionStep {
            index: self.index,
            user_input: self.user_input,
            tool_calls: self.tool_calls,
            decisions: self.decisions,
            llm_exchange: self.llm_exchange,
            timestamp: now_ts(),
        }
    }
}

// ============================================================
// 辅助函数
// ============================================================

/// 获取当前 Unix 时间戳（秒）。
fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_id() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}
