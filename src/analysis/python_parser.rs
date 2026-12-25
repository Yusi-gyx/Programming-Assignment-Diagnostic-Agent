//! Python 解释器诊断解析器
//!
//! 把 `py_compile` / 解释器回溯中的 `SyntaxError`、`IndentationError`
//! 归一化为 [`CompilerDiagnostic`]。运行时异常经 `TestResult::runtime_error`
//! 进入分类器，这里只负责静态错误位置。
//!
//! 输入格式（节选）：
//!
//! ```text
//!   File "main.py", line 3
//!     print("hi"
//!              ^
//! SyntaxError: '(' was never closed
//! ```
//!
//! 位置来自 `File "..."` 行，列号来自脱字符 `^` 的列偏移。

use crate::analysis::error_parser::{
    CompilerDiagnostic, DiagnosticSpan, DiagnosticSpanLine, Severity, SourceLocation,
};
use crate::language::Language;

/// Python 运行时 Traceback 解析结果（供分类器与诊断展示使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonRuntimeError {
    pub exception_type: String,
    pub message: String,
    pub location: Option<SourceLocation>,
}

/// 从 Python 运行时 stderr Traceback 中确定性提取异常类型、消息与最后代码帧位置。
pub fn parse_python_runtime_traceback(stderr: &str) -> Option<PythonRuntimeError> {
    let mut last_location = None;
    let mut exception: Option<(String, String)> = None;
    for line in stderr.lines() {
        if let Some((file, line_no)) = parse_file_line(line) {
            last_location = Some(SourceLocation {
                file,
                line: line_no,
                column: 1,
            });
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if let Some((kind, detail)) = trimmed.split_once(": ") {
            if is_python_exception_name(kind) {
                exception = Some((kind.to_owned(), detail.trim().to_owned()));
            }
        } else if is_python_exception_name(trimmed) {
            exception = Some((trimmed.to_owned(), String::new()));
        }
    }
    let (exception_type, message) = exception?;
    Some(PythonRuntimeError {
        exception_type,
        message,
        location: last_location,
    })
}

fn is_python_exception_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && (name.ends_with("Error")
            || name.ends_with("Exception")
            || name.ends_with("Warning")
            || matches!(name, "StopIteration" | "KeyboardInterrupt" | "SystemExit"))
}

/// 解析解释器 stderr 中的语法/缩进错误。
///
/// 支持两种格式：
/// - 标准回溯：`File "x.py", line N` + 源码行 + `^`/`~`（含 Python 3.11+ 多字符范围）+ `SyntaxError: ...`
/// - py_compile 简式：`Sorry: IndentationError: unexpected indent (x.py, line 3)`
pub fn parse_python_diagnostics(output: &str, tool: &str) -> Vec<CompilerDiagnostic> {
    let mut diagnostics = Vec::new();
    let mut file: Option<(String, usize)> = None;
    let mut caret_span: Option<(usize, usize)> = None;
    let mut source_raw: Option<String> = None;
    for line in output.lines() {
        if let Some(diagnostic) = parse_sorry_line(line, tool) {
            return vec![diagnostic];
        }
        if let Some((name, line_no)) = parse_file_line(line) {
            file = Some((name, line_no));
            caret_span = None;
            source_raw = None;
            continue;
        }
        if let Some((raw_start, raw_end)) = parse_caret_span(line) {
            // Python 回溯会为源码行加 4 空格前缀（有时外加原缩进）；按上一行前导
            // 公共缩进（最多 4 空格的 traceback 前缀）校准为真实 1-based 列号。
            let prefix_strip = source_raw
                .as_deref()
                .map(|src| src.bytes().take(4).take_while(|b| *b == b' ').count())
                .unwrap_or(0);
            let col_start = raw_start.saturating_sub(prefix_strip) + 1;
            let col_end = raw_end.saturating_sub(prefix_strip).max(col_start) + 1;
            caret_span = Some((col_start, col_end));
            continue;
        }
        if let Some(message) = parse_error_line(line) {
            let (file_name, line_no) = file.clone().unwrap_or_else(|| (String::new(), 0));
            let mut diagnostic =
                CompilerDiagnostic::new(Language::Python, tool, Severity::Error, None, message);
            let (col_start, col_end) = caret_span.unwrap_or((1, 2));
            let source_text = source_raw.take().map(|raw| {
                let strip = raw.bytes().take(4).take_while(|b| *b == b' ').count();
                raw[strip..].to_owned()
            });
            if !file_name.is_empty() {
                diagnostic.location = Some(SourceLocation {
                    file: file_name.clone(),
                    line: line_no,
                    column: col_start,
                });
                let span_lines = source_text
                    .as_deref()
                    .map(|text| {
                        vec![DiagnosticSpanLine {
                            text: text.to_owned(),
                            highlight_start: col_start,
                            highlight_end: col_end,
                        }]
                    })
                    .unwrap_or_default();
                diagnostic.spans = vec![DiagnosticSpan {
                    file: file_name,
                    line_start: line_no,
                    line_end: line_no,
                    column_start: col_start,
                    column_end: col_end,
                    is_primary: true,
                    label: None,
                    text: span_lines,
                    suggested_replacement: None,
                    suggestion_applicability: None,
                }];
            }
            if let Some(source) = source_text {
                let trimmed = source.trim();
                if !trimmed.is_empty() {
                    diagnostic.notes.push(trimmed.to_owned());
                }
            }
            diagnostics.push(diagnostic);
            continue;
        }
        if file.is_some() && line.starts_with(' ') && !line.trim().is_empty() {
            source_raw = Some(line.to_owned());
        }
    }
    diagnostics
}

/// 匹配 py_compile 的 `Sorry: IndentationError: ... (file.py, line N)` 简式输出。
fn parse_sorry_line(line: &str, tool: &str) -> Option<CompilerDiagnostic> {
    let rest = line.trim().strip_prefix("Sorry:")?;
    let message = rest.trim();
    let (kind, detail) = message.split_once(": ")?;
    let valid = [
        "SyntaxError",
        "IndentationError",
        "TabError",
        "ValueError",
        "UnicodeDecodeError",
    ]
    .contains(&kind);
    if !valid || detail.trim().is_empty() {
        return None;
    }
    let mut diagnostic = CompilerDiagnostic::new(
        crate::language::Language::Python,
        tool,
        crate::analysis::error_parser::Severity::Error,
        None,
        format!("{kind}: {}", detail.trim()),
    );
    // 尾部 `(file.py, line N)` 提供位置
    if let Some(open) = detail.rfind('(')
        && let Some(close) = detail[open..].find(')')
        && let inner = &detail[open + 1..open + close]
        && let Some((file, line_part)) = inner.rsplit_once(", line ")
        && let Ok(line_no) = line_part.trim().parse::<usize>()
    {
        diagnostic.location = Some(SourceLocation {
            file: file.trim().to_owned(),
            line: line_no,
            column: 1,
        });
    }
    Some(diagnostic)
}

/// 匹配 `  File "main.py", line 3`。
fn parse_file_line(line: &str) -> Option<(String, usize)> {
    let start = line.find("File \"")?;
    let rest = &line[start + 6..];
    let end = rest.find('"')?;
    let name = &rest[..end];
    let rest = &rest[end + 1..];
    let line_no = rest
        .split(',')
        .find_map(|part| part.trim().strip_prefix("line ")?.parse::<usize>().ok())?;
    Some((name.to_owned(), line_no))
}

/// 匹配最后一行 `SyntaxError: ...`、`IndentationError: ...` 等异常签名。
fn parse_error_line(line: &str) -> Option<String> {
    let line = line.trim();
    let (kind, rest) = line.split_once(": ")?;
    let valid = [
        "SyntaxError",
        "IndentationError",
        "TabError",
        "SystemError",
        "ValueError",
        "UnicodeDecodeError",
    ]
    .contains(&kind);
    if !valid || rest.trim().is_empty() {
        return None;
    }
    Some(line.to_owned())
}

/// 匹配脱字符行（如 `        ^`、`        ^^^^^`、`    ~~~^^~~~`），返回 0-based 起止字节列。
fn parse_caret_span(line: &str) -> Option<(usize, usize)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.chars().all(|c| c == '^' || c == '~') || !trimmed.contains('^') {
        return None;
    }
    let start = line.find('^')?;
    let end = line.rfind('^').map(|pos| pos + 1).unwrap_or(start + 1);
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_syntax_error_with_location() {
        let output = "\
  File \"main.py\", line 3
    print(\"hi\"
             ^
SyntaxError: '(' was never closed
";
        let diags = parse_python_diagnostics(output, "python3");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "SyntaxError: '(' was never closed");
        let location = diags[0].location.as_ref().unwrap();
        assert_eq!(location.file, "main.py");
        assert_eq!(location.line, 3);
        assert_eq!(location.column, 10);
        assert_eq!(diags[0].spans.len(), 1);
        assert_eq!(diags[0].notes, vec!["print(\"hi\"".to_owned()]);
    }

    #[test]
    fn parses_python312_multi_caret_span_without_overwriting_source_note() {
        let output = "\
  File \"multi.py\", line 3
    x[0] = y + (1 + 2 = 3)
                ^^^^^
SyntaxError: cannot assign to expression here. Maybe you meant '==' instead of '='?
";
        let diags = parse_python_diagnostics(output, "python3");
        assert_eq!(diags.len(), 1);
        let location = diags[0].location.as_ref().unwrap();
        assert_eq!(location.line, 3);
        assert_eq!(location.column, 13);
        assert_eq!(diags[0].spans[0].column_end, 18);
        assert_eq!(diags[0].notes, vec!["x[0] = y + (1 + 2 = 3)".to_owned()]);
    }

    #[test]
    fn parses_runtime_traceback_exception_and_location() {
        let output = "\
Traceback (most recent call last):
  File \"div_zero.py\", line 2, in <module>
    print(10 // values[1])
          ~~~^^~~~~~~~~~~
ZeroDivisionError: integer division or modulo by zero
";
        let runtime = parse_python_runtime_traceback(output).expect("should parse traceback");
        assert_eq!(runtime.exception_type, "ZeroDivisionError");
        assert_eq!(runtime.location.as_ref().unwrap().file, "div_zero.py");
        assert_eq!(runtime.location.as_ref().unwrap().line, 2);
    }

    #[test]
    fn parses_indentation_error() {
        let output = "\
  File \"a.py\", line 2
    pass
        ^
IndentationError: unindent does not match any outer indentation level
";
        let diags = parse_python_diagnostics(output, "python3");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.starts_with("IndentationError"));
        assert_eq!(diags[0].location.as_ref().unwrap().line, 2);
    }

    #[test]
    fn ignores_plain_traceback_without_syntax_error() {
        let output = "Traceback (most recent call last):\n  File \"a.py\", line 2, in <module>\n    1 / 0\nZeroDivisionError: division by zero\n";
        let diags = parse_python_diagnostics(output, "python3");
        assert!(diags.is_empty());
    }
}
