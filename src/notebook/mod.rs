//! 自动错题本（`pada notebook` 与 Web `/api/notebook/*`）。
//!
//! 每次作业诊断自动沉淀错题，`/recheck` 修复后自动记录修复后代码与行级 Diff，
//! 支持反思笔记、历史自动会话回填（backfill）、薄弱分布统计与 Markdown 导出。

pub mod diff;

use crate::analysis::hint::knowledge_point_text;
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::memory::now_timestamp;
use crate::models::{ErrorCategory, KnowledgePoint};
use crate::report::DiagnosticReport;
use crate::storage::{DataStore, atomic_write};
use diff::unified_line_diff;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MistakeStatus {
    Open,
    Resolved,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MistakeEntry {
    pub id: String,
    /// 同一题目+错误的稳定去重指纹。
    pub fingerprint: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub language: Language,
    pub assignment_title: String,
    pub problem_path: Option<String>,
    pub submission_path: Option<String>,
    pub error_category: ErrorCategory,
    pub error_code: Option<String>,
    pub error_summary: String,
    pub knowledge_points: Vec<KnowledgePoint>,
    pub before_code: String,
    pub after_code: Option<String>,
    pub code_diff: Option<String>,
    pub max_hint_level: u8,
    pub status: MistakeStatus,
    pub personal_note: Option<String>,
    pub session_id: String,
    pub occurrences: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NotebookStats {
    pub total: usize,
    pub open: usize,
    pub resolved: usize,
    pub by_language: BTreeMap<String, usize>,
    pub top_knowledge_points: Vec<(String, usize)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NotebookStore {
    pub entries: Vec<MistakeEntry>,
}

impl NotebookStore {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .map_err(|e| PadaError::Config(format!("读取错题本失败: {e}")))?;
        serde_json::from_str(&raw).map_err(|e| PadaError::Parse(format!("解析错题本失败: {e}")))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| PadaError::Parse(format!("序列化错题本失败: {e}")))?;
        atomic_write(path, json.as_bytes())
            .map_err(|e| PadaError::Config(format!("写入错题本失败: {e}")))
    }

    /// 从一次诊断报告自动沉淀错题（按指纹去重并递增出现次数）。
    #[allow(clippy::too_many_arguments)]
    pub fn capture_report(
        &mut self,
        session_id: &str,
        language: Language,
        assignment_title: &str,
        problem_path: Option<&str>,
        submission_path: Option<&str>,
        source_code: &str,
        max_hint_level: u8,
        report: &DiagnosticReport,
    ) -> usize {
        let ts = now_timestamp();
        let mut added = 0;

        for entry in &report.compile_entries {
            let code = entry.diag.code.clone();
            let summary = entry.diag.message.clone();
            let fp = fingerprint_of(
                language,
                assignment_title,
                code.as_deref().unwrap_or("compile"),
                &summary,
            );
            if self.upsert_mistake(
                fp,
                ts,
                language,
                assignment_title,
                problem_path,
                submission_path,
                entry.classified.category,
                code,
                summary,
                entry.classified.knowledge_points.clone(),
                source_code,
                max_hint_level,
                session_id,
            ) {
                added += 1;
            }
        }

        for entry in &report.test_entries {
            let summary = if let Some(err) = &entry.result.runtime_error {
                format!("测试 {} 运行异常: {}", entry.result.name, err.trim())
            } else {
                format!(
                    "测试 {} 输出不符（期望「{}」，实际「{}」）",
                    entry.result.name,
                    entry.result.expected_output.trim(),
                    entry.result.actual_output.trim()
                )
            };
            let fp = fingerprint_of(language, assignment_title, "test", &entry.result.name);
            if self.upsert_mistake(
                fp,
                ts,
                language,
                assignment_title,
                problem_path,
                submission_path,
                ErrorCategory::LogicError,
                None,
                summary,
                entry.classified.knowledge_points.clone(),
                source_code,
                max_hint_level,
                session_id,
            ) {
                added += 1;
            }
        }
        added
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_mistake(
        &mut self,
        fingerprint: String,
        timestamp: u64,
        language: Language,
        assignment_title: &str,
        problem_path: Option<&str>,
        submission_path: Option<&str>,
        error_category: ErrorCategory,
        error_code: Option<String>,
        error_summary: String,
        knowledge_points: Vec<KnowledgePoint>,
        before_code: &str,
        max_hint_level: u8,
        session_id: &str,
    ) -> bool {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|item| item.fingerprint == fingerprint)
        {
            existing.updated_at = timestamp;
            existing.occurrences += 1;
            existing.max_hint_level = existing.max_hint_level.max(max_hint_level);
            existing.session_id = session_id.to_owned();
            if existing.knowledge_points.is_empty() && !knowledge_points.is_empty() {
                existing.knowledge_points = knowledge_points;
            }
            if existing.status == MistakeStatus::Resolved {
                // 再次犯同类错误：重新打开并记录最新出错代码。
                existing.status = MistakeStatus::Open;
                existing.before_code = truncate_code(before_code);
                existing.after_code = None;
                existing.code_diff = None;
            }
            return false;
        }
        let id = format!("nb-{}", &fingerprint[..8]);
        self.entries.push(MistakeEntry {
            id,
            fingerprint,
            created_at: timestamp,
            updated_at: timestamp,
            language,
            assignment_title: assignment_title.to_owned(),
            problem_path: problem_path.map(str::to_owned),
            submission_path: submission_path.map(str::to_owned),
            error_category,
            error_code,
            error_summary,
            knowledge_points,
            before_code: truncate_code(before_code),
            after_code: None,
            code_diff: None,
            max_hint_level,
            status: MistakeStatus::Open,
            personal_note: None,
            session_id: session_id.to_owned(),
            occurrences: 1,
        });
        true
    }

    /// `/recheck` 后把本会话或同一提交中不再出现的未解决错题标记为已解决，并保存修复 Diff。
    pub fn mark_resolved_by_fingerprints(
        &mut self,
        session_id: &str,
        assignment_title: &str,
        still_open_fingerprints: &[String],
        after_code: &str,
        max_hint_level: u8,
    ) -> usize {
        let ts = now_timestamp();
        let mut resolved = 0;
        let truncated_after = truncate_code(after_code);
        for entry in &mut self.entries {
            if entry.status != MistakeStatus::Open {
                continue;
            }
            let same_task =
                entry.session_id == session_id || entry.assignment_title == assignment_title;
            if !same_task {
                continue;
            }
            if still_open_fingerprints.contains(&entry.fingerprint) {
                continue;
            }
            entry.status = MistakeStatus::Resolved;
            entry.updated_at = ts;
            entry.max_hint_level = entry.max_hint_level.max(max_hint_level);
            let diff = unified_line_diff(&entry.before_code, &truncated_after);
            entry.after_code = Some(truncated_after.clone());
            entry.code_diff = (!diff.is_empty()).then_some(diff);
            resolved += 1;
        }
        resolved
    }

    /// 为指定 ID（或最新一条错题，当 `id` 为 None 时）追加个人反思笔记。
    pub fn set_note(&mut self, id: Option<&str>, note: &str) -> Result<&MistakeEntry> {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            return Err(PadaError::Parse("笔记内容不能为空".into()));
        }
        let target = match id {
            Some(requested) => self
                .entries
                .iter_mut()
                .find(|e| e.id.eq_ignore_ascii_case(requested))
                .ok_or_else(|| PadaError::FileNotFound(format!("找不到错题记录：{requested}")))?,
            None => self
                .entries
                .iter_mut()
                .max_by_key(|e| e.updated_at)
                .ok_or_else(|| PadaError::FileNotFound("错题本目前为空".into()))?,
        };
        target.personal_note = Some(trimmed.to_owned());
        target.updated_at = now_timestamp();
        Ok(target)
    }

    pub fn find(&self, id: &str) -> Option<&MistakeEntry> {
        self.entries.iter().find(|e| e.id.eq_ignore_ascii_case(id))
    }

    pub fn filter(
        &self,
        language: Option<Language>,
        point_query: Option<&str>,
        status: Option<MistakeStatus>,
    ) -> Vec<&MistakeEntry> {
        let mut items: Vec<&MistakeEntry> = self
            .entries
            .iter()
            .filter(|e| language.is_none_or(|lang| e.language == lang))
            .filter(|e| status.is_none_or(|st| e.status == st))
            .filter(|e| {
                point_query.is_none_or(|q| {
                    let ql = q.to_ascii_lowercase();
                    e.knowledge_points.iter().any(|p| {
                        p.label().to_ascii_lowercase().contains(&ql)
                            || knowledge_point_text(p).to_ascii_lowercase().contains(&ql)
                            || knowledge_point_text(p).contains(q)
                    }) || e
                        .error_code
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(q))
                })
            })
            .collect();
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    pub fn stats(&self) -> NotebookStats {
        let mut stats = NotebookStats {
            total: self.entries.len(),
            ..Default::default()
        };
        let mut kp_counts: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &self.entries {
            match entry.status {
                MistakeStatus::Open => stats.open += 1,
                MistakeStatus::Resolved => stats.resolved += 1,
            }
            *stats
                .by_language
                .entry(entry.language.label().to_owned())
                .or_insert(0) += 1;
            for point in &entry.knowledge_points {
                let label = format!(
                    "[{}] {}",
                    entry.language.label(),
                    knowledge_point_text(point)
                );
                *kp_counts.entry(label).or_insert(0) += entry.occurrences;
            }
        }
        let mut top: Vec<(String, usize)> = kp_counts.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(8);
        stats.top_knowledge_points = top;
        stats
    }

    /// 从历史自动会话目录（`sessions/auto/*.json`）回填未收录的错题。
    pub fn backfill_from_sessions(&mut self, store: &DataStore) -> Result<usize> {
        let sessions = store.recent_sessions()?;
        let mut imported = 0;
        for stored in sessions {
            let session = stored.session;
            let language = session
                .context
                .as_ref()
                .and_then(|c| c.language.as_deref())
                .and_then(Language::from_cli)
                .unwrap_or(Language::Rust);
            let title = session.display_title();
            let problem = session
                .context
                .as_ref()
                .map(|c| c.problem.display().to_string());
            let submission = session
                .context
                .as_ref()
                .and_then(|c| c.code.as_ref().or(c.project.as_ref()))
                .map(|p| p.display().to_string());
            let source_code = session
                .context
                .as_ref()
                .and_then(|c| c.code.as_ref())
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();
            let max_hint = session.context.as_ref().map(|c| c.hint).unwrap_or(1);

            for report_text in session.replay_reports() {
                for line in report_text.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("[编译错误]") {
                        let summary = rest.trim().to_owned();
                        if summary.is_empty() {
                            continue;
                        }
                        let fp = fingerprint_of(language, &title, "backfill-compile", &summary);
                        if self.upsert_mistake(
                            fp,
                            session.updated_at,
                            language,
                            &title,
                            problem.as_deref(),
                            submission.as_deref(),
                            ErrorCategory::CompileError,
                            extract_rust_code(&summary),
                            summary,
                            Vec::new(),
                            &source_code,
                            max_hint,
                            &session.id,
                        ) {
                            imported += 1;
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("[逻辑错误]") {
                        let summary = rest.trim().to_owned();
                        if summary.is_empty() {
                            continue;
                        }
                        let fp = fingerprint_of(language, &title, "backfill-logic", &summary);
                        if self.upsert_mistake(
                            fp,
                            session.updated_at,
                            language,
                            &title,
                            problem.as_deref(),
                            submission.as_deref(),
                            ErrorCategory::LogicError,
                            None,
                            summary,
                            Vec::new(),
                            &source_code,
                            max_hint,
                            &session.id,
                        ) {
                            imported += 1;
                        }
                    }
                }
            }
        }
        Ok(imported)
    }

    pub fn export_markdown(
        &self,
        language: Option<Language>,
        status: Option<MistakeStatus>,
    ) -> String {
        let items = self.filter(language, None, status);
        let mut out = String::from("# PADA 个人错题本\n\n");
        let stats = self.stats();
        out.push_str(&format!(
            "- 总错题数：**{}**（已解决 {} / 待巩固 {}）\n\n",
            stats.total, stats.resolved, stats.open
        ));
        if items.is_empty() {
            out.push_str("暂无符合条件的错题记录。\n");
            return out;
        }
        for entry in items {
            let status_label = match entry.status {
                MistakeStatus::Open => "待巩固",
                MistakeStatus::Resolved => "已解决",
            };
            out.push_str(&format!(
                "## [{}] {} `{}`（{}）\n\n",
                entry.language.label(),
                entry.assignment_title,
                entry.id,
                status_label
            ));
            out.push_str(&format!("- **错误摘要**: {}\n", entry.error_summary));
            if let Some(code) = &entry.error_code {
                out.push_str(&format!("- **错误码**: `{code}`\n"));
            }
            if !entry.knowledge_points.is_empty() {
                let kps: Vec<_> = entry
                    .knowledge_points
                    .iter()
                    .map(knowledge_point_text)
                    .collect();
                out.push_str(&format!("- **知识点**: {}\n", kps.join("、")));
            }
            out.push_str(&format!(
                "- **出现次数**: {} · **最高提示等级**: Level {}\n",
                entry.occurrences, entry.max_hint_level
            ));
            if let Some(note) = &entry.personal_note {
                out.push_str(&format!("- **个人反思笔记**: {note}\n"));
            }
            if let Some(diff) = &entry.code_diff {
                out.push_str(&format!("\n```diff\n{}\n```\n", diff.trim_end()));
            } else if !entry.before_code.trim().is_empty() {
                out.push_str(&format!(
                    "\n```{}\n{}\n```\n",
                    code_fence_for(entry.language),
                    entry.before_code.trim_end()
                ));
            }
            out.push('\n');
        }
        out
    }

    pub fn format_list(&self, language: Option<Language>, status: Option<MistakeStatus>) -> String {
        let items = self.filter(language, None, status);
        if items.is_empty() {
            return "错题本为空。完成一次作业诊断后会自动收录错题，或运行 `pada notebook backfill` 导入历史会话。\n".into();
        }
        let mut out = format!("PADA 错题本（共 {} 条）\n\n", items.len());
        for entry in items {
            let status_icon = match entry.status {
                MistakeStatus::Open => "○ 待巩固",
                MistakeStatus::Resolved => "✓ 已解决",
            };
            let kps = if entry.knowledge_points.is_empty() {
                "待归类".into()
            } else {
                entry
                    .knowledge_points
                    .iter()
                    .map(knowledge_point_text)
                    .collect::<Vec<_>>()
                    .join("、")
            };
            out.push_str(&format!(
                "  {:<12} {}  [{}] {} · {}（{} 次）\n    摘要：{}\n",
                entry.id,
                status_icon,
                entry.language.label(),
                entry.assignment_title,
                kps,
                entry.occurrences,
                entry.error_summary
            ));
            if let Some(note) = &entry.personal_note {
                out.push_str(&format!("    笔记：{note}\n"));
            }
        }
        out.push_str("\n使用 `pada notebook show <ID>` 查看前后 Diff，`pada notebook note <ID> <笔记>` 记录反思。\n");
        out
    }
}

/// 为当前诊断报告生成全部活跃错题指纹，用于 `/recheck` 比对哪些错题已被修复。
pub fn report_fingerprints(
    language: Language,
    assignment_title: &str,
    report: &DiagnosticReport,
) -> Vec<String> {
    let mut fps = Vec::new();
    for entry in &report.compile_entries {
        fps.push(fingerprint_of(
            language,
            assignment_title,
            entry.diag.code.as_deref().unwrap_or("compile"),
            &entry.diag.message,
        ));
    }
    for entry in &report.test_entries {
        fps.push(fingerprint_of(
            language,
            assignment_title,
            "test",
            &entry.result.name,
        ));
    }
    fps
}

fn fingerprint_of(language: Language, title: &str, kind: &str, detail: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for part in [language.label(), title.trim(), kind, detail.trim()] {
        for b in part.as_bytes() {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
    }
    format!("{hash:016x}")
}

fn truncate_code(code: &str) -> String {
    const LIMIT: usize = 16 * 1024;
    if code.len() <= LIMIT {
        return code.to_owned();
    }
    let mut end = LIMIT;
    while !code.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n// ... (已截断)", &code[..end])
}

fn extract_rust_code(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| {
            let bytes = token.as_bytes();
            bytes.len() == 5 && bytes[0] == b'E' && bytes[1..5].iter().all(|b| b.is_ascii_digit())
        })
        .map(str::to_owned)
}

fn code_fence_for(language: Language) -> &'static str {
    match language {
        Language::Rust => "rust",
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "python",
    }
}
