//! Level 3-5 模型增强提示生成、格式清理与会话记录。

mod batches;

use crate::agent::llm::{
    ChatModel, LlmClient, ModelTaskKind, compile_diagnostic_evidence,
    compile_hint_messages_with_policy, concept_hint_messages_with_references,
    test_hint_messages_for_language,
};
use crate::agent::model_task::{ModelTaskOutcome, run_recorded_model_task_with_cancel};
use crate::agent::progress::CancelToken;
use crate::analysis::hint::Hint;
use crate::config::effort::{EffortMode, EffortPolicy};
use crate::config::model::ModelConfig;
use crate::history::{AgentDecision, LlmExchange, Session, StepBuilder};
use crate::language::Language;
use crate::memory::{KnowledgeProfile, now_timestamp};
use crate::models::{Assignment, HintLevel};
use crate::report::{DiagnosticReport, KbRecommendation};
use crate::telemetry::{UsageRecord, UsageTracker};
use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::sync::Arc;

/// 流式提示事件，用于进程内 SSE 或自定义渲染器订阅模型输出。
#[derive(Debug, Clone)]
pub enum HintStreamEvent {
    Start {
        entry_kind: &'static str,
        index: usize,
        prefix: String,
    },
    Delta {
        entry_kind: &'static str,
        index: usize,
        chunk: String,
    },
    End {
        entry_kind: &'static str,
        index: usize,
        references: Vec<KbRecommendation>,
    },
    Status(String),
}

pub struct SolutionHintService {
    config: Option<ModelConfig>,
    model: Option<Arc<dyn ChatModel>>,
    cache: HashMap<String, String>,
    policy: EffortPolicy,
    language: Language,
    cancel: Option<CancelToken>,
}

#[derive(Debug, Default)]
pub struct StreamedReportEntries {
    pub compile: Vec<usize>,
    pub tests: Vec<usize>,
    pub paginated: bool,
}

impl SolutionHintService {
    pub fn new(config: Option<ModelConfig>) -> Self {
        Self::with_effort(config, EffortPolicy::for_mode(EffortMode::Medium))
    }

    pub fn with_effort(config: Option<ModelConfig>, policy: EffortPolicy) -> Self {
        let model = config.as_ref().map(|config| {
            Arc::new(LlmClient::with_effort(config.clone(), policy)) as Arc<dyn ChatModel>
        });
        Self {
            config,
            model,
            cache: HashMap::new(),
            policy,
            language: Language::Rust,
            cancel: None,
        }
    }

    /// 注入模型实现，供离线测试或其他兼容后端使用。
    pub fn with_model(config: ModelConfig, model: Box<dyn ChatModel>) -> Self {
        Self::with_model_and_effort(config, model, EffortPolicy::for_mode(EffortMode::Medium))
    }

    pub fn with_model_and_effort(
        config: ModelConfig,
        model: Box<dyn ChatModel>,
        policy: EffortPolicy,
    ) -> Self {
        Self {
            config: Some(config),
            model: Some(Arc::from(model)),
            cache: HashMap::new(),
            policy,
            language: Language::Rust,
            cancel: None,
        }
    }

    pub fn with_language(mut self, language: Language) -> Self {
        self.language = language;
        self
    }

    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel);
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enrich(
        &mut self,
        report: &mut DiagnosticReport,
        assignment: &Assignment,
        source_context: &str,
        knowledge: &KnowledgeProfile,
        tracker: &mut UsageTracker,
        session: &mut Session,
        interactive: bool,
    ) -> StreamedReportEntries {
        self.enrich_impl(
            report,
            assignment,
            source_context,
            knowledge,
            tracker,
            session,
            interactive,
            None,
        )
    }

    /// 带结构化流式回调的提示增强，不直接写 stdout，供 Web SSE 与统一事件渲染使用。
    #[allow(clippy::too_many_arguments)]
    pub fn enrich_with_events(
        &mut self,
        report: &mut DiagnosticReport,
        assignment: &Assignment,
        source_context: &str,
        knowledge: &KnowledgeProfile,
        tracker: &mut UsageTracker,
        session: &mut Session,
        interactive: bool,
        on_event: &mut (dyn FnMut(HintStreamEvent) + Send),
    ) -> StreamedReportEntries {
        self.enrich_impl(
            report,
            assignment,
            source_context,
            knowledge,
            tracker,
            session,
            interactive,
            Some(on_event),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn enrich_impl(
        &mut self,
        report: &mut DiagnosticReport,
        assignment: &Assignment,
        source_context: &str,
        knowledge: &KnowledgeProfile,
        tracker: &mut UsageTracker,
        session: &mut Session,
        interactive: bool,
        mut on_event: Option<&mut (dyn FnMut(HintStreamEvent) + Send)>,
    ) -> StreamedReportEntries {
        let mut streamed = StreamedReportEntries::default();
        if self.cache.len() >= 128 {
            self.cache.clear();
        }
        let needs_model_hint = report
            .compile_entries
            .iter()
            .any(|entry| model_enriches(entry.hint.level))
            || report
                .test_entries
                .iter()
                .any(|entry| model_enriches(entry.hint.level));
        if !needs_model_hint {
            return streamed;
        }
        let model_config = self.config.clone();
        let chat_model = self.model.clone();
        let (Some(config), Some(model)) = (model_config.as_ref(), chat_model.as_ref()) else {
            set_unconfigured_solution_hints(report);
            return streamed;
        };
        let profile_summary = knowledge.prompt_summary_for(self.language, now_timestamp());
        let total = report
            .compile_entries
            .iter()
            .filter(|entry| model_enriches(entry.hint.level))
            .count()
            + report
                .test_entries
                .iter()
                .filter(|entry| model_enriches(entry.hint.level))
                .count();
        let mut current = 0;
        streamed.paginated = on_event.is_none() && interactive && total > 1;
        let colored = on_event.is_none()
            && io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none();
        let compile_prefixes = (0..report.compile_entries.len())
            .map(|index| report.compile_stream_prefix(index, colored))
            .collect::<Vec<_>>();
        let test_prefixes = (0..report.test_entries.len())
            .map(|index| report.test_stream_prefix(index, colored))
            .collect::<Vec<_>>();

        for (index, entry) in report.compile_entries.iter_mut().enumerate() {
            let level = entry.hint.level;
            if !model_enriches(level) {
                continue;
            }
            current += 1;
            let reference_urls: Vec<String> = entry
                .references
                .iter()
                .map(|reference| reference.url.clone())
                .collect();
            let messages =
                if level == HintLevel::Concept && !entry.classified.knowledge_points.is_empty() {
                    concept_hint_messages_with_references(
                        &entry.classified,
                        &profile_summary,
                        &reference_urls,
                        entry.diag.language,
                    )
                } else {
                    compile_hint_messages_with_policy(
                        assignment,
                        source_context,
                        &entry.diag,
                        &entry.classified,
                        level,
                        &entry.hint.content,
                        &profile_summary,
                        self.policy,
                        &reference_urls,
                    )
                };
            let key = serde_json::json!(messages).to_string();
            if let Some(content) = self.cache.get(&key) {
                entry.hint = Hint::new(level, content.clone());
                record_cache_hit(session, level);
                continue;
            }
            if !tracker.check_budget() {
                if level == HintLevel::Solution {
                    entry.hint = budget_hint();
                }
                continue;
            }
            if on_event.is_none() {
                model_call_started(level, current, total, interactive);
            }
            let validate_anchor = level == HintLevel::Direction
                && compile_diagnostic_evidence(&entry.diag, level)
                    .primary_id
                    .is_some();
            // 含官方资料引用校验或锚点校验时先缓冲校验再展示，防止未经授权的 URL 先打印到屏幕。
            let buffer_before_display =
                validate_anchor || !reference_urls.is_empty() || streamed.paginated;
            if !buffer_before_display {
                if let Some(sink) = on_event.as_deref_mut() {
                    sink(HintStreamEvent::Start {
                        entry_kind: "compile",
                        index,
                        prefix: compile_prefixes[index].clone(),
                    });
                } else {
                    print!("\n{}", compile_prefixes[index]);
                    let _ = io::stdout().flush();
                }
                streamed.compile.push(index);
            }
            match run_recorded_model_task_with_cancel(
                Arc::clone(model),
                &messages,
                interactive,
                self.cancel.clone(),
                ModelTaskKind::Hint(level),
                session,
                |chunk| {
                    if buffer_before_display {
                        return;
                    }
                    if let Some(sink) = on_event.as_deref_mut() {
                        sink(HintStreamEvent::Delta {
                            entry_kind: "compile",
                            index,
                            chunk: chunk.to_owned(),
                        });
                    } else {
                        if colored {
                            print!("\x1b[34m{chunk}\x1b[0m");
                        } else {
                            print!("{chunk}");
                        }
                        let _ = io::stdout().flush();
                    }
                },
            ) {
                ModelTaskOutcome::Completed(Ok(response)) => {
                    if !buffer_before_display {
                        if let Some(sink) = on_event.as_deref_mut() {
                            sink(HintStreamEvent::End {
                                entry_kind: "compile",
                                index,
                                references: entry.references.clone(),
                            });
                        } else {
                            println!();
                        }
                    }
                    record_exchange(
                        session,
                        tracker,
                        config,
                        messages,
                        &response,
                        level,
                        "调用已配置模型生成编译错误分层提示；响应只有在完整性和位置校验通过后才应用",
                    );
                    if let Err(error) = response.ensure_complete() {
                        println!("模型提示不可用：{error}");
                        streamed.compile.retain(|i| *i != index);
                        if level == HintLevel::Solution {
                            entry.hint = failed_hint(error);
                        }
                        continue;
                    }
                    let content = if validate_anchor {
                        match parse_anchored_compile_hint(
                            &response.content,
                            &entry.diag,
                            source_context,
                        ) {
                            Ok(content) => content,
                            Err(error) => {
                                println!("模型提示未通过位置校验：{error}");
                                record_location_validation_rejection(session, &error);
                                continue;
                            }
                        }
                    } else {
                        format_model_output(&response.content)
                    };
                    // 知识库引用校验：模型输出中的 URL 只能来自本次检索返回的来源。
                    if !reference_urls.is_empty()
                        && crate::agent::llm::validate_model_citations(&content, &reference_urls)
                            > 0
                    {
                        record_citation_validation_rejection(session, &content);
                        println!("模型提示包含未经检索确认的资料链接，已拒绝该回复。");
                        streamed.compile.retain(|i| *i != index);
                        continue;
                    }
                    if buffer_before_display && !streamed.paginated {
                        if let Some(sink) = on_event.as_deref_mut() {
                            sink(HintStreamEvent::Start {
                                entry_kind: "compile",
                                index,
                                prefix: compile_prefixes[index].clone(),
                            });
                            sink(HintStreamEvent::Delta {
                                entry_kind: "compile",
                                index,
                                chunk: content.clone(),
                            });
                            sink(HintStreamEvent::End {
                                entry_kind: "compile",
                                index,
                                references: entry.references.clone(),
                            });
                        } else {
                            print!("\n{}", compile_prefixes[index]);
                            if colored {
                                print!("\x1b[34m{content}\x1b[0m");
                            } else {
                                print!("{content}");
                            }
                            println!();
                            for reference in &entry.references {
                                print!("  {}", reference.to_text());
                            }
                            let _ = io::stdout().flush();
                        }
                        streamed.compile.push(index);
                    }
                    self.cache.insert(key, content.clone());
                    entry.hint = Hint::new(level, content);
                    if on_event.is_none() {
                        model_call_finished(current, total);
                    }
                }
                ModelTaskOutcome::Completed(Err(error)) => {
                    if let Some(sink) = on_event.as_deref_mut() {
                        sink(HintStreamEvent::Status(format!(
                            "模型提示生成失败（{current}/{total}）：{error}"
                        )));
                    } else {
                        model_call_failed(current, total, &error);
                    }
                    if level == HintLevel::Solution {
                        entry.hint = failed_hint(error);
                    }
                }
                ModelTaskOutcome::Cancelled => {
                    if let Some(sink) = on_event.as_deref_mut() {
                        sink(HintStreamEvent::Status(format!(
                            "■ 模型提示已取消（{current}/{total}）。"
                        )));
                    } else {
                        model_call_cancelled(current, total);
                    }
                    if level == HintLevel::Solution {
                        entry.hint = cancelled_hint();
                    }
                    return streamed;
                }
            }
        }

        let (batched, cancelled) = self.enrich_test_batches(
            report,
            assignment,
            source_context,
            &profile_summary,
            tracker,
            session,
            interactive,
        );
        if cancelled {
            return streamed;
        }
        for (index, entry) in report.test_entries.iter_mut().enumerate() {
            if batched.contains(&index) {
                continue;
            }
            let level = entry.hint.level;
            if !model_enriches(level) {
                continue;
            }
            current += 1;
            let scoped_source =
                crate::agent::context::limit_source(source_context, self.policy.source);
            let test_refs: Vec<String> = entry
                .references
                .iter()
                .map(|reference| reference.url.clone())
                .collect();
            let messages =
                if level == HintLevel::Concept && !entry.classified.knowledge_points.is_empty() {
                    concept_hint_messages_with_references(
                        &entry.classified,
                        &profile_summary,
                        &test_refs,
                        self.language,
                    )
                } else {
                    test_hint_messages_for_language(
                        assignment,
                        &scoped_source,
                        &entry.result,
                        &entry.classified,
                        level,
                        &entry.hint.content,
                        &profile_summary,
                        self.language,
                    )
                };
            let key = serde_json::json!(messages).to_string();
            if let Some(content) = self.cache.get(&key) {
                entry.hint = Hint::new(level, content.clone());
                record_cache_hit(session, level);
                continue;
            }
            if !tracker.check_budget() {
                if level == HintLevel::Solution {
                    entry.hint = budget_hint();
                }
                continue;
            }
            if on_event.is_none() {
                model_call_started(level, current, total, interactive);
            }
            if !streamed.paginated {
                if let Some(sink) = on_event.as_deref_mut() {
                    sink(HintStreamEvent::Start {
                        entry_kind: "test",
                        index,
                        prefix: test_prefixes[index].clone(),
                    });
                } else {
                    print!("\n{}", test_prefixes[index]);
                    let _ = io::stdout().flush();
                }
                streamed.tests.push(index);
            }
            match run_recorded_model_task_with_cancel(
                Arc::clone(model),
                &messages,
                interactive,
                self.cancel.clone(),
                ModelTaskKind::Hint(level),
                session,
                |chunk| {
                    if streamed.paginated {
                        return;
                    }
                    if let Some(sink) = on_event.as_deref_mut() {
                        sink(HintStreamEvent::Delta {
                            entry_kind: "test",
                            index,
                            chunk: chunk.to_owned(),
                        });
                    } else if colored {
                        print!("\x1b[34m{chunk}\x1b[0m");
                        let _ = io::stdout().flush();
                    } else {
                        print!("{chunk}");
                        let _ = io::stdout().flush();
                    }
                },
            ) {
                ModelTaskOutcome::Completed(Ok(response)) => {
                    if !streamed.paginated {
                        if let Some(sink) = on_event.as_deref_mut() {
                            sink(HintStreamEvent::End {
                                entry_kind: "test",
                                index,
                                references: entry.references.clone(),
                            });
                        } else {
                            println!();
                            for reference in &entry.references {
                                print!("  {}", reference.to_text());
                            }
                            let _ = io::stdout().flush();
                        }
                    }
                    record_exchange(
                        session,
                        tracker,
                        config,
                        messages,
                        &response,
                        level,
                        "使用已配置模型生成测试失败分层提示",
                    );
                    if let Err(error) = response.ensure_complete() {
                        if on_event.is_none() {
                            println!("模型提示不可用：{error}");
                        }
                        streamed.tests.retain(|i| *i != index);
                        if level == HintLevel::Solution {
                            entry.hint = failed_hint(error);
                        }
                        continue;
                    }
                    let content = format_model_output(&response.content);
                    self.cache.insert(key, content.clone());
                    entry.hint = Hint::new(level, content);
                    if on_event.is_none() {
                        model_call_finished(current, total);
                    }
                }
                ModelTaskOutcome::Completed(Err(error)) => {
                    if let Some(sink) = on_event.as_deref_mut() {
                        sink(HintStreamEvent::Status(format!(
                            "模型提示生成失败（{current}/{total}）：{error}"
                        )));
                    } else {
                        model_call_failed(current, total, &error);
                    }
                    if level == HintLevel::Solution {
                        entry.hint = failed_hint(error);
                    }
                }
                ModelTaskOutcome::Cancelled => {
                    if let Some(sink) = on_event.as_deref_mut() {
                        sink(HintStreamEvent::Status(format!(
                            "■ 模型提示已取消（{current}/{total}）。"
                        )));
                    } else {
                        model_call_cancelled(current, total);
                    }
                    if level == HintLevel::Solution {
                        entry.hint = cancelled_hint();
                    }
                    return streamed;
                }
            }
        }
        streamed
    }
}

fn record_cache_hit(session: &mut Session, level: HintLevel) {
    session.add_step(
        StepBuilder::new(session.step_count())
            .decision(AgentDecision::new(
                "hint_cache",
                format!(
                    "复用 Level {} 已完成提示，无需再次调用模型或消耗 Token；原始诊断证据保留在报告中",
                    hint_level_number(level)
                ),
            ))
            .build(),
    );
}

/// 记录知识库引用校验拒绝：模型输出了未经检索确认的 URL。
fn record_citation_validation_rejection(session: &mut Session, content: &str) {
    let preview: String = content.chars().take(200).collect();
    session.add_step(
        StepBuilder::new(session.step_count())
            .decision(AgentDecision::new(
                "kb_citation_validation",
                format!("模型输出包含未在本次检索结果中的资料链接，已拒绝：{preview}"),
            ))
            .build(),
    );
}

fn record_location_validation_rejection(session: &mut Session, error: &crate::error::PadaError) {
    session.add_step(
        StepBuilder::new(session.step_count())
            .decision(AgentDecision::new(
                "hint_location_validation",
                format!("模型 Level 4 输出未通过诊断位置校验，保留 Rust 基础提示：{error}"),
            ))
            .build(),
    );
}

fn record_exchange(
    session: &mut Session,
    tracker: &mut UsageTracker,
    config: &ModelConfig,
    messages: Vec<crate::agent::llm::ChatMessage>,
    response: &crate::agent::llm::LlmResponse,
    level: HintLevel,
    decision: &str,
) {
    let usage = UsageRecord::from_response(response, config);
    tracker.record(response, config);
    session.record_usage(usage.clone());
    session.add_step(
        StepBuilder::new(session.step_count())
            .llm_exchange(LlmExchange {
                messages,
                response: response.clone(),
                usage: Some(usage),
            })
            .decision(AgentDecision::new(
                format!("level_{}_hint", hint_level_number(level)),
                decision,
            ))
            .build(),
    );
}

fn model_enriches(level: HintLevel) -> bool {
    matches!(
        level,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    )
}

fn hint_level_number(level: HintLevel) -> u8 {
    match level {
        HintLevel::Category => 1,
        HintLevel::Location => 2,
        HintLevel::Concept => 3,
        HintLevel::Direction => 4,
        HintLevel::Solution => 5,
    }
}

fn model_call_started(level: HintLevel, current: usize, total: usize, interactive: bool) {
    if interactive {
        eprintln!(
            "⏳ 正在生成 Level {} 提示（{current}/{total}）· q/cancel 可停止",
            hint_level_number(level)
        );
    } else {
        eprintln!(
            "⏳ 正在生成 Level {} 提示（{current}/{total}）",
            hint_level_number(level)
        );
    }
}

fn model_call_finished(current: usize, total: usize) {
    eprintln!("✓ 模型提示生成完成（{current}/{total}）");
}

fn model_call_failed(current: usize, total: usize, error: &crate::error::PadaError) {
    eprintln!("⚠ 模型提示生成失败（{current}/{total}）：{error}");
}

fn model_call_cancelled(current: usize, total: usize) {
    eprintln!("■ 已取消模型提示生成（{current}/{total}）");
}

/// 清理本地推理模型常见的思维链标签和多余 Markdown 外层，使终端输出稳定可读。
pub fn format_model_output(content: &str) -> String {
    let mut content = content.replace("\r\n", "\n").replace('\r', "\n");
    while let Some(start) = content.find("<think>") {
        if let Some(relative_end) = content[start + 7..].find("</think>") {
            let end = start + 7 + relative_end + 8;
            content.replace_range(start..end, "");
        } else {
            content.truncate(start);
            break;
        }
    }
    let trimmed = content.trim();
    let content = ["```markdown\n", "```md\n"]
        .iter()
        .find_map(|prefix| {
            trimmed
                .strip_prefix(prefix)
                .and_then(|value| value.strip_suffix("```"))
        })
        .unwrap_or(trimmed);

    let mut rendered: Vec<String> = Vec::new();
    let mut previous_blank = false;
    let mut in_code = false;
    for raw_line in content.lines() {
        let line = raw_line.trim_end();
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        if !in_code && line.starts_with('#') && rendered.last().is_some_and(|line| !line.is_empty())
        {
            rendered.push(String::new());
        }
        if line.is_empty() {
            if !previous_blank {
                rendered.push(String::new());
            }
            previous_blank = true;
        } else {
            rendered.push(line.to_owned());
            previous_blank = false;
        }
    }
    while rendered.last().is_some_and(String::is_empty) {
        rendered.pop();
    }
    let rendered = rendered.join("\n");
    if rendered.trim().is_empty() {
        "模型未返回可展示内容。".into()
    } else {
        rendered
    }
}

fn parse_anchored_compile_hint(
    response: &str,
    diag: &crate::analysis::error_parser::CompilerDiagnostic,
    source_context: &str,
) -> crate::error::Result<String> {
    #[derive(serde::Deserialize)]
    struct AnchoredHint {
        #[serde(default)]
        anchor: Option<String>,
        #[serde(default)]
        related_spans: Vec<String>,
        content: String,
    }

    let cleaned = format_model_output(response);
    let evidence = compile_diagnostic_evidence(diag, HintLevel::Direction);
    let Some(primary_id) = evidence.primary_id else {
        return Err(crate::error::PadaError::Parse(
            "诊断没有可校验的主位置".into(),
        ));
    };
    // 兼容会在 JSON 前后添加说明、只返回 Markdown，或省略可由 Rust
    // 确定 anchor 的模型；实际主锚点始终来自编译器证据。
    let parsed = cleaned.match_indices('{').find_map(|(index, _)| {
        serde_json::Deserializer::from_str(&cleaned[index..])
            .into_iter::<AnchoredHint>()
            .next()
            .and_then(std::result::Result::ok)
    });
    let (anchor, related_spans, content) = if let Some(hint) = parsed {
        (
            hint.anchor.unwrap_or_else(|| primary_id.clone()),
            hint.related_spans,
            hint.content,
        )
    } else {
        (primary_id.clone(), Vec::new(), cleaned)
    };
    if anchor != primary_id {
        return Err(crate::error::PadaError::Parse(format!(
            "anchor 应为 {primary_id}，实际为 {}",
            anchor
        )));
    }
    if related_spans
        .iter()
        .any(|id| id == &anchor || !evidence.span_ids.contains(id))
    {
        return Err(crate::error::PadaError::Parse(
            "related_spans 含未知位置或重复主位置".into(),
        ));
    }
    let mut content = normalize_level_four_headings(&format_model_output(&content));
    for heading in ["错误锚点", "位置与原因", "修改方向", "自检问题"] {
        if !content.contains(&format!("### {heading}")) {
            return Err(crate::error::PadaError::Parse(format!(
                "content 缺少“### {heading}”"
            )));
        }
    }
    if !content.contains(&format!("[{anchor}]")) {
        let evidence_line = evidence
            .text
            .lines()
            .find(|line| line.starts_with(&anchor))
            .unwrap_or("编译器标记的主位置");
        let evidence_line = evidence_line
            .strip_prefix(&anchor)
            .map(str::trim_start)
            .unwrap_or(evidence_line);
        let heading = "### 错误锚点";
        if let Some(index) = content.find(heading).map(|index| index + heading.len()) {
            content.insert_str(index, &format!("\n[{anchor}] {evidence_line}"));
        }
    }
    for marker in referenced_span_markers(&content) {
        if !evidence.span_ids.contains(&marker) {
            return Err(crate::error::PadaError::Parse(format!(
                "content 引用了未提供的位置 [{marker}]"
            )));
        }
    }
    if let Some(symbol) = ungrounded_function_reference(&content, &evidence.text, source_context) {
        return Err(crate::error::PadaError::Parse(format!(
            "content 引用了诊断证据中不存在的函数 `{symbol}`"
        )));
    }
    Ok(content)
}

fn normalize_level_four_headings(content: &str) -> String {
    content
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            for heading in ["错误锚点", "位置与原因", "修改方向", "自检问题"] {
                let without_hashes = trimmed.trim_start_matches('#').trim();
                let without_bold = trimmed.trim_matches('*').trim();
                if without_hashes == heading || without_bold == heading {
                    return format!("### {heading}");
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn referenced_span_markers(content: &str) -> Vec<String> {
    content
        .split('[')
        .skip(1)
        .filter_map(|tail| tail.split_once(']').map(|(marker, _)| marker))
        .filter(|marker| {
            marker.len() >= 2
                && matches!(marker.as_bytes()[0], b'P' | b'S')
                && marker[1..]
                    .chars()
                    .all(|character| character.is_ascii_digit())
        })
        .map(str::to_owned)
        .collect()
}

/// 仅拦截指向学生提交中定义但未出现在诊断证据中的干扰函数名，
/// 避免误杀 `iter()`、`clone()`、`len()` 等常见标准库方法。
fn ungrounded_function_reference(
    content: &str,
    evidence: &str,
    source_context: &str,
) -> Option<String> {
    let defined_in_source = extract_defined_functions(source_context);
    let mut rest = content;
    while let Some(open) = rest.find('`') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('`') else {
            break;
        };
        let symbol = &after_open[..close];
        let suffix = after_open[close + 1..].trim_start();
        if suffix.starts_with("函数")
            && is_rust_identifier(symbol)
            && !evidence.contains(symbol)
            && (defined_in_source.is_empty() || defined_in_source.contains(symbol))
        {
            return Some(symbol.to_owned());
        }
        rest = &after_open[close + 1..];
    }

    for word in
        content.split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
    {
        if is_rust_identifier(word)
            && content.contains(&format!("{word}()"))
            && defined_in_source.contains(word)
            && !evidence.contains(word)
        {
            return Some(word.to_owned());
        }
    }
    None
}

fn extract_defined_functions(source: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for line in source.lines() {
        let trimmed = line.trim();
        for keyword in ["fn ", "def "] {
            if let Some(pos) = trimmed.find(keyword) {
                let rest = trimmed[pos + keyword.len()..].trim_start();
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if is_rust_identifier(&name) && name != "main" {
                    names.insert(name);
                }
            }
        }
    }
    names
}

fn is_rust_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && value
            .bytes()
            .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
}

fn budget_hint() -> Hint {
    Hint::new(
        HintLevel::Solution,
        "Token 预算已用尽。请提高 --budget 后重试。",
    )
}

fn unconfigured_hint() -> Hint {
    Hint::new(
        HintLevel::Solution,
        "尚未配置模型。请先在导师模式输入 config。",
    )
}

fn set_unconfigured_solution_hints(report: &mut DiagnosticReport) {
    for entry in &mut report.compile_entries {
        if entry.hint.level == HintLevel::Solution {
            entry.hint = unconfigured_hint();
        }
    }
    for entry in &mut report.test_entries {
        if entry.hint.level == HintLevel::Solution {
            entry.hint = unconfigured_hint();
        }
    }
}

fn cancelled_hint() -> Hint {
    Hint::new(
        HintLevel::Solution,
        "模型提示已取消，可使用 show 或 hint 5 重试。",
    )
}

fn failed_hint(error: impl std::fmt::Display) -> Hint {
    Hint::new(
        HintLevel::Solution,
        format!("LLM 参考方案生成失败：{error}"),
    )
}
