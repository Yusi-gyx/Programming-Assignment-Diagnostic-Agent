//! 分语言新手学习路径（`pada path` 与 Web `GET /api/learn/path`）。
//!
//! 100% 确定性计算：基于 `content/lessons/*.json` 的 `prerequisites` 做拓扑分层，
//! 关联 `content/drills/*.json` 练习数量与 `KnowledgeProfile` 遗忘衰减后的真实掌握度，
//! 为新手计算每个知识节点的状态与下一步行动建议。

use super::catalog::{Lesson, lessons_for_language};
use crate::analysis::hint::knowledge_point_text;
use crate::language::Language;
use crate::memory::{KnowledgeProfile, now_timestamp};
use crate::practice::drills_for_language;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PathNodeStatus {
    Mastered,
    NeedsReview,
    Recommended,
    Available,
    Locked,
}

impl PathNodeStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mastered => "已掌握",
            Self::NeedsReview => "需复习",
            Self::Recommended => "建议下一步",
            Self::Available => "可学习",
            Self::Locked => "前置待学",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PathNode {
    pub lesson_id: String,
    pub title: String,
    pub language: Language,
    pub knowledge_point: String,
    pub knowledge_point_name: &'static str,
    /// 拓扑阶段（从 1 开始；无前置或前置均在前一阶段）。
    pub stage: usize,
    pub prerequisites: Vec<String>,
    pub error_codes: Vec<String>,
    pub challenge_count: usize,
    pub drill_count: usize,
    pub matching_drill_ids: Vec<String>,
    pub mastery_percent: Option<u8>,
    pub practice_count: usize,
    pub status: PathNodeStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct NextPathAction {
    pub lesson_id: String,
    pub title: String,
    pub reason: String,
    pub cli_command: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LearningPath {
    pub language: Language,
    pub total_nodes: usize,
    pub mastered_count: usize,
    pub needs_review_count: usize,
    pub nodes: Vec<PathNode>,
    pub next_action: Option<NextPathAction>,
}

/// 为指定语言构建基于 `prerequisites` DAG 与 `KnowledgeProfile` 的确定性学习路径。
pub fn build_learning_path(
    language: Language,
    profile: &KnowledgeProfile,
    now: u64,
) -> LearningPath {
    let lessons = lessons_for_language(Some(language));
    let drills = drills_for_language(Some(language));
    let due_keys: HashSet<String> = profile
        .due_for_review(Some(language), now)
        .into_iter()
        .map(|item| item.point.label())
        .collect();

    let by_id: HashMap<&str, &Lesson> = lessons.iter().map(|l| (l.id.as_str(), *l)).collect();
    let mut stage_memo: HashMap<&str, usize> = HashMap::new();

    fn compute_stage<'a>(
        id: &'a str,
        by_id: &HashMap<&'a str, &'a Lesson>,
        memo: &mut HashMap<&'a str, usize>,
        visiting: &mut HashSet<&'a str>,
    ) -> usize {
        if let Some(&cached) = memo.get(id) {
            return cached;
        }
        if !visiting.insert(id) {
            return 1;
        }
        let stage = by_id
            .get(id)
            .map(|lesson| {
                let max_prereq = lesson
                    .prerequisites
                    .iter()
                    .filter(|p| by_id.contains_key(p.as_str()))
                    .map(|p| compute_stage(p.as_str(), by_id, memo, visiting))
                    .max()
                    .unwrap_or(0);
                max_prereq + 1
            })
            .unwrap_or(1);
        visiting.remove(id);
        memo.insert(id, stage);
        stage
    }

    for lesson in &lessons {
        let mut visiting = HashSet::new();
        compute_stage(lesson.id.as_str(), &by_id, &mut stage_memo, &mut visiting);
    }

    // 先按 stage 排序，再保持原始课程顺序（确定性稳定排序）。
    let mut ordered: Vec<(usize, usize, &Lesson)> = lessons
        .iter()
        .enumerate()
        .map(|(idx, &lesson)| {
            let st = stage_memo.get(lesson.id.as_str()).copied().unwrap_or(1);
            (st, idx, lesson)
        })
        .collect();
    ordered.sort_by_key(|(stage, idx, _)| (*stage, *idx));

    // 先判断哪些课程节点对应的知识点已掌握。
    let mut mastered_lesson_ids: HashSet<&str> = HashSet::new();
    let mut node_metrics: HashMap<&str, (Option<u8>, usize, bool)> = HashMap::new();
    for &(_, _, lesson) in &ordered {
        let kp_key = lesson.knowledge_point.label();
        let entry = profile.mastery.get(&lesson.knowledge_point);
        if let Some(record) = entry {
            let score = record.effective_score_now(now);
            let pct = (score * 100.0).round().clamp(0.0, 100.0) as u8;
            let practice_count = record.history.len();
            let is_due = due_keys.contains(&kp_key);
            let is_mastered = practice_count > 0 && score >= 0.75 && !is_due;
            if is_mastered {
                mastered_lesson_ids.insert(lesson.id.as_str());
            }
            node_metrics.insert(lesson.id.as_str(), (Some(pct), practice_count, is_due));
        } else {
            node_metrics.insert(lesson.id.as_str(), (None, 0, false));
        }
    }

    let mut nodes = Vec::with_capacity(ordered.len());
    let mut recommended_assigned = false;

    for (stage, _, lesson) in ordered {
        let kp_key = lesson.knowledge_point.label();
        let matching_drill_ids: Vec<String> = drills
            .iter()
            .filter(|d| d.knowledge_point == lesson.knowledge_point)
            .map(|d| d.id.clone())
            .collect();

        let (mastery_percent, practice_count, is_due) = node_metrics
            .get(lesson.id.as_str())
            .copied()
            .unwrap_or((None, 0, false));

        let prereqs_satisfied = lesson
            .prerequisites
            .iter()
            .filter(|p| by_id.contains_key(p.as_str()))
            .all(|p| mastered_lesson_ids.contains(p.as_str()));

        let status = if mastered_lesson_ids.contains(lesson.id.as_str()) {
            PathNodeStatus::Mastered
        } else if practice_count > 0 && (is_due || mastery_percent.is_some_and(|p| p < 65)) {
            PathNodeStatus::NeedsReview
        } else if prereqs_satisfied {
            if !recommended_assigned {
                recommended_assigned = true;
                PathNodeStatus::Recommended
            } else {
                PathNodeStatus::Available
            }
        } else {
            PathNodeStatus::Locked
        };

        nodes.push(PathNode {
            lesson_id: lesson.id.clone(),
            title: lesson.title.clone(),
            language: lesson.language,
            knowledge_point: kp_key,
            knowledge_point_name: knowledge_point_text(&lesson.knowledge_point),
            stage,
            prerequisites: lesson.prerequisites.clone(),
            error_codes: lesson.error_codes.clone(),
            challenge_count: lesson.challenges.len(),
            drill_count: matching_drill_ids.len(),
            matching_drill_ids,
            mastery_percent,
            practice_count,
            status,
        });
    }

    // 优先推荐「需复习」的最薄弱节点，否则推荐首个「建议下一步」，再否则首个未掌握节点。
    let next_action = nodes
        .iter()
        .filter(|n| n.status == PathNodeStatus::NeedsReview)
        .min_by_key(|n| n.mastery_percent.unwrap_or(100))
        .map(|n| {
            let cli_command = n
                .matching_drill_ids
                .first()
                .map(|id| format!("pada practice start {id}"))
                .unwrap_or_else(|| format!("pada learn {}", n.lesson_id));
            NextPathAction {
                lesson_id: n.lesson_id.clone(),
                title: n.title.clone(),
                reason: format!(
                    "掌握度已衰减或偏低（{}%），建议先巩固再继续后续阶段。",
                    n.mastery_percent.unwrap_or(0)
                ),
                cli_command,
            }
        })
        .or_else(|| {
            nodes
                .iter()
                .find(|n| n.status == PathNodeStatus::Recommended)
                .or_else(|| nodes.iter().find(|n| n.status != PathNodeStatus::Mastered))
                .map(|n| NextPathAction {
                    lesson_id: n.lesson_id.clone(),
                    title: n.title.clone(),
                    reason: format!(
                        "第 {} 阶段前置已就绪，建议学习本课并完成预测实验。",
                        n.stage
                    ),
                    cli_command: format!("pada learn {}", n.lesson_id),
                })
        });

    let mastered_count = nodes
        .iter()
        .filter(|n| n.status == PathNodeStatus::Mastered)
        .count();
    let needs_review_count = nodes
        .iter()
        .filter(|n| n.status == PathNodeStatus::NeedsReview)
        .count();

    LearningPath {
        language,
        total_nodes: nodes.len(),
        mastered_count,
        needs_review_count,
        nodes,
        next_action,
    }
}

/// 供 CLI 展示的多阶段学习路径文本。
pub fn format_path_text(path: &LearningPath) -> String {
    let mut out = format!(
        "{} 新手学习路径（已掌握 {}/{}，需复习 {}）\n",
        path.language.label(),
        path.mastered_count,
        path.total_nodes,
        path.needs_review_count
    );
    let mut current_stage = 0;
    for node in &path.nodes {
        if node.stage != current_stage {
            current_stage = node.stage;
            out.push_str(&format!("\n阶段 {current_stage}\n"));
        }
        let icon = match node.status {
            PathNodeStatus::Mastered => "✓",
            PathNodeStatus::NeedsReview => "!",
            PathNodeStatus::Recommended => "→",
            PathNodeStatus::Available => "○",
            PathNodeStatus::Locked => "·",
        };
        let mastery = node
            .mastery_percent
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "未练习".into());
        out.push_str(&format!(
            "  {icon} [{status}] {id:<24} {title}  ({mastery}, {drills} 道练习)\n",
            status = node.status.label(),
            id = node.lesson_id,
            title = node.title,
            drills = node.drill_count,
        ));
    }
    if let Some(next) = &path.next_action {
        out.push_str(&format!(
            "\n下一步建议：{}（{}）\n  运行：{}\n",
            next.title, next.reason, next.cli_command
        ));
    }
    out
}

pub fn build_learning_path_now(language: Language, profile: &KnowledgeProfile) -> LearningPath {
    build_learning_path(language, profile, now_timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{KnowledgePoint, RustKnowledgePoint};

    #[test]
    fn builds_topological_stages_for_all_four_languages() {
        let profile = KnowledgeProfile::default();
        for lang in [Language::Rust, Language::C, Language::Cpp, Language::Python] {
            let path = build_learning_path(lang, &profile, 1_700_000_000);
            assert!(path.total_nodes >= 8, "expected lessons for {lang}");
            assert!(path.nodes.iter().all(|n| n.language == lang));
            assert!(path.next_action.is_some());
            // 阶段单调非递减
            let stages: Vec<usize> = path.nodes.iter().map(|n| n.stage).collect();
            let mut sorted = stages.clone();
            sorted.sort();
            assert_eq!(stages, sorted);
        }
    }

    #[test]
    fn mastery_marks_node_mastered_and_weak_node_needs_review() {
        let mut profile = KnowledgeProfile::default();
        let now = 1_700_000_000;
        for _ in 0..4 {
            profile.record_practice(
                KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
                true,
                1,
                now,
            );
        }
        profile.record_feedback(
            KnowledgePoint::Rust(RustKnowledgePoint::Borrowing),
            false,
            now,
        );
        let path = build_learning_path(Language::Rust, &profile, now);
        let own_label = KnowledgePoint::Rust(RustKnowledgePoint::Ownership).label();
        let borrow_label = KnowledgePoint::Rust(RustKnowledgePoint::Borrowing).label();
        let own = path
            .nodes
            .iter()
            .find(|n| n.knowledge_point == own_label)
            .unwrap();
        let borrow = path
            .nodes
            .iter()
            .find(|n| n.knowledge_point == borrow_label)
            .unwrap();
        assert_eq!(own.status, PathNodeStatus::Mastered);
        assert_eq!(borrow.status, PathNodeStatus::NeedsReview);
        assert_eq!(
            path.next_action.as_ref().unwrap().lesson_id,
            borrow.lesson_id
        );
    }
}
