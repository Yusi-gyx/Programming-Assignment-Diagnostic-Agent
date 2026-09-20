//! Rust 官方本地知识库：同步、索引与确定性检索。
//!
//! 知识库是本地、可版本化、可追溯、诊断时离线可用的资料层。
//! 管理入口是 `pada kb status / sync / search`：
//!
//! - `sync rust-official` 显式同步（普通诊断绝不静默联网）；
//! - 下载与索引在临时 staging 目录中完成，全部成功后原子替换；
//! - 检索是确定性三级流水：错误码精确映射 → 知识点策划映射 →
//!   本地全文检索，评分、去重和数量限制稳定确定；
//! - 非 Rust 语言的查询永远返回空，不会把 Rust 资料推荐给
//!   C/C++/Python 诊断。

pub mod curated;
pub mod index;

use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::KnowledgePoint;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub use index::{KbChunk, KbManifest, KbSourceRecord};

/// 唯一支持的来源 ID。
pub const SOURCE_RUST_OFFICIAL: &str = "rust-official";

/// 同步限制常量。
const MAX_TOTAL_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DOCUMENTS: usize = 4096;
const MAX_SINGLE_DOC_BYTES: u64 = 8 * 1024 * 1024;

/// 用户代理；doc.rust-lang.org 是公开静态站点，无需认证。
const USER_AGENT: &str = concat!("pada/", env!("CARGO_PKG_VERSION"));

/// 一次同步的结果摘要。
#[derive(Debug, Clone)]
pub struct SyncReport {
    pub source_id: String,
    pub sources: Vec<KbSourceRecord>,
    pub total_chunks: usize,
    pub downloaded_bytes: u64,
}

/// 知识库状态。
#[derive(Debug, Clone)]
pub struct KbStatus {
    /// 是否已同步过至少一个来源。
    pub synced: bool,
    pub sources: Vec<KbSourceRecord>,
    pub total_chunks: usize,
    /// 知识库根目录。
    pub root: PathBuf,
}

/// 一次检索的输入。
#[derive(Debug, Clone)]
pub struct KbQuery {
    pub language: Language,
    pub error_code: Option<String>,
    pub knowledge_points: Vec<KnowledgePoint>,
    pub text: Option<String>,
}

/// 一条检索结果。
#[derive(Debug, Clone)]
pub struct KbHit {
    pub doc_id: String,
    pub title: String,
    pub section: String,
    pub url: String,
    pub anchor: Option<String>,
    pub reason: String,
    pub source_id: String,
    pub source_name: String,
    pub version: String,
    pub license: String,
    pub score: f32,
    pub summary: String,
}

/// 知识库存储：所有读写都以 `<root>` 为根。
pub struct KbStore {
    root: PathBuf,
}

impl KbStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn source_dir(&self, source_id: &str) -> PathBuf {
        self.root.join(source_id)
    }

    /// 查看状态；从未同步时返回未同步的空状态。
    pub fn status(&self) -> Result<KbStatus> {
        let dir = self.source_dir(SOURCE_RUST_OFFICIAL);
        if !dir.join("manifest.json").is_file() {
            return Ok(KbStatus {
                synced: false,
                sources: Vec::new(),
                total_chunks: 0,
                root: self.root.clone(),
            });
        }
        let manifest = index::read_manifest(&dir)?;
        let total_chunks: usize = manifest.sources.iter().map(|s| s.chunks).sum();
        Ok(KbStatus {
            synced: true,
            sources: manifest.sources,
            total_chunks,
            root: self.root.clone(),
        })
    }

    /// 显式同步指定来源；失败或取消不会破坏已有索引。
    pub fn sync(
        &self,
        source_id: &str,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        if source_id != SOURCE_RUST_OFFICIAL {
            return Err(PadaError::Config(format!(
                "未知知识库来源「{source_id}」；当前支持：{SOURCE_RUST_OFFICIAL}"
            )));
        }
        std::fs::create_dir_all(&self.root)
            .map_err(|e| PadaError::Config(format!("创建知识库目录失败: {e}")))?;
        let staging = self.root.join(format!(
            ".staging-{SOURCE_RUST_OFFICIAL}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        ));
        match self.sync_into_staging(&staging, progress, cancel) {
            Ok(report) => {
                // 全部成功：原子替换已有索引。
                let target = self.source_dir(source_id);
                if target.exists() {
                    let backup = self.root.join(format!(
                        ".old-{SOURCE_RUST_OFFICIAL}-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    ));
                    std::fs::rename(&target, &backup)
                        .map_err(|e| PadaError::Config(format!("备份旧索引失败: {e}")))?;
                    std::fs::rename(&staging, &target)
                        .map_err(|e| PadaError::Config(format!("替换索引失败: {e}")))?;
                    let _ = std::fs::remove_dir_all(&backup);
                } else {
                    std::fs::rename(&staging, &target)
                        .map_err(|e| PadaError::Config(format!("写入索引失败: {e}")))?;
                }
                Ok(report)
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staging);
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sync_into_staging(
        &self,
        staging: &Path,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        let mut downloaded_bytes: u64 = 0;
        let mut hash_input = Vec::new();
        let mut all_chunks: Vec<KbChunk> = Vec::new();
        let mut records: Vec<KbSourceRecord> = Vec::new();

        let book = self.fetch_and_chunk_print_page(
            "The Rust Programming Language",
            "https://doc.rust-lang.org/stable/book/print.html",
            &format!("{SOURCE_RUST_OFFICIAL}:book"),
            &mut downloaded_bytes,
            &mut hash_input,
            cancel,
            progress,
        )?;
        all_chunks.extend(book.0);
        records.push(book.1);
        if all_chunks.len() > MAX_DOCUMENTS {
            return Err(PadaError::Config(format!(
                "知识库文档数量超过上限 {MAX_DOCUMENTS}"
            )));
        }
        check_cancel(cancel)?;

        let reference = self.fetch_and_chunk_print_page(
            "The Rust Reference",
            "https://doc.rust-lang.org/stable/reference/print.html",
            &format!("{SOURCE_RUST_OFFICIAL}:reference"),
            &mut downloaded_bytes,
            &mut hash_input,
            cancel,
            progress,
        )?;
        all_chunks.extend(reference.0);
        records.push(reference.1);
        if all_chunks.len() > MAX_DOCUMENTS {
            return Err(PadaError::Config(format!(
                "知识库文档数量超过上限 {MAX_DOCUMENTS}"
            )));
        }
        check_cancel(cancel)?;

        // 错误码索引：入口页是链接列表，逐个抓取 E####.html。
        progress("正在下载 rustc Error Index 入口页…");
        let (index_html, index_version) = fetch_page(
            "https://doc.rust-lang.org/error_codes/error-index.html",
            &mut downloaded_bytes,
            &mut hash_input,
        )?;
        check_cancel(cancel)?;
        let codes = extract_error_codes(&index_html);
        let mut code_chunks = 0;
        for (position, code) in codes.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(PadaError::Cancelled);
            }
            if all_chunks.len() >= MAX_DOCUMENTS {
                break;
            }
            if position % 50 == 0 {
                progress(&format!(
                    "正在下载错误码 {}/{}：{code}",
                    position + 1,
                    codes.len()
                ));
            }
            let url = format!("https://doc.rust-lang.org/error_codes/{code}.html");
            let (html, _) = fetch_page(&url, &mut downloaded_bytes, &mut hash_input)?;
            if downloaded_bytes > MAX_TOTAL_DOWNLOAD_BYTES {
                return Err(PadaError::Config(format!(
                    "知识库下载总量超过上限 {} MiB",
                    MAX_TOTAL_DOWNLOAD_BYTES / (1024 * 1024)
                )));
            }
            if let Some(chunk) = index::chunk_error_code_page(
                &html,
                code,
                &format!("{SOURCE_RUST_OFFICIAL}:error-index"),
                "rustc Error Index",
                &index_version,
            ) {
                all_chunks.push(chunk);
                code_chunks += 1;
            }
        }
        records.push(KbSourceRecord {
            id: format!("{SOURCE_RUST_OFFICIAL}:error-index"),
            name: "rustc Error Index".into(),
            url: "https://doc.rust-lang.org/error_codes/error-index.html".into(),
            license: "MIT OR Apache-2.0".into(),
            version: index_version,
            synced_at: now_secs(),
            chunks: code_chunks,
            content_sha256: index::sha256_hex(&hash_input),
        });
        progress(&format!("错误码索引完成，共 {code_chunks} 个错误码。"));

        let manifest = KbManifest {
            sources: records,
            generated_at: now_secs(),
        };
        index::write_index(staging, &manifest, &all_chunks)?;
        let total_chunks = all_chunks.len();
        let sources = manifest.sources.clone();
        Ok(SyncReport {
            source_id: SOURCE_RUST_OFFICIAL.to_owned(),
            sources,
            total_chunks,
            downloaded_bytes,
        })
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn fetch_and_chunk_print_page(
        &self,
        name: &str,
        url: &str,
        source_id: &str,
        downloaded_bytes: &mut u64,
        hash_input: &mut Vec<u8>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(Vec<KbChunk>, KbSourceRecord)> {
        check_cancel(cancel)?;
        progress(&format!("正在下载 {name}…"));
        let (html, version) = fetch_page(url, downloaded_bytes, hash_input)?;
        progress(&format!("正在切分 {name}…"));
        let chunks = index::chunk_print_page(&html, source_id, name, url, &version);
        progress(&format!("{name} 完成，共 {} 个章节块。", chunks.len()));
        Ok((
            chunks.clone(),
            KbSourceRecord {
                id: source_id.to_owned(),
                name: name.to_owned(),
                url: url.to_owned(),
                license: "MIT OR Apache-2.0".into(),
                version,
                synced_at: now_secs(),
                chunks: chunks.len(),
                content_sha256: String::new(), // 由调用方汇总时统一计算
            },
        ))
    }

    /// 确定性三级检索；知识库未同步或语言不是 Rust 时返回空。
    pub fn search(&self, query: &KbQuery) -> Result<Vec<KbHit>> {
        if query.language != Language::Rust {
            return Ok(Vec::new());
        }
        let dir = self.source_dir(SOURCE_RUST_OFFICIAL);
        if !dir.join("manifest.json").is_file() {
            return Ok(Vec::new());
        }
        let manifest = index::read_manifest(&dir)?;
        let chunks = index::read_chunks(&dir)?;
        let source_name = |source_id: &str| -> String {
            manifest
                .sources
                .iter()
                .find(|record| {
                    record.id == source_id || record.id.starts_with(&format!("{source_id}:"))
                })
                .map(|record| record.name.clone())
                .unwrap_or_else(|| "Rust 官方文档".into())
        };
        let version_of = |source_id: &str| -> String {
            manifest
                .sources
                .iter()
                .find(|record| {
                    record.id == source_id || record.id.starts_with(&format!("{source_id}:"))
                })
                .map(|record| record.version.clone())
                .unwrap_or_else(|| "unknown".into())
        };

        let mut hits: Vec<KbHit> = Vec::new();
        // 第 1 层：rustc 错误码精确映射。
        if let Some(code) = query.error_code.as_deref() {
            for chunk in &chunks {
                if chunk.error_code.as_deref() == Some(code) {
                    hits.push(hit_from_chunk(
                        chunk,
                        &source_name,
                        &version_of,
                        100.0,
                        format!("与当前诊断的 rustc 错误码 {code} 精确对应"),
                    ));
                }
            }
        }
        // 第 2 层：知识点策划映射（错误码命中不足 3 条时补充）。
        if hits.len() < 3 {
            for point in &query.knowledge_points {
                if hits.len() >= 5 {
                    break;
                }
                if let Some(entry) = curated::curated_for(point)
                    && let Some(chunk) = chunks.iter().find(|chunk| same_target(chunk, entry.url))
                {
                    hits.push(hit_from_chunk(
                        chunk,
                        &source_name,
                        &version_of,
                        60.0,
                        entry.reason.to_owned(),
                    ));
                } else if let Some(entry) = curated::curated_for(point) {
                    // 索引中没有对应章节（同步内容变化）时仍返回策划条目，
                    // 但必须来自策划表中的真实 URL。
                    hits.push(KbHit {
                        doc_id: format!("curated:{}", entry.url),
                        title: "The Rust Programming Language".into(),
                        section: entry.section.to_owned(),
                        url: entry.url.to_owned(),
                        anchor: None,
                        reason: entry.reason.to_owned(),
                        source_id: SOURCE_RUST_OFFICIAL.into(),
                        source_name: "Rust 官方资料（策划映射）".into(),
                        version: "unknown".into(),
                        license: "MIT OR Apache-2.0".into(),
                        score: 60.0,
                        summary: entry.section.to_owned(),
                    });
                }
            }
        }
        // 第 3 层：本地全文检索补充。
        if let Some(text) = query.text.as_deref() {
            let terms = tokenize(text);
            if !terms.is_empty() {
                let mut scored: Vec<(f32, &KbChunk)> = Vec::new();
                for chunk in &chunks {
                    let title_terms = tokenize(&chunk.section);
                    let body_terms = tokenize(&chunk.body);
                    let mut score = 0.0_f32;
                    for term in terms.iter() {
                        score += 3.0
                            * title_terms
                                .iter()
                                .filter(|candidate| candidate == &term)
                                .count() as f32;
                        score += body_terms
                            .iter()
                            .filter(|candidate| candidate == &term)
                            .count() as f32;
                    }
                    if score > 0.0 {
                        scored.push((score, chunk));
                    }
                }
                scored.sort_by(|a, b| {
                    b.0.total_cmp(&a.0)
                        .then_with(|| a.1.doc_id.cmp(&b.1.doc_id))
                });
                for (score, chunk) in scored {
                    if hits.len() >= 5 {
                        break;
                    }
                    hits.push(hit_from_chunk(
                        chunk,
                        &source_name,
                        &version_of,
                        score,
                        format!("与检索词「{text}」相关"),
                    ));
                }
            }
        }
        // 去重（按 URL + anchor：同一官方页面的同一节只保留一条）。
        let mut deduped: Vec<KbHit> = Vec::new();
        for hit in hits {
            let key = (hit.url.clone(), hit.anchor.clone());
            if deduped
                .iter()
                .any(|existing| (existing.url.clone(), existing.anchor.clone()) == key)
            {
                continue;
            }
            deduped.push(hit);
        }
        deduped.truncate(5);
        Ok(deduped)
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(PadaError::Cancelled);
    }
    Ok(())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 下载一个页面；返回 (内容, 版本) 并累计下载量与哈希输入。
fn fetch_page(
    url: &str,
    downloaded_bytes: &mut u64,
    hash_input: &mut Vec<u8>,
) -> Result<(String, String)> {
    let response = ureq::get(url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| PadaError::Config(format!("下载 {url} 失败: {e}")))?;
    let version = response
        .header("Last-Modified")
        .or_else(|| response.header("ETag"))
        .unwrap_or("unknown")
        .to_owned();
    let mut reader = response.into_reader();
    let mut body = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut body)
        .map_err(|e| PadaError::Config(format!("读取 {url} 失败: {e}")))?;
    let len = body.len() as u64;
    if len > MAX_SINGLE_DOC_BYTES {
        return Err(PadaError::Config(format!(
            "单文档超过上限 {} MiB: {url}",
            MAX_SINGLE_DOC_BYTES / (1024 * 1024)
        )));
    }
    *downloaded_bytes += len;
    if *downloaded_bytes > MAX_TOTAL_DOWNLOAD_BYTES {
        return Err(PadaError::Config(format!(
            "知识库下载总量超过上限 {} MiB",
            MAX_TOTAL_DOWNLOAD_BYTES / (1024 * 1024)
        )));
    }
    hash_input.extend_from_slice(&body);
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok((text, version))
}

/// 从错误索引页提取全部错误码（保持出现顺序）。
pub fn extract_error_codes(html: &str) -> Vec<String> {
    let mut codes: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(offset) = rest.find("E") {
        let after = &rest[offset..];
        if let Some(code) = after
            .chars()
            .take(5)
            .collect::<String>()
            .strip_prefix("E")
            .filter(|digits| digits.len() == 4 && digits.chars().all(|c| c.is_ascii_digit()))
            .map(|_| rest[offset..offset + 5].to_owned())
            && after[5..6].contains('.')
            && !codes.contains(&code)
        {
            codes.push(code);
        }
        rest = &rest[offset + 1..];
    }
    codes
}

fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.len() >= 2)
        .map(str::to_owned)
        .collect()
}

fn same_target(chunk: &KbChunk, url: &str) -> bool {
    // 策划 URL 可能是章节页；print 页切块 URL 带 anchor，
    // 只有 URL 主体完全一致时才算同一目标。
    chunk.url.split('#').next().unwrap_or(&chunk.url) == url
}

type NameLookup<'a> = &'a dyn Fn(&str) -> String;

fn hit_from_chunk(
    chunk: &KbChunk,
    source_name: NameLookup<'_>,
    version_of: NameLookup<'_>,
    score: f32,
    reason: String,
) -> KbHit {
    KbHit {
        doc_id: chunk.doc_id.clone(),
        title: chunk.title.clone(),
        section: chunk.section.clone(),
        url: chunk.url.clone(),
        anchor: chunk.anchor.clone(),
        reason,
        source_id: chunk.source_id.clone(),
        source_name: source_name(&chunk.source_id),
        version: version_of(&chunk.source_id),
        license: "MIT OR Apache-2.0".into(),
        score,
        summary: chunk.body.chars().take(200).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_error_codes_from_index_links() {
        let html = r#"<li><a href="./E0382.html">E0382</a></li><li><a href="./E0499.html">E0499</a></li><li><a href="./index.html">Index</a></li>"#;
        let codes = extract_error_codes(html);
        assert_eq!(codes, vec!["E0382".to_owned(), "E0499".to_owned()]);
    }

    #[test]
    fn tokenizes_on_alphanumeric() {
        assert_eq!(
            tokenize("The borrow checker & lifetimes!"),
            vec!["the", "borrow", "checker", "lifetimes"]
        );
    }
}
