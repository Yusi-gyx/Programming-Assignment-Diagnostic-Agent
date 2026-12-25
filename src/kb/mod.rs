//! Rust 官方本地知识库：同步、索引与确定性检索。
//!
//! 知识库是本地、可版本化、可追溯、诊断时离线可用的资料层。
//! 管理入口是 `pada kb status / sync / search`：
//!
//! - `sync rust-official` 显式同步（普通诊断绝不静默联网）；
//! - 下载与索引在临时 staging 目录中完成，全部成功后原子替换（失败自动回滚）；
//! - 检索是确定性三级流水：错误码精确映射 → 知识点策划映射 →
//!   本地 BM25 全文检索（含确定性中英文概念同义扩展），评分、去重和数量限制稳定确定；
//! - 非 Rust 语言的查询永远返回空，不会把 Rust 资料推荐给
//!   C/C++/Python 诊断。

pub mod curated;
pub mod index;

use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::KnowledgePoint;
use curated::CuratedEntry;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let staging = self
            .root
            .join(format!(".staging-{SOURCE_RUST_OFFICIAL}-{stamp}"));
        match self.sync_into_staging(&staging, progress, cancel) {
            Ok(report) => {
                // 全部成功：原子替换已有索引；若第二步 rename 失败则回滚旧索引。
                let target = self.source_dir(source_id);
                if target.exists() {
                    let backup = self
                        .root
                        .join(format!(".old-{SOURCE_RUST_OFFICIAL}-{stamp}"));
                    std::fs::rename(&target, &backup)
                        .map_err(|e| PadaError::Config(format!("备份旧索引失败: {e}")))?;
                    if let Err(error) = std::fs::rename(&staging, &target) {
                        let _ = std::fs::rename(&backup, &target);
                        let _ = std::fs::remove_dir_all(&staging);
                        return Err(PadaError::Config(format!(
                            "替换索引失败（已恢复旧索引）: {error}"
                        )));
                    }
                    let _ = std::fs::remove_dir_all(&backup);
                } else if let Err(error) = std::fs::rename(&staging, &target) {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(PadaError::Config(format!("写入索引失败: {error}")));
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
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(Duration::from_secs(45))
            .user_agent(USER_AGENT)
            .build();

        let mut downloaded_bytes: u64 = 0;
        let mut all_chunks: Vec<KbChunk> = Vec::new();
        let mut records: Vec<KbSourceRecord> = Vec::new();

        let book = self.fetch_and_chunk_print_page(
            &agent,
            "The Rust Programming Language",
            "https://doc.rust-lang.org/stable/book/print.html",
            &format!("{SOURCE_RUST_OFFICIAL}:book"),
            &mut downloaded_bytes,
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
            &agent,
            "The Rust Reference",
            "https://doc.rust-lang.org/stable/reference/print.html",
            &format!("{SOURCE_RUST_OFFICIAL}:reference"),
            &mut downloaded_bytes,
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

        // 错误码索引：入口页是链接列表，逐个抓取 E####.html（流式哈希，单页失败容错）。
        progress("正在下载 rustc Error Index 入口页…");
        let mut error_index_hasher = Sha256::new();
        let (index_html, index_version) = fetch_page(
            &agent,
            "https://doc.rust-lang.org/error_codes/error-index.html",
            &mut downloaded_bytes,
            &mut error_index_hasher,
        )?;
        check_cancel(cancel)?;
        let codes = extract_error_codes(&index_html);
        let mut code_chunks = 0;
        let mut skipped_codes = 0;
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
            match fetch_page(&agent, &url, &mut downloaded_bytes, &mut error_index_hasher) {
                Ok((html, _)) => {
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
                Err(error) => {
                    skipped_codes += 1;
                    if skipped_codes <= 5 {
                        progress(&format!("跳过无法下载的错误码 {code}: {error}"));
                    }
                }
            }
        }
        if !codes.is_empty() && code_chunks == 0 {
            return Err(PadaError::Config(
                "rustc Error Index 全部错误码页面下载失败".into(),
            ));
        }
        records.push(KbSourceRecord {
            id: format!("{SOURCE_RUST_OFFICIAL}:error-index"),
            name: "rustc Error Index".into(),
            url: "https://doc.rust-lang.org/error_codes/error-index.html".into(),
            license: "MIT OR Apache-2.0".into(),
            version: index_version,
            synced_at: now_secs(),
            chunks: code_chunks,
            content_sha256: format!("{:x}", error_index_hasher.finalize()),
        });
        progress(&format!(
            "错误码索引完成，共 {code_chunks} 个错误码{}。",
            if skipped_codes > 0 {
                format!("（跳过 {skipped_codes} 个）")
            } else {
                String::new()
            }
        ));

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
        agent: &ureq::Agent,
        name: &str,
        url: &str,
        source_id: &str,
        downloaded_bytes: &mut u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(Vec<KbChunk>, KbSourceRecord)> {
        check_cancel(cancel)?;
        progress(&format!("正在下载 {name}…"));
        let mut hasher = Sha256::new();
        let (html, version) = fetch_page(agent, url, downloaded_bytes, &mut hasher)?;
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
                content_sha256: format!("{:x}", hasher.finalize()),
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
        let mut seen: HashSet<(String, Option<String>)> = HashSet::new();

        // 第 1 层：rustc 错误码精确映射（忽略大小写）。
        if let Some(code) = query.error_code.as_deref() {
            let normalized_code = code.trim().to_ascii_uppercase();
            for chunk in &chunks {
                if chunk
                    .error_code
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&normalized_code))
                {
                    push_unique_hit(
                        &mut hits,
                        &mut seen,
                        hit_from_chunk(
                            chunk,
                            &source_name,
                            &version_of,
                            100.0,
                            format!("与当前诊断的 rustc 错误码 {normalized_code} 精确对应"),
                        ),
                    );
                }
            }
        }

        // 第 2 层：知识点策划映射（错误码命中不足 3 条时补充）。
        if hits.len() < 3 {
            for point in &query.knowledge_points {
                if hits.len() >= 5 {
                    break;
                }
                if let Some(entry) = curated::curated_for(point) {
                    if let Some(chunk) = chunks.iter().find(|chunk| same_target(chunk, &entry)) {
                        push_unique_hit(
                            &mut hits,
                            &mut seen,
                            hit_from_chunk(
                                chunk,
                                &source_name,
                                &version_of,
                                60.0,
                                entry.reason.to_owned(),
                            ),
                        );
                    } else {
                        // 索引中没有对应章节（同步内容变化）时仍返回策划条目，
                        // 但必须来自策划表中的真实 URL。
                        push_unique_hit(
                            &mut hits,
                            &mut seen,
                            KbHit {
                                doc_id: format!("curated:{}", entry.url),
                                title: "The Rust Programming Language".into(),
                                section: entry.section.to_owned(),
                                url: entry.url.to_owned(),
                                anchor: entry.anchor.map(str::to_owned),
                                reason: entry.reason.to_owned(),
                                source_id: SOURCE_RUST_OFFICIAL.into(),
                                source_name: "Rust 官方资料（策划映射）".into(),
                                version: "unknown".into(),
                                license: "MIT OR Apache-2.0".into(),
                                score: 60.0,
                                summary: entry.section.to_owned(),
                            },
                        );
                    }
                }
            }
        }

        // 第 3 层：本地 BM25 全文检索（支持确定性中英文概念同义扩展）。
        if hits.len() < 5
            && let Some(text) = query.text.as_deref()
        {
            let terms = expand_query_terms(text);
            if !terms.is_empty() {
                let scored = bm25_rank(&chunks, &terms);
                for (score, chunk) in scored {
                    if hits.len() >= 5 {
                        break;
                    }
                    push_unique_hit(
                        &mut hits,
                        &mut seen,
                        hit_from_chunk(
                            chunk,
                            &source_name,
                            &version_of,
                            score,
                            format!("与检索词「{text}」相关"),
                        ),
                    );
                }
            }
        }

        hits.truncate(5);
        Ok(hits)
    }
}

fn push_unique_hit(
    hits: &mut Vec<KbHit>,
    seen: &mut HashSet<(String, Option<String>)>,
    hit: KbHit,
) {
    let key = (hit.url.clone(), hit.anchor.clone());
    if seen.insert(key) {
        hits.push(hit);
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

/// 下载一个页面；使用 `Read::take` 限制单页内存并流式更新 SHA-256。
fn fetch_page(
    agent: &ureq::Agent,
    url: &str,
    downloaded_bytes: &mut u64,
    hasher: &mut Sha256,
) -> Result<(String, String)> {
    let response = agent
        .get(url)
        .call()
        .map_err(|e| PadaError::Config(format!("下载 {url} 失败: {e}")))?;
    let version = response
        .header("Last-Modified")
        .or_else(|| response.header("ETag"))
        .unwrap_or("unknown")
        .to_owned();
    let mut reader = response.into_reader().take(MAX_SINGLE_DOC_BYTES + 1);
    let mut body = Vec::new();
    reader
        .read_to_end(&mut body)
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
    hasher.update(&body);
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok((text, version))
}

/// 从错误索引页提取全部错误码（保持出现顺序，边界安全不 panic）。
pub fn extract_error_codes(html: &str) -> Vec<String> {
    let mut codes: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(offset) = rest.find('E') {
        let after = &rest[offset..];
        let bytes = after.as_bytes();
        if bytes.len() >= 6
            && bytes[0] == b'E'
            && bytes[1..5].iter().all(|b| b.is_ascii_digit())
            && bytes[5] == b'.'
        {
            let code = after[..5].to_owned();
            if !codes.contains(&code) {
                codes.push(code);
            }
        }
        rest = &rest[offset + 1..];
    }
    codes
}

fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.chars().count() >= 2)
        .map(str::to_owned)
        .collect()
}

/// 确定性中英文概念同义词扩展，支持新手直接用中文概念词检索英文官方文档。
fn expand_query_terms(text: &str) -> Vec<String> {
    const SYNONYMS: &[(&str, &[&str])] = &[
        ("所有权", &["ownership", "move", "moved"]),
        ("借用", &["borrowing", "borrow", "reference"]),
        ("引用", &["reference", "borrowing", "borrow"]),
        ("生命周期", &["lifetime", "lifetimes"]),
        ("特征", &["trait", "traits"]),
        ("泛型", &["generic", "generics"]),
        ("迭代器", &["iterator", "iterators"]),
        ("模式匹配", &["pattern", "patterns", "match"]),
        ("匹配", &["match", "pattern"]),
        ("可变", &["mutability", "mutable", "mut"]),
        ("集合", &["collection", "collections", "vec", "hashmap"]),
        ("错误处理", &["error", "result", "option", "panic"]),
        ("切片", &["slice", "slices"]),
        ("闭包", &["closure", "closures"]),
        ("并发", &["concurrency", "thread", "mutex"]),
        ("智能指针", &["smart", "pointer", "box", "rc", "refcell"]),
        ("模块", &["module", "modules", "path", "crate"]),
        ("数据类型", &["data", "types", "scalar", "compound"]),
    ];

    let mut terms = tokenize(text);
    for &(zh, en_list) in SYNONYMS {
        if text.contains(zh) {
            for &en in en_list {
                if !terms.iter().any(|t| t == en) {
                    terms.push(en.to_owned());
                }
            }
        }
    }
    terms
}

/// 确定性 BM25 全文排序（标题权重 3x，分数相同时按 `doc_id` 稳定排序）。
fn bm25_rank<'a>(chunks: &'a [KbChunk], query_terms: &[String]) -> Vec<(f32, &'a KbChunk)> {
    const K1: f32 = 1.5;
    const B: f32 = 0.75;

    if chunks.is_empty() || query_terms.is_empty() {
        return Vec::new();
    }

    let doc_count = chunks.len() as f32;
    let mut doc_tokens: Vec<(Vec<String>, Vec<String>)> = Vec::with_capacity(chunks.len());
    let mut df: HashMap<&str, usize> = HashMap::new();
    let mut total_body_len = 0usize;

    for chunk in chunks {
        let title_tokens = tokenize(&chunk.section);
        let body_tokens = tokenize(&chunk.body);
        total_body_len += body_tokens.len();
        let mut present: HashSet<&str> = HashSet::new();
        for term in query_terms {
            if title_tokens.iter().any(|t| t == term) || body_tokens.iter().any(|t| t == term) {
                present.insert(term.as_str());
            }
        }
        for term in present {
            *df.entry(term).or_insert(0) += 1;
        }
        doc_tokens.push((title_tokens, body_tokens));
    }

    let avg_dl = (total_body_len as f32 / doc_count).max(1.0);
    let mut scored: Vec<(f32, &'a KbChunk)> = Vec::new();

    for (chunk, (title_tokens, body_tokens)) in chunks.iter().zip(doc_tokens.iter()) {
        let dl = body_tokens.len().max(1) as f32;
        let mut score = 0.0_f32;
        for term in query_terms {
            let doc_freq = df.get(term.as_str()).copied().unwrap_or(0) as f32;
            if doc_freq == 0.0 {
                continue;
            }
            let idf = ((doc_count - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
            let title_tf = title_tokens.iter().filter(|t| *t == term).count() as f32;
            let body_tf = body_tokens.iter().filter(|t| *t == term).count() as f32;
            let tf = 3.0 * title_tf + body_tf;
            if tf > 0.0 {
                score += idf * (tf * (K1 + 1.0)) / (tf + K1 * (1.0 - B + B * (dl / avg_dl)));
            }
        }
        if score > 0.0 {
            scored.push((score, chunk));
        }
    }

    scored.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.doc_id.cmp(&b.1.doc_id))
    });
    scored
}

fn same_target(chunk: &KbChunk, entry: &CuratedEntry) -> bool {
    if let (Some(chunk_anchor), Some(entry_anchor)) = (chunk.anchor.as_deref(), entry.anchor)
        && chunk_anchor.eq_ignore_ascii_case(entry_anchor)
    {
        return true;
    }
    chunk.url.split('#').next().unwrap_or(&chunk.url) == entry.url
}

type NameLookup<'a> = &'a dyn Fn(&str) -> String;

fn hit_from_chunk(
    chunk: &KbChunk,
    source_name: NameLookup<'_>,
    version_of: NameLookup<'_>,
    score: f32,
    reason: String,
) -> KbHit {
    let version = if !chunk.version.is_empty() && chunk.version != "unknown" {
        chunk.version.clone()
    } else {
        version_of(&chunk.source_id)
    };
    KbHit {
        doc_id: chunk.doc_id.clone(),
        title: chunk.title.clone(),
        section: chunk.section.clone(),
        url: chunk.url.clone(),
        anchor: chunk.anchor.clone(),
        reason,
        source_id: chunk.source_id.clone(),
        source_name: source_name(&chunk.source_id),
        version,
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
    fn extract_error_codes_handles_trailing_code_at_eof_without_panicking() {
        assert_eq!(extract_error_codes("trailing E0382"), Vec::<String>::new());
        assert_eq!(
            extract_error_codes("trailing E0382."),
            vec!["E0382".to_owned()]
        );
        assert_eq!(extract_error_codes("E03"), Vec::<String>::new());
    }

    #[test]
    fn tokenizes_on_alphanumeric() {
        assert_eq!(
            tokenize("The borrow checker & lifetimes!"),
            vec!["the", "borrow", "checker", "lifetimes"]
        );
    }

    #[test]
    fn expands_chinese_concepts_to_english_rust_terms() {
        let terms = expand_query_terms("所有权和借用");
        assert!(terms.iter().any(|t| t == "ownership"));
        assert!(terms.iter().any(|t| t == "borrowing"));
    }
}
