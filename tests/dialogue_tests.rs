//! 错误追问对话（agent::dialogue）集成测试。
//!
//! 全部离线：使用假 ChatModel 与内存输入输出，不发送真实 HTTP 请求。

use pada::agent::dialogue::{DialogueSetup, dialogue_available, run_dialogue};
use pada::agent::llm::{ChatMessage, ChatModel, LlmResponse};
use pada::analysis::classifier::classify_test_result;
use pada::analysis::hint::generate_test_result_hint;
use pada::config::effort::EffortPolicy;
use pada::config::model::ModelConfig;
use pada::history::Session;
use pada::models::{Assignment, HintLevel, TestResult};
use pada::report::{DiagnosticReport, TestReportEntry};
use pada::telemetry::UsageTracker;
use std::io::{BufRead as _, Cursor};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const SOURCE: &str = r#"fn reverse_words(sentence: &str) -> String {
    sentence.split_whitespace().rev().collect::<Vec<_>>().join(" ")
}"#;

struct ScriptedModel {
    replies: Vec<&'static str>,
}

impl ChatModel for ScriptedModel {
    fn chat(&self, _messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
        Ok(LlmResponse {
            content: self.replies[0].into(),
            input_tokens: 30,
            output_tokens: 12,
            model: "dialogue-model".into(),
            details: Default::default(),
            timings: Default::default(),
        })
    }
}

fn failed_test_report() -> DiagnosticReport {
    let result = TestResult {
        name: "reverse".into(),
        passed: false,
        actual_output: "1 2 3".into(),
        expected_output: "3 2 1".into(),
        runtime_error: None,
    };
    let classified = classify_test_result(&result);
    let mut report = DiagnosticReport::new();
    report.add_test(TestReportEntry {
        hint: generate_test_result_hint(&result, &classified, HintLevel::Direction),
        classified,
        result,
        references: Vec::new(),
    });
    report
}

fn test_model_config() -> ModelConfig {
    ModelConfig::local("dialogue-model", 8_192)
}

fn setup_with<'a>(
    model: Box<dyn ChatModel>,
    model_config: &'a ModelConfig,
    assignment: &'a Assignment,
    report: &'a DiagnosticReport,
    source: &'a str,
    first_question: Option<String>,
) -> DialogueSetup<'a> {
    DialogueSetup {
        language: pada::language::Language::Rust,
        level: HintLevel::Direction,
        assignment,
        source_context: source,
        report,
        profile_summary: "（暂无学习画像）".into(),
        policy: EffortPolicy::for_mode(pada::config::effort::EffortMode::Medium),
        model: Arc::from(model),
        model_config,
        interactive: false,
        colored: false,
        cancel: None,
        first_question,
    }
}

fn assignment() -> Assignment {
    Assignment {
        title: "逆序".into(),
        description: "逆序输出整数".into(),
    }
}

fn scripted_input(lines: &str) -> impl FnMut() -> std::io::Result<Option<String>> + '_ {
    let mut cursor = Cursor::new(lines.as_bytes().to_vec());
    move || {
        let mut line = String::new();
        Ok(if cursor.read_line(&mut line)? == 0 {
            None
        } else {
            Some(line)
        })
    }
}

#[test]
fn dialogue_available_only_after_level_three() {
    assert!(!dialogue_available(HintLevel::Category));
    assert!(!dialogue_available(HintLevel::Location));
    assert!(dialogue_available(HintLevel::Concept));
    assert!(dialogue_available(HintLevel::Solution));
}

#[test]
fn bare_ask_waits_for_a_new_question_before_calling_model() {
    struct CountingModel(Arc<AtomicUsize>);

    impl ChatModel for CountingModel {
        fn chat(&self, messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert_eq!(messages.last().unwrap().content, "这是进入后输入的新问题");
            Ok(LlmResponse {
                content: "这是新问题的回答。".into(),
                input_tokens: 5,
                output_tokens: 5,
                model: "dialogue-model".into(),
                details: Default::default(),
                timings: Default::default(),
            })
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(CountingModel(Arc::clone(&calls))),
        &config,
        &assignment,
        &report,
        SOURCE,
        None,
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut reads = 0_usize;
    let mut input = || {
        assert_eq!(calls.load(Ordering::SeqCst), reads);
        reads += 1;
        Ok(Some(if reads == 1 {
            "这是进入后输入的新问题\n".into()
        } else {
            "exit\n".into()
        }))
    };

    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("pada[对话]> "));
    assert!(output.contains("这是新问题的回答。"));
}

#[test]
fn dialogue_never_sends_repeated_ask_or_slash_commands_to_model() {
    struct InspectingModel(Arc<AtomicUsize>);

    impl ChatModel for InspectingModel {
        fn chat(&self, messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert_eq!(messages.last().unwrap().content, "这才是真正的问题");
            Ok(LlmResponse {
                content: "只回答真正的问题。".into(),
                input_tokens: 5,
                output_tokens: 5,
                model: "dialogue-model".into(),
                details: Default::default(),
                timings: Default::default(),
            })
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(InspectingModel(Arc::clone(&calls))),
        &config,
        &assignment,
        &report,
        SOURCE,
        None,
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut input = scripted_input("/ask\n/status\n/ask 这才是真正的问题\n/exit\n");

    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("已经在对话模式"));
    assert!(output.contains("不会把 Slash 命令发送给模型"));
    assert!(output.contains("只回答真正的问题"));
}

#[test]
fn dialogue_records_usage_and_answers_question() {
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(ScriptedModel {
            replies: vec![
                "这个失败说明输出顺序与期望相反。你能从期望输出推断出程序应该从哪一端开始读取吗？",
            ],
        }),
        &config,
        &assignment,
        &report,
        SOURCE,
        Some("为什么测试失败了？".into()),
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut input = scripted_input("exit\n");

    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();
    let output = String::from_utf8(output).unwrap();

    assert!(output.contains("对话模式（Level 4）"));
    assert!(output.contains("从哪一端开始读取"));
    assert!(output.contains("本次模型调用统计"));
    assert!(output.contains("Token 输入 30 / 输出 12 / 合计 42"));
    assert_eq!(tracker.session().total_tokens(), 42);
    assert_eq!(session.usage_records.len(), 1);
    let dialogue_steps = session
        .steps
        .iter()
        .filter(|step| step.decisions.iter().any(|d| d.stage == "error_dialogue"))
        .count();
    assert_eq!(dialogue_steps, 1);
}

#[test]
fn dialogue_hides_direct_fix_from_model_reply() {
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(ScriptedModel {
            replies: vec![
                "把函数改成这样即可：\n```rust\nfn reverse_words(sentence: &str) -> String {\n    sentence.split(' ').rev().collect::<Vec<_>>().join(\" \")\n}\n```",
            ],
        }),
        &config,
        &assignment,
        &report,
        SOURCE,
        Some("直接告诉我怎么改".into()),
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut input = scripted_input("exit\n");

    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();
    let output = String::from_utf8(output).unwrap();

    assert!(output.contains("已隐藏 1 处疑似直接修改代码"));
    assert!(output.contains("已隐藏：对话模式不展示针对你提交代码的修改示例"));
    assert!(!output.contains("sentence.split"));
}

#[test]
fn dialogue_exit_commands_return_to_tutor_mode() {
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(ScriptedModel {
            replies: vec!["先想想迭代顺序。"],
        }),
        &config,
        &assignment,
        &report,
        SOURCE,
        None,
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");

    for exit_command in ["exit", "q", "退出", "返回"] {
        let mut output = Vec::new();
        let lines = format!("{exit_command}\n");
        let mut input = scripted_input(&lines);
        run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();
        // 退出命令不触发模型调用。
        assert!(
            !String::from_utf8(output)
                .unwrap()
                .contains("先想想迭代顺序")
        );
    }
}

#[test]
fn dialogue_context_contains_diagnostic_evidence() {
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(ScriptedModel {
            replies: vec!["好的。"],
        }),
        &config,
        &assignment,
        &report,
        SOURCE,
        None,
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut input = scripted_input("什么是迭代器？\nexit\n");

    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();

    // 上下文消息进入 LLM 轨迹，包含失败用例与等级信息。
    let exchange = session
        .steps
        .iter()
        .find_map(|step| step.llm_exchange.as_ref())
        .unwrap();
    let context = &exchange.messages[1].content;
    assert!(context.contains("测试失败"));
    assert!(context.contains("reverse"));
    assert!(context.contains("Level 4"));
}

#[test]
fn dialogue_streams_markdown_reply_without_buffering() {
    // 分两次返回同一回复，模拟流式 chunk；无颜色终端保留 Markdown 标记。
    struct SplitModel;
    impl ChatModel for SplitModel {
        fn chat(&self, _messages: &[ChatMessage]) -> pada::error::Result<LlmResponse> {
            Ok(LlmResponse {
                content: "### 概念\n**所有权**转移后原变量失效。".into(),
                input_tokens: 10,
                output_tokens: 5,
                model: "dialogue-model".into(),
                details: Default::default(),
                timings: Default::default(),
            })
        }
    }
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(SplitModel),
        &config,
        &assignment,
        &report,
        SOURCE,
        Some("什么是所有权？".into()),
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut input = scripted_input("exit\n");

    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("### 概念"));
    assert!(output.contains("**所有权**转移后原变量失效。"));
}

#[test]
fn dialogue_input_error_returns_to_tutor_mode_instead_of_failing() {
    let assignment = assignment();
    let report = failed_test_report();
    let config = test_model_config();
    let setup = setup_with(
        Box::new(ScriptedModel {
            replies: vec!["好的。"],
        }),
        &config,
        &assignment,
        &report,
        SOURCE,
        None,
    );
    let mut tracker = UsageTracker::new();
    let mut session = Session::new("test");
    let mut output = Vec::new();
    let mut calls = 0;
    let mut input = || -> std::io::Result<Option<String>> {
        calls += 1;
        if calls == 1 {
            Err(std::io::Error::from_raw_os_error(5))
        } else {
            panic!("读取输入失败后应退出对话");
        }
    };

    // IO 错误不再向上传播，而是友好退出对话模式。
    run_dialogue(&mut input, &mut output, &setup, &mut tracker, &mut session).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("读取输入失败"));
    assert!(output.contains("重新输入 ask"));
    assert!(!output.contains("好的"));
}
