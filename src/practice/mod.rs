//! 针对性间隔复习微练习模块（`pada practice` 与 Web `/api/practice/*`）。
//!
//! 隔离工作区位于 `<data_dir>/practice/active/<drill_id>/`，绝不修改学生真实作业文件。

pub mod drills;
pub mod verifier;

use crate::analysis::hint::knowledge_point_text;
use crate::error::{PadaError, Result};
use crate::language::Language;
use crate::memory::{KnowledgeProfile, ReviewDueItem, now_timestamp};
use crate::storage::{DataStore, atomic_write};
use crate::tools::process::SandboxMode;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub use drills::{
    PracticeDrill, all_drills, drills_for_language, find_drill, generate_verified_variant_drill,
    pick_recommended_drill,
};
pub use verifier::{
    DrillVerificationReport, PracticeCheckResult, check_student_solution, verify_drill,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivePractice {
    pub drill_id: String,
    pub language: Language,
    pub title: String,
    pub workspace_dir: PathBuf,
    pub source_file: PathBuf,
    pub problem_file: PathBuf,
    pub started_at: u64,
}

fn extension_for(language: Language) -> &'static str {
    match language {
        Language::Rust => "rs",
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "py",
    }
}

/// 读取用户学习画像并生成间隔复习队列。
pub fn review_queue(store: &DataStore, language: Option<Language>) -> Result<Vec<ReviewDueItem>> {
    let path = store.learning_profile_path();
    let profile = if path.is_file() {
        KnowledgeProfile::load(&path)?
    } else {
        KnowledgeProfile::default()
    };
    Ok(profile.due_for_review(language, now_timestamp()))
}

/// 在 `<data_dir>/practice/active/<drill_id>/` 中创建隔离练习工作区（不触碰学生作业目录）。
pub fn start_practice_workspace(
    store: &DataStore,
    drill: &PracticeDrill,
) -> Result<ActivePractice> {
    let workspace_dir = store.active_practice_dir().join(&drill.id);
    std::fs::create_dir_all(&workspace_dir)
        .map_err(|e| PadaError::Config(format!("创建练习工作区失败: {e}")))?;

    let source_file = workspace_dir.join(format!("main.{}", extension_for(drill.language)));
    let problem_file = workspace_dir.join("problem.md");
    let meta_file = workspace_dir.join("meta.json");

    let problem_md = format!(
        "# [{}] {}\n\n**知识点**：{}\n**难度**：{}\n\n## 题目要求\n\n{}\n",
        drill.language.label(),
        drill.title,
        knowledge_point_text(&drill.knowledge_point),
        drill.difficulty,
        drill.prompt
    );
    atomic_write(&problem_file, problem_md.as_bytes())?;
    atomic_write(&source_file, drill.starter_code.as_bytes())?;

    let active = ActivePractice {
        drill_id: drill.id.clone(),
        language: drill.language,
        title: drill.title.clone(),
        workspace_dir,
        source_file,
        problem_file,
        started_at: now_timestamp(),
    };
    let meta_json = serde_json::to_string_pretty(&active)
        .map_err(|e| PadaError::Parse(format!("序列化练习元数据失败: {e}")))?;
    atomic_write(&meta_file, meta_json.as_bytes())?;
    Ok(active)
}

/// 提交学生练习代码并在真实沙箱判题，同时把结果按提示等级权重结算进 `KnowledgeProfile`。
pub fn submit_practice_code(
    store: &DataStore,
    drill: &PracticeDrill,
    student_code: &str,
    hint_level_used: u8,
    sandbox: SandboxMode,
) -> Result<PracticeCheckResult> {
    let result = check_student_solution(drill, student_code, sandbox)?;
    let profile_path = store.learning_profile_path();
    let mut profile = if profile_path.is_file() {
        KnowledgeProfile::load(&profile_path).unwrap_or_default()
    } else {
        KnowledgeProfile::default()
    };
    profile.record_practice(
        drill.knowledge_point,
        result.passed_all,
        hint_level_used,
        now_timestamp(),
    );
    profile.save(&profile_path)?;
    Ok(result)
}

pub fn format_queue_text(items: &[ReviewDueItem]) -> String {
    if items.is_empty() {
        return "目前没有到期的薄弱知识点！运行 `pada practice list` 可自由挑选离线微练习，或运行 `pada practice start` 开始推荐练习。\n".into();
    }
    let mut out = format!(
        "待复习薄弱点队列（按紧迫度排序，共 {} 项）\n\n",
        items.len()
    );
    for (idx, item) in items.iter().enumerate() {
        out.push_str(&format!(
            "  {}. [{}] {} · 当前掌握度 {:.0}% · 记忆稳定期 {:.0} 天\n",
            idx + 1,
            item.language.label(),
            item.name,
            item.effective_score * 100.0,
            item.stability_days
        ));
    }
    out.push_str("\n运行 `pada practice start` 自动为最紧急的薄弱点开启微练习。\n");
    out
}
