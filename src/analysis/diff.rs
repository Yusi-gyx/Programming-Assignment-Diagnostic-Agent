//! 多轮诊断差异：根据稳定的编译器证据与测试名称比较前后两轮。
use crate::models::TestResult;
use crate::report::DiagnosticReport;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompileIssue {
    fingerprint: String,
    label: String,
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
            } else {
                resolved.push(previous.label.clone());
            }
        }
        let introduced = current
            .compile_issues
            .iter()
            .enumerate()
            .filter(|(index, _)| !matched[*index])
            .map(|(_, issue)| issue.label.clone())
            .collect();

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
}

impl DiagnosisDiff {
    pub fn has_changes(&self) -> bool {
        !self.resolved.is_empty()
            || !self.introduced.is_empty()
            || !self.tests_improved.is_empty()
            || !self.tests_regressed.is_empty()
    }

    pub fn to_text(&self) -> String {
        let mut output = String::from("本轮变化：\n");
        if !self.has_changes() {
            output.push_str("  = 未检测到诊断变化\n");
        }
        push_lines(&mut output, "✓ 已解决", &self.resolved);
        push_lines(&mut output, "! 新出现", &self.introduced);
        push_lines(&mut output, "= 仍存在", &self.remaining);
        push_lines(&mut output, "✓ 测试转为通过", &self.tests_improved);
        push_lines(&mut output, "! 测试转为失败", &self.tests_regressed);
        push_lines(&mut output, "= 测试仍失败", &self.tests_still_failing);
        output
    }

    pub fn to_markdown(&self) -> String {
        let mut output = String::from("## 本轮变化\n\n");
        if !self.has_changes() {
            output.push_str("- 未检测到诊断变化\n");
        }
        push_markdown(&mut output, "已解决", &self.resolved);
        push_markdown(&mut output, "新出现", &self.introduced);
        push_markdown(&mut output, "仍存在", &self.remaining);
        push_markdown(&mut output, "测试转为通过", &self.tests_improved);
        push_markdown(&mut output, "测试转为失败", &self.tests_regressed);
        push_markdown(&mut output, "测试仍失败", &self.tests_still_failing);
        output.push('\n');
        output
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
