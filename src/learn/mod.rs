//! 离线概念学习与沙箱预测实验模块（`pada learn` 与 Web `/api/learn/*`）。

pub mod catalog;
pub mod lab;
pub mod path;

pub use catalog::{
    ExpectedBehavior, Lesson, LessonDetail, PredictChallenge, all_lessons, enrich_lesson_with_kb,
    find_lesson, format_lesson_card, format_topic_list, lessons_for_language,
};
pub use lab::{ExperimentOutcome, run_free_experiment, run_predict_experiment};
pub use path::{
    LearningPath, NextPathAction, PathNode, PathNodeStatus, build_learning_path,
    build_learning_path_now, format_path_text,
};
