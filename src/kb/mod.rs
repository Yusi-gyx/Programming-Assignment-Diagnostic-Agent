//! 多语言本地官方知识库：同步、索引与确定性检索（Rust / C / C++ / Python）。
//!
//! 知识库是本地、可版本化、可追溯、诊断时离线可用的资料层。
//! 管理入口是 `pada kb status / sync / search`：
//!
//! - `sync <rust-official|python-official|c-official|cpp-official|all>` 显式同步（普通诊断绝不静默联网）；
//! - 下载与索引在临时 staging 目录中完成，全部成功后原子替换（失败自动回滚）；
//! - 检索是确定性三级流水：错误码/异常精确映射 → 知识点策划映射 →
//!   本地 BM25 全文检索（含确定性中英文概念同义扩展），评分、去重和数量限制稳定确定；
//! - 严格按 `Language` 隔离：每个语言只加载与检索本语言的本地索引，绝不跨语言推荐。

pub mod curated;
pub mod index;

use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::models::KnowledgePoint;
use curated::CuratedEntry;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use index::{KbChunk, KbManifest, KbSourceRecord};

/// 各语言官方知识库来源 ID。
pub const SOURCE_RUST_OFFICIAL: &str = "rust-official";
pub const SOURCE_PYTHON_OFFICIAL: &str = "python-official";
pub const SOURCE_C_OFFICIAL: &str = "c-official";
pub const SOURCE_CPP_OFFICIAL: &str = "cpp-official";
pub const SOURCE_ALL: &str = "all";

pub const ALL_SOURCES: &[&str] = &[
    SOURCE_RUST_OFFICIAL,
    SOURCE_PYTHON_OFFICIAL,
    SOURCE_C_OFFICIAL,
    SOURCE_CPP_OFFICIAL,
];

pub fn source_id_for_language(language: Language) -> &'static str {
    match language {
        Language::Rust => SOURCE_RUST_OFFICIAL,
        Language::Python => SOURCE_PYTHON_OFFICIAL,
        Language::C => SOURCE_C_OFFICIAL,
        Language::Cpp => SOURCE_CPP_OFFICIAL,
    }
}

pub fn language_for_source_id(source_id: &str) -> Option<Language> {
    match source_id {
        SOURCE_RUST_OFFICIAL => Some(Language::Rust),
        SOURCE_PYTHON_OFFICIAL => Some(Language::Python),
        SOURCE_C_OFFICIAL => Some(Language::C),
        SOURCE_CPP_OFFICIAL => Some(Language::Cpp),
        _ => None,
    }
}

/// 将用户检索输入确定性地解析为 `KbQuery`：
/// - Rust：识别 `E####`（忽略大小写）为精确错误码检索；
/// - Python：识别内置异常类名（如 `IndexError`、`ZeroDivisionError`、`StopIteration`）为精确映射 + 全文检索；
/// - C / C++：作为关键词进行本地 BM25 全文检索（含中英文概念同义扩展）。
pub fn parse_search_query(language: Language, raw: &str) -> KbQuery {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return KbQuery {
            language,
            error_code: None,
            knowledge_points: Vec::new(),
            text: None,
        };
    }
    match language {
        Language::Rust => {
            let upper = trimmed.to_ascii_uppercase();
            let error_code = upper
                .strip_prefix('E')
                .filter(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
                .map(|_| upper.clone());
            let text = if error_code.is_some() {
                None
            } else {
                Some(trimmed.to_owned())
            };
            KbQuery {
                language,
                error_code,
                knowledge_points: Vec::new(),
                text,
            }
        }
        Language::Python => {
            let is_single_token = !trimmed.chars().any(char::is_whitespace);
            let is_builtin_exc = is_single_token
                && (trimmed.ends_with("Error")
                    || trimmed.ends_with("Exception")
                    || trimmed.ends_with("Warning")
                    || trimmed.eq_ignore_ascii_case("StopIteration")
                    || trimmed.eq_ignore_ascii_case("StopAsyncIteration")
                    || trimmed.eq_ignore_ascii_case("GeneratorExit")
                    || trimmed.eq_ignore_ascii_case("KeyboardInterrupt")
                    || trimmed.eq_ignore_ascii_case("SystemExit"));
            KbQuery {
                language,
                error_code: is_builtin_exc.then(|| trimmed.to_owned()),
                knowledge_points: Vec::new(),
                text: Some(trimmed.to_owned()),
            }
        }
        Language::C | Language::Cpp => KbQuery {
            language,
            error_code: None,
            knowledge_points: Vec::new(),
            text: Some(trimmed.to_owned()),
        },
    }
}

/// 同步限制常量。
const MAX_TOTAL_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DOCUMENTS: usize = 4096;
const MAX_SINGLE_DOC_BYTES: u64 = 12 * 1024 * 1024;

const USER_AGENT: &str = concat!("pada/", env!("CARGO_PKG_VERSION"));

/// 一次同步的结果摘要。
#[derive(Debug, Clone)]
pub struct SyncReport {
    pub source_id: String,
    pub sources: Vec<KbSourceRecord>,
    pub total_chunks: usize,
    pub downloaded_bytes: u64,
}

/// 单语言的知识库状态。
#[derive(Debug, Clone, Serialize)]
pub struct LanguageKbStatus {
    pub language: Language,
    pub source_id: String,
    pub synced: bool,
    pub sources: Vec<KbSourceRecord>,
    pub total_chunks: usize,
}

/// 聚合知识库状态（保留顶层 `synced`/`sources`/`total_chunks` 向后兼容）。
#[derive(Debug, Clone, Serialize)]
pub struct KbStatus {
    /// 是否已同步过至少一个来源。
    pub synced: bool,
    pub sources: Vec<KbSourceRecord>,
    pub total_chunks: usize,
    /// 四语言各自同步状态。
    pub languages: Vec<LanguageKbStatus>,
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

    /// 查看单个语言的知识库状态。
    pub fn status_for_language(&self, language: Language) -> Result<LanguageKbStatus> {
        let source_id = source_id_for_language(language);
        let dir = self.source_dir(source_id);
        if !dir.join("manifest.json").is_file() {
            return Ok(LanguageKbStatus {
                language,
                source_id: source_id.to_owned(),
                synced: false,
                sources: Vec::new(),
                total_chunks: 0,
            });
        }
        let manifest = index::read_manifest(&dir)?;
        let total_chunks: usize = manifest.sources.iter().map(|s| s.chunks).sum();
        Ok(LanguageKbStatus {
            language,
            source_id: source_id.to_owned(),
            synced: true,
            sources: manifest.sources,
            total_chunks,
        })
    }

    /// 查看全部四语言知识库状态；从未同步时返回未同步的空状态。
    pub fn status(&self) -> Result<KbStatus> {
        let mut languages = Vec::new();
        let mut all_sources = Vec::new();
        let mut total_chunks = 0;
        for lang in [Language::Rust, Language::C, Language::Cpp, Language::Python] {
            let st = self.status_for_language(lang)?;
            total_chunks += st.total_chunks;
            all_sources.extend(st.sources.clone());
            languages.push(st);
        }
        Ok(KbStatus {
            synced: languages.iter().any(|l| l.synced),
            sources: all_sources,
            total_chunks,
            languages,
            root: self.root.clone(),
        })
    }

    /// 显式同步指定来源（或 `all` 同步全部四语言）；失败或取消不会破坏已有索引。
    pub fn sync(
        &self,
        source_id: &str,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        if source_id == SOURCE_ALL {
            let mut sources = Vec::new();
            let mut total_chunks = 0;
            let mut downloaded_bytes = 0;
            for &id in ALL_SOURCES {
                check_cancel(cancel)?;
                progress(&format!("=== 开始同步 {id} ==="));
                let part = self.sync_single(id, progress, cancel)?;
                sources.extend(part.sources);
                total_chunks += part.total_chunks;
                downloaded_bytes += part.downloaded_bytes;
            }
            return Ok(SyncReport {
                source_id: SOURCE_ALL.to_owned(),
                sources,
                total_chunks,
                downloaded_bytes,
            });
        }
        self.sync_single(source_id, progress, cancel)
    }

    fn sync_single(
        &self,
        source_id: &str,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        if !ALL_SOURCES.contains(&source_id) {
            return Err(PadaError::Config(format!(
                "未知知识库来源「{source_id}」；当前支持：{}、{SOURCE_ALL}",
                ALL_SOURCES.join("、")
            )));
        }
        std::fs::create_dir_all(&self.root)
            .map_err(|e| PadaError::Config(format!("创建知识库目录失败: {e}")))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let staging = self.root.join(format!(".staging-{source_id}-{stamp}"));
        let result = match source_id {
            SOURCE_RUST_OFFICIAL => self.sync_rust_into_staging(&staging, progress, cancel),
            SOURCE_PYTHON_OFFICIAL => self.sync_python_into_staging(&staging, progress, cancel),
            SOURCE_C_OFFICIAL => self.sync_c_into_staging(&staging, progress, cancel),
            SOURCE_CPP_OFFICIAL => self.sync_cpp_into_staging(&staging, progress, cancel),
            _ => unreachable!(),
        };
        match result {
            Ok(report) => {
                // 全部成功：原子替换已有索引；若第二步 rename 失败则回滚旧索引。
                let target = self.source_dir(source_id);
                if target.exists() {
                    let backup = self.root.join(format!(".old-{source_id}-{stamp}"));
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

    fn build_http_agent() -> ureq::Agent {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(Duration::from_secs(45))
            .user_agent(USER_AGENT)
            .build()
    }

    #[allow(clippy::too_many_lines)]
    fn sync_rust_into_staging(
        &self,
        staging: &Path,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        let agent = Self::build_http_agent();
        let mut downloaded_bytes: u64 = 0;
        let mut all_chunks: Vec<KbChunk> = Vec::new();
        let mut records: Vec<KbSourceRecord> = Vec::new();

        let book = self.fetch_and_chunk_print_page(
            &agent,
            "The Rust Programming Language",
            "https://doc.rust-lang.org/stable/book/print.html",
            &format!("{SOURCE_RUST_OFFICIAL}:book"),
            "MIT OR Apache-2.0",
            &mut downloaded_bytes,
            cancel,
            progress,
        )?;
        all_chunks.extend(book.0);
        records.push(book.1);
        check_doc_limit(all_chunks.len())?;
        check_cancel(cancel)?;

        let reference = self.fetch_and_chunk_print_page(
            &agent,
            "The Rust Reference",
            "https://doc.rust-lang.org/stable/reference/print.html",
            &format!("{SOURCE_RUST_OFFICIAL}:reference"),
            "MIT OR Apache-2.0",
            &mut downloaded_bytes,
            cancel,
            progress,
        )?;
        all_chunks.extend(reference.0);
        records.push(reference.1);
        check_doc_limit(all_chunks.len())?;
        check_cancel(cancel)?;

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

        finalize_staging(
            staging,
            SOURCE_RUST_OFFICIAL,
            records,
            all_chunks,
            downloaded_bytes,
        )
    }

    fn sync_python_into_staging(
        &self,
        staging: &Path,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        let agent = Self::build_http_agent();
        let mut downloaded_bytes: u64 = 0;
        let mut all_chunks: Vec<KbChunk> = Vec::new();
        let mut records: Vec<KbSourceRecord> = Vec::new();

        // 1. 内置异常索引（对应 Python RuntimeError / IndexError / ZeroDivisionError 等精确命中）
        let exc_url = "https://docs.python.org/3/library/exceptions.html";
        progress("正在下载 Python 3 Built-in Exceptions…");
        let mut exc_hasher = Sha256::new();
        let (exc_html, exc_version) =
            fetch_page(&agent, exc_url, &mut downloaded_bytes, &mut exc_hasher)?;
        check_cancel(cancel)?;
        let exc_chunks = index::chunk_python_exceptions_page(
            &exc_html,
            &format!("{SOURCE_PYTHON_OFFICIAL}:exceptions"),
            "Python 3 Built-in Exceptions",
            exc_url,
            &exc_version,
        );
        records.push(KbSourceRecord {
            id: format!("{SOURCE_PYTHON_OFFICIAL}:exceptions"),
            name: "Python 3 Built-in Exceptions".into(),
            url: exc_url.into(),
            license: "PSF-2.0 / 0BSD".into(),
            version: exc_version,
            synced_at: now_secs(),
            chunks: exc_chunks.len(),
            content_sha256: format!("{:x}", exc_hasher.finalize()),
        });
        all_chunks.extend(exc_chunks);

        // 2. Python Tutorial 核心章节
        const TUTORIAL_PAGES: &[(&str, &str, &str)] = &[
            (
                "introduction",
                "Python Tutorial: Introduction",
                "https://docs.python.org/3/tutorial/introduction.html",
            ),
            (
                "controlflow",
                "Python Tutorial: Control Flow & Functions",
                "https://docs.python.org/3/tutorial/controlflow.html",
            ),
            (
                "datastructures",
                "Python Tutorial: Data Structures",
                "https://docs.python.org/3/tutorial/datastructures.html",
            ),
            (
                "modules",
                "Python Tutorial: Modules",
                "https://docs.python.org/3/tutorial/modules.html",
            ),
            (
                "errors",
                "Python Tutorial: Errors and Exceptions",
                "https://docs.python.org/3/tutorial/errors.html",
            ),
            (
                "classes",
                "Python Tutorial: Classes & Iterators",
                "https://docs.python.org/3/tutorial/classes.html",
            ),
        ];

        for &(slug, title, url) in TUTORIAL_PAGES {
            check_cancel(cancel)?;
            let page = self.fetch_and_chunk_print_page(
                &agent,
                title,
                url,
                &format!("{SOURCE_PYTHON_OFFICIAL}:{slug}"),
                "PSF-2.0 / 0BSD",
                &mut downloaded_bytes,
                cancel,
                progress,
            )?;
            all_chunks.extend(page.0);
            records.push(page.1);
            check_doc_limit(all_chunks.len())?;
        }

        finalize_staging(
            staging,
            SOURCE_PYTHON_OFFICIAL,
            records,
            all_chunks,
            downloaded_bytes,
        )
    }

    fn sync_c_into_staging(
        &self,
        staging: &Path,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        let agent = Self::build_http_agent();
        let mut downloaded_bytes: u64 = 0;
        let (chunks, record) = self.fetch_and_chunk_print_page(
            &agent,
            "The GNU C Reference Manual",
            "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            &format!("{SOURCE_C_OFFICIAL}:gnu-c-manual"),
            "GFDL-1.3-or-later",
            &mut downloaded_bytes,
            cancel,
            progress,
        )?;
        check_doc_limit(chunks.len())?;
        finalize_staging(
            staging,
            SOURCE_C_OFFICIAL,
            vec![record],
            chunks,
            downloaded_bytes,
        )
    }

    fn sync_cpp_into_staging(
        &self,
        staging: &Path,
        progress: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<SyncReport> {
        let agent = Self::build_http_agent();
        let mut downloaded_bytes: u64 = 0;
        let (chunks, record) = self.fetch_and_chunk_print_page(
            &agent,
            "C++ Core Guidelines",
            "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            &format!("{SOURCE_CPP_OFFICIAL}:core-guidelines"),
            "MIT",
            &mut downloaded_bytes,
            cancel,
            progress,
        )?;
        check_doc_limit(chunks.len())?;
        finalize_staging(
            staging,
            SOURCE_CPP_OFFICIAL,
            vec![record],
            chunks,
            downloaded_bytes,
        )
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn fetch_and_chunk_print_page(
        &self,
        agent: &ureq::Agent,
        name: &str,
        url: &str,
        source_id: &str,
        license: &str,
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
                license: license.to_owned(),
                version,
                synced_at: now_secs(),
                chunks: chunks.len(),
                content_sha256: format!("{:x}", hasher.finalize()),
            },
        ))
    }

    /// 确定性三级检索；严格按 `query.language` 隔离，该语言未同步时返回空。
    pub fn search(&self, query: &KbQuery) -> Result<Vec<KbHit>> {
        let source_id = source_id_for_language(query.language);
        let dir = self.source_dir(source_id);
        if !dir.join("manifest.json").is_file() {
            return Ok(Vec::new());
        }
        let manifest = index::read_manifest(&dir)?;
        let chunks = index::read_chunks(&dir)?;
        let default_name = format!("{} 官方文档", query.language.label());
        let source_name = |sid: &str| -> String {
            manifest
                .sources
                .iter()
                .find(|record| record.id == sid || record.id.starts_with(&format!("{sid}:")))
                .map(|record| record.name.clone())
                .unwrap_or_else(|| default_name.clone())
        };
        let version_of = |sid: &str| -> String {
            manifest
                .sources
                .iter()
                .find(|record| record.id == sid || record.id.starts_with(&format!("{sid}:")))
                .map(|record| record.version.clone())
                .unwrap_or_else(|| "unknown".into())
        };
        let license_of = |sid: &str| -> String {
            manifest
                .sources
                .iter()
                .find(|record| record.id == sid || record.id.starts_with(&format!("{sid}:")))
                .map(|record| record.license.clone())
                .unwrap_or_else(|| "unknown".into())
        };

        let mut hits: Vec<KbHit> = Vec::new();
        let mut seen: HashSet<(String, Option<String>)> = HashSet::new();

        // 第 1 层：错误码或内置异常精确映射（忽略大小写；如 Rust E0382、Python IndexError）。
        if let Some(code) = query.error_code.as_deref() {
            let trimmed_code = code.trim();
            if !trimmed_code.is_empty() {
                for chunk in &chunks {
                    if chunk
                        .error_code
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(trimmed_code))
                    {
                        let code_label = chunk.error_code.as_deref().unwrap_or(trimmed_code);
                        push_unique_hit(
                            &mut hits,
                            &mut seen,
                            hit_from_chunk(
                                chunk,
                                &source_name,
                                &version_of,
                                &license_of,
                                100.0,
                                format!(
                                    "与当前诊断的 {} 错误/异常 {code_label} 精确对应",
                                    query.language.label()
                                ),
                            ),
                        );
                    }
                }
            }
        }

        // 第 2 层：严格同语言知识点策划映射（精确命中不足 3 条时补充）。
        if hits.len() < 3 {
            for point in &query.knowledge_points {
                if hits.len() >= 5 {
                    break;
                }
                if point.language() != query.language {
                    continue;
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
                                &license_of,
                                60.0,
                                entry.reason.to_owned(),
                            ),
                        );
                    } else {
                        push_unique_hit(
                            &mut hits,
                            &mut seen,
                            KbHit {
                                doc_id: format!(
                                    "curated:{}#{}",
                                    entry.url,
                                    entry.anchor.unwrap_or("")
                                ),
                                title: entry.source_name.to_owned(),
                                section: entry.section.to_owned(),
                                url: match entry.anchor {
                                    Some(a) => format!("{}#{a}", entry.url),
                                    None => entry.url.to_owned(),
                                },
                                anchor: entry.anchor.map(str::to_owned),
                                reason: entry.reason.to_owned(),
                                source_id: entry.source_id.to_owned(),
                                source_name: format!("{}（策划映射）", entry.source_name),
                                version: "unknown".into(),
                                license: entry.license.to_owned(),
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
                            &license_of,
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

fn check_doc_limit(count: usize) -> Result<()> {
    if count > MAX_DOCUMENTS {
        return Err(PadaError::Config(format!(
            "知识库文档数量超过上限 {MAX_DOCUMENTS}"
        )));
    }
    Ok(())
}

fn finalize_staging(
    staging: &Path,
    source_id: &str,
    records: Vec<KbSourceRecord>,
    all_chunks: Vec<KbChunk>,
    downloaded_bytes: u64,
) -> Result<SyncReport> {
    let manifest = KbManifest {
        sources: records,
        generated_at: now_secs(),
    };
    index::write_index(staging, &manifest, &all_chunks)?;
    let total_chunks = all_chunks.len();
    Ok(SyncReport {
        source_id: source_id.to_owned(),
        sources: manifest.sources,
        total_chunks,
        downloaded_bytes,
    })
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

/// 确定性中英文概念同义词扩展（覆盖 Rust / C / C++ / Python 常用术语）。
fn expand_query_terms(text: &str) -> Vec<String> {
    const SYNONYMS: &[(&str, &[&str])] = &[
        ("所有权", &["ownership", "move", "moved"]),
        ("借用", &["borrowing", "borrow", "reference"]),
        ("引用", &["reference", "references", "borrowing", "borrow"]),
        ("生命周期", &["lifetime", "lifetimes"]),
        ("特征", &["trait", "traits"]),
        ("泛型", &["generic", "generics", "template", "templates"]),
        ("模板", &["template", "templates", "generic"]),
        ("迭代器", &["iterator", "iterators", "generator"]),
        ("模式匹配", &["pattern", "patterns", "match"]),
        ("匹配", &["match", "pattern"]),
        ("可变", &["mutability", "mutable", "mut"]),
        ("常量", &["const", "constant", "immutability"]),
        (
            "集合",
            &["collection", "collections", "vec", "hashmap", "stl"],
        ),
        ("标准库", &["stdlib", "stl", "vector", "string", "library"]),
        (
            "错误处理",
            &["error", "result", "option", "panic", "exception"],
        ),
        (
            "异常",
            &["exception", "exceptions", "error", "try", "catch"],
        ),
        ("切片", &["slice", "slices"]),
        ("闭包", &["closure", "closures", "lambda"]),
        ("指针", &["pointer", "pointers", "null", "dereference"]),
        ("内存", &["memory", "malloc", "free", "resource", "raii"]),
        ("数组", &["array", "arrays", "bounds", "index"]),
        ("字符串", &["string", "strings", "char"]),
        ("函数", &["function", "functions", "parameter", "argument"]),
        ("缩进", &["indentation", "indent", "block"]),
        ("语法", &["syntax", "statement", "statements"]),
        ("字典", &["dict", "dictionary", "keyerror", "mapping"]),
        ("列表", &["list", "lists", "indexerror", "sequence"]),
        ("作用域", &["scope", "scopes", "namespace", "declaration"]),
        ("类", &["class", "classes", "object", "oop"]),
        ("模块", &["module", "modules", "import", "path", "crate"]),
        ("数据类型", &["data", "types", "primitive", "type"]),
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
    if let Some(entry_anchor) = entry.anchor {
        return chunk
            .anchor
            .as_deref()
            .is_some_and(|chunk_anchor| chunk_anchor.eq_ignore_ascii_case(entry_anchor));
    }
    chunk.url.split('#').next().unwrap_or(&chunk.url) == entry.url
}

type NameLookup<'a> = &'a dyn Fn(&str) -> String;

fn hit_from_chunk(
    chunk: &KbChunk,
    source_name: NameLookup<'_>,
    version_of: NameLookup<'_>,
    license_of: NameLookup<'_>,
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
        license: license_of(&chunk.source_id),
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
    fn expands_chinese_concepts_to_english_terms_across_languages() {
        let terms = expand_query_terms("所有权 指针 模板 异常 缩进");
        for expected in [
            "ownership",
            "pointer",
            "template",
            "exception",
            "indentation",
        ] {
            assert!(
                terms.iter().any(|t| t == expected),
                "missing {expected} in {terms:?}"
            );
        }
    }
}
