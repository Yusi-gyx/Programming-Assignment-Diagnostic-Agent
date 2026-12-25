//! 多轮诊断差异：根据稳定的编译器证据与测试名称比较前后两轮。
//!
//! 渲染时遵循 [`DisclosureMode`]：默认逐级隐藏模式下，低提示等级不会通过
//! 差异块提前泄露错误码、位置、编译器消息或失败用例名。

use crate::models::{HintLevel, TestResult};
use crate::report::{DiagnosticReport, DisclosureMode};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompileIssue {
    fingerprint: String,
    code: String,
    location: String,
    message: String,
    label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompileDiffDetail {
    code: String,
    location: String,
    label: String,
}

impl CompileDiffDetail {
    fn from_issue(issue: &CompileIssue) -> Self {
        Self {
            code: issue.code.clone(),
            location: issue.location.clone(),
            label: issue.label.clone(),
        }
    }

    fn format_for_level(&self, level: HintLevel) -> String {
        match level {
            HintLevel::Category => "编译问题".to_owned(),
            HintLevel::Location => self.location.clone(),
            HintLevel::Concept => format!("{} {}", self.code, self.location),
            HintLevel::Direction | HintLevel::Solution => self.label.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosisSnapshot {
    compile_issues: Vec<CompileIssue>,
    tests: Option<BTreeMap<String, bool>>,
}

impl DiagnosisSnapshot {
    pub fn capture(report: &DiagnosticReport, tests: Option<&[TestResult]>) -> Self {
        let compile_issues = report
            .compile_entries
            .iter()
            .map(|entry| {
                let file = entry
                    .diag
                    .location
                    .as_ref()
                    .map(|location| location.file.as_str())
                    .unwrap_or("");
                let code = entry.diag.code.as_deref().unwrap_or("无错误码");
                let location = entry
                    .diag
                    .location
                    .as_ref()
                    .map(|location| {
                        format!("{}:{}:{}", location.file, location.line, location.column)
                    })
                    .unwrap_or_else(|| "未知位置".into());
                CompileIssue {
                    // 不把行列号放入指纹，代码插入/删除导致位置移动时仍视为同一问题。
                    fingerprint: format!("{code}\0{}\0{file}", entry.diag.message),
                    code: code.to_owned(),
                    location: location.clone(),
                    message: entry.diag.message.clone(),
                    label: format!("{code} {location}（{}）", entry.diag.message),
                }
            })
            .collect();
        let tests = tests.map(|results| {
            results
                .iter()
                .map(|result| (result.name.clone(), result.passed))
                .collect()
        });
        Self {
            compile_issues,
            tests,
        }
    }

    pub fn compare(&self, current: &Self) -> DiagnosisDiff {
        let mut matched = vec![false; current.compile_issues.len()];
        let mut resolved = Vec::new();
        let mut remaining = Vec::new();
        let mut resolved_details = Vec::new();
        let mut remaining_details = Vec::new();
        for previous in &self.compile_issues {
            if let Some((index, issue)) =
                current
                    .compile_issues
                    .iter()
                    .enumerate()
                    .find(|(index, issue)| {
                        !matched[*index] && issue.fingerprint == previous.fingerprint
                    })
            {
                matched[index] = true;
                remaining.push(issue.label.clone());
                remaining_details.push(CompileDiffDetail::from_issue(issue));
            } else {
                resolved.push(previous.label.clone());
                resolved_details.push(CompileDiffDetail::from_issue(previous));
            }
        }
        let mut introduced = Vec::new();
        let mut introduced_details = Vec::new();
        for (index, issue) in current.compile_issues.iter().enumerate() {
            if !matched[index] {
                introduced.push(issue.label.clone());
                introduced_details.push(CompileDiffDetail::from_issue(issue));
            }
        }

        let mut tests_improved = Vec::new();
        let mut tests_regressed = Vec::new();
        let mut tests_still_failing = Vec::new();
        if let (Some(previous), Some(current)) = (&self.tests, &current.tests) {
            for (name, passed) in current {
                match (previous.get(name), passed) {
                    (Some(false), true) => tests_improved.push(name.clone()),
                    (Some(true), false) => tests_regressed.push(name.clone()),
                    (Some(false), false) => tests_still_failing.push(name.clone()),
                    _ => {}
                }
            }
        }
        DiagnosisDiff {
            resolved,
            introduced,
            remaining,
            tests_improved,
            tests_regressed,
            tests_still_failing,
            resolved_details,
            introduced_details,
            remaining_details,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosisDiff {
    pub resolved: Vec<String>,
    pub introduced: Vec<String>,
    pub remaining: Vec<String>,
    pub tests_improved: Vec<String>,
    pub tests_regressed: Vec<String>,
    pub tests_still_failing: Vec<String>,
    resolved_details: Vec<CompileDiffDetail>,
    introduced_details: Vec<CompileDiffDetail>,
    remaining_details: Vec<CompileDiffDetail>,
}

impl DiagnosisDiff {
    pub fn has_changes(&self) -> bool {
        !self.resolved.is_empty()
            || !self.introduced.is_empty()
            || !self.tests_improved.is_empty()
            || !self.tests_regressed.is_empty()
    }

    pub fn to_text(&self) -> String {
        self.to_text_for_level(HintLevel::Solution, DisclosureMode::FullEvidence)
    }

    pub fn to_markdown(&self) -> String {
        self.to_markdown_for_level(HintLevel::Solution, DisclosureMode::FullEvidence)
    }

    /// 按当前提示等级和披露模式格式化终端差异，避免低等级泄露位置/错误码/测试名。
    pub fn to_text_for_level(&self, level: HintLevel, disclosure: DisclosureMode) -> String {
        let mut output = String::from("本轮变化：\n");
        if !self.has_changes() {
            output.push_str("  = 未检测到诊断变化\n");
        }
        if disclosure == DisclosureMode::Progressive && level == HintLevel::Category {
            push_count_line(&mut output, "✓ 已解决", self.resolved.len());
            push_count_line(&mut output, "! 新出现", self.introduced.len());
            push_count_line(&mut output, "= 仍存在", self.remaining.len());
            push_count_line(&mut output, "✓ 测试转为通过", self.tests_improved.len());
            push_count_line(&mut output, "! 测试转为失败", self.tests_regressed.len());
            push_count_line(&mut output, "= 测试仍失败", self.tests_still_failing.len());
            return output;
        }
        let resolved =
            self.compile_items_for_level(&self.resolved, &self.resolved_details, level, disclosure);
        let introduced = self.compile_items_for_level(
            &self.introduced,
            &self.introduced_details,
            level,
            disclosure,
        );
        let remaining = self.compile_items_for_level(
            &self.remaining,
            &self.remaining_details,
            level,
            disclosure,
        );
        push_lines(&mut output, "✓ 已解决", &resolved);
        push_lines(&mut output, "! 新出现", &introduced);
        push_lines(&mut output, "= 仍存在", &remaining);
        push_lines(&mut output, "✓ 测试转为通过", &self.tests_improved);
        push_lines(&mut output, "! 测试转为失败", &self.tests_regressed);
        push_lines(&mut output, "= 测试仍失败", &self.tests_still_failing);
        output
    }

    /// 按当前提示等级和披露模式格式化 Markdown 差异。
    pub fn to_markdown_for_level(&self, level: HintLevel, disclosure: DisclosureMode) -> String {
        let mut output = String::from("## 本轮变化\n\n");
        if !self.has_changes() {
            output.push_str("- 未检测到诊断变化\n");
        }
        if disclosure == DisclosureMode::Progressive && level == HintLevel::Category {
            push_count_markdown(&mut output, "已解决", self.resolved.len());
            push_count_markdown(&mut output, "新出现", self.introduced.len());
            push_count_markdown(&mut output, "仍存在", self.remaining.len());
            push_count_markdown(&mut output, "测试转为通过", self.tests_improved.len());
            push_count_markdown(&mut output, "测试转为失败", self.tests_regressed.len());
            push_count_markdown(&mut output, "测试仍失败", self.tests_still_failing.len());
            output.push('\n');
            return output;
        }
        let resolved =
            self.compile_items_for_level(&self.resolved, &self.resolved_details, level, disclosure);
        let introduced = self.compile_items_for_level(
            &self.introduced,
            &self.introduced_details,
            level,
            disclosure,
        );
        let remaining = self.compile_items_for_level(
            &self.remaining,
            &self.remaining_details,
            level,
            disclosure,
        );
        push_markdown(&mut output, "已解决", &resolved);
        push_markdown(&mut output, "新出现", &introduced);
        push_markdown(&mut output, "仍存在", &remaining);
        push_markdown(&mut output, "测试转为通过", &self.tests_improved);
        push_markdown(&mut output, "测试转为失败", &self.tests_regressed);
        push_markdown(&mut output, "测试仍失败", &self.tests_still_failing);
        output.push('\n');
        output
    }

    fn compile_items_for_level(
        &self,
        raw: &[String],
        details: &[CompileDiffDetail],
        level: HintLevel,
        disclosure: DisclosureMode,
    ) -> Vec<String> {
        if disclosure == DisclosureMode::FullEvidence
            || matches!(level, HintLevel::Direction | HintLevel::Solution)
            || details.len() != raw.len()
        {
            return raw.to_vec();
        }
        details
            .iter()
            .map(|detail| detail.format_for_level(level))
            .collect()
    }
}

fn push_count_line(output: &mut String, heading: &str, count: usize) {
    if count > 0 {
        output.push_str(&format!("  {heading}：{count} 项\n"));
    }
}

fn push_count_markdown(output: &mut String, heading: &str, count: usize) {
    if count > 0 {
        output.push_str(&format!("- **{heading}**：{count} 项\n"));
    }
}

fn push_lines(output: &mut String, heading: &str, values: &[String]) {
    for value in values {
        output.push_str(&format!("  {heading}：{value}\n"));
    }
}

fn push_markdown(output: &mut String, heading: &str, values: &[String]) {
    for value in values {
        output.push_str(&format!("- **{heading}**：{value}\n"));
    }
}
