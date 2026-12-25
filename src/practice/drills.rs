//! 离线精选微练习库 + 可选 LLM 变式题生成（强制经由 Rust 沙箱双验证）。

use super::verifier::verify_drill;
use crate::agent::llm::{ChatMessage, ChatModel};
use crate::analysis::hint::knowledge_point_text;
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::memory::KnowledgeProfile;
use crate::models::KnowledgePoint;
use crate::tools::process::SandboxMode;
use crate::tools::runner::TestCase;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const RUST_DRILLS_JSON: &str = include_str!("../../content/drills/rust.json");
const C_DRILLS_JSON: &str = include_str!("../../content/drills/c.json");
const CPP_DRILLS_JSON: &str = include_str!("../../content/drills/cpp.json");
const PYTHON_DRILLS_JSON: &str = include_str!("../../content/drills/python.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PracticeDrill {
    pub id: String,
    pub language: Language,
    pub knowledge_point: KnowledgePoint,
    pub title: String,
    pub difficulty: String,
    pub prompt: String,
    pub starter_code: String,
    pub reference_solution: String,
    pub test_cases: Vec<TestCase>,
    pub hints: Vec<String>,
}

fn load_all_drills() -> Vec<PracticeDrill> {
    let mut drills = Vec::new();
    for (name, raw) in [
        ("rust.json", RUST_DRILLS_JSON),
        ("c.json", C_DRILLS_JSON),
        ("cpp.json", CPP_DRILLS_JSON),
        ("python.json", PYTHON_DRILLS_JSON),
    ] {
        let mut parsed: Vec<PracticeDrill> = serde_json::from_str(raw)
            .unwrap_or_else(|e| panic!("内置微练习文件 content/drills/{name} 解析失败: {e}"));
        drills.append(&mut parsed);
    }
    drills
}

pub fn all_drills() -> &'static [PracticeDrill] {
    static DRILLS: OnceLock<Vec<PracticeDrill>> = OnceLock::new();
    DRILLS.get_or_init(load_all_drills)
}

pub fn drills_for_language(language: Option<Language>) -> Vec<&'static PracticeDrill> {
    all_drills()
        .iter()
        .filter(|d| language.is_none_or(|lang| d.language == lang))
        .collect()
}

pub fn find_drill(query: &str, language: Option<Language>) -> Option<&'static PracticeDrill> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let candidates = drills_for_language(language);

    if let Some(found) = candidates
        .iter()
        .copied()
        .find(|d| d.id.eq_ignore_ascii_case(trimmed))
    {
        return Some(found);
    }
    if let Some(found) = candidates.iter().copied().find(|d| {
        let label = d.knowledge_point.label();
        let short = label.split(':').next_back().unwrap_or(&label);
        label.eq_ignore_ascii_case(trimmed) || short.eq_ignore_ascii_case(trimmed)
    }) {
        return Some(found);
    }
    candidates.into_iter().find(|d| {
        let kp = knowledge_point_text(&d.knowledge_point).to_ascii_lowercase();
        d.title.to_ascii_lowercase().contains(&lower)
            || d.title.contains(trimmed)
            || kp.contains(&lower)
            || kp.contains(trimmed)
            || d.id.to_ascii_lowercase().contains(&lower)
    })
}

/// 根据间隔复习队列自动挑选最急需巩固的一道离线微练习；若队列为空则回退首道题。
pub fn pick_recommended_drill(
    profile: &KnowledgeProfile,
    language: Option<Language>,
    topic: Option<&str>,
    timestamp: u64,
) -> Option<&'static PracticeDrill> {
    if let Some(q) = topic.map(str::trim).filter(|s| !s.is_empty()) {
        return find_drill(q, language);
    }
    let due = profile.due_for_review(language, timestamp);
    for item in due {
        if let Some(drill) = all_drills()
            .iter()
            .find(|d| d.knowledge_point == item.point)
        {
            return Some(drill);
        }
    }
    drills_for_language(language).into_iter().next()
}

/// 可选 LLM 变式微练习生成器：
/// - 最多尝试 2 次，每次产出必须通过 [`verify_drill`] 真实沙箱双验证；
/// - 若模型不可用、JSON 解析失败或未通过双验证，自动回退到匹配的离线精选微练习。
pub fn generate_verified_variant_drill(
    model: Option<&dyn ChatModel>,
    point: KnowledgePoint,
    sandbox: SandboxMode,
) -> Result<PracticeDrill> {
    let language = point.language();
    let kp_name = knowledge_point_text(&point);
    if let Some(model) = model {
        let system = format!(
            "你是 {language} 编程教学出题专家。请围绕知识点「{kp_name}」生成一道单文件 stdin/stdout 微练习，\
             仅输出 JSON 对象，包含字段：title, difficulty(easy|medium), prompt, starter_code, reference_solution, \
             test_cases([{{name, input, expected_output}}]), hints([3条由浅入深的中文提示])。\
             硬性要求：1) starter_code 必须精确暴露该知识点错误（编译失败或测试不通过）；\
             2) reference_solution 必须可独立编译并通过全部 test_cases。"
        );
        let user = format!("请生成一道新的 {language}「{kp_name}」微练习（JSON 格式）。");
        let messages = vec![ChatMessage::system(system), ChatMessage::user(user)];

        for attempt in 1..=2 {
            if let Ok(resp) = model.chat(&messages)
                && let Ok(mut candidate) = parse_llm_drill(&resp.content, language, point, attempt)
            {
                candidate.language = language;
                candidate.knowledge_point = point;
                if let Ok(report) = verify_drill(&candidate, sandbox)
                    && report.valid
                {
                    return Ok(candidate);
                }
            }
        }
    }

    // 离线回退：返回该知识点对应的已验证精选练习。
    all_drills()
        .iter()
        .find(|d| d.knowledge_point == point)
        .or_else(|| all_drills().iter().find(|d| d.language == language))
        .cloned()
        .ok_or_else(|| PadaError::FileNotFound(format!("未找到 {language} 的离线微练习")))
}

#[derive(Deserialize)]
struct RawLlmDrill {
    title: String,
    #[serde(default = "default_difficulty")]
    difficulty: String,
    prompt: String,
    starter_code: String,
    reference_solution: String,
    test_cases: Vec<TestCase>,
    #[serde(default)]
    hints: Vec<String>,
}

fn default_difficulty() -> String {
    "easy".into()
}

fn parse_llm_drill(
    raw: &str,
    language: Language,
    point: KnowledgePoint,
    attempt: usize,
) -> Result<PracticeDrill> {
    let start = raw
        .find('{')
        .ok_or_else(|| PadaError::Parse("模型输出缺少 JSON 对象".into()))?;
    let end = raw
        .rfind('}')
        .ok_or_else(|| PadaError::Parse("模型输出 JSON 不完整".into()))?;
    let parsed: RawLlmDrill = serde_json::from_str(&raw[start..=end])
        .map_err(|e| PadaError::Parse(format!("解析变式题 JSON 失败: {e}")))?;
    Ok(PracticeDrill {
        id: format!(
            "variant-{}-{attempt}",
            point.label().replace(':', "-").to_lowercase()
        ),
        language,
        knowledge_point: point,
        title: parsed.title,
        difficulty: parsed.difficulty,
        prompt: parsed.prompt,
        starter_code: parsed.starter_code,
        reference_solution: parsed.reference_solution,
        test_cases: parsed.test_cases,
        hints: parsed.hints,
    })
}
