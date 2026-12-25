//! 诊断报告格式化（开发计划第 12 步 + 严格逐级隐藏披露控制）
//!
//! 职责：
//! - 将编译诊断与测试失败格式化为人类可读的文本与 Markdown 报告
//! - 默认采用 [`DisclosureMode::Progressive`]（严格逐级隐藏），避免低提示等级
//!   提前暴露错误位置、错误码、知识点、编译器完整消息或测试期望/实际输出
//! - 支持 [`DisclosureMode::FullEvidence`]（`--show-evidence` / `/evidence`）或
//!   [`DiagnosticReport::to_full_text`]（供轨迹审计和对话上下文使用）

use crate::analysis::diff::DiagnosisDiff;
use crate::analysis::error_parser::CompilerDiagnostic;
use crate::analysis::hint::{Hint, format_location, hint_level_as_number, knowledge_point_text};
use crate::models::{Diagnostic, HintLevel, TestResult};
use serde::{Deserialize, Serialize};

// ============================================================
// 证据披露模式
// ============================================================

/// 诊断证据的披露模式。
///
/// - `Progressive`（默认）：严格按照每条目的 `HintLevel` 逐级披露：
///   - Level 1：仅错误类别与 Level 1 提示
///   - Level 2：增加位置（及主 span 源码行）或失败测试用例名
///   - Level 3：增加错误码、知识点、官方知识库推荐与概念提示
///   - Level 4–5：完整展示编译器消息、测试期望/实际输出、运行错误与修改方向/参考方案
/// - `FullEvidence`：始终显示完整编译/测试证据（对应 `--show-evidence` / `/evidence`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisclosureMode {
    #[default]
    Progressive,
    FullEvidence,
}

// ============================================================
// 报告条目
// ============================================================

/// 一条编译诊断的报告条目。
#[derive(Debug, Clone)]
pub struct CompileReportEntry {
    /// 原始编译器/解释器诊断（含语言、工具、位置、错误码、消息）
    pub diag: CompilerDiagnostic,
    /// 分类结果（含错误类别、知识点、置信度）
    pub classified: Diagnostic,
    /// 分层提示
    pub hint: Hint,
    /// 知识库推荐的官方资料（只来自本地索引的真实记录；可为空）。
    pub references: Vec<KbRecommendation>,
}

/// 报告与 Web 共用的知识库推荐展示模型。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KbRecommendation {
    pub title: String,
    pub section: String,
    pub url: String,
    pub reason: String,
    pub source_name: String,
    pub version: String,
}

impl KbRecommendation {
    /// 单行终端摘要。
    pub fn to_text(&self) -> String {
        format!(
            "官方资料：{} — {}（版本 {}）\n    {} \n    相关性：{}\n",
            self.section, self.url, self.version, self.title, self.reason
        )
    }
}

/// 一条测试失败的报告条目。
#[derive(Debug, Clone)]
pub struct TestReportEntry {
    /// 测试结果
    pub result: TestResult,
    /// 测试失败分类及由模型映射的知识点
    pub classified: Diagnostic,
    /// 分层提示
    pub hint: Hint,
    /// 知识库推荐的官方资料（严格同语言，只来自本地索引的真实记录；可为空）。
    pub references: Vec<KbRecommendation>,
}

// ============================================================
// 诊断报告
// ============================================================

/// 从测试运行期错误文本中确定性提取的位置、源码行与异常/Sanitizer 类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEvidence {
    pub location: Option<String>,
    pub source_line: Option<usize>,
    pub source_snippet: Option<String>,
    pub exception_kind: Option<String>,
}

/// 按语言确定性解析 Python Traceback 或 C/C++ UBSan/ASan 运行时错误，并补全源码行。
pub fn extract_runtime_evidence(
    language: crate::language::Language,
    runtime_error: &str,
) -> Option<RuntimeEvidence> {
    use crate::analysis::native_parser::{parse_native_runtime_error, read_source_line};
    use crate::analysis::python_parser::parse_python_runtime_traceback;
    use crate::language::Language;

    match language {
        Language::Python => {
            let parsed = parse_python_runtime_traceback(runtime_error)?;
            let (location, source_line, source_snippet) = match parsed.location {
                Some(loc) => {
                    let snippet = read_source_line(&loc.file, loc.line, None)
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                    (
                        Some(format!("{}:{}", loc.file, loc.line)),
                        Some(loc.line),
                        snippet,
                    )
                }
                None => (None, None, None),
            };
            Some(RuntimeEvidence {
                location,
                source_line,
                source_snippet,
                exception_kind: Some(parsed.exception_type),
            })
        }
        Language::C | Language::Cpp => {
            let parsed = parse_native_runtime_error(runtime_error)?;
            let (location, source_line, source_snippet) = match parsed.location {
                Some(loc) => {
                    let snippet = read_source_line(&loc.file, loc.line, None)
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                    (Some(format_location(&loc)), Some(loc.line), snippet)
                }
                None => (None, None, None),
            };
            Some(RuntimeEvidence {
                location,
                source_line,
                source_snippet,
                exception_kind: Some(parsed.kind),
            })
        }
        Language::Rust => None,
    }
}

/// 完整的诊断报告，聚合编译诊断与测试失败。
#[derive(Debug, Clone, Default)]
pub struct DiagnosticReport {
    /// 编译诊断条目
    pub compile_entries: Vec<CompileReportEntry>,
    /// 测试失败条目
    pub test_entries: Vec<TestReportEntry>,
    /// 本轮实际执行的测试总数与通过数；None 表示没有执行测试。
    pub test_run: Option<(usize, usize)>,
    /// 仅在用户执行 recheck 后出现的前后轮确定性差异。
    pub changes: Option<DiagnosisDiff>,
    /// 证据披露模式（默认严格逐级隐藏）。
    pub disclosure: DisclosureMode,
    /// 本次诊断的目标语言（避免纯逻辑错误缺少知识点时回退为 Rust）。
    pub language: Option<crate::language::Language>,
}

impl DiagnosticReport {
    /// 创建空报告（默认采用严格逐级隐藏）。
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_disclosure(mut self, disclosure: DisclosureMode) -> Self {
        self.disclosure = disclosure;
        self
    }

    pub fn with_language(mut self, language: crate::language::Language) -> Self {
        self.language = Some(language);
        self
    }

    /// 推导报告归属语言（优先使用显式 `language`，其次从编译/测试条目推导）。
    pub fn resolved_language(&self) -> crate::language::Language {
        self.language
            .or_else(|| self.compile_entries.first().map(|e| e.diag.language))
            .or_else(|| {
                self.test_entries
                    .first()
                    .and_then(|e| e.classified.knowledge_points.first())
                    .map(|p| p.language())
            })
            .unwrap_or(crate::language::Language::Rust)
    }

    pub fn set_disclosure(&mut self, disclosure: DisclosureMode) {
        self.disclosure = disclosure;
    }

    /// 添加一条编译诊断。
    pub fn add_compile(&mut self, entry: CompileReportEntry) {
        self.compile_entries.push(entry);
    }

    /// 添加一条测试失败。
    pub fn add_test(&mut self, entry: TestReportEntry) {
        self.test_entries.push(entry);
    }

    pub fn set_test_run(&mut self, total: usize, passed: usize) {
        self.test_run = Some((total, passed));
    }

    pub fn set_changes(&mut self, changes: DiagnosisDiff) {
        self.changes = Some(changes);
    }

    /// 报告是否为空（无任何诊断）。
    pub fn is_empty(&self) -> bool {
        self.compile_entries.is_empty() && self.test_entries.is_empty()
    }

    /// 当前报告条目中的最高提示等级（空报告时默认为 Category）。
    pub fn effective_level(&self) -> HintLevel {
        self.compile_entries
            .iter()
            .map(|entry| entry.hint.level)
            .chain(self.test_entries.iter().map(|entry| entry.hint.level))
            .max_by_key(|level| hint_level_as_number(*level))
            .unwrap_or(HintLevel::Category)
    }

    /// 格式化为控制台文本（遵循 `self.disclosure`）。
    pub fn to_text(&self) -> String {
        self.render_text_excluding(&[], &[], self.disclosure)
    }

    /// 始终输出完整证据文本（供历史审计轨迹与对话上下文使用，不受逐级隐藏影响）。
    pub fn to_full_text(&self) -> String {
        self.render_text_excluding(&[], &[], DisclosureMode::FullEvidence)
    }

    /// 面向真实终端的彩色文本。重定向到文件时应继续使用 [`Self::to_text`]。
    pub fn to_colored_text(&self) -> String {
        self.to_colored_text_excluding(&[], &[])
    }

    pub fn to_text_excluding(&self, compile: &[usize], tests: &[usize]) -> String {
        self.render_text_excluding(compile, tests, self.disclosure)
    }

    fn render_text_excluding(
        &self,
        compile: &[usize],
        tests: &[usize],
        disclosure: DisclosureMode,
    ) -> String {
        let mut out = String::new();
        let level = self.effective_level();

        if let Some(changes) = &self.changes {
            out.push_str(&changes.to_text_for_level(level, disclosure));
            out.push('\n');
        }
        for (index, entry) in self.compile_entries.iter().enumerate() {
            if !compile.contains(&index) {
                out.push_str(&format_compile_entry_text(entry, disclosure));
                out.push('\n');
            }
        }
        let report_lang = self.resolved_language();
        for (index, entry) in self.test_entries.iter().enumerate() {
            if !tests.contains(&index) {
                out.push_str(&format_test_entry_text(entry, disclosure, report_lang));
                out.push('\n');
            }
        }
        if self.is_empty() {
            match self.test_run {
                Some((total, passed)) => out.push_str(&format!(
                    "✓ 未发现问题：编译通过，测试 {passed}/{total} 通过。\n"
                )),
                None => out.push_str("✓ 编译通过。\n"),
            }
        }
        out
    }

    pub fn to_colored_text_excluding(&self, compile: &[usize], tests: &[usize]) -> String {
        colorize_report(&self.to_text_excluding(compile, tests))
    }

    /// 按诊断条目生成终端页面，供多条模型提示交互浏览。
    pub fn terminal_pages(&self, colored: bool) -> Vec<String> {
        let disclosure = self.disclosure;
        let level = self.effective_level();
        let report_lang = self.resolved_language();
        let mut pages = self
            .compile_entries
            .iter()
            .map(|entry| format_compile_entry_text(entry, disclosure))
            .chain(
                self.test_entries
                    .iter()
                    .map(|entry| format_test_entry_text(entry, disclosure, report_lang)),
            )
            .map(|page| format!("{page}\n"))
            .collect::<Vec<_>>();
        if let Some(changes) = &self.changes
            && let Some(first) = pages.first_mut()
        {
            first.insert_str(
                0,
                &format!("{}\n", changes.to_text_for_level(level, disclosure)),
            );
        }
        if pages.is_empty() {
            pages.push(self.to_text());
        }
        if colored {
            pages
                .into_iter()
                .map(|page| colorize_report(&page))
                .collect()
        } else {
            pages
        }
    }

    pub fn compile_stream_prefix(&self, index: usize, colored: bool) -> String {
        stream_prefix_compile(&self.compile_entries[index], self.disclosure, colored)
    }

    pub fn test_stream_prefix(&self, index: usize, colored: bool) -> String {
        stream_prefix_test(&self.test_entries[index], self.disclosure, colored)
    }

    /// 格式化为 Markdown（遵循 `self.disclosure`）。
    pub fn to_markdown(&self) -> String {
        self.render_markdown(self.disclosure)
    }

    /// 始终输出完整证据 Markdown（用于需要完整档案的场景）。
    pub fn to_full_markdown(&self) -> String {
        self.render_markdown(DisclosureMode::FullEvidence)
    }

    fn render_markdown(&self, disclosure: DisclosureMode) -> String {
        let mut out = String::new();
        let level = self.effective_level();

        out.push_str("# 诊断报告\n\n");

        if let Some(changes) = &self.changes {
            out.push_str(&changes.to_markdown_for_level(level, disclosure));
        }

        if self.is_empty() {
            match self.test_run {
                Some((total, passed)) => out.push_str(&format!(
                    "✅ 未发现问题：编译通过，测试 {passed}/{total} 通过。\n"
                )),
                None => out.push_str("✅ 编译通过。\n"),
            }
            return out;
        }

        if !self.compile_entries.is_empty() {
            out.push_str("## 编译诊断\n\n");
            for entry in &self.compile_entries {
                out.push_str(&format_compile_entry_markdown(entry, disclosure));
                out.push('\n');
            }
        }

        if !self.test_entries.is_empty() {
            let report_lang = self.resolved_language();
            out.push_str("## 测试失败\n\n");
            for entry in &self.test_entries {
                out.push_str(&format_test_entry_markdown(entry, disclosure, report_lang));
                out.push('\n');
            }
        }

        out
    }
}

/// 完整证据模式的测试运行汇总（保留兼容签名）。
pub fn format_test_run(results: &[TestResult], colored: bool) -> String {
    format_test_run_for_level(
        results,
        HintLevel::Solution,
        DisclosureMode::FullEvidence,
        colored,
    )
}

/// 按提示等级和披露模式格式化测试运行汇总。
///
/// - `FullEvidence` 或 Level 4–5：列出全部用例及失败用例的期望/实际/运行错误。
/// - `Progressive` + Level 1：仅显示通过数/总数，不泄露失败用例名、期望/实际输出或运行错误。
/// - `Progressive` + Level 2–3：显示各用例通过/失败状态和用例名，但不泄露期望/实际输出或运行错误。
pub fn format_test_run_for_level(
    results: &[TestResult],
    level: HintLevel,
    disclosure: DisclosureMode,
    colored: bool,
) -> String {
    let passed = results.iter().filter(|result| result.passed).count();
    let failed = results.len().saturating_sub(passed);
    let mut out = format!(
        "\n┌─ {}  {passed}/{} 通过 ─────────────────────\n",
        terminal_style("测试结果", "1;36", colored),
        results.len()
    );
    let show_names =
        failed == 0 || disclosure == DisclosureMode::FullEvidence || level != HintLevel::Category;
    let show_outputs = disclosure == DisclosureMode::FullEvidence
        || matches!(level, HintLevel::Direction | HintLevel::Solution);

    if !show_names {
        if failed > 0 {
            out.push_str(&format!(
                "│ {} 有 {failed} 个测试未通过（输入 /next 查看失败用例，或 /evidence 显示完整证据）\n",
                terminal_style("✗", "1;31", colored)
            ));
        } else {
            out.push_str(&format!(
                "│ {} 全部测试已通过\n",
                terminal_style("✓", "1;32", colored)
            ));
        }
        out.push_str("└────────────────────────────────────────────\n");
        return out;
    }

    for result in results {
        if result.passed {
            out.push_str(&format!(
                "│ {} {}\n",
                terminal_style("✓", "1;32", colored),
                result.name
            ));
        } else {
            out.push_str(&format!(
                "│ {} {}\n",
                terminal_style("✗", "1;31", colored),
                result.name
            ));
            if show_outputs {
                out.push_str(&format!(
                    "│   期望：{}\n",
                    visible_output(&result.expected_output)
                ));
                out.push_str(&format!(
                    "│   实际：{}\n",
                    visible_output(&result.actual_output)
                ));
                if let Some(error) = &result.runtime_error {
                    out.push_str(&format!("│   运行错误：{}\n", visible_output(error)));
                }
            }
        }
    }
    out.push_str("└────────────────────────────────────────────\n");
    out
}

fn visible_output(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        "<空输出>".into()
    } else {
        trimmed.replace('\n', "\\n")
    }
}

fn terminal_style(text: &str, code: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

/// 从主 span 提取不带编译器解释标签的源码行片段，用于 Level 2 定位展示。
fn primary_source_snippet(diag: &CompilerDiagnostic) -> Option<&str> {
    diag.spans
        .iter()
        .find(|span| span.is_primary)
        .or_else(|| diag.spans.first())
        .and_then(|span| span.text.first())
        .map(|line| line.text.trim())
        .filter(|text| !text.is_empty())
}

fn effective_stage(level: HintLevel, disclosure: DisclosureMode) -> HintLevel {
    match disclosure {
        DisclosureMode::FullEvidence => HintLevel::Solution,
        DisclosureMode::Progressive => level,
    }
}

fn stream_prefix_compile(
    entry: &CompileReportEntry,
    disclosure: DisclosureMode,
    colored: bool,
) -> String {
    let stage = effective_stage(entry.hint.level, disclosure);
    let location = entry
        .diag
        .location
        .as_ref()
        .map(format_location)
        .unwrap_or_else(|| "未知位置".into());
    let heading = match stage {
        HintLevel::Category => format!("[{}]", category_label(&entry.classified)),
        HintLevel::Location => format!("[{}] {}", category_label(&entry.classified), location),
        HintLevel::Concept => match entry.diag.code.as_deref() {
            Some(code) => format!(
                "[{}] {}  {}",
                category_label(&entry.classified),
                location,
                code
            ),
            None => format!("[{}] {}", category_label(&entry.classified), location),
        },
        HintLevel::Direction | HintLevel::Solution => format!(
            "[{}] {}  {} ({})",
            category_label(&entry.classified),
            location,
            entry.diag.code.as_deref().unwrap_or("无错误码"),
            entry.diag.message
        ),
    };
    let show_knowledge = matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    );
    let mut text = format!("{heading}\n");
    if show_knowledge {
        let value = knowledge_points_text(&entry.classified);
        text.push_str(&format!("  知识点：{value}\n"));
    }
    text.push_str("  提示：\n");
    if colored {
        format!(
            "{}\n",
            text.lines()
                .map(colorize_line)
                .collect::<Vec<_>>()
                .join("\n")
        )
    } else {
        text
    }
}

fn stream_prefix_test(
    entry: &TestReportEntry,
    disclosure: DisclosureMode,
    colored: bool,
) -> String {
    let stage = effective_stage(entry.hint.level, disclosure);
    let heading = match stage {
        HintLevel::Category => format!("[{}]", test_label(entry)),
        _ => format!("[{}] {}", test_label(entry), entry.result.name),
    };
    let mut text = format!("{heading}\n");
    if matches!(stage, HintLevel::Direction | HintLevel::Solution) {
        text.push_str(&format!(
            "  期望输出：{}\n  实际输出：{}\n",
            visible_output(&entry.result.expected_output),
            visible_output(&entry.result.actual_output),
        ));
        if let Some(error) = &entry.result.runtime_error {
            text.push_str(&format!("  运行错误：{}\n", visible_output(error)));
        }
    }
    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        text.push_str(&format!(
            "  知识点：{}\n",
            knowledge_points_text(&entry.classified)
        ));
    }
    text.push_str("  提示：\n");
    if colored {
        format!(
            "{}\n",
            text.lines()
                .map(colorize_line)
                .collect::<Vec<_>>()
                .join("\n")
        )
    } else {
        text
    }
}

fn colorize_line(line: &str) -> String {
    const RED: &str = "\x1b[31;1m";
    const GREEN: &str = "\x1b[32;1m";
    const YELLOW: &str = "\x1b[33m";
    const BLUE: &str = "\x1b[34;1m";
    const RESET: &str = "\x1b[0m";

    let color = if line.starts_with('[') {
        Some(RED)
    } else if line.trim_start().starts_with("知识点") {
        Some(YELLOW)
    } else if line.trim_start().starts_with("提示") {
        Some(BLUE)
    } else if line.starts_with('✓') || line.starts_with("未发现问题") {
        Some(GREEN)
    } else {
        None
    };
    color
        .map(|value| format!("{value}{line}{RESET}"))
        .unwrap_or_else(|| line.to_owned())
}

fn colorize_report(text: &str) -> String {
    let mut in_multiline_hint = false;
    text.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if line.starts_with('[')
                || trimmed.starts_with("官方资料")
                || trimmed.starts_with("代码：")
            {
                in_multiline_hint = false;
            }
            if trimmed.starts_with("提示") {
                in_multiline_hint = line.trim_end().ends_with([':', '：']);
                return colorize_line(line);
            }
            if in_multiline_hint && !line.is_empty() {
                return format!("\x1b[34;1m{line}\x1b[0m");
            }
            colorize_line(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

// ============================================================
// 格式化函数（内部，纯函数便于测试）
// ============================================================

/// 格式化单条编译诊断为控制台文本。
fn format_compile_entry_text(entry: &CompileReportEntry, disclosure: DisclosureMode) -> String {
    let diag = &entry.diag;
    let classified = &entry.classified;
    let stage = effective_stage(entry.hint.level, disclosure);

    let location_str = diag
        .location
        .as_ref()
        .map(format_location)
        .unwrap_or_else(|| "未知位置".into());

    let mut out = match stage {
        HintLevel::Category => format!("[{}]\n", category_label(classified)),
        HintLevel::Location => {
            let mut s = format!("[{}] {}\n", category_label(classified), location_str);
            if let Some(snippet) = primary_source_snippet(diag) {
                s.push_str(&format!("  代码：{snippet}\n"));
            }
            s
        }
        HintLevel::Concept => match diag.code.as_deref() {
            Some(code) => format!(
                "[{}] {}  {}\n",
                category_label(classified),
                location_str,
                code
            ),
            None => format!("[{}] {}\n", category_label(classified), location_str),
        },
        HintLevel::Direction | HintLevel::Solution => {
            let code_str = diag
                .code
                .as_ref()
                .map(|c| format!("  {} ({})", c, diag.message))
                .unwrap_or_else(|| format!("  ({})", diag.message));
            format!(
                "[{}] {}{}\n",
                category_label(classified),
                location_str,
                code_str
            )
        }
    };

    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        out.push_str(&format!(
            "  知识点：{}\n",
            knowledge_points_text(classified)
        ));
    }

    push_text_hint(&mut out, "  提示：", &entry.hint.content);

    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        for reference in &entry.references {
            out.push_str(&format!("  {}\n", reference.to_text()));
        }
    }

    out
}

/// 格式化单条测试失败为控制台文本。
fn format_test_entry_text(
    entry: &TestReportEntry,
    disclosure: DisclosureMode,
    report_lang: crate::language::Language,
) -> String {
    let result = &entry.result;
    let stage = effective_stage(entry.hint.level, disclosure);
    let trace_lang = entry
        .classified
        .knowledge_points
        .first()
        .map(|p| p.language())
        .unwrap_or(report_lang);
    let rt = result
        .runtime_error
        .as_deref()
        .and_then(|err| extract_runtime_evidence(trace_lang, err));

    let mut out = match stage {
        HintLevel::Category => format!("[{}]\n", test_label(entry)),
        _ => format!("[{}] {}\n", test_label(entry), result.name),
    };

    if stage != HintLevel::Category
        && let Some(ev) = &rt
    {
        if let Some(loc) = &ev.location {
            out.push_str(&format!("  位置：{loc}\n"));
        }
        if let Some(snippet) = &ev.source_snippet {
            out.push_str(&format!("  代码：{snippet}\n"));
        }
    }

    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) && let Some(ev) = &rt
        && let Some(kind) = &ev.exception_kind
    {
        out.push_str(&format!("  异常类型：{kind}\n"));
    }

    if matches!(stage, HintLevel::Direction | HintLevel::Solution) {
        out.push_str(&format!(
            "  期望输出：{}\n",
            visible_output(&result.expected_output)
        ));
        out.push_str(&format!(
            "  实际输出：{}\n",
            visible_output(&result.actual_output)
        ));
        if let Some(error) = &result.runtime_error {
            out.push_str(&format!("  运行错误：{}\n", error.trim()));
        }
    }

    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        out.push_str(&format!(
            "  知识点：{}\n",
            knowledge_points_text(&entry.classified)
        ));
    }

    push_text_hint(&mut out, "  提示：", &entry.hint.content);

    if let Some(guide) = crate::analysis::trace::build_logic_trace_guide(
        trace_lang,
        None,
        &result.expected_output,
        &result.actual_output,
        result.runtime_error.as_deref(),
        entry.hint.level,
        disclosure,
    ) {
        if let Some(diff_hint) = &guide.output_diff_hint {
            out.push_str(&format!("  差异观察：{diff_hint}\n"));
        }
        if !guide.boundary_checks.is_empty() {
            out.push_str(&format!("  边界自检：{}\n", guide.boundary_checks[0]));
        }
        if !guide.trace_steps.is_empty() {
            out.push_str("  手推追踪：\n");
            for (idx, step) in guide.trace_steps.iter().enumerate() {
                out.push_str(&format!("    {}. {step}\n", idx + 1));
            }
        }
    }

    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        for reference in &entry.references {
            out.push_str(&format!("  {}\n", reference.to_text()));
        }
    }

    out
}

/// 格式化单条编译诊断为 Markdown。
fn format_compile_entry_markdown(entry: &CompileReportEntry, disclosure: DisclosureMode) -> String {
    let diag = &entry.diag;
    let classified = &entry.classified;
    let stage = effective_stage(entry.hint.level, disclosure);

    let location_str = diag
        .location
        .as_ref()
        .map(format_location)
        .unwrap_or_else(|| "未知位置".into());

    let mut out = match stage {
        HintLevel::Category | HintLevel::Location => {
            format!("### {}\n\n", category_label(classified))
        }
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution => format!(
            "### {} `{}`\n\n",
            category_label(classified),
            diag.code.as_deref().unwrap_or("无错误码")
        ),
    };

    if stage != HintLevel::Category {
        out.push_str(&format!("- **位置**: `{}`\n", location_str));
    }
    if stage == HintLevel::Location
        && let Some(snippet) = primary_source_snippet(diag)
    {
        out.push_str(&format!("- **代码**: `{snippet}`\n"));
    }
    if matches!(stage, HintLevel::Direction | HintLevel::Solution) {
        out.push_str(&format!("- **消息**: {}\n", diag.message));
    }
    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        out.push_str(&format!(
            "- **知识点**: {}\n",
            knowledge_points_text(classified)
        ));
    }
    push_markdown_hint(&mut out, &entry.hint.content);
    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        for reference in &entry.references {
            out.push_str(&format!(
                "- **官方资料**: [{}]({})（{}，版本 {}）— {}\n",
                reference.section,
                reference.url,
                reference.source_name,
                reference.version,
                reference.reason
            ));
        }
    }

    out
}

/// 格式化单条测试失败为 Markdown。
fn format_test_entry_markdown(
    entry: &TestReportEntry,
    disclosure: DisclosureMode,
    report_lang: crate::language::Language,
) -> String {
    let result = &entry.result;
    let stage = effective_stage(entry.hint.level, disclosure);
    let trace_lang = entry
        .classified
        .knowledge_points
        .first()
        .map(|p| p.language())
        .unwrap_or(report_lang);
    let rt = result
        .runtime_error
        .as_deref()
        .and_then(|err| extract_runtime_evidence(trace_lang, err));

    let mut out = match stage {
        HintLevel::Category => format!("### {}\n\n", test_label(entry)),
        _ => format!("### {}: `{}`\n\n", test_label(entry), result.name),
    };
    if stage != HintLevel::Category
        && let Some(ev) = &rt
    {
        if let Some(loc) = &ev.location {
            out.push_str(&format!("- **位置**: `{loc}`\n"));
        }
        if let Some(snippet) = &ev.source_snippet {
            out.push_str(&format!("- **代码**: `{snippet}`\n"));
        }
    }
    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) && let Some(ev) = &rt
        && let Some(kind) = &ev.exception_kind
    {
        out.push_str(&format!("- **异常类型**: `{kind}`\n"));
    }
    if matches!(stage, HintLevel::Direction | HintLevel::Solution) {
        out.push_str(&format!(
            "- **期望输出**: `{}`\n",
            result.expected_output.trim()
        ));
        out.push_str(&format!(
            "- **实际输出**: `{}`\n",
            result.actual_output.trim()
        ));
        if let Some(error) = &result.runtime_error {
            out.push_str(&format!("- **运行错误**: `{}`\n", error.trim()));
        }
    }
    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        out.push_str(&format!(
            "- **知识点**: {}\n",
            knowledge_points_text(&entry.classified)
        ));
    }
    push_markdown_hint(&mut out, &entry.hint.content);
    if matches!(
        stage,
        HintLevel::Concept | HintLevel::Direction | HintLevel::Solution
    ) {
        for reference in &entry.references {
            out.push_str(&format!(
                "- **官方资料**: [{}]({})（{}，版本 {}）— {}\n",
                reference.section,
                reference.url,
                reference.source_name,
                reference.version,
                reference.reason
            ));
        }
    }

    out
}

fn test_label(_entry: &TestReportEntry) -> &'static str {
    "逻辑错误"
}

fn knowledge_points_text(classified: &Diagnostic) -> String {
    let points = classified
        .knowledge_points
        .iter()
        .map(|point| knowledge_point_text(point))
        .collect::<Vec<_>>();
    if points.is_empty() {
        "待分析".into()
    } else {
        points.join("、")
    }
}

fn push_text_hint(out: &mut String, label: &str, content: &str) {
    if content.contains('\n') {
        out.push_str(label);
        out.push('\n');
        for line in content.lines() {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    } else {
        out.push_str(label);
        out.push_str(content);
        out.push('\n');
    }
}

fn push_markdown_hint(out: &mut String, content: &str) {
    if content.contains('\n') {
        out.push_str("- **提示**:\n\n");
        out.push_str(content.trim());
        out.push_str("\n\n");
    } else {
        out.push_str(&format!("- **提示**: {content}\n\n"));
    }
}

/// 将错误类别转为报告标签。
fn category_label(classified: &Diagnostic) -> &'static str {
    use crate::models::ErrorCategory::*;
    match classified.category {
        CompileError => "编译错误",
        LogicError => "逻辑错误",
    }
}
