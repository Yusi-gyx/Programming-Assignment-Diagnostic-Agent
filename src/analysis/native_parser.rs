//! GCC / Clang 文本诊断解析器
//!
//! 把 `file:line:col: severity: message` 形式的文本诊断归一化为
//! [`CompilerDiagnostic`]。GCC/Clang 没有错误码，分类依据消息关键词，
//! 在 `analysis::classifier` 完成。
//!
//! 输入格式（节选）：
//!
//! ```text
//! main.c:3:5: error: expected ';' before 'return'
//! main.c:5:1: fatal error: foo.h: No such file or directory
//! main.c:2:8: warning: unused variable 'x' [-Wunused-variable]
//! main.c:3:5: note: to match this '('
//! /usr/bin/ld: main.c:(.text+0x24): undefined reference to `sum'
//! ```
//!
//! `note:` 行附加到前一条诊断的 notes；链接器错误没有行列位置，按消息保留。

use crate::analysis::error_parser::{CompilerDiagnostic, DiagnosticSpan, Severity, SourceLocation};
use crate::language::Language;

/// 解析 GCC/Clang 输出（stderr）为结构化诊断。
pub fn parse_native_diagnostics(
    output: &str,
    language: Language,
    tool: &str,
) -> Vec<CompilerDiagnostic> {
    let mut diagnostics: Vec<CompilerDiagnostic> = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 链接器错误：`/usr/bin/ld: ... undefined reference to `x'`
        if trimmed.contains("undefined reference to") {
            diagnostics.push(CompilerDiagnostic::new(
                language,
                tool,
                Severity::Error,
                None,
                trimmed.to_owned(),
            ));
            continue;
        }
        let Some((file, line_no, column, severity, message)) = parse_native_line(trimmed) else {
            continue;
        };
        match severity.as_str() {
            "note" => {
                if let Some(last) = diagnostics.last_mut() {
                    last.notes.push(message);
                }
            }
            _ => {
                let severity = if severity.contains("error") {
                    Severity::Error
                } else {
                    Severity::Warning
                };
                let mut diagnostic =
                    CompilerDiagnostic::new(language, tool, severity, None, message);
                diagnostic.location = Some(SourceLocation {
                    file: file.clone(),
                    line: line_no,
                    column,
                });
                diagnostic.spans = vec![DiagnosticSpan {
                    file,
                    line_start: line_no,
                    line_end: line_no,
                    column_start: column,
                    column_end: column,
                    is_primary: true,
                    label: None,
                    text: vec![],
                    suggested_replacement: None,
                    suggestion_applicability: None,
                }];
                diagnostics.push(diagnostic);
            }
        }
    }
    diagnostics
}

/// 匹配 `file:line:col: severity: message`（列号可缺省，severity 为
/// `error` / `fatal error` / `warning` / `note`）。
fn parse_native_line(line: &str) -> Option<(String, usize, usize, String, String)> {
    let first_colon = line.find(':')?;
    let file = &line[..first_colon];
    if file.is_empty() || file.contains(char::is_whitespace) {
        return None;
    }
    let rest = &line[first_colon + 1..];
    let (line_str, rest) = rest.split_once(':')?;
    let line_no: usize = line_str.trim().parse().ok()?;
    // GCC 的 `file:line: error: ...` 没有列号；列段不是数字时按无列号处理。
    let (column, rest) = match rest.split_once(':') {
        Some((column_str, remaining)) if column_str.trim().parse::<usize>().is_ok() => {
            (column_str.trim().parse::<usize>().ok()?, remaining)
        }
        _ => (1, rest),
    };
    let rest = rest.trim_start();
    let mut split = rest.splitn(2, ": ");
    let level = split.next()?.trim();
    let message = split.next()?.trim().to_owned();
    let valid = matches!(level, "error" | "fatal error" | "warning" | "note");
    if !valid || message.is_empty() {
        return None;
    }
    Some((file.to_owned(), line_no, column, level.to_owned(), message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clang_style_diagnostics() {
        let output = "\
main.c:3:5: error: expected ';' before 'return'
main.c:3:12: note: to match this '('
main.c:2:8: warning: unused variable 'x' [-Wunused-variable]
";
        let diags = parse_native_diagnostics(output, Language::C, "clang");
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].severity, Severity::Error);
        assert_eq!(diags[0].message, "expected ';' before 'return'");
        assert_eq!(diags[0].location.as_ref().unwrap().file, "main.c");
        assert_eq!(diags[0].location.as_ref().unwrap().line, 3);
        assert_eq!(diags[0].location.as_ref().unwrap().column, 5);
        assert_eq!(diags[0].notes, vec!["to match this '('".to_owned()]);
        assert_eq!(diags[1].severity, Severity::Warning);
    }

    #[test]
    fn parses_gcc_style_without_column() {
        let output = "main.c:4: error: expected declaration or statement at end of input\n";
        let diags = parse_native_diagnostics(output, Language::C, "gcc");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].location.as_ref().unwrap().line, 4);
        assert!(diags[0].message.contains("expected declaration"));
    }

    #[test]
    fn parses_linker_undefined_reference() {
        let output = "/usr/bin/ld: main.c:(.text+0x24): undefined reference to `sum'\ncollect2: error: ld returned 1 exit status\n";
        let diags = parse_native_diagnostics(output, Language::C, "gcc");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("undefined reference to `sum'"));
        assert!(diags[0].location.is_none());
    }
}
