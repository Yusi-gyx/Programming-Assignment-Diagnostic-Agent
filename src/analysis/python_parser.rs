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

use crate::analysis::error_parser::{CompilerDiagnostic, Severity, SourceLocation};
use crate::language::Language;

/// 解析解释器 stderr 中的语法/缩进错误。
///
/// 支持两种格式：
/// - 标准回溯：`File "x.py", line N` + 源码行 + `^` + `SyntaxError: ...`
/// - py_compile 简式：`Sorry: IndentationError: unexpected indent (x.py, line 3)`
pub fn parse_python_diagnostics(output: &str, tool: &str) -> Vec<CompilerDiagnostic> {
    let mut diagnostics = Vec::new();
    let mut file: Option<(String, usize)> = None;
    let mut caret_column: Option<usize> = None;
    let mut source_line: Option<String> = None;
    for line in output.lines() {
        if let Some(diagnostic) = parse_sorry_line(line, tool) {
            return vec![diagnostic];
        }
        if let Some((name, line_no)) = parse_file_line(line) {
            file = Some((name, line_no));
            caret_column = None;
            source_line = None;
            continue;
        }
        if let Some(column) = parse_caret_column(line) {
            caret_column = Some(column);
            continue;
        }
        if let Some(message) = parse_error_line(line) {
            let (file_name, line_no) = file.clone().unwrap_or_else(|| (String::new(), 0));
            let mut diagnostic =
                CompilerDiagnostic::new(Language::Python, tool, Severity::Error, None, message);
            if !file_name.is_empty() {
                diagnostic.location = Some(SourceLocation {
                    file: file_name,
                    line: line_no,
                    column: caret_column.unwrap_or(1),
                });
            }
            if let Some(source) = source_line.take() {
                diagnostic.notes.push(source);
            }
            diagnostics.push(diagnostic);
        }
        if file.is_some() && line.starts_with(' ') && !line.trim().is_empty() {
            source_line = Some(line.trim().to_owned());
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

/// 匹配脱字符行 `        ^`；返回列号（从 1 开始）。
fn parse_caret_column(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > 4 {
        return None;
    }
    if !trimmed.chars().all(|c| c == '^') {
        return None;
    }
    let column = line.find('^')? + 1;
    Some(column)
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
        assert_eq!(location.column, 14);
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
