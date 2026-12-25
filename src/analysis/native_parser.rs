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

use crate::analysis::error_parser::{
    CompilerDiagnostic, DiagnosticSpan, DiagnosticSpanLine, Severity, SourceLocation,
};
use crate::language::Language;
use std::path::{Path, PathBuf};

/// C / C++ 运行期 Sanitizer（UBSan / ASan）解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeRuntimeDiagnostic {
    /// 规范化短异常类型（如 `index-out-of-bounds`、`null-pointer-dereference`、`heap-buffer-overflow`）。
    pub kind: String,
    /// 原始运行期错误摘要。
    pub message: String,
    /// 精确出错文件与行列位置（若有）。
    pub location: Option<SourceLocation>,
}

/// 从 UBSan / ASan stderr 中确定性提取运行期错误类型、消息与源码位置。
pub fn parse_native_runtime_error(stderr: &str) -> Option<NativeRuntimeDiagnostic> {
    // 1. UBSan: `file.c:6:15: runtime error: index 5 out of bounds for type 'int [3]'`
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some((prefix, detail)) = trimmed.split_once(": runtime error: ") {
            let detail = detail.trim();
            if detail.is_empty() {
                continue;
            }
            let location = parse_file_line_col_prefix(prefix);
            let kind = classify_ubsan_kind(detail).to_owned();
            return Some(NativeRuntimeDiagnostic {
                kind,
                message: detail.to_owned(),
                location,
            });
        }
    }

    // 2. ASan: `ERROR: AddressSanitizer: heap-buffer-overflow on address ...`
    //    随后匹配首个包含 `file:line[:col]` 的用户源码栈帧 `#0 0x... in func /path/main.c:8:5`
    let mut asan_kind: Option<String> = None;
    let mut asan_msg: Option<String> = None;
    let mut location: Option<SourceLocation> = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if asan_kind.is_none()
            && let Some(idx) = trimmed.find("ERROR: AddressSanitizer:")
        {
            let rest = trimmed[idx + "ERROR: AddressSanitizer:".len()..].trim();
            let kind = rest
                .split_whitespace()
                .next()
                .unwrap_or("address-error")
                .trim_end_matches(':')
                .to_owned();
            asan_kind = Some(kind);
            asan_msg = Some(rest.to_owned());
            continue;
        }
        if asan_kind.is_some()
            && location.is_none()
            && trimmed.starts_with('#')
            && let Some(loc) = parse_asan_frame_location(trimmed)
        {
            location = Some(loc);
        }
    }
    if let Some(kind) = asan_kind {
        return Some(NativeRuntimeDiagnostic {
            message: asan_msg.unwrap_or_else(|| kind.clone()),
            kind,
            location,
        });
    }
    None
}

fn classify_ubsan_kind(detail: &str) -> &'static str {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("out of bounds") || lower.contains("index ") {
        "index-out-of-bounds"
    } else if lower.contains("null pointer") {
        "null-pointer-dereference"
    } else if lower.contains("signed integer overflow") || lower.contains("integer overflow") {
        "signed-integer-overflow"
    } else if lower.contains("division by zero") {
        "division-by-zero"
    } else if lower.contains("shift exponent") || lower.contains("left shift") {
        "invalid-shift"
    } else if lower.contains("misaligned") {
        "misaligned-access"
    } else {
        "undefined-behavior"
    }
}

fn parse_file_line_col_prefix(prefix: &str) -> Option<SourceLocation> {
    let prefix = prefix.trim();
    let (before_last, last_num_str) = prefix.rsplit_once(':')?;
    let last_num: usize = last_num_str.trim().parse().ok()?;
    let (file, line_no, column) = if let Some((before_prev, prev_num_str)) =
        before_last.rsplit_once(':')
        && let Ok(prev_num) = prev_num_str.trim().parse::<usize>()
        && !before_prev.trim().is_empty()
    {
        (before_prev.trim(), prev_num, last_num)
    } else {
        (before_last.trim(), last_num, 1)
    };
    if file.is_empty() {
        return None;
    }
    Some(SourceLocation {
        file: file.to_owned(),
        line: line_no,
        column,
    })
}

fn parse_asan_frame_location(line: &str) -> Option<SourceLocation> {
    // 典型格式：`#0 0x55a1 in main /tmp/test.c:8:5` 或 `#0 0x55a1 in main (/tmp/a.out+0x1234)`
    let last_token = line.split_whitespace().last()?;
    if last_token.starts_with('(') || last_token.contains("+0x") {
        return None;
    }
    let loc = parse_file_line_col_prefix(last_token)?;
    let lower_file = loc.file.to_ascii_lowercase();
    if lower_file.contains("/usr/include")
        || lower_file.contains("libsanitizer")
        || lower_file.contains("asan_")
    {
        return None;
    }
    Some(loc)
}

/// 读取源文件的指定行（1-based），供 C / C++ / Python 诊断与运行时异常补全单行源码条。
pub fn read_source_line(file: &str, line: usize, base_dir: Option<&Path>) -> Option<String> {
    if line == 0 || file.trim().is_empty() {
        return None;
    }
    let candidate = PathBuf::from(file);
    let resolved = if candidate.is_file() {
        candidate
    } else {
        let joined = base_dir?.join(&candidate);
        if joined.is_file() {
            joined
        } else {
            return None;
        }
    };
    let content = std::fs::read_to_string(resolved).ok()?;
    content
        .lines()
        .nth(line - 1)
        .map(|raw| raw.trim_end_matches(['\r', '\n']).to_owned())
        .filter(|s| !s.trim().is_empty())
}

/// 为缺少 `span.text` 的诊断补全真实源码行（涵盖主 span 与 `note:` 次级 span）。
pub fn hydrate_source_snippets(diagnostics: &mut [CompilerDiagnostic], base_dir: Option<&Path>) {
    for diag in diagnostics {
        if diag.spans.is_empty()
            && let Some(loc) = &diag.location
        {
            diag.spans.push(DiagnosticSpan {
                file: loc.file.clone(),
                line_start: loc.line,
                line_end: loc.line,
                column_start: loc.column,
                column_end: loc.column,
                is_primary: true,
                label: None,
                text: vec![],
                suggested_replacement: None,
                suggestion_applicability: None,
            });
        }
        for span in &mut diag.spans {
            if !span.text.is_empty() {
                continue;
            }
            if let Some(src_line) = read_source_line(&span.file, span.line_start, base_dir) {
                let len = src_line.chars().count().max(1);
                let start = span.column_start.clamp(1, len);
                let end = span.column_end.max(start).clamp(start, len);
                span.text.push(DiagnosticSpanLine {
                    text: src_line,
                    highlight_start: start,
                    highlight_end: end,
                });
            }
        }
    }
}

/// 解析 GCC/Clang/CMake 输出（stderr/stdout）为结构化诊断。
pub fn parse_native_diagnostics(
    output: &str,
    language: Language,
    tool: &str,
) -> Vec<CompilerDiagnostic> {
    let mut diagnostics: Vec<CompilerDiagnostic> = Vec::new();
    let lines: Vec<&str> = output.lines().collect();
    let mut idx = 0;
    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        // CMake 配置错误：`CMake Error at CMakeLists.txt:3 (add_executable):`
        if let Some(mut cmake_diag) = parse_cmake_error_line(trimmed, language, tool) {
            idx += 1;
            while idx < lines.len() {
                let next = lines[idx];
                if next.starts_with(' ') || next.starts_with('\t') {
                    let note = next.trim();
                    if !note.is_empty() {
                        if cmake_diag.message.ends_with(':') {
                            cmake_diag.message.push(' ');
                            cmake_diag.message.push_str(note);
                        } else {
                            cmake_diag.notes.push(note.to_owned());
                        }
                    }
                    idx += 1;
                } else {
                    break;
                }
            }
            diagnostics.push(cmake_diag);
            continue;
        }
        // 链接器错误（GNU ld / ld.lld / Apple ld）
        if is_linker_error_line(trimmed) {
            diagnostics.push(CompilerDiagnostic::new(
                language,
                tool,
                Severity::Error,
                None,
                trimmed.to_owned(),
            ));
            idx += 1;
            continue;
        }
        if let Some((file, line_no, column, severity, message)) = parse_native_line(trimmed) {
            match severity.as_str() {
                "note" => {
                    if let Some(last) = diagnostics.last_mut() {
                        last.notes.push(message.clone());
                        last.spans.push(DiagnosticSpan {
                            file,
                            line_start: line_no,
                            line_end: line_no,
                            column_start: column,
                            column_end: column,
                            is_primary: false,
                            label: Some(message),
                            text: vec![],
                            suggested_replacement: None,
                            suggestion_applicability: None,
                        });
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
        idx += 1;
    }
    diagnostics
}

fn is_linker_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("undefined reference to")
        || lower.contains("multiple definition of")
        || lower.contains("ld.lld: error:")
        || lower.contains("undefined symbols for architecture")
        || (lower.contains("ld:") && lower.contains("cannot find -l"))
}

fn parse_cmake_error_line(
    line: &str,
    language: Language,
    tool: &str,
) -> Option<CompilerDiagnostic> {
    let rest = line.strip_prefix("CMake Error")?;
    let mut diagnostic =
        CompilerDiagnostic::new(language, tool, Severity::Error, None, line.to_owned());
    if let Some(after_at) = rest.trim_start().strip_prefix("at ") {
        let loc_token = after_at.split_whitespace().next().unwrap_or("");
        let loc_token = loc_token.trim_end_matches(':');
        if let Some((file, line_str)) = loc_token.rsplit_once(':')
            && let Ok(line_no) = line_str.parse::<usize>()
        {
            diagnostic.location = Some(SourceLocation {
                file: file.to_owned(),
                line: line_no,
                column: 1,
            });
            diagnostic.spans = vec![DiagnosticSpan {
                file: file.to_owned(),
                line_start: line_no,
                line_end: line_no,
                column_start: 1,
                column_end: 1,
                is_primary: true,
                label: None,
                text: vec![],
                suggested_replacement: None,
                suggestion_applicability: None,
            }];
        }
    }
    Some(diagnostic)
}

/// 匹配 `file:line[:col]: severity: message`（支持含空格路径与 Windows 盘符）。
///
/// 从 `: fatal error: ` / `: error: ` / `: warning: ` / `: note: ` 锚点反向解析
/// 行列号与文件路径，避免路径中的空格或盘符冒号破坏切分。
fn parse_native_line(line: &str) -> Option<(String, usize, usize, String, String)> {
    const LEVELS: &[&str] = &["fatal error", "error", "warning", "note"];
    let mut matched: Option<(usize, &str, usize)> = None;
    for &level in LEVELS {
        let needle = format!(": {level}: ");
        if let Some(pos) = line.find(&needle)
            && matched.is_none_or(|(best_pos, _, _)| pos < best_pos)
        {
            matched = Some((pos, level, pos + needle.len()));
        }
    }
    let (prefix_end, level, msg_start) = matched?;
    let message = line[msg_start..].trim().to_owned();
    if message.is_empty() {
        return None;
    }
    let prefix = line[..prefix_end].trim_end();
    // 反向解析最后一段数字（可能是 col 或 line），再尝试前一段数字
    let (before_last, last_num_str) = prefix.rsplit_once(':')?;
    let last_num: usize = last_num_str.trim().parse().ok()?;
    let (file, line_no, column) = if let Some((before_prev, prev_num_str)) =
        before_last.rsplit_once(':')
        && let Ok(prev_num) = prev_num_str.trim().parse::<usize>()
        && !before_prev.trim().is_empty()
    {
        (before_prev.trim(), prev_num, last_num)
    } else {
        (before_last.trim(), last_num, 1)
    };
    if file.is_empty() {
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
        assert_eq!(diags[0].spans.len(), 2);
        assert!(!diags[0].spans[1].is_primary);
        assert_eq!(
            diags[0].spans[1].label.as_deref(),
            Some("to match this '('")
        );
        assert_eq!(diags[1].severity, Severity::Warning);
    }

    #[test]
    fn parses_ubsan_and_asan_runtime_errors_with_locations() {
        let ubsan = "/tmp/arr.c:7:15: runtime error: index 5 out of bounds for type 'int [3]'\n";
        let parsed = parse_native_runtime_error(ubsan).expect("should parse UBSan");
        assert_eq!(parsed.kind, "index-out-of-bounds");
        assert_eq!(parsed.location.as_ref().unwrap().file, "/tmp/arr.c");
        assert_eq!(parsed.location.as_ref().unwrap().line, 7);

        let asan = "\
=================================================================
==1234==ERROR: AddressSanitizer: heap-buffer-overflow on address 0x60200000001c
WRITE of size 4 at 0x60200000001c thread T0
    #0 0x55a1 in main /tmp/heap.c:12:9
";
        let parsed_asan = parse_native_runtime_error(asan).expect("should parse ASan");
        assert_eq!(parsed_asan.kind, "heap-buffer-overflow");
        assert_eq!(parsed_asan.location.as_ref().unwrap().file, "/tmp/heap.c");
        assert_eq!(parsed_asan.location.as_ref().unwrap().line, 12);
    }

    #[test]
    fn hydrates_source_snippets_for_primary_and_secondary_spans() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("demo.c");
        std::fs::write(
            &file,
            "int f(int a) {\n    return a;\n}\nint main() { return f(); }\n",
        )
        .unwrap();
        let out = format!(
            "{}:4:21: error: too few arguments to function 'f'\n{}:1:5: note: declared here\n",
            file.display(),
            file.display()
        );
        let mut diags = parse_native_diagnostics(&out, Language::C, "gcc");
        hydrate_source_snippets(&mut diags, Some(temp.path()));
        assert_eq!(diags[0].spans.len(), 2);
        assert!(diags[0].spans[0].text[0].text.contains("return f()"));
        assert!(diags[0].spans[1].text[0].text.contains("int f(int a)"));
    }

    #[test]
    fn parses_paths_with_spaces_and_windows_drive_letters() {
        let output = "\
/tmp/dir with space/bad.c:4:22: error: expected ';' before 'return'
C:\\My Homework\\main.cpp:10:5: error: 'foo' was not declared in this scope
";
        let diags = parse_native_diagnostics(output, Language::C, "gcc");
        assert_eq!(diags.len(), 2);
        assert_eq!(
            diags[0].location.as_ref().unwrap().file,
            "/tmp/dir with space/bad.c"
        );
        assert_eq!(diags[0].location.as_ref().unwrap().line, 4);
        assert_eq!(diags[0].location.as_ref().unwrap().column, 22);
        assert_eq!(
            diags[1].location.as_ref().unwrap().file,
            "C:\\My Homework\\main.cpp"
        );
        assert_eq!(diags[1].location.as_ref().unwrap().line, 10);
    }

    #[test]
    fn parses_cmake_and_linker_errors() {
        let output = "\
CMake Error at CMakeLists.txt:3 (add_executable):
  Cannot find source file: missing.c
/usr/bin/ld: a.o: multiple definition of `sum'
";
        let diags = parse_native_diagnostics(output, Language::C, "cmake");
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].location.as_ref().unwrap().file, "CMakeLists.txt");
        assert_eq!(diags[0].location.as_ref().unwrap().line, 3);
        assert!(diags[0].message.contains("missing.c"));
        assert!(diags[1].message.contains("multiple definition"));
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
