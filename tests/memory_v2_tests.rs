use pada::memory::{DEFAULT_DECAY_SECS, KnowledgeProfile, Mastery, MasteryEvent, elapsed_text};
use pada::models::{KnowledgePoint, RustKnowledgePoint};
use unicode_width::UnicodeWidthStr;

#[test]
fn failure_reduces_mastery() {
    let mut m = Mastery::new(KnowledgePoint::Rust(RustKnowledgePoint::Ownership), 100);
    m.update(MasteryEvent::Diagnostic {
        passed: false,
        timestamp: 100,
    });
    assert!(m.score < 0.5 && m.confidence > 0.0);
}
#[test]
fn mastery_decays() {
    let mut m = Mastery::new(KnowledgePoint::Rust(RustKnowledgePoint::Borrowing), 0);
    m.score = 1.0;
    assert!(
        (m.effective_score_at(DEFAULT_DECAY_SECS as u64, DEFAULT_DECAY_SECS)
            - std::f32::consts::E.recip())
        .abs()
            < 0.001
    );
}
#[test]
fn weak_points_roundtrip() {
    let mut p = KnowledgeProfile::default();
    p.record_diagnostic(
        KnowledgePoint::Rust(RustKnowledgePoint::Lifetime),
        false,
        10,
    );
    assert_eq!(
        p.weak_points_at(10, 0.6)[0].0,
        KnowledgePoint::Rust(RustKnowledgePoint::Lifetime)
    );
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("p.json");
    p.save(&f).unwrap();
    assert_eq!(KnowledgeProfile::load(&f).unwrap(), p);
}
#[test]
fn summary_has_bar() {
    let mut p = KnowledgeProfile::default();
    p.record_feedback(KnowledgePoint::Rust(RustKnowledgePoint::Iterator), false, 1);
    let s = p.summary_at(1);
    assert!(s.contains("███░░░░░░░░░") && s.contains("薄弱点"));
    assert!(s.contains("1 次练习"));
}

#[test]
fn summary_aligns_bars_for_chinese_and_ascii_labels() {
    let mut profile = KnowledgeProfile::default();
    for point in [
        KnowledgePoint::Rust(RustKnowledgePoint::Trait),
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching),
        KnowledgePoint::Rust(RustKnowledgePoint::NameResolution),
    ] {
        profile.record_feedback(point, false, 1);
    }

    let summary = profile.summary_at(1);
    let bar_columns = summary
        .lines()
        .filter_map(|line| {
            line.find('█')
                .or_else(|| line.find('░'))
                .map(|index| UnicodeWidthStr::width(&line[..index]))
        })
        .collect::<Vec<_>>();

    assert_eq!(bar_columns.len(), 4, "{summary}");
    assert!(
        bar_columns
            .windows(2)
            .all(|columns| columns[0] == columns[1]),
        "{summary}"
    );
}

#[test]
fn structured_progress_uses_the_same_decayed_scores_as_cli_summary() {
    let mut profile = KnowledgeProfile::default();
    profile.record_feedback(
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing),
        false,
        100,
    );
    profile.record_feedback(
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        true,
        100,
    );

    let progress = profile.progress_at(100);
    assert_eq!(progress.points.len(), 2);
    assert_eq!(progress.weak_count, 1);
    let borrowing = progress
        .points
        .iter()
        .find(|point| point.name == "借用 / Borrow")
        .unwrap();
    assert!(borrowing.weak);
    assert_eq!(borrowing.practice_count, 1);
    assert_eq!(borrowing.last_practiced, "刚刚");
    assert!(
        profile
            .summary_at(100)
            .contains(&format!("{}%", borrowing.score_percent))
    );
    let later = profile.progress_at(100 + DEFAULT_DECAY_SECS as u64);
    let decayed_borrowing = later
        .points
        .iter()
        .find(|point| point.name == "借用 / Borrow")
        .unwrap();
    assert!(decayed_borrowing.score_percent < borrowing.score_percent);
}

#[test]
fn reopening_same_submission_does_not_reduce_mastery() {
    let mut profile = KnowledgeProfile::default();
    assert!(profile.record_diagnostic_once(
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        false,
        "same-source:E0382",
        100,
    ));
    profile.record_feedback(
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        true,
        101,
    );
    let score_after_feedback =
        profile.mastery[&KnowledgePoint::Rust(RustKnowledgePoint::Ownership)].score;

    assert!(!profile.record_diagnostic_once(
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        false,
        "same-source:E0382",
        102,
    ));
    assert_eq!(
        profile.mastery[&KnowledgePoint::Rust(RustKnowledgePoint::Ownership)].score,
        score_after_feedback
    );

    assert!(profile.record_diagnostic_once(
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        false,
        "changed-source:E0382",
        103,
    ));
    assert!(
        profile.mastery[&KnowledgePoint::Rust(RustKnowledgePoint::Ownership)].score
            < score_after_feedback
    );
}

#[test]
fn elapsed_time_uses_useful_granularity() {
    assert_eq!(elapsed_text(100, 100), "刚刚");
    assert_eq!(elapsed_text(100, 142), "42 秒前");
    assert_eq!(elapsed_text(100, 220), "2 分钟前");
    assert_eq!(elapsed_text(100, 7_300), "2 小时前");
    assert_eq!(elapsed_text(100, 172_900), "2 天前");
}
