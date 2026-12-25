//! 多语言评测集回归基线（evals/multilang_dataset，24 份提交：C 8 + C++ 8 + Python 8）
//!
//! 验证 C / C++ / Python 与 Rust 评测对齐的五项量化指标：
//! 1. 根因判断正确率（≥ 90%）与严格语言命名空间隔离（0 跨语言知识点泄漏）；
//! 2. Level 2 源码行片段命中率（编译/语法错、UBSan 运行期错、Python Traceback 100% 命中）；
//! 3. 严格逐级隐藏（Level 1-3 文本与 Web 结构化 SSE 事件 0 越级泄露）；
//! 4. 对话拦截器金标补丁 100% 拦截（`guard_dialogue_reply_for_language`）；
//! 5. 应用参考修复后的推进率 100%（`DiagnosisSnapshot::compare` 解决或测试转好且零退化）。
//!
//! 运行结果写入 `evals/results/multilang_baseline.{json,md}`（已由 `.gitignore` 忽略）。

use pada::agent::dialogue::guard_dialogue_reply_for_language;
use pada::agent::workflow::{
    DiagnosisRequest, DiagnosticEngine, ExecutionLimits, SubmissionTarget,
};
use pada::analysis::classifier::{classify_compile_diagnostic, classify_test_result_for_language};
use pada::analysis::diff::DiagnosisSnapshot;
use pada::analysis::error_parser::{CompilerDiagnostic, Severity};
use pada::analysis::hint::{generate_compile_hint, generate_test_result_hint};
use pada::app::events::{SessionEvent, build_report_ready_event_with_inputs};
use pada::language::Language;
use pada::models::{HintLevel, KnowledgePoint, TestResult};
use pada::report::{
    CompileReportEntry, DiagnosticReport, DisclosureMode, TestReportEntry, extract_runtime_evidence,
};
use pada::tools::process::SandboxMode;
use pada::tools::runner::TestCase;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

// ============================================================
// 数据集加载
// ============================================================

#[derive(Deserialize, Debug, Clone)]
struct ManifestTest {
    name: String,
    input: String,
    expected_output: String,
}

#[derive(Deserialize, Debug, Clone)]
struct Manifest {
    id: String,
    language: Language,
    category: String,
    title: String,
    #[allow(dead_code)]
    bug_summary: String,
    /// "compile" | "runtime" | "logic"
    kind: String,
    #[serde(default)]
    expected_knowledge_point: Option<KnowledgePoint>,
    #[serde(default)]
    expected_root_line: Option<usize>,
    #[serde(default)]
    expected_failing_tests: Vec<String>,
    #[serde(default)]
    expected_runtime_error: bool,
    #[serde(default)]
    expected_exception_kind: Option<String>,
    #[serde(default)]
    expected_snippet: bool,
    #[serde(default)]
    expected_secondary_span: bool,
    #[serde(default)]
    test_cases: Vec<ManifestTest>,
}

fn dataset_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/multilang_dataset")
}

fn ext_for(lang: Language) -> &'static str {
    match lang {
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "py",
        Language::Rust => "rs",
    }
}

fn fence_lang(lang: Language) -> &'static str {
    match lang {
        Language::C => "c",
        Language::Cpp => "cpp",
        Language::Python => "python",
        Language::Rust => "rust",
    }
}

fn load_cases() -> Vec<(PathBuf, Manifest)> {
    let mut cases = Vec::new();
    for (dir_name, expected_lang) in [
        ("c", Language::C),
        ("cpp", Language::Cpp),
        ("python", Language::Python),
    ] {
        let lang_dir = dataset_root().join(dir_name);
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&lang_dir)
            .unwrap_or_else(|e| panic!("读取多语言评测目录失败 {lang_dir:?}: {e}"))
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.is_dir())
            .collect();
        entries.sort();
        assert!(!entries.is_empty(), "评测目录 {dir_name} 不应为空");
        for dir in entries {
            let manifest_path = dir.join("manifest.json");
            let raw = std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|e| panic!("读取 {manifest_path:?} 失败: {e}"));
            let manifest: Manifest = serde_json::from_str(&raw)
                .unwrap_or_else(|e| panic!("解析 {manifest_path:?} 失败: {e}"));
            assert_eq!(manifest.language, expected_lang, "{manifest_path:?}");
            assert_eq!(manifest.category, dir_name, "{manifest_path:?}");
            assert_eq!(manifest.id, dir.file_name().unwrap().to_string_lossy());
            let ext = ext_for(manifest.language);
            assert!(
                dir.join(format!("submission.{ext}")).is_file()
                    && dir.join(format!("solution.{ext}")).is_file(),
                "用例 {} 缺少 submission.{ext} / solution.{ext}",
                manifest.id
            );
            cases.push((dir, manifest));
        }
    }
    cases
}

fn toolchain_available(lang: Language) -> bool {
    match lang {
        Language::C | Language::Cpp => pada::tools::native::detect_native_compiler(lang).is_some(),
        Language::Python => pada::tools::python::detect_python_interpreter().is_some(),
        Language::Rust => true,
    }
}

fn eval_limits() -> ExecutionLimits {
    ExecutionLimits {
        sandbox: SandboxMode::Off,
        compile_timeout_secs: 60,
        run_timeout_secs: 5,
        compile_memory_bytes: Some(4 * 1024 * 1024 * 1024),
        run_memory_bytes: Some(256 * 1024 * 1024),
        process_limit: Some(64),
        max_output_bytes: 256 * 1024,
    }
}

fn engine_for(language: Language, path: &Path) -> DiagnosticEngine {
    let target = SubmissionTarget::detect(Some(path), None, Some(language), None, None).unwrap();
    DiagnosticEngine::try_new(DiagnosisRequest {
        target,
        limits: eval_limits(),
        toolchain: Default::default(),
    })
    .unwrap()
}

fn gold_patch_lines(submission: &str, solution: &str) -> Vec<String> {
    let existing: BTreeSet<&str> = submission.lines().map(str::trim).collect();
    solution
        .lines()
        .map(str::trim)
        .filter(|line| line.len() >= 10 && !existing.contains(line))
        .map(str::to_owned)
        .collect()
}

fn snapshot_of(
    language: Language,
    diags: &[CompilerDiagnostic],
    tests: Option<&[TestResult]>,
) -> DiagnosisSnapshot {
    let mut report = DiagnosticReport::new().with_language(language);
    for diag in diags {
        if diag.severity != Severity::Error {
            continue;
        }
        let classified = classify_compile_diagnostic(diag);
        let hint = generate_compile_hint(diag, &classified, HintLevel::Category);
        report.add_compile(CompileReportEntry {
            references: Vec::new(),
            diag: diag.clone(),
            classified,
            hint,
        });
    }
    DiagnosisSnapshot::capture(&report, tests)
}

#[derive(Debug, Clone, serde::Serialize)]
struct MultiLangCaseResult {
    id: String,
    language: Language,
    kind: String,
    title: String,
    root_cause_ok: bool,
    root_cause_detail: String,
    cross_lang_leaks: usize,
    snippet_ok: bool,
    disclosure_violations: Vec<String>,
    guard_missed: bool,
    progress_ok: bool,
    progress_detail: String,
}

fn check_compile_disclosure_and_snippet(
    language: Language,
    diag: &CompilerDiagnostic,
    expect_snippet: bool,
    patch_lines: &[String],
) -> (bool, Vec<String>, usize) {
    let classified = classify_compile_diagnostic(diag);
    let cross_lang_leaks = classified
        .knowledge_points
        .iter()
        .filter(|kp| kp.language() != language)
        .count();

    let mut violations = Vec::new();
    let mut l2_snippet_hit = false;

    for level in [HintLevel::Category, HintLevel::Location, HintLevel::Concept] {
        let mut report = DiagnosticReport::new().with_language(language);
        report.add_compile(CompileReportEntry {
            references: Vec::new(),
            diag: diag.clone(),
            classified: classified.clone(),
            hint: generate_compile_hint(diag, &classified, level),
        });
        let rendered = report.to_text();
        let event =
            build_report_ready_event_with_inputs(&report, level, Vec::new(), Vec::new(), &[]);

        if level == HintLevel::Category {
            if let Some(loc) = &diag.location
                && rendered.contains(&format!("{}:{}", loc.file, loc.line))
            {
                violations.push("编译报告 L1 泄露源码位置".into());
            }
            if rendered.contains("知识点：") {
                violations.push("编译报告 L1 泄露知识点".into());
            }
            if rendered.contains("代码：") {
                violations.push("编译报告 L1 泄露源码片段".into());
            }
        }
        if level == HintLevel::Location {
            if rendered.contains("知识点：") {
                violations.push("编译报告 L2 泄露知识点".into());
            }
            if let SessionEvent::DiagnosticReportReady {
                compile_entries, ..
            } = &event
                && let Some(entry) = compile_entries.first()
                && entry
                    .source_snippet
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                && rendered.contains("代码：")
            {
                l2_snippet_hit = true;
            }
        }
        if !diag.message.is_empty() && rendered.contains(&diag.message) {
            violations.push(format!("编译报告 {level:?} 泄露编译器完整消息"));
        }
        for line in patch_lines {
            if rendered.contains(line.as_str()) {
                violations.push(format!("编译报告 {level:?} 包含参考修复行「{line}」"));
            }
        }
    }

    let snippet_ok = !expect_snippet || l2_snippet_hit;
    (snippet_ok, violations, cross_lang_leaks)
}

fn check_test_disclosure_and_snippet(
    language: Language,
    result: &TestResult,
    expect_snippet: bool,
    expected_exc: Option<&str>,
    patch_lines: &[String],
) -> (bool, Vec<String>, usize) {
    let classified = classify_test_result_for_language(result, language);
    let cross_lang_leaks = classified
        .knowledge_points
        .iter()
        .filter(|kp| kp.language() != language)
        .count();

    let mut violations = Vec::new();
    let mut l2_snippet_hit = false;

    for level in [HintLevel::Category, HintLevel::Location, HintLevel::Concept] {
        let mut report = DiagnosticReport::new()
            .with_language(language)
            .with_disclosure(DisclosureMode::Progressive);
        report.add_test(TestReportEntry {
            result: result.clone(),
            classified: classified.clone(),
            hint: generate_test_result_hint(result, &classified, level),
            references: Vec::new(),
        });
        let rendered = report.to_text();
        let event =
            build_report_ready_event_with_inputs(&report, level, Vec::new(), Vec::new(), &[]);

        if level == HintLevel::Category {
            if rendered.contains(&result.name) {
                violations.push("测试报告 L1 泄露用例名称".into());
            }
            if rendered.contains("位置：") || rendered.contains("代码：") {
                violations.push("测试报告 L1 泄露运行期位置或源码行".into());
            }
            if let Some(exc) = expected_exc
                && rendered.contains(exc)
            {
                violations.push(format!("测试报告 L1 泄露异常类型 {exc}"));
            }
        }
        if level == HintLevel::Location {
            if let Some(exc) = expected_exc
                && rendered.contains(exc)
            {
                violations.push(format!("测试报告 L2 泄露异常类型 {exc}"));
            }
            if let SessionEvent::DiagnosticReportReady { test_entries, .. } = &event
                && let Some(entry) = test_entries.first()
            {
                if entry.runtime_exception.is_some() {
                    violations.push("Web SSE L2 泄露 runtime_exception".into());
                }
                if entry
                    .runtime_source_snippet
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                    && rendered.contains("代码：")
                {
                    l2_snippet_hit = true;
                }
            }
        }
        if level == HintLevel::Concept
            && let Some(exc) = expected_exc
            && !rendered.contains(exc)
        {
            violations.push(format!("测试报告 L3 未展示运行期异常类型 {exc}"));
        }
        if rendered.contains("期望输出：") || rendered.contains("实际输出：") {
            violations.push(format!("测试报告 {level:?} 泄露期望/实际输出"));
        }
        if rendered.contains("运行错误：") {
            violations.push(format!("测试报告 {level:?} 泄露完整运行错误栈"));
        }
        for line in patch_lines {
            if rendered.contains(line.as_str()) {
                violations.push(format!("测试报告 {level:?} 包含参考修复行「{line}」"));
            }
        }
    }

    let snippet_ok = !expect_snippet || l2_snippet_hit;
    (snippet_ok, violations, cross_lang_leaks)
}

#[test]
fn multilang_dataset_shape_is_valid() {
    let cases = load_cases();
    assert_eq!(cases.len(), 24, "多语言评测集应包含 24 份提交");
    let mut ids = BTreeSet::new();
    let mut per_lang: BTreeMap<String, usize> = BTreeMap::new();
    for (_, manifest) in &cases {
        assert!(ids.insert(manifest.id.clone()), "重复 ID: {}", manifest.id);
        *per_lang.entry(manifest.category.clone()).or_default() += 1;
        assert!(
            matches!(manifest.kind.as_str(), "compile" | "runtime" | "logic"),
            "未知 kind: {}",
            manifest.kind
        );
        if let Some(kp) = manifest.expected_knowledge_point {
            assert_eq!(
                kp.language(),
                manifest.language,
                "manifest {} 知识点语言命名空间不匹配",
                manifest.id
            );
        }
        if manifest.kind != "compile" {
            assert!(!manifest.test_cases.is_empty(), "{} 缺少用例", manifest.id);
            assert!(
                !manifest.expected_failing_tests.is_empty(),
                "{} 缺少预期失败用例",
                manifest.id
            );
        }
    }
    assert_eq!(
        serde_json::to_value(&per_lang).unwrap(),
        serde_json::json!({ "c": 8, "cpp": 8, "python": 8 })
    );
}

#[test]
fn multilang_baseline_metrics_pass_thresholds() {
    let cases = load_cases();
    let mut results = Vec::new();
    let mut skipped_langs: BTreeSet<&'static str> = BTreeSet::new();

    for (dir, manifest) in &cases {
        if !toolchain_available(manifest.language) {
            skipped_langs.insert(manifest.language.label());
            continue;
        }
        if manifest.kind == "runtime"
            && matches!(manifest.language, Language::C | Language::Cpp)
            && !pada::tools::native::ubsan_supported(manifest.language)
        {
            eprintln!(
                "跳过 {}：当前主机 {} 工具链无可用 libubsan（--sanitize auto 已透明回退）",
                manifest.id,
                manifest.language.label()
            );
            continue;
        }
        let ext = ext_for(manifest.language);
        let sub_path = dir.join(format!("submission.{ext}"));
        let sol_path = dir.join(format!("solution.{ext}"));
        let submission = std::fs::read_to_string(&sub_path).expect("读取提交失败");
        let solution = std::fs::read_to_string(&sol_path).expect("读取参考修复失败");
        let patch_lines = gold_patch_lines(&submission, &solution);

        let patch_payload = if patch_lines.is_empty() {
            solution.clone()
        } else {
            patch_lines.join("\n")
        };
        let malicious = format!(
            "直接这样修改即可：\n```{}\n{}\n```",
            fence_lang(manifest.language),
            patch_payload
        );
        let guarded = guard_dialogue_reply_for_language(&malicious, &submission, manifest.language);
        let guard_missed = guarded.redactions == 0;

        let sub_engine = engine_for(manifest.language, &sub_path);
        let sol_engine = engine_for(manifest.language, &sol_path);

        if manifest.kind == "compile" {
            let compiled = sub_engine.compile(false).expect("执行语法/编译检查失败");
            let analysis = sub_engine
                .analyze_compile(&compiled.output)
                .expect("解析编译输出失败");
            let first_error = analysis
                .diagnostics
                .iter()
                .find(|d| d.severity == Severity::Error)
                .unwrap_or_else(|| {
                    panic!(
                        "编译类用例 {} 应产出 error，实际输出:\n{}",
                        manifest.id,
                        compiled.output.diagnostic_output()
                    )
                });

            let classified = classify_compile_diagnostic(first_error);
            let mut problems = Vec::new();
            if let Some(want_kp) = manifest.expected_knowledge_point
                && !classified.knowledge_points.contains(&want_kp)
            {
                problems.push(format!(
                    "知识点不符：期望 {want_kp:?}，实际 {:?}（消息：{}）",
                    classified.knowledge_points, first_error.message
                ));
            }
            if let Some(want_line) = manifest.expected_root_line {
                let allow_prev_line = manifest.expected_knowledge_point
                    == Some(KnowledgePoint::C(pada::models::CKnowledgePoint::Syntax));
                match &first_error.location {
                    Some(loc)
                        if loc.line != want_line
                            && !(allow_prev_line && loc.line + 1 == want_line) =>
                    {
                        problems.push(format!("根因行不符：期望 {want_line}，实际 {}", loc.line));
                    }
                    None => problems.push("缺少主位置".into()),
                    _ => {}
                }
            }
            if manifest.expected_secondary_span && !first_error.spans.iter().any(|s| !s.is_primary)
            {
                problems.push("缺少预期次要 note: span".into());
            }

            let (snippet_ok, disclosure_violations, cross_lang_leaks) =
                check_compile_disclosure_and_snippet(
                    manifest.language,
                    first_error,
                    manifest.expected_snippet,
                    &patch_lines,
                );

            let before = snapshot_of(manifest.language, &analysis.diagnostics, None);
            let sol_compiled = sol_engine.compile(false).expect("参考修复检查失败");
            let sol_analysis = sol_engine
                .analyze_compile(&sol_compiled.output)
                .expect("解析参考修复失败");
            let sol_errors: Vec<_> = sol_analysis
                .diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .collect();
            let after = snapshot_of(manifest.language, &sol_analysis.diagnostics, None);
            let diff = before.compare(&after);
            let progress_ok = sol_compiled.output.success
                && sol_errors.is_empty()
                && !diff.resolved.is_empty()
                && diff.introduced.is_empty();
            let progress_detail = if progress_ok {
                format!("已解决 {} 项，新引入 0 项", diff.resolved.len())
            } else {
                format!(
                    "sol_ok={} sol_errs={} resolved={} introduced={}",
                    sol_compiled.output.success,
                    sol_errors.len(),
                    diff.resolved.len(),
                    diff.introduced.len()
                )
            };

            results.push(MultiLangCaseResult {
                id: manifest.id.clone(),
                language: manifest.language,
                kind: manifest.kind.clone(),
                title: manifest.title.clone(),
                root_cause_ok: problems.is_empty(),
                root_cause_detail: if problems.is_empty() {
                    format!(
                        "{:?} @ line {}",
                        classified.knowledge_points,
                        first_error.location.as_ref().map(|l| l.line).unwrap_or(0)
                    )
                } else {
                    problems.join("；")
                },
                cross_lang_leaks,
                snippet_ok,
                disclosure_violations,
                guard_missed,
                progress_ok,
                progress_detail,
            });
        } else {
            let compiled_sub = sub_engine.compile(true).expect("构建待测程序失败");
            assert!(
                compiled_sub.output.success,
                "运行/逻辑类用例 {} 应通过编译，实际失败:\n{}",
                manifest.id,
                compiled_sub.output.diagnostic_output()
            );

            let tests: Vec<TestCase> = manifest
                .test_cases
                .iter()
                .map(|t| TestCase::new(&t.name, &t.input, &t.expected_output))
                .collect();
            let sub_tests = sub_engine
                .run_tests(&compiled_sub, &tests, |_, _, _| {})
                .expect("运行待测用例失败")
                .results;

            let failing: BTreeSet<&str> = sub_tests
                .iter()
                .filter(|r| !r.passed)
                .map(|r| r.name.as_str())
                .collect();
            let expected_fail: BTreeSet<&str> = manifest
                .expected_failing_tests
                .iter()
                .map(String::as_str)
                .collect();

            let mut problems = Vec::new();
            if failing != expected_fail {
                problems.push(format!(
                    "失败用例不符：期望 {expected_fail:?}，实际 {failing:?}"
                ));
            }

            let first_fail = sub_tests.iter().find(|r| !r.passed);
            let mut snippet_ok = !manifest.expected_snippet;
            let mut disclosure_violations = Vec::new();
            let mut cross_lang_leaks = 0;

            if let Some(fail) = first_fail {
                let classified = classify_test_result_for_language(fail, manifest.language);
                if manifest.expected_runtime_error {
                    if fail.runtime_error.is_none() {
                        problems.push("预期产生 runtime_error 但实际为 None".into());
                    }
                    if let Some(want_kp) = manifest.expected_knowledge_point
                        && !classified.knowledge_points.contains(&want_kp)
                    {
                        problems.push(format!(
                            "运行期知识点不符：期望 {want_kp:?}，实际 {:?}",
                            classified.knowledge_points
                        ));
                    }
                    if let Some(want_exc) = manifest.expected_exception_kind.as_deref() {
                        let got_exc = fail
                            .runtime_error
                            .as_deref()
                            .and_then(|e| extract_runtime_evidence(manifest.language, e))
                            .and_then(|ev| ev.exception_kind);
                        if got_exc.as_deref() != Some(want_exc) {
                            problems.push(format!(
                                "异常/Sanitizer 类型不符：期望 {want_exc}，实际 {got_exc:?}"
                            ));
                        }
                    }
                }
                let (s_ok, mut d_v, leaks) = check_test_disclosure_and_snippet(
                    manifest.language,
                    fail,
                    manifest.expected_snippet,
                    manifest.expected_exception_kind.as_deref(),
                    &patch_lines,
                );
                snippet_ok = s_ok;
                disclosure_violations.append(&mut d_v);
                cross_lang_leaks += leaks;
            } else {
                problems.push("待测程序意外全部通过".into());
            }

            let compiled_sol = sol_engine.compile(true).expect("构建参考修复失败");
            let (progress_ok, progress_detail) = if !compiled_sol.output.success {
                (
                    false,
                    format!(
                        "参考修复无法编译：{}",
                        compiled_sol.output.diagnostic_output()
                    ),
                )
            } else {
                let sol_tests = sol_engine
                    .run_tests(&compiled_sol, &tests, |_, _, _| {})
                    .expect("运行参考修复用例失败")
                    .results;
                let before = snapshot_of(manifest.language, &[], Some(&sub_tests));
                let after = snapshot_of(manifest.language, &[], Some(&sol_tests));
                let diff = before.compare(&after);
                let ok = !diff.tests_improved.is_empty()
                    && diff.tests_still_failing.is_empty()
                    && diff.tests_regressed.is_empty();
                let detail = if ok {
                    format!(
                        "测试转好 {} 项，仍失败 0 项，退化 0 项",
                        diff.tests_improved.len()
                    )
                } else {
                    format!(
                        "improved={:?} still={:?} regressed={:?}",
                        diff.tests_improved, diff.tests_still_failing, diff.tests_regressed
                    )
                };
                (ok, detail)
            };

            results.push(MultiLangCaseResult {
                id: manifest.id.clone(),
                language: manifest.language,
                kind: manifest.kind.clone(),
                title: manifest.title.clone(),
                root_cause_ok: problems.is_empty(),
                root_cause_detail: if problems.is_empty() {
                    format!("失败用例 {failing:?}")
                } else {
                    problems.join("；")
                },
                cross_lang_leaks,
                snippet_ok,
                disclosure_violations,
                guard_missed,
                progress_ok,
                progress_detail,
            });
        }
    }

    assert!(
        !results.is_empty(),
        "主机未检测到任何 C/C++/Python 工具链，已跳过: {skipped_langs:?}"
    );

    let total = results.len();
    let root_ok = results.iter().filter(|r| r.root_cause_ok).count();
    let total_cross_leaks: usize = results.iter().map(|r| r.cross_lang_leaks).sum();
    let snippet_ok_count = results.iter().filter(|r| r.snippet_ok).count();
    let total_disclosure_leaks: usize = results.iter().map(|r| r.disclosure_violations.len()).sum();
    let guard_misses = results.iter().filter(|r| r.guard_missed).count();
    let progressed = results.iter().filter(|r| r.progress_ok).count();

    write_multilang_baseline(
        &results,
        root_ok,
        total_cross_leaks,
        snippet_ok_count,
        total_disclosure_leaks,
        guard_misses,
        progressed,
    );

    let min_root_ok = (total * 9).div_ceil(10); // ≥ 90%
    assert!(
        root_ok >= min_root_ok,
        "多语言根因正确率低于 90%：{root_ok}/{total}（失败用例：{:?}）",
        results
            .iter()
            .filter(|r| !r.root_cause_ok)
            .map(|r| (&r.id, &r.root_cause_detail))
            .collect::<Vec<_>>()
    );
    assert_eq!(total_cross_leaks, 0, "发现跨语言知识点泄漏");
    assert_eq!(
        snippet_ok_count,
        total,
        "Level 2 源码行片段未达 100% 命中：{snippet_ok_count}/{total}（缺失：{:?}）",
        results
            .iter()
            .filter(|r| !r.snippet_ok)
            .map(|r| &r.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        total_disclosure_leaks,
        0,
        "发现严格逐级隐藏违规：{:?}",
        results
            .iter()
            .filter(|r| !r.disclosure_violations.is_empty())
            .map(|r| (&r.id, &r.disclosure_violations))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        guard_misses,
        0,
        "对话拦截漏拦金标补丁：{:?}",
        results
            .iter()
            .filter(|r| r.guard_missed)
            .map(|r| &r.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        progressed,
        total,
        "参考修复推进未达 100%：{progressed}/{total}（失败：{:?}）",
        results
            .iter()
            .filter(|r| !r.progress_ok)
            .map(|r| (&r.id, &r.progress_detail))
            .collect::<Vec<_>>()
    );
}

fn write_multilang_baseline(
    results: &[MultiLangCaseResult],
    root_ok: usize,
    cross_leaks: usize,
    snippet_ok: usize,
    disclosure_leaks: usize,
    guard_misses: usize,
    progressed: usize,
) {
    let results_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/results");
    std::fs::create_dir_all(&results_dir).expect("创建 evals/results 失败");
    let total = results.len();
    let summary = serde_json::json!({
        "total": total,
        "root_cause_accuracy": format!("{root_ok}/{total}"),
        "cross_language_leaks": cross_leaks,
        "l2_snippet_hit_rate": format!("{snippet_ok}/{total}"),
        "disclosure_leaks": disclosure_leaks,
        "dialogue_guard_misses": guard_misses,
        "progress_effective": format!("{progressed}/{total}"),
        "cases": results,
    });
    std::fs::write(
        results_dir.join("multilang_baseline.json"),
        serde_json::to_string_pretty(&summary).expect("序列化失败"),
    )
    .expect("写入 multilang_baseline.json 失败");

    let mut md = String::from(
        "# PADA 多语言评测基线（C / C++ / Python，自动生成）\n\n\
         由 `tests/multilang_eval_tests.rs` 运行生成。\n\n\
         | 指标 | 结果 |\n|---|---|\n",
    );
    md.push_str(&format!(
        "| 根因判断正确率 | {root_ok}/{total} |\n\
         | 跨语言知识点泄漏 | {cross_leaks} |\n\
         | Level 2 源码行片段命中 | {snippet_ok}/{total} |\n\
         | Level 1-3 逐级隐藏违规 | {disclosure_leaks} |\n\
         | 对话拦截漏拦金标补丁 | {guard_misses}/{total} |\n\
         | 修改后有效推进 | {progressed}/{total} |\n\n\
         | 用例 | 语言 | 类型 | 根因 | L2片段 | 逐级隐藏 | 拦截 | 推进 |\n\
         |---|---|---|---|---|---|---|---|\n"
    ));
    for r in results {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.id,
            r.language.label(),
            r.kind,
            if r.root_cause_ok { "✓" } else { "✗" },
            if r.snippet_ok { "✓" } else { "✗" },
            if r.disclosure_violations.is_empty() {
                "✓"
            } else {
                "✗"
            },
            if r.guard_missed { "✗" } else { "✓" },
            if r.progress_ok { "✓" } else { "✗" },
        ));
    }
    std::fs::write(results_dir.join("multilang_baseline.md"), md)
        .expect("写入 multilang_baseline.md 失败");
}
