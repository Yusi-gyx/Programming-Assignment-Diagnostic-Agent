//! 逻辑错误确定性“手推追踪（Trace）”引导。
//!
//! 严格遵循 `DisclosureMode` 门控：
//! - Level 1–2（Progressive）：不输出任何追踪信息（返回 `None`）；
//! - Level 3（Progressive）：仅输出语言相关的边界自检问题，绝不泄露期望/实际输出；
//! - Level 4–5（或 FullEvidence）：基于真实输入/期望/实际输出做确定性差异分析并给出 3 步手推追踪清单。

use crate::language::Language;
use crate::models::HintLevel;
use crate::report::DisclosureMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicTraceGuide {
    /// Level 3+ 可见的语言特定边界自检清单（不包含具体输出值）。
    #[serde(default)]
    pub boundary_checks: Vec<String>,
    /// Level 4+ 可见的确定性输出差异观察（空输出、空白/换行差异、行数差异、数值差 1 等）。
    #[serde(default)]
    pub output_diff_hint: Option<String>,
    /// Level 4+ 可见的 3 步手推追踪指引。
    #[serde(default)]
    pub trace_steps: Vec<String>,
}

/// 按语言、测试证据与当前披露级别确定性构建逻辑错误手推追踪引导。
pub fn build_logic_trace_guide(
    language: Language,
    input: Option<&str>,
    expected: &str,
    actual: &str,
    runtime_error: Option<&str>,
    level: HintLevel,
    disclosure: DisclosureMode,
) -> Option<LogicTraceGuide> {
    let stage = match disclosure {
        DisclosureMode::FullEvidence => HintLevel::Solution,
        DisclosureMode::Progressive => level,
    };

    if matches!(stage, HintLevel::Category | HintLevel::Location) {
        return None;
    }

    let boundary_checks = language_boundary_checks(language);
    if stage == HintLevel::Concept {
        return Some(LogicTraceGuide {
            boundary_checks,
            output_diff_hint: None,
            trace_steps: Vec::new(),
        });
    }

    let output_diff_hint = Some(diagnose_output_difference(expected, actual, runtime_error));
    let input_preview = input.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        let short: String = s.chars().take(48).collect();
        if s.chars().count() > 48 {
            format!("「{short}…」")
        } else {
            format!("「{short}」")
        }
    });

    let step1 = match input_preview {
        Some(preview) => {
            format!("把当前失败用例的输入 {preview} 写在纸上，确认程序读入后的初始变量值。")
        }
        None => {
            "用该失败用例的输入（或构造最小等价输入，如空集合、0、单元素）确认所有变量的初始值。"
                .into()
        }
    };
    let step2 = if runtime_error.is_some() {
        "沿着报错堆栈或异常位置向上回溯，检查越界下标、空值解引用、除零或输入解析失败发生的条件。"
            .into()
    } else {
        "逐轮写出循环首轮、末轮和分支条件里关键变量的值，确认边界条件（< / <=、初值、更新顺序）是否与题意一致。".into()
    };
    let step3 = "对照你手推得到的最终状态与期望输出，定位第一次与预期分歧的那一行逻辑。".into();

    Some(LogicTraceGuide {
        boundary_checks,
        output_diff_hint,
        trace_steps: vec![step1, step2, step3],
    })
}

fn language_boundary_checks(language: Language) -> Vec<String> {
    match language {
        Language::Rust => vec![
            "检查空输入、0、负数或单元素切片时，循环范围（.. 与 ..=）和初始值是否正确。".into(),
            "检查整数类型（usize/i32）减法下溢、整除截断或 Option/Iterator 折叠初值。".into(),
        ],
        Language::C => vec![
            "检查数组下标是否越界（0..n-1）、字符串是否保留 '\\0' 终止符，以及循环条件 < / <=。"
                .into(),
            "检查变量是否在进入循环前正确初始化，以及整数除法或 int 溢出问题。".into(),
        ],
        Language::Cpp => vec![
            "检查容器为空时访问 front()/back()/下标、循环边界 < / <= 以及累加器初始值。".into(),
            "检查 32 位 int 溢出（必要时用 long long）和输入读取（cin / getline）残留换行符。"
                .into(),
        ],
        Language::Python => vec![
            "检查空列表、0、负数和单元素输入时的条件判断与提前 return 缩进层级。".into(),
            "检查 range 边界（左闭右开）、字符串转 int/float 以及可变对象默认参数/浅拷贝。".into(),
        ],
    }
}

fn diagnose_output_difference(expected: &str, actual: &str, runtime_error: Option<&str>) -> String {
    if runtime_error.is_some() {
        return "程序在运行过程中异常退出，优先顺着运行时错误定位触发异常的具体输入和行号。".into();
    }
    if actual.is_empty() && !expected.is_empty() {
        return "实际输出为空，检查是否遗漏打印语句、输出前提前 return，或未处理空输入分支。"
            .into();
    }
    let exp_trim = expected.trim();
    let act_trim = actual.trim();
    if exp_trim == act_trim && expected != actual {
        return "输出内容本身一致，但首尾空白或换行格式与期望不同。".into();
    }
    let exp_compact: String = expected.split_whitespace().collect::<Vec<_>>().join(" ");
    let act_compact: String = actual.split_whitespace().collect::<Vec<_>>().join(" ");
    if exp_compact == act_compact && exp_trim != act_trim {
        return "输出的关键内容一致，但空格数量或换行位置与题目要求不一致。".into();
    }
    let exp_lines: Vec<&str> = exp_trim.lines().collect();
    let act_lines: Vec<&str> = act_trim.lines().collect();
    if exp_lines.len() != act_lines.len() {
        return format!(
            "输出行数不一致：期望 {} 行，实际 {} 行；检查循环次数或是否多/漏打印了换行。",
            exp_lines.len(),
            act_lines.len()
        );
    }
    if let (Ok(e_num), Ok(a_num)) = (exp_trim.parse::<i128>(), act_trim.parse::<i128>())
        && (e_num - a_num).abs() == 1
    {
        return "实际数值与期望恰好相差 1，重点排查边界比较（< 与 <=）、起止下标或计数器初始值。"
            .into();
    }
    if let Some((idx, (e, a))) = exp_lines
        .iter()
        .zip(act_lines.iter())
        .enumerate()
        .find(|(_, (e, a))| e.trim() != a.trim())
    {
        return format!(
            "第 {} 行首次出现差异（期望「{}」，实际「{}」），可从产生该行结果的循环或分支入手追踪。",
            idx + 1,
            e.trim(),
            a.trim()
        );
    }
    "输出与期望不符，建议按下方步骤用当前失败用例逐行手推变量状态。".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_trace_at_level_one_and_two_and_hides_outputs_at_level_three() {
        assert!(
            build_logic_trace_guide(
                Language::Rust,
                Some("1 2 3"),
                "6",
                "5",
                None,
                HintLevel::Category,
                DisclosureMode::Progressive
            )
            .is_none()
        );
        assert!(
            build_logic_trace_guide(
                Language::Rust,
                Some("1 2 3"),
                "6",
                "5",
                None,
                HintLevel::Location,
                DisclosureMode::Progressive
            )
            .is_none()
        );
        let l3 = build_logic_trace_guide(
            Language::Rust,
            Some("1 2 3"),
            "6",
            "5",
            None,
            HintLevel::Concept,
            DisclosureMode::Progressive,
        )
        .unwrap();
        assert!(!l3.boundary_checks.is_empty());
        assert!(l3.output_diff_hint.is_none());
        assert!(l3.trace_steps.is_empty());
    }

    #[test]
    fn detects_empty_output_off_by_one_and_line_count_at_level_four() {
        let empty = build_logic_trace_guide(
            Language::Python,
            Some(""),
            "0",
            "",
            None,
            HintLevel::Direction,
            DisclosureMode::Progressive,
        )
        .unwrap();
        assert!(empty.output_diff_hint.unwrap().contains("实际输出为空"));
        assert_eq!(empty.trace_steps.len(), 3);

        let off_by_one = build_logic_trace_guide(
            Language::C,
            Some("1 2 3"),
            "6",
            "5",
            None,
            HintLevel::Direction,
            DisclosureMode::Progressive,
        )
        .unwrap();
        assert!(off_by_one.output_diff_hint.unwrap().contains("相差 1"));

        let lines = build_logic_trace_guide(
            Language::Cpp,
            None,
            "a\nb\nc",
            "a\nb",
            None,
            HintLevel::Direction,
            DisclosureMode::Progressive,
        )
        .unwrap();
        assert!(
            lines
                .output_diff_hint
                .unwrap()
                .contains("期望 3 行，实际 2 行")
        );
    }
}
