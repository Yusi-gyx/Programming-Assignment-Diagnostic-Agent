//! CLI 事件渲染器：实现 [`EventSink`]，将结构化 [`SessionEvent`] 渲染为终端输出。

use crate::app::events::{
    EventSink, InputMode, ModelCallSummary, NoticeLevel, SessionEvent, TimingsSnapshot,
};
use crate::report::DisclosureMode;
use std::io::{self, IsTerminal, Write};

pub struct CliEventSink {
    stdout_colored: bool,
    stderr_colored: bool,
    heading_printed: bool,
    in_dialogue_stream: bool,
    last_input_mode: InputMode,
    last_hint_level: u8,
}

impl CliEventSink {
    pub fn new() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some();
        Self {
            stdout_colored: io::stdout().is_terminal() && !no_color,
            stderr_colored: io::stderr().is_terminal() && !no_color,
            heading_printed: false,
            in_dialogue_stream: false,
            last_input_mode: InputMode::Tutor,
            last_hint_level: 1,
        }
    }

    pub fn prompt(&self) -> String {
        match self.last_input_mode {
            InputMode::Tutor => format!("pada[{}]> ", self.last_hint_level),
            InputMode::Dialogue => "pada[对话]> ".into(),
        }
    }

    fn print_report_heading(&mut self, hint_level: u8, disclosure: DisclosureMode) {
        if self.heading_printed {
            return;
        }
        self.heading_printed = true;
        let mode_badge = match disclosure {
            DisclosureMode::Progressive => "",
            DisclosureMode::FullEvidence => " · 完整证据",
        };
        println!(
            "\n━━ {} · {}{} ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━",
            style("诊断结果", "1;36", self.stdout_colored),
            style(&format!("Hint {hint_level}"), "1;33", self.stdout_colored),
            mode_badge
        );
    }
}

impl Default for CliEventSink {
    fn default() -> Self {
        Self::new()
    }
}

impl EventSink for CliEventSink {
    fn emit(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::SessionStarted {
                language,
                hint_level,
                ..
            } => {
                self.last_hint_level = hint_level;
                eprintln!("诊断语言：{language}");
            }
            SessionEvent::StageProgress {
                stage,
                total,
                label,
                detail,
            } => {
                if label == "运行外部测试" || label == "运行原生测试" || label == "二次验证"
                {
                    eprintln!("{detail}");
                    if label == "二次验证" {
                        println!("✓ 已执行{label}：{detail}");
                    }
                } else {
                    eprintln!(
                        "{} {}  {}",
                        style(&format!("▶ [{stage}/{total}]"), "1;36", self.stderr_colored),
                        style(&label, "1", self.stderr_colored),
                        style(&detail, "2", self.stderr_colored)
                    );
                }
            }
            SessionEvent::TestRunSummary { formatted, .. } => {
                print!("{formatted}");
                let _ = io::stdout().flush();
            }
            SessionEvent::HintStreamStart { prefix, .. } => {
                if !self.heading_printed {
                    self.print_report_heading(self.last_hint_level, DisclosureMode::Progressive);
                }
                print!("\n{prefix}");
                let _ = io::stdout().flush();
            }
            SessionEvent::HintStreamDelta { chunk, .. } => {
                if self.stdout_colored {
                    print!("\x1b[34m{chunk}\x1b[0m");
                } else {
                    print!("{chunk}");
                }
                let _ = io::stdout().flush();
            }
            SessionEvent::HintStreamEnd { references, .. } => {
                println!();
                for reference in references {
                    print!("  {}", reference.to_text());
                }
                let _ = io::stdout().flush();
            }
            SessionEvent::DiagnosticReportReady {
                hint_level,
                disclosure,
                text,
                colored_text,
                streamed_compile,
                streamed_tests,
                compile_entries,
                test_entries,
                ..
            } => {
                self.last_hint_level = hint_level;
                self.print_report_heading(hint_level, disclosure);
                let all_streamed = streamed_compile.len() == compile_entries.len()
                    && streamed_tests.len() == test_entries.len()
                    && (!compile_entries.is_empty() || !test_entries.is_empty());
                if !all_streamed {
                    let body = if self.stdout_colored {
                        colored_text
                    } else {
                        text
                    };
                    print!("{body}");
                }
                println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
                let _ = io::stdout().flush();
                self.heading_printed = false;
            }
            SessionEvent::DialogueStarted { level, .. } => {
                self.in_dialogue_stream = true;
                println!("\n[对话回复 · Level {level}]");
                let _ = io::stdout().flush();
            }
            SessionEvent::DialogueDelta { chunk } => {
                print!("{chunk}");
                let _ = io::stdout().flush();
            }
            SessionEvent::DialogueFinished { redactions, .. } => {
                if self.in_dialogue_stream {
                    println!();
                    self.in_dialogue_stream = false;
                }
                if redactions > 0 {
                    println!(
                        "⚠ 已隐藏 {redactions} 处疑似直接修改代码（对话模式不提供针对你代码的修改示例）。"
                    );
                }
                let _ = io::stdout().flush();
            }
            SessionEvent::Notice { level, message } => {
                if message.contains("已跳过")
                    || message.starts_with("会话已保存")
                    || message.starts_with("思考策略：")
                    || message.starts_with("诊断语言：")
                    || message.starts_with("提示：Rust 官方知识库尚未同步")
                    || message.contains("项目原生测试完成")
                {
                    eprintln!("{message}");
                } else {
                    match level {
                        NoticeLevel::Error => eprintln!("✗ {message}"),
                        NoticeLevel::Warning => println!("{message}"),
                        NoticeLevel::Success | NoticeLevel::Info => println!("{message}"),
                    }
                }
                let _ = io::stdout().flush();
            }
            SessionEvent::StatsUpdated {
                timings,
                model_calls,
                ..
            } => {
                if let Some(timings) = timings {
                    print_diagnostic_statistics(&timings, &model_calls, self.stdout_colored);
                } else if !model_calls.is_empty() {
                    print_model_statistics(&model_calls, self.stdout_colored);
                }
            }
            SessionEvent::AwaitingInput {
                mode, hint_level, ..
            } => {
                self.last_input_mode = mode;
                self.last_hint_level = hint_level;
            }
            SessionEvent::SessionEnded { .. } => {}
        }
    }
}

fn print_diagnostic_statistics(
    timings: &TimingsSnapshot,
    calls: &[ModelCallSummary],
    colored: bool,
) {
    let input_tokens: usize = calls.iter().map(|c| c.input_tokens).sum();
    let output_tokens: usize = calls.iter().map(|c| c.output_tokens).sum();
    let total_cost: f64 = calls.iter().map(|c| c.cost).fold(0.0, |acc, c| acc + c);
    let title = style("本轮诊断统计", "1;36", colored);
    println!("\n┌─ {title} ─────────────────────────────");
    println!(
        "│ 耗时  读取输入 {} / 编译检查 {}",
        format_ms(timings.input_ms),
        format_ms(timings.compile_ms)
    );
    println!(
        "│       分析与测试 {} / 二次验证 {} / 报告渲染 {}",
        format_ms(timings.analysis_ms),
        format_ms(timings.verification_ms),
        format_ms(timings.report_ms)
    );
    print_calls(calls, colored);
    println!(
        "│ {}  输入 {} / 输出 {} / 合计 {} / 成本 {:.6}",
        style("Token 合计", "1;33", colored),
        input_tokens,
        output_tokens,
        input_tokens + output_tokens,
        total_cost
    );
    println!("└──────────────────────────────────────");
}

fn print_model_statistics(calls: &[ModelCallSummary], colored: bool) {
    let input_tokens: usize = calls.iter().map(|c| c.input_tokens).sum();
    let output_tokens: usize = calls.iter().map(|c| c.output_tokens).sum();
    let total_cost: f64 = calls.iter().map(|c| c.cost).fold(0.0, |acc, c| acc + c);
    println!(
        "\n┌─ {} ─────────────────────────────",
        style("本次模型调用统计", "1;36", colored)
    );
    print_calls(calls, colored);
    println!(
        "│ {}  输入 {} / 输出 {} / 合计 {} / 成本 {:.6}",
        style("Token 合计", "1;33", colored),
        input_tokens,
        output_tokens,
        input_tokens + output_tokens,
        total_cost
    );
    println!("└──────────────────────────────────────");
}

fn print_calls(calls: &[ModelCallSummary], colored: bool) {
    for (index, call) in calls.iter().enumerate() {
        if call.cancelled || call.failed {
            println!(
                "│   模型{} / 耗时 {} / API 用量未知",
                if call.cancelled {
                    "已取消"
                } else {
                    "失败"
                },
                format_ms(call.total_ms)
            );
            continue;
        }
        println!(
            "│ {} #{} {} · Prompt 构建 {} / API TTFT {} / LLM 总耗时 {}",
            style("模型调用", "1;35", colored),
            index + 1,
            call.model,
            format_ms(call.prompt_build_ms),
            call.api_ttft_ms
                .map(format_ms)
                .unwrap_or_else(|| "未返回".into()),
            format_ms(call.total_ms)
        );
        println!(
            "│   Input Token {} / Output Token {}",
            call.input_tokens, call.output_tokens
        );
        println!(
            "│   首个响应事件 {} / 首个推理块 {} / 推理 Token {} / 结束原因 {}{}",
            call.api_first_event_ms
                .map(format_ms)
                .unwrap_or_else(|| "未记录".into()),
            call.api_first_reasoning_ms
                .map(format_ms)
                .unwrap_or_else(|| "未记录".into()),
            call.reasoning_tokens
                .map(|n| n.to_string())
                .unwrap_or_else(|| "API 未提供".into()),
            call.finish_reason.as_deref().unwrap_or("未提供"),
            if call.json_fallback {
                " / JSON 响应"
            } else {
                ""
            }
        );
    }
}

pub fn format_ms(ms: u64) -> String {
    if ms >= 1_000 {
        format!("{:.2} s", ms as f64 / 1_000.0)
    } else {
        format!("{ms} ms")
    }
}

pub fn style(text: &str, code: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}
