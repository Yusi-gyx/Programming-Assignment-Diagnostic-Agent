//! M4 离线概念学习与沙箱预测实验集成测试。

use pada::language::Language;
use pada::learn::{
    ExpectedBehavior, all_lessons, find_lesson, lessons_for_language, run_free_experiment,
    run_predict_experiment,
};
use pada::memory::KnowledgeProfile;
use pada::tools::process::SandboxMode;

#[test]
fn lesson_catalog_covers_all_four_languages_with_strict_namespacing() {
    let all = all_lessons();
    assert!(all.len() >= 40, "expected >= 40 lessons, got {}", all.len());
    assert!(lessons_for_language(Some(Language::Rust)).len() >= 10);
    assert!(lessons_for_language(Some(Language::C)).len() >= 10);
    assert!(lessons_for_language(Some(Language::Cpp)).len() >= 10);
    assert!(lessons_for_language(Some(Language::Python)).len() >= 10);

    for lesson in all {
        assert_eq!(
            lesson.knowledge_point.language(),
            lesson.language,
            "lesson {} violates language namespace isolation",
            lesson.id
        );
        assert!(
            !lesson.challenges.is_empty(),
            "lesson {} must have at least one predict challenge",
            lesson.id
        );
        for ch in &lesson.challenges {
            assert!(
                ch.correct_choice < ch.choices.len(),
                "challenge {} has out-of-bounds correct_choice",
                ch.id
            );
        }
    }
}

#[test]
fn lesson_lookup_supports_error_codes_ids_and_chinese_keywords() {
    let by_code = find_lesson("e0382", None).expect("find E0382");
    assert_eq!(by_code.id, "rust-ownership");

    let by_zh = find_lesson("所有权", None).expect("find 所有权");
    assert_eq!(by_zh.id, "rust-ownership");

    let c_ptr = find_lesson("pointers", Some(Language::C)).expect("find C pointers");
    assert_eq!(c_ptr.language, Language::C);

    let py_indent = find_lesson("缩进", Some(Language::Python)).expect("find Python indentation");
    assert_eq!(py_indent.id, "python-indentation");
}

#[test]
fn rust_predict_experiment_runs_real_compiler_and_updates_mastery() {
    let temp = tempfile::tempdir().unwrap();
    let profile_path = temp.path().join("profile.json");
    let lesson = find_lesson("rust-ownership", Some(Language::Rust)).unwrap();

    // 挑战 1：编译失败预测（E0382）
    let ch1 = &lesson.challenges[0];
    let out1 = run_predict_experiment(
        lesson,
        ch1,
        ch1.correct_choice,
        SandboxMode::Off,
        Some(&profile_path),
    )
    .unwrap();
    assert!(!out1.compiled);
    assert_eq!(out1.actual_behavior, ExpectedBehavior::CompileError);
    assert_eq!(out1.user_passed, Some(true));

    // 挑战 2：正确输出 21 -> 42
    let ch2 = &lesson.challenges[1];
    let out2 = run_predict_experiment(
        lesson,
        ch2,
        ch2.correct_choice,
        SandboxMode::Off,
        Some(&profile_path),
    )
    .unwrap();
    assert!(out2.compiled);
    assert_eq!(out2.actual_behavior, ExpectedBehavior::Output);
    assert_eq!(out2.stdout.trim(), "21 -> 42");
    assert_eq!(out2.user_passed, Some(true));

    let profile = KnowledgeProfile::load(&profile_path).unwrap();
    let mastery = profile.mastery.get(&lesson.knowledge_point).unwrap();
    assert_eq!(mastery.history.len(), 2);
    assert!(mastery.score > 0.65);
}

#[test]
fn multi_language_sandbox_experiments_execute_c_cpp_and_python() {
    if pada::tools::native::detect_native_compiler(Language::C).is_some() {
        for (id, expected) in [
            ("c-pointers", Some("15")),
            ("c-declarations", Some("20 10")),
            ("c-linkage", Some("1 2 3")),
        ] {
            let lesson = find_lesson(id, Some(Language::C)).unwrap();
            let ch = &lesson.challenges[0];
            let out =
                run_free_experiment(Language::C, &ch.code, &ch.stdin, SandboxMode::Off).unwrap();
            assert!(out.compiled, "{id}: {}", out.compile_output);
            assert_eq!(out.stdout.trim(), expected.unwrap());
        }
    }
    if pada::tools::native::detect_native_compiler(Language::Cpp).is_some() {
        for (id, expected_behavior, expected_out) in [
            ("cpp-stl", ExpectedBehavior::Output, Some("1 4")),
            ("cpp-declarations", ExpectedBehavior::CompileError, None),
            ("cpp-types", ExpectedBehavior::Output, Some("N Y")),
        ] {
            let lesson = find_lesson(id, Some(Language::Cpp)).unwrap();
            let ch = &lesson.challenges[0];
            let out = run_predict_experiment(lesson, ch, ch.correct_choice, SandboxMode::Off, None)
                .unwrap();
            assert_eq!(out.actual_behavior, expected_behavior, "{id}: {out:?}");
            if let Some(exp) = expected_out {
                assert_eq!(out.stdout.trim(), exp, "{id}");
            }
            assert_eq!(out.user_passed, Some(true), "{id}");
        }
    }
    if pada::tools::python::detect_python_interpreter().is_some() {
        for (id, expected) in [
            ("python-data-structures", "9 9"),
            ("python-classes", "2 2"),
            ("python-modules", "6 1"),
        ] {
            let lesson = find_lesson(id, Some(Language::Python)).unwrap();
            let ch = &lesson.challenges[0];
            let out = run_free_experiment(Language::Python, &ch.code, &ch.stdin, SandboxMode::Off)
                .unwrap();
            assert!(out.compiled, "{id}: {}", out.compile_output);
            assert_eq!(out.stdout.trim(), expected, "{id}");
        }
    }
}

#[test]
fn pada_path_cli_builds_language_learning_path_deterministically() {
    let temp = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pada"))
        .args([
            "--data-dir",
            temp.path().to_str().unwrap(),
            "path",
            "--language",
            "rust",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Rust 新手学习路径"), "{stdout}");
    assert!(stdout.contains("阶段 1"), "{stdout}");
    assert!(stdout.contains("下一步建议："), "{stdout}");
}
