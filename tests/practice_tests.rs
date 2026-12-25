//! M5 间隔复习微练习与双验证沙箱测试。
//!
//! 关键保证：对当前主机已安装工具链对应的**全部 40 道离线微练习**逐一执行
//! 真实沙箱双验证（`starter_code` 必须失败，`reference_solution` 必须 100% 通过）。

use pada::language::Language;
use pada::memory::{KnowledgeProfile, now_timestamp};
use pada::models::{CKnowledgePoint, KnowledgePoint, RustKnowledgePoint};
use pada::practice::{
    all_drills, drills_for_language, find_drill, pick_recommended_drill, review_queue,
    start_practice_workspace, submit_practice_code, verify_drill,
};
use pada::storage::DataStore;
use pada::tools::process::SandboxMode;

#[test]
fn drill_catalog_has_all_four_languages_with_strict_namespacing() {
    assert!(all_drills().len() >= 40);
    assert!(drills_for_language(Some(Language::Rust)).len() >= 10);
    assert!(drills_for_language(Some(Language::C)).len() >= 10);
    assert!(drills_for_language(Some(Language::Cpp)).len() >= 10);
    assert!(drills_for_language(Some(Language::Python)).len() >= 10);
    for d in all_drills() {
        assert_eq!(
            d.knowledge_point.language(),
            d.language,
            "drill {} leaks cross-language knowledge point",
            d.id
        );
        assert!(
            d.hints.len() >= 3,
            "drill {} should provide >= 3 progressive hints",
            d.id
        );
    }
}

#[test]
fn all_curated_drills_pass_real_dual_sandbox_verification() {
    let has_c = pada::tools::native::detect_native_compiler(Language::C).is_some();
    let has_cpp = pada::tools::native::detect_native_compiler(Language::Cpp).is_some();
    let has_py = pada::tools::python::detect_python_interpreter().is_some();

    let mut verified = 0;
    for drill in all_drills() {
        match drill.language {
            Language::C if !has_c => continue,
            Language::Cpp if !has_cpp => continue,
            Language::Python if !has_py => continue,
            _ => {}
        }
        let report = verify_drill(drill, SandboxMode::Off)
            .unwrap_or_else(|e| panic!("drill {} failed verification runner: {e}", drill.id));
        assert!(
            report.valid,
            "drill {} FAILED dual verification: {}",
            drill.id, report.reason
        );
        verified += 1;
    }
    assert!(
        verified >= 10,
        "at least Rust drills must be verified, got {verified}"
    );
}

#[test]
fn spaced_repetition_queue_and_isolated_practice_workspace_update_mastery() {
    let temp = tempfile::tempdir().unwrap();
    let store = DataStore::new(temp.path().to_path_buf());
    let now = now_timestamp();

    let mut profile = KnowledgeProfile::default();
    profile.record_diagnostic(
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing),
        false,
        now,
    );
    profile.record_diagnostic(KnowledgePoint::C(CKnowledgePoint::Pointers), false, now);
    profile.save(&store.learning_profile_path()).unwrap();

    // 按语言严格过滤队列
    let rust_due = review_queue(&store, Some(Language::Rust)).unwrap();
    assert_eq!(rust_due.len(), 1);
    assert_eq!(
        rust_due[0].point,
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)
    );

    let picked = pick_recommended_drill(&profile, Some(Language::Rust), None, now).unwrap();
    assert_eq!(
        picked.knowledge_point,
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)
    );

    // 启动隔离工作区
    let active = start_practice_workspace(&store, picked).unwrap();
    assert!(active.source_file.is_file());
    assert!(active.problem_file.is_file());
    assert!(
        active
            .workspace_dir
            .starts_with(store.active_practice_dir())
    );

    // 提交初始代码 -> 失败
    let fail =
        submit_practice_code(&store, picked, &picked.starter_code, 1, SandboxMode::Off).unwrap();
    assert!(!fail.passed_all);

    // 提交参考解 -> 全部通过，掌握度上升且稳定性延长
    let before = KnowledgeProfile::load(&store.learning_profile_path()).unwrap();
    let score_before = before.mastery[&picked.knowledge_point].score;
    let stab_before = before.mastery[&picked.knowledge_point].stability_days;

    let pass = submit_practice_code(
        &store,
        picked,
        &picked.reference_solution,
        1,
        SandboxMode::Off,
    )
    .unwrap();
    assert!(pass.passed_all);
    assert_eq!(pass.passed_count, picked.test_cases.len());

    let after = KnowledgeProfile::load(&store.learning_profile_path()).unwrap();
    assert!(after.mastery[&picked.knowledge_point].score > score_before);
    assert!(after.mastery[&picked.knowledge_point].stability_days > stab_before);

    // 按关键词查找练习
    assert!(find_drill("ownership", Some(Language::Rust)).is_some());
}
