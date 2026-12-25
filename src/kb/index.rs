//! 知识库切块与持久化格式。
//!
//! 来源资料按 HTML 标题层级（h1–h4）切分为块，每块记录来源 ID、
//! 文档 ID、章节标题、URL、anchor、版本与内容哈希；错误码页面整页
//! 一块并附错误码标签。
//!
//! 切块使用宽容的字符串/正则解析，不引入 HTML 解析依赖；目标是
//! mdBook 生成的官方页面（The Book、Rust Reference、rustc Error Index）。

use crate::error::{PadaError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

/// 单个知识块。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KbChunk {
    /// 文档 ID（章节 anchor、错误码等，在同一来源内唯一）。
    pub doc_id: String,
    /// 所属来源 ID（如 `rust-official`）。
    pub source_id: String,
    /// 资料标题（书名 / 规范名 / 错误码索引）。
    pub title: String,
    /// 章节标题。
    pub section: String,
    /// 官方 URL。
    pub url: String,
    /// 页内 anchor（错误码页为 None）。
    pub anchor: Option<String>,
    /// 同步时记录的来源版本。
    pub version: String,
    /// rustc 错误码（仅错误码索引块）。
    pub error_code: Option<String>,
    /// 去除标签后的正文。
    pub body: String,
    /// 正文 SHA-256（十六进制）。
    pub sha256: String,
}

/// 知识库清单中的一个来源记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KbSourceRecord {
    pub id: String,
    pub name: String,
    pub url: String,
    pub license: String,
    /// 版本（HTTP Last-Modified 或 ETag；缺失时为 "unknown"）。
    pub version: String,
    /// 同步时间（Unix 秒）。
    pub synced_at: u64,
    /// 该来源的块数。
    pub chunks: usize,
    /// 全部下载内容的 SHA-256（十六进制）。
    pub content_sha256: String,
}

/// 知识库清单。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KbManifest {
    pub sources: Vec<KbSourceRecord>,
    pub generated_at: u64,
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

/// 把 mdBook print 页按 h1–h4 标题切块。
///
/// 一个块 = 标题 + 直到下一个 h1–h4 标题为止的内容。
/// 忽略无 id 的标题；正文过短（< 80 字符）的目录型块会被跳过。
pub fn chunk_print_page(
    html: &str,
    source_id: &str,
    title: &str,
    page_url: &str,
    version: &str,
) -> Vec<KbChunk> {
    let mut chunks = Vec::new();
    // (id, 标题文本)；块正文是当前标题结束到下一个标题开始之间的内容。
    let ctx = PrintChunkContext {
        source_id,
        title,
        page_url,
        version,
    };
    let mut current: Option<(String, String)> = None;
    // 第 i 次迭代切出的正文属于第 i 个标题；保存到下一次迭代时提交。
    let mut stored_body = "";
    let mut rest = html;
    while let Some(((_level, id, heading), after)) = next_heading(rest) {
        let (content, remainder) = split_at_next_heading(after);
        if let Some((chunk_id, chunk_heading)) = current.take() {
            push_chunk(&mut chunks, &ctx, &chunk_id, &chunk_heading, stored_body);
        }
        current = Some((id, heading));
        stored_body = content;
        rest = remainder;
    }
    if let Some((chunk_id, chunk_heading)) = current.take() {
        push_chunk(&mut chunks, &ctx, &chunk_id, &chunk_heading, stored_body);
    }
    chunks
}

fn push_chunk(
    chunks: &mut Vec<KbChunk>,
    ctx: &PrintChunkContext<'_>,
    id: &str,
    heading: &str,
    body_html: &str,
) {
    let cleaned = strip_html(body_html);
    // 目录型块（几乎只有链接文本）没有教学价值。
    if cleaned.len() < 80 {
        return;
    }
    chunks.push(KbChunk {
        doc_id: format!("{}:{id}", ctx.source_id),
        source_id: ctx.source_id.to_owned(),
        title: ctx.title.to_owned(),
        section: heading.to_owned(),
        url: format!("{}#{id}", ctx.page_url),
        anchor: Some(id.to_owned()),
        version: ctx.version.to_owned(),
        error_code: None,
        sha256: sha256_hex(cleaned.as_bytes()),
        body: cleaned,
    });
}

/// print 页切块的公共参数。
struct PrintChunkContext<'a> {
    source_id: &'a str,
    title: &'a str,
    page_url: &'a str,
    version: &'a str,
}

/// 在 HTML 中寻找下一个带 id 的章节标题（支持 mdBook `<h2 id="...">` 与 Sphinx `<section id="..."><h2>`）。
fn next_heading(html: &str) -> Option<((u8, String, String), &str)> {
    let tag_start = find_heading_start(html)?;
    let rest = &html[tag_start..];
    if rest.starts_with("<section") {
        let sec_end = rest.find('>')?;
        let sec_tag = &rest[..sec_end];
        let id = extract_attr(sec_tag, "id")?;
        let inner = &rest[sec_end + 1..];
        let h_pos = ["<h1", "<h2", "<h3", "<h4"]
            .iter()
            .filter_map(|prefix| inner.find(prefix))
            .min()?;
        if h_pos > 160 {
            return next_heading(inner);
        }
        let h_rest = &inner[h_pos..];
        let h_end = h_rest.find('>')?;
        let after_h = &h_rest[h_end + 1..];
        let close = after_h.find("</h")?;
        let heading = strip_html(&after_h[..close])
            .trim_end_matches('¶')
            .trim()
            .to_owned();
        if heading.is_empty() {
            return next_heading(&after_h[close..]);
        }
        let level = match h_rest.chars().nth(2) {
            Some('2') => 2,
            Some('3') => 3,
            Some('4') => 4,
            _ => 1,
        };
        return Some(((level, id, heading), &after_h[close..]));
    }

    let tag_end = rest.find('>')?;
    let tag = &rest[..tag_end];
    let id = extract_attr(tag, "id")?;
    let after_tag = &rest[tag_end + 1..];
    let close = after_tag.find("</h")?;
    let heading = strip_html(&after_tag[..close])
        .trim_end_matches('¶')
        .trim()
        .to_owned();
    if heading.is_empty() {
        return None;
    }
    let level = match rest.chars().nth(2) {
        Some('2') => 2,
        Some('3') => 3,
        Some('4') => 4,
        _ => 1,
    };
    Some(((level, id, heading), &after_tag[close..]))
}

/// 寻找下一个带 id 的 h1–h4 或 Sphinx `<section id="...">` 起始偏移。
fn find_heading_start(html: &str) -> Option<usize> {
    let mut search_from = 0;
    while let Some(offset) = html[search_from..].find('<') {
        let tag_start = search_from + offset;
        let rest = &html[tag_start..];
        let is_heading = ["<h1", "<h2", "<h3", "<h4"]
            .iter()
            .any(|prefix| rest.starts_with(prefix));
        if is_heading {
            let tag_end = rest.find('>')?;
            let tag = &rest[..tag_end];
            if extract_attr(tag, "id").is_some() {
                return Some(tag_start);
            }
        } else if rest.starts_with("<section") {
            let tag_end = rest.find('>')?;
            let tag = &rest[..tag_end];
            if extract_attr(tag, "id").is_some() {
                let inner = &rest[tag_end + 1..];
                let has_near_h = ["<h1", "<h2", "<h3", "<h4"]
                    .iter()
                    .filter_map(|p| inner.find(p))
                    .min()
                    .is_some_and(|pos| pos <= 160);
                if has_near_h {
                    return Some(tag_start);
                }
            }
        }
        search_from = tag_start + 1;
    }
    None
}

/// 在标题闭合后的剩余内容中切出「正文 + 下一个标题起的剩余」。
fn split_at_next_heading(after: &str) -> (&str, &str) {
    match find_heading_start(after) {
        Some(pos) => (&after[..pos], &after[pos..]),
        None => (after, ""),
    }
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let pattern = format!("{name}=\"");
    let mut search_from = 0;
    while let Some(offset) = tag[search_from..].find(&pattern) {
        let pos = search_from + offset;
        let boundary_ok = pos == 0
            || tag[..pos]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if boundary_ok {
            let start = pos + pattern.len();
            let rest = &tag[start..];
            let end = rest.find('"')?;
            return Some(rest[..end].to_owned());
        }
        search_from = pos + 1;
    }
    None
}

/// 去除 HTML 标签、还原常见实体并压缩空白。
/// 解析一个 mdBook 错误码页（`<main>` 内整页一块）。
pub fn chunk_error_code_page(
    html: &str,
    code: &str,
    source_id: &str,
    title: &str,
    version: &str,
) -> Option<KbChunk> {
    let start = html.find("<main")?;
    let rest = &html[start..];
    let end = rest.find("</main>")?;
    let main = &rest[..end];
    let body = strip_html(main);
    if body.is_empty() {
        return None;
    }
    Some(KbChunk {
        doc_id: format!("{source_id}:{code}"),
        source_id: source_id.to_owned(),
        title: title.to_owned(),
        section: format!("Error code {code}"),
        url: format!("https://doc.rust-lang.org/error_codes/{code}.html"),
        anchor: None,
        version: version.to_owned(),
        error_code: Some(code.to_owned()),
        sha256: sha256_hex(body.as_bytes()),
        body,
    })
}

/// 解析 Python 官方 `library/exceptions.html` 中的内置异常定义（`<dt ... id="IndexError">`）。
pub fn chunk_python_exceptions_page(
    html: &str,
    source_id: &str,
    title: &str,
    page_url: &str,
    version: &str,
) -> Vec<KbChunk> {
    let mut chunks = Vec::new();
    let mut search_from = 0;
    while let Some(offset) = html[search_from..].find("<dt ") {
        let dt_start = search_from + offset;
        let rest = &html[dt_start..];
        let Some(dt_end) = rest.find('>') else {
            break;
        };
        let dt_tag = &rest[..dt_end];
        search_from = dt_start + dt_end + 1;
        let Some(id) = extract_attr(dt_tag, "id") else {
            continue;
        };
        let is_exception = !id.is_empty()
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && (id.ends_with("Error")
                || id.ends_with("Exception")
                || id.ends_with("Warning")
                || matches!(id.as_str(), "StopIteration" | "GeneratorExit"));
        if !is_exception {
            continue;
        }
        let after_dt = &rest[dt_end + 1..];
        let Some(dd_rel) = after_dt.find("<dd>") else {
            continue;
        };
        let dd_inner = &after_dt[dd_rel + 4..];
        let Some(dd_end) = dd_inner.find("</dd>") else {
            continue;
        };
        let body = strip_html(&dd_inner[..dd_end]);
        if body.len() < 20 {
            continue;
        }
        chunks.push(KbChunk {
            doc_id: format!("{source_id}:{id}"),
            source_id: source_id.to_owned(),
            title: title.to_owned(),
            section: format!("Built-in Exception: {id}"),
            url: format!("{page_url}#{id}"),
            anchor: Some(id.clone()),
            version: version.to_owned(),
            error_code: Some(id),
            sha256: sha256_hex(body.as_bytes()),
            body,
        });
    }
    chunks
}

pub fn strip_html(html: &str) -> String {
    let without_blocks = strip_element_block(&strip_element_block(html, "script"), "style");
    let mut text = String::with_capacity(without_blocks.len());
    let mut in_tag = false;
    for ch in without_blocks.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    text = unescape_entities(&text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_element_block(html: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find(&open) {
        let start = cursor + rel_start;
        let next_byte = lower.as_bytes().get(start + open.len()).copied();
        let is_tag_boundary = matches!(
            next_byte,
            None | Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')
        );
        if !is_tag_boundary {
            out.push_str(&html[cursor..start + open.len()]);
            cursor = start + open.len();
            continue;
        }
        out.push_str(&html[cursor..start]);
        if let Some(rel_end) = lower[start..].find(&close) {
            cursor = start + rel_end + close.len();
        } else {
            cursor = html.len();
            break;
        }
    }
    if cursor < html.len() {
        out.push_str(&html[cursor..]);
    }
    out
}

fn unescape_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// 把块列表与清单写入目录（manifest.json + chunks.json）。
pub fn write_index(dir: &Path, manifest: &KbManifest, chunks: &[KbChunk]) -> Result<()> {
    std::fs::create_dir_all(dir)
        .map_err(|e| PadaError::Config(format!("创建知识库目录失败: {e}")))?;
    let manifest_json = serde_json::to_string_pretty(manifest)
        .map_err(|e| PadaError::Parse(format!("序列化知识库清单失败: {e}")))?;
    std::fs::write(dir.join("manifest.json"), manifest_json)
        .map_err(|e| PadaError::Config(format!("写入知识库清单失败: {e}")))?;
    let chunks_json = serde_json::to_string(chunks)
        .map_err(|e| PadaError::Parse(format!("序列化知识块失败: {e}")))?;
    std::fs::write(dir.join("chunks.json"), chunks_json)
        .map_err(|e| PadaError::Config(format!("写入知识块失败: {e}")))?;
    Ok(())
}

/// 读取目录中的清单；不存在时返回错误。
pub fn read_manifest(dir: &Path) -> Result<KbManifest> {
    let path = dir.join("manifest.json");
    let content = std::fs::read_to_string(&path)
        .map_err(|e| PadaError::Config(format!("读取知识库清单失败: {e}")))?;
    serde_json::from_str(&content).map_err(|e| PadaError::Parse(format!("解析知识库清单失败: {e}")))
}

/// 读取目录中的块列表；不存在时返回错误。
pub fn read_chunks(dir: &Path) -> Result<Vec<KbChunk>> {
    let path = dir.join("chunks.json");
    let content = std::fs::read_to_string(&path)
        .map_err(|e| PadaError::Config(format!("读取知识块失败: {e}")))?;
    serde_json::from_str(&content).map_err(|e| PadaError::Parse(format!("解析知识块失败: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_print_page_by_headings() {
        let html = "<h1 id=\"a\">T1</h1><p>first section body with plenty of text to exceed the minimum chunk length of eighty characters.</p>\
                    <h2 id=\"b\">T2</h2><p>second section body which is also long enough to be kept as a separate knowledge chunk here.</p>";
        let chunks = chunk_print_page(
            html,
            "test",
            "The Book",
            "https://example.com/print.html",
            "v1",
        );
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].anchor.as_deref(), Some("a"));
        assert_eq!(chunks[0].section, "T1");
        assert_eq!(chunks[0].url, "https://example.com/print.html#a");
        assert!(chunks[0].body.contains("first section"));
        assert_eq!(chunks[1].anchor.as_deref(), Some("b"));
        assert_eq!(chunks[1].doc_id, "test:b");
    }

    #[test]
    fn skips_short_toc_chunks() {
        let html = "<h1 id=\"a\">T1</h1><p>links only</p><h2 id=\"b\">T2</h2><p>this body is long enough to be kept as a real knowledge chunk for sure, definitely yes.</p>";
        let chunks = chunk_print_page(html, "test", "Book", "https://example.com/p.html", "v1");
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].anchor.as_deref(), Some("b"));
    }

    #[test]
    fn unescapes_entities_and_strips_tags() {
        assert_eq!(strip_html("<p>a &amp; b &lt;c&gt;</p>"), "a & b <c>");
    }

    #[test]
    fn strips_script_and_style_bodies_and_ignores_data_id() {
        assert_eq!(
            strip_html("<style>.a{color:red}</style><p>Hello</p><script>alert('x')</script>"),
            "Hello"
        );
        assert_eq!(
            extract_attr("<h2 data-id=\"wrong\" id=\"right\">", "id").as_deref(),
            Some("right")
        );
        assert_eq!(extract_attr("<h2 data-id=\"wrong\">", "id"), None);
    }

    #[test]
    fn chunks_error_code_page() {
        let html = "<html><body><main><h1 id=\"error-code-e0382\">Error code E0382</h1><p>A variable was used after its contents have been moved elsewhere.</p></main></body></html>";
        let chunk =
            chunk_error_code_page(html, "E0382", "rust-official", "rustc Error Index", "v1")
                .expect("chunk should be produced");
        assert_eq!(chunk.error_code.as_deref(), Some("E0382"));
        assert_eq!(
            chunk.url,
            "https://doc.rust-lang.org/error_codes/E0382.html"
        );
        assert!(chunk.body.contains("moved elsewhere"));
        assert!(chunk.anchor.is_none());
    }

    #[test]
    fn sha256_is_stable_hex() {
        assert_eq!(sha256_hex(b"abc").len(), 64);
        assert_eq!(sha256_hex(b"abc"), sha256_hex(b"abc"));
    }
}
