//! 多语言离线概念课程目录：嵌入 `content/lessons/*.json` 并按语言命名空间严格校验。

use crate::analysis::hint::knowledge_point_text;
use crate::kb::{KbQuery, KbStore};
use crate::language::Language;
use crate::models::KnowledgePoint;
use crate::report::KbRecommendation;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;

const RUST_LESSONS_JSON: &str = include_str!("../../content/lessons/rust.json");
const C_LESSONS_JSON: &str = include_str!("../../content/lessons/c.json");
const CPP_LESSONS_JSON: &str = include_str!("../../content/lessons/cpp.json");
const PYTHON_LESSONS_JSON: &str = include_str!("../../content/lessons/python.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedBehavior {
    CompileError,
    RuntimeError,
    Output,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredictChallenge {
    pub id: String,
    pub prompt: String,
    pub code: String,
    #[serde(default)]
    pub stdin: String,
    pub expected_behavior: ExpectedBehavior,
    #[serde(default)]
    pub expected_output: Option<String>,
    pub choices: Vec<String>,
    pub correct_choice: usize,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lesson {
    pub id: String,
    pub language: Language,
    pub knowledge_point: KnowledgePoint,
    pub title: String,
    pub summary: String,
    pub intuition: String,
    pub common_pitfalls: Vec<String>,
    pub bad_example: String,
    pub good_example: String,
    #[serde(default)]
    pub error_codes: Vec<String>,
    #[serde(default)]
    pub kb_anchors: Vec<String>,
    #[serde(default)]
    pub prerequisites: Vec<String>,
    #[serde(default)]
    pub challenges: Vec<PredictChallenge>,
}

/// 带离线知识库推荐的完整课程详情 DTO（供 Web 与 CLI 共用）。
#[derive(Debug, Clone, Serialize)]
pub struct LessonDetail {
    pub lesson: Lesson,
    pub knowledge_point_name: &'static str,
    pub references: Vec<KbRecommendation>,
}

fn load_all_lessons() -> Vec<Lesson> {
    let mut lessons = Vec::new();
    for (source_name, raw) in [
        ("rust.json", RUST_LESSONS_JSON),
        ("c.json", C_LESSONS_JSON),
        ("cpp.json", CPP_LESSONS_JSON),
        ("python.json", PYTHON_LESSONS_JSON),
    ] {
        let mut parsed: Vec<Lesson> = serde_json::from_str(raw)
            .unwrap_or_else(|e| panic!("内置课程文件 content/lessons/{source_name} 解析失败: {e}"));
        lessons.append(&mut parsed);
    }
    lessons
}

pub fn all_lessons() -> &'static [Lesson] {
    static CATALOG: OnceLock<Vec<Lesson>> = OnceLock::new();
    CATALOG.get_or_init(load_all_lessons)
}

pub fn lessons_for_language(language: Option<Language>) -> Vec<&'static Lesson> {
    all_lessons()
        .iter()
        .filter(|lesson| language.is_none_or(|lang| lesson.language == lang))
        .collect()
}

/// 按课程 ID、错误码（如 `E0382` / `e0382`）、知识点标签或中英文标题关键词查找课程。
pub fn find_lesson(query: &str, language: Option<Language>) -> Option<&'static Lesson> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let upper = trimmed.to_ascii_uppercase();
    let candidates = lessons_for_language(language);

    // 1. 精确 ID 或错误码匹配
    if let Some(found) = candidates.iter().copied().find(|lesson| {
        lesson.id.eq_ignore_ascii_case(trimmed)
            || lesson
                .error_codes
                .iter()
                .any(|code| code.eq_ignore_ascii_case(&upper))
    }) {
        return Some(found);
    }

    // 2. 精确知识点标签匹配（例如 Ownership、C:Pointers 或短名 pointers/borrowing）
    if let Some(found) = candidates.iter().copied().find(|lesson| {
        let label = lesson.knowledge_point.label();
        let short = label.split(':').next_back().unwrap_or(&label);
        label.eq_ignore_ascii_case(trimmed) || short.eq_ignore_ascii_case(trimmed)
    }) {
        return Some(found);
    }

    // 3. 标题、知识点中文名、摘要模糊子串匹配
    candidates.into_iter().find(|lesson| {
        let kp_name = knowledge_point_text(&lesson.knowledge_point).to_ascii_lowercase();
        lesson.title.to_ascii_lowercase().contains(&lower)
            || lesson.title.contains(trimmed)
            || kp_name.contains(&lower)
            || kp_name.contains(trimmed)
            || lesson.id.to_ascii_lowercase().contains(&lower)
            || lesson.summary.contains(trimmed)
    })
}

/// 为 Rust 课程补充本地离线知识库官方资料推荐（非 Rust 语言永远返回空）。
pub fn enrich_lesson_with_kb(lesson: &Lesson, kb_dir: &Path) -> Vec<KbRecommendation> {
    if lesson.language != Language::Rust {
        return Vec::new();
    }
    let kb = KbStore::new(kb_dir);
    let Ok(status) = kb.status() else {
        return Vec::new();
    };
    if !status.synced {
        return Vec::new();
    }
    let query = KbQuery {
        language: Language::Rust,
        error_code: lesson.error_codes.first().cloned(),
        knowledge_points: vec![lesson.knowledge_point],
        text: Some(lesson.title.clone()),
    };
    kb.search(&query)
        .unwrap_or_default()
        .into_iter()
        .map(|hit| KbRecommendation {
            title: hit.title,
            section: hit.section,
            url: hit.url,
            reason: hit.reason,
            source_name: hit.source_name,
            version: hit.version,
        })
        .collect()
}

pub fn format_topic_list(language: Option<Language>) -> String {
    let mut out = String::from(
        "PADA 概念学习目录（输入 `pada learn <主题或错误码>` 学习，`pada learn lab <主题>` 做预测实验）\n",
    );
    let langs = match language {
        Some(l) => vec![l],
        None => vec![Language::Rust, Language::C, Language::Cpp, Language::Python],
    };
    for lang in langs {
        let items = lessons_for_language(Some(lang));
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("\n【{}】（{} 课）\n", lang.label(), items.len()));
        for lesson in items {
            let codes = if lesson.error_codes.is_empty() {
                String::new()
            } else {
                format!("  [{}]", lesson.error_codes.join(", "))
            };
            out.push_str(&format!(
                "  - {:<24} {}（{} 道预测实验）{}\n",
                lesson.id,
                lesson.title,
                lesson.challenges.len(),
                codes
            ));
        }
    }
    out
}

pub fn format_lesson_card(detail: &LessonDetail) -> String {
    let l = &detail.lesson;
    let mut out = format!(
        "══════════════════════════════════════════════\n\
         [{}] {}\n\
         ID: {} · 知识点: {}\n\
         ══════════════════════════════════════════════\n\n\
         【核心概念】\n{}\n\n\
         【直觉类比】\n{}\n\n\
         【新手常见误区】\n",
        l.language.label(),
        l.title,
        l.id,
        detail.knowledge_point_name,
        l.summary,
        l.intuition
    );
    for pitfall in &l.common_pitfalls {
        out.push_str(&format!("  • {pitfall}\n"));
    }
    out.push_str(&format!(
        "\n【常见错误写法】\n{}\n\n【推荐正确写法】\n{}\n",
        l.bad_example, l.good_example
    ));
    if !l.error_codes.is_empty() {
        out.push_str(&format!("\n【关联错误码】{}\n", l.error_codes.join("、")));
    }
    if !detail.references.is_empty() {
        out.push_str("\n【官方权威资料（本地知识库）】\n");
        for r in &detail.references {
            out.push_str(&format!("  {}", r.to_text()));
        }
    }
    if !l.challenges.is_empty() {
        out.push_str(&format!(
            "\n【动手预测实验】共 {} 题，运行 `pada learn lab {}` 开始实战验证。\n",
            l.challenges.len(),
            l.id
        ));
    }
    out
}
