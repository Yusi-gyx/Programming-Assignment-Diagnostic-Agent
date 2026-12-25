//! 学习画像：掌握度、动态遗忘衰减、复习调度、薄弱点识别与持久化。
use crate::{
    analysis::hint::knowledge_point_text,
    error::{PadaError, Result},
    language::Language,
    models::KnowledgePoint,
    storage::atomic_write,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use unicode_width::UnicodeWidthStr;

pub const DEFAULT_DECAY_SECS: f64 = 30.0 * 86_400.0;
pub const DEFAULT_STABILITY_DAYS: f64 = 14.0;
const REVIEW_THRESHOLD: f32 = 0.6;

fn default_stability_days() -> f64 {
    DEFAULT_STABILITY_DAYS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum MasteryEvent {
    Diagnostic {
        passed: bool,
        timestamp: u64,
    },
    UserFeedback {
        understood: bool,
        timestamp: u64,
    },
    Resolved {
        hint_level: u8,
        timestamp: u64,
    },
    Practice {
        passed: bool,
        hint_level: u8,
        timestamp: u64,
    },
    LearnQuiz {
        passed: bool,
        timestamp: u64,
    },
}

impl MasteryEvent {
    fn evidence(&self) -> f32 {
        match self {
            Self::Diagnostic { passed: true, .. } => 0.9,
            Self::Diagnostic { passed: false, .. } => 0.1,
            Self::UserFeedback {
                understood: true, ..
            } => 1.0,
            Self::UserFeedback {
                understood: false, ..
            } => 0.0,
            Self::Resolved { hint_level, .. } => match hint_level {
                0..=2 => 0.95,
                3..=4 => 0.75,
                _ => 0.55,
            },
            Self::Practice {
                passed: true,
                hint_level,
                ..
            } => match hint_level {
                0..=2 => 0.95,
                3..=4 => 0.78,
                _ => 0.58,
            },
            Self::Practice { passed: false, .. } => 0.15,
            Self::LearnQuiz { passed: true, .. } => 0.80,
            Self::LearnQuiz { passed: false, .. } => 0.25,
        }
    }

    fn is_positive(&self) -> bool {
        matches!(
            self,
            Self::Diagnostic { passed: true, .. }
                | Self::UserFeedback {
                    understood: true,
                    ..
                }
                | Self::Resolved { .. }
                | Self::Practice { passed: true, .. }
                | Self::LearnQuiz { passed: true, .. }
        )
    }

    fn timestamp(&self) -> u64 {
        match self {
            Self::Diagnostic { timestamp, .. }
            | Self::UserFeedback { timestamp, .. }
            | Self::Resolved { timestamp, .. }
            | Self::Practice { timestamp, .. }
            | Self::LearnQuiz { timestamp, .. } => *timestamp,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mastery {
    pub point: KnowledgePoint,
    pub score: f32,
    pub confidence: f32,
    pub last_seen: u64,
    pub history: Vec<MasteryEvent>,
    /// 最近一次自动诊断证据的稳定标识，用于避免重复打开同一提交时重复扣分。
    #[serde(default)]
    pub last_diagnostic_key: Option<String>,
    /// 记忆稳定性（天），答对延长、出错缩短，驱动遗忘曲线与间隔复习调度。
    #[serde(default = "default_stability_days")]
    pub stability_days: f64,
}

impl Mastery {
    pub fn new(point: KnowledgePoint, timestamp: u64) -> Self {
        Self {
            point,
            score: 0.5,
            confidence: 0.0,
            last_seen: timestamp,
            history: vec![],
            last_diagnostic_key: None,
            stability_days: DEFAULT_STABILITY_DAYS,
        }
    }

    pub fn stability_secs(&self) -> f64 {
        self.stability_days.max(1.0) * 86_400.0
    }

    pub fn update(&mut self, event: MasteryEvent) {
        let timestamp = event.timestamp();
        // 先基于距上次练习的时间做遗忘衰减，再与新证据融合，避免久未练习后直接沿用过期高分。
        let prior = if self.history.is_empty() {
            self.score
        } else {
            self.effective_score_at(timestamp, self.stability_secs())
        };
        let alpha = 0.5 - 0.3 * self.confidence;
        self.score = (alpha * event.evidence() + (1.0 - alpha) * prior).clamp(0.0, 1.0);
        if event.is_positive() {
            self.stability_days = (self.stability_days * 1.45).clamp(3.0, 180.0);
        } else {
            self.stability_days = (self.stability_days * 0.6).clamp(3.0, 180.0);
        }
        self.confidence = (1.0 - 0.8_f32.powi((self.history.len() + 1) as i32)).clamp(0.0, 1.0);
        self.last_seen = timestamp;
        self.history.push(event);
    }

    pub fn effective_score_at(&self, timestamp: u64, decay_secs: f64) -> f32 {
        if decay_secs <= 0.0 {
            return self.score;
        }
        (self.score as f64
            * (-(timestamp.saturating_sub(self.last_seen) as f64) / decay_secs).exp())
        .clamp(0.0, 1.0) as f32
    }

    pub fn effective_score_now(&self, timestamp: u64) -> f32 {
        self.effective_score_at(timestamp, self.stability_secs())
    }

    /// 距离掌握度衰减到 `REVIEW_THRESHOLD` 的剩余天数；<= 0 表示已到期。
    pub fn next_review_in_days(&self, timestamp: u64) -> i64 {
        let current = self.effective_score_now(timestamp);
        if current < REVIEW_THRESHOLD {
            let elapsed_days = (timestamp.saturating_sub(self.last_seen) as f64) / 86_400.0;
            if self.score < REVIEW_THRESHOLD {
                return -(elapsed_days.floor() as i64);
            }
            let days_until_due =
                -(REVIEW_THRESHOLD as f64 / self.score as f64).ln() * self.stability_days.max(1.0);
            let overdue = (elapsed_days - days_until_due).max(0.0);
            return -(overdue.floor() as i64);
        }
        let ratio = (REVIEW_THRESHOLD as f64 / current.max(0.001) as f64).clamp(0.001, 1.0);
        let remaining_days = -ratio.ln() * self.stability_days.max(1.0);
        remaining_days.ceil() as i64
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeProfile {
    pub mastery: HashMap<KnowledgePoint, Mastery>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LearningProgress {
    pub points: Vec<KnowledgeProgress>,
    pub weak_count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct KnowledgeProgress {
    pub language: Language,
    pub point_label: String,
    pub name: &'static str,
    pub score_percent: u8,
    pub confidence_percent: u8,
    pub practice_count: usize,
    pub last_practiced: String,
    pub weak: bool,
    pub next_review_in_days: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewDueItem {
    pub point: KnowledgePoint,
    pub language: Language,
    pub name: &'static str,
    pub effective_score: f32,
    pub stability_days: f64,
    pub next_review_in_days: i64,
}

impl KnowledgeProfile {
    pub fn record_diagnostic(&mut self, point: KnowledgePoint, passed: bool, timestamp: u64) {
        self.record(point, MasteryEvent::Diagnostic { passed, timestamp });
    }

    /// 记录用户在 `/recheck` 后独立或借助提示修复了该知识点相关问题。
    pub fn record_resolved(&mut self, point: KnowledgePoint, hint_level: u8, timestamp: u64) {
        self.record(
            point,
            MasteryEvent::Resolved {
                hint_level,
                timestamp,
            },
        );
    }

    /// 记录微练习结果。
    pub fn record_practice(
        &mut self,
        point: KnowledgePoint,
        passed: bool,
        hint_level: u8,
        timestamp: u64,
    ) {
        self.record(
            point,
            MasteryEvent::Practice {
                passed,
                hint_level,
                timestamp,
            },
        );
    }

    /// 记录概念预测实验测验结果。
    pub fn record_learn_quiz(&mut self, point: KnowledgePoint, passed: bool, timestamp: u64) {
        self.record(point, MasteryEvent::LearnQuiz { passed, timestamp });
    }

    /// 仅在提交内容或诊断结果发生变化时记录自动诊断证据。
    ///
    /// 返回 `true` 表示写入了新证据，`false` 表示这是重复打开同一提交产生的证据。
    pub fn record_diagnostic_once(
        &mut self,
        point: KnowledgePoint,
        passed: bool,
        evidence_key: impl Into<String>,
        timestamp: u64,
    ) -> bool {
        let evidence_key = evidence_key.into();
        let mastery = self
            .mastery
            .entry(point)
            .or_insert_with(|| Mastery::new(point, timestamp));
        if mastery.last_diagnostic_key.as_deref() == Some(evidence_key.as_str()) {
            return false;
        }
        mastery.update(MasteryEvent::Diagnostic { passed, timestamp });
        mastery.last_diagnostic_key = Some(evidence_key);
        true
    }

    pub fn record_feedback(&mut self, point: KnowledgePoint, understood: bool, timestamp: u64) {
        self.record(
            point,
            MasteryEvent::UserFeedback {
                understood,
                timestamp,
            },
        );
    }

    fn record(&mut self, point: KnowledgePoint, event: MasteryEvent) {
        self.mastery
            .entry(point)
            .or_insert_with(|| Mastery::new(point, event.timestamp()))
            .update(event);
    }

    pub fn weak_points_at(&self, timestamp: u64, threshold: f32) -> Vec<(KnowledgePoint, f32)> {
        self.weak_points_filtered(None, timestamp, threshold)
    }

    pub fn weak_points_for_language(
        &self,
        language: Language,
        timestamp: u64,
        threshold: f32,
    ) -> Vec<(KnowledgePoint, f32)> {
        self.weak_points_filtered(Some(language), timestamp, threshold)
    }

    fn weak_points_filtered(
        &self,
        language: Option<Language>,
        timestamp: u64,
        threshold: f32,
    ) -> Vec<(KnowledgePoint, f32)> {
        let mut values: Vec<_> = self
            .mastery
            .values()
            .filter(|m| language.is_none_or(|lang| m.point.language() == lang))
            .map(|m| (m.point, m.effective_score_now(timestamp)))
            .filter(|(_, s)| *s < threshold)
            .collect();
        values.sort_by(|a, b| {
            a.1.total_cmp(&b.1)
                .then_with(|| format!("{:?}", a.0).cmp(&format!("{:?}", b.0)))
        });
        values
    }

    /// 返回按紧迫度排序的待复习知识点队列（当前掌握度 < 0.6 或即将到期）。
    pub fn due_for_review(&self, language: Option<Language>, timestamp: u64) -> Vec<ReviewDueItem> {
        let mut items: Vec<ReviewDueItem> = self
            .mastery
            .values()
            .filter(|m| language.is_none_or(|lang| m.point.language() == lang))
            .filter_map(|m| {
                let effective = m.effective_score_now(timestamp);
                let next_days = m.next_review_in_days(timestamp);
                if effective < REVIEW_THRESHOLD || next_days <= 0 {
                    Some(ReviewDueItem {
                        point: m.point,
                        language: m.point.language(),
                        name: knowledge_point_text(&m.point),
                        effective_score: effective,
                        stability_days: m.stability_days,
                        next_review_in_days: next_days,
                    })
                } else {
                    None
                }
            })
            .collect();
        items.sort_by(|a, b| {
            a.effective_score
                .total_cmp(&b.effective_score)
                .then_with(|| a.next_review_in_days.cmp(&b.next_review_in_days))
                .then_with(|| a.point.label().cmp(&b.point.label()))
        });
        items
    }

    pub fn summary_at(&self, timestamp: u64) -> String {
        let progress = self.progress_at(timestamp);
        if progress.points.is_empty() {
            return "学习画像会根据诊断结果和 understood/notyet 反馈记录练习，并用遗忘曲线展示当前掌握度。\n知识点掌握度：暂无学习记录\n".into();
        }
        let label_width = progress
            .points
            .iter()
            .map(|point| UnicodeWidthStr::width(point.name))
            .max()
            .unwrap_or(0);
        let mut out = String::from(
            "学习画像会根据诊断结果和 understood/notyet 反馈记录练习，并用遗忘曲线展示当前掌握度。\n知识点掌握度：\n",
        );
        for point in &progress.points {
            let filled = ((point.score_percent as usize * 12 + 50) / 100).min(12);
            let padding = label_width.saturating_sub(UnicodeWidthStr::width(point.name));
            let review_note = if point.next_review_in_days <= 0 {
                "待复习".to_owned()
            } else {
                format!("{} 天后复习", point.next_review_in_days)
            };
            out.push_str(&format!(
                "  {}{}  {}{}  {:>3}%  ·  {} 次练习  ·  {}  ·  {}\n",
                point.name,
                " ".repeat(padding),
                "█".repeat(filled),
                "░".repeat(12 - filled),
                point.score_percent,
                point.practice_count,
                point.last_practiced,
                review_note
            ));
        }
        let weak: Vec<_> = self
            .weak_points_at(timestamp, REVIEW_THRESHOLD)
            .into_iter()
            .map(|(point, _)| knowledge_point_text(&point))
            .collect();
        out.push_str(&format!(
            "薄弱点: {}\n",
            if weak.is_empty() {
                "暂无".into()
            } else {
                weak.join(", ")
            }
        ));
        out
    }

    pub fn progress_at(&self, timestamp: u64) -> LearningProgress {
        self.progress_for_language(None, timestamp)
    }

    pub fn progress_for_language(
        &self,
        language: Option<Language>,
        timestamp: u64,
    ) -> LearningProgress {
        let mut rows: Vec<_> = self
            .mastery
            .values()
            .filter(|m| language.is_none_or(|lang| m.point.language() == lang))
            .collect();
        rows.sort_by_key(|mastery| format!("{:?}", mastery.point));
        let points: Vec<_> = rows
            .into_iter()
            .map(|mastery| {
                let score = mastery.effective_score_now(timestamp);
                KnowledgeProgress {
                    language: mastery.point.language(),
                    point_label: mastery.point.label(),
                    name: knowledge_point_text(&mastery.point),
                    score_percent: (score * 100.0).round() as u8,
                    confidence_percent: (mastery.confidence * 100.0).round() as u8,
                    practice_count: mastery.history.len(),
                    last_practiced: elapsed_text(mastery.last_seen, timestamp),
                    weak: score < REVIEW_THRESHOLD,
                    next_review_in_days: mastery.next_review_in_days(timestamp),
                }
            })
            .collect();
        let weak_count = points.iter().filter(|point| point.weak).count();
        LearningProgress { points, weak_count }
    }

    pub fn prompt_summary_at(&self, timestamp: u64) -> String {
        let weak: Vec<_> = self
            .weak_points_at(timestamp, REVIEW_THRESHOLD)
            .into_iter()
            .map(|(p, s)| format!("{}({:.0}%)", knowledge_point_text(&p), s * 100.0))
            .collect();
        if weak.is_empty() {
            "学习画像：目前没有明确薄弱点。".into()
        } else {
            format!(
                "学习画像：薄弱点为 {}。请优先引导理解，不要直接给答案。",
                weak.join("、")
            )
        }
    }

    /// 严格按语言隔离生成模型提示所需的学习画像摘要，避免跨语言概念串入。
    pub fn prompt_summary_for(&self, language: Language, timestamp: u64) -> String {
        let weak: Vec<_> = self
            .weak_points_for_language(language, timestamp, REVIEW_THRESHOLD)
            .into_iter()
            .map(|(p, s)| format!("{}({:.0}%)", knowledge_point_text(&p), s * 100.0))
            .collect();
        if weak.is_empty() {
            format!("学习画像（{}）：目前没有明确薄弱点。", language.label())
        } else {
            format!(
                "学习画像（{}）：薄弱点为 {}。请优先引导理解，不要直接给答案。",
                language.label(),
                weak.join("、")
            )
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| PadaError::Parse(format!("序列化学习画像失败: {e}")))?;
        atomic_write(path, json.as_bytes())
            .map_err(|e| PadaError::Config(format!("写入学习画像失败: {e}")))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| PadaError::Config(format!("读取学习画像失败: {e}")))?;
        serde_json::from_str(&text).map_err(|e| PadaError::Parse(format!("解析学习画像失败: {e}")))
    }
}

/// 将一次练习距当前的时间格式化为适合 CLI 阅读的粒度。
pub fn elapsed_text(last_seen: u64, timestamp: u64) -> String {
    let elapsed = timestamp.saturating_sub(last_seen);
    match elapsed {
        0 => "刚刚".into(),
        1..=59 => format!("{elapsed} 秒前"),
        60..=3_599 => format!("{} 分钟前", elapsed / 60),
        3_600..=86_399 => format!("{} 小时前", elapsed / 3_600),
        _ => format!("{} 天前", elapsed / 86_400),
    }
}

pub fn now_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
