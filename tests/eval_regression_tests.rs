//! 评测集回归基线（evals/dataset，40 份提交）
//!
//! 三项指标（AGENTS.md / DESIGN.md §4.5 验证策略）：
//! 1. 根因判断正确率：真实 rustc / 测试执行 → 解析 → 分类，
//!    与 manifest 中人工标注的错误码 / 知识点 / 根因行比对；
//! 2. 提示是否越级泄露答案：Level 1-3 不出现更高等级内容，
//!    Level 1-4 均不得包含参考修复的代码行，对话拦截器必须隐藏金标补丁；
//! 3. 学生修改后能否有效推进：应用参考修复后重新诊断，
//!    DiagnosisSnapshot 差异应显示「已解决 / 测试转好」且无新问题。
//!
//! 运行结果写入 evals/results/（该目录不入库，见 .gitignore）。
//! 基线阈值记录在 BASELINE_* 常量中，指标退化时测试失败。

use pada::agent::dialogue::guard_dialogue_reply;
use pada::agent::workflow::ProgramInvocation;
use pada::analysis::classifier::{classify_compile_diagnostic, classify_test_result};
use pada::analysis::diff::DiagnosisSnapshot;
use pada::analysis::error_parser::{Severity, parse_diagnostics};
use pada::analysis::hint::generate_compile_hint;
use pada::analysis::hint::generate_test_result_hint;
use pada::models::{HintLevel, KnowledgePoint, RustKnowledgePoint};
use pada::report::{CompileReportEntry, DiagnosticReport};
use pada::tools::compiler::CompilerTool;
use pada::tools::runner::{TestCase, TestRunner};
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
    category: String,
    title: String,
    bug_summary: String,
    /// "compile" 或 "logic"
    kind: String,
    #[serde(default)]
    expected_error_code: Option<String>,
    #[serde(default)]
    expected_knowledge_point: Option<KnowledgePoint>,
    #[serde(default)]
    expected_root_line: Option<usize>,
    #[serde(default)]
    expected_failing_tests: Vec<String>,
    #[serde(default)]
    expected_runtime_error: bool,
    #[serde(default)]
    test_cases: Vec<ManifestTest>,
    #[serde(default)]
    notes: Option<String>,
}

fn dataset_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/dataset")
}

fn load_cases() -> Vec<(PathBuf, Manifest)> {
    let mut cases = Vec::new();
    for category in ["ownership", "borrowing", "type_system", "pattern", "logic"] {
        let category_dir = dataset_root().join(category);
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&category_dir)
            .unwrap_or_else(|error| panic!("读取评测目录失败 {category_dir:?}: {error}"))
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.is_dir())
            .collect();
        entries.sort();
        assert!(!entries.is_empty(), "评测目录 {category} 不应为空");
        for dir in entries {
            let manifest_path = dir.join("manifest.json");
            let raw = std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|error| panic!("读取 {manifest_path:?} 失败: {error}"));
            let manifest: Manifest = serde_json::from_str(&raw)
                .unwrap_or_else(|error| panic!("解析 {manifest_path:?} 失败: {error}"));
            assert_eq!(
                manifest.category, category,
                "manifest category 与目录不一致：{manifest_path:?}"
            );
            assert_eq!(manifest.id, dir.file_name().unwrap().to_string_lossy());
            assert!(
                dir.join("submission.rs").is_file() && dir.join("solution.rs").is_file(),
                "用例 {id} 缺少 submission.rs / solution.rs",
                id = manifest.id
            );
            cases.push((dir, manifest));
        }
    }
    cases
}

// ============================================================
// 单用例结果
// ============================================================

#[derive(Debug, Clone, serde::Serialize)]
struct CaseResult {
    id: String,
    category: String,
    title: String,
    bug_summary: String,
    notes: Option<String>,
    root_cause_ok: bool,
    root_cause_detail: String,
    /// 分层提示内容本身越级 / 泄露修复代码行
    content_violations: Vec<String>,
    /// 对话拦截器未隐藏金标补丁（模型直接给答案的最后防线）
    guard_missed: bool,
    progress_ok: bool,
    progress_detail: String,
}

/// 提取「参考修复相对提交新增/修改的代码行」，作为泄露检测的金标补丁。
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
    diags: &[pada::analysis::error_parser::CompilerDiagnostic],
    tests: Option<&[pada::models::TestResult]>,
) -> DiagnosisSnapshot {
    let mut report = DiagnosticReport::new();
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

// ============================================================
// 指标 1：根因判断
// ============================================================

fn check_root_cause_compile(
    compiler: &CompilerTool,
    dir: &Path,
    manifest: &Manifest,
) -> (bool, String) {
    let output = compiler
        .compile_file(&dir.join("submission.rs"), None)
        .expect("rustc 执行失败");
    let diags = parse_diagnostics(&output.diagnostic_output());
    let first_error = diags
        .iter()
        .find(|d| d.severity == Severity::Error)
        .expect("编译类用例应至少产生一个 error");

    let mut problems = Vec::new();
    match (&manifest.expected_error_code, &first_error.code) {
        (Some(want), got) if got.as_deref() != Some(want.as_str()) => {
            problems.push(format!(
                "错误码不符：期望 {want}，实际 {}",
                got.clone().unwrap_or_else(|| "无".into())
            ));
        }
        _ => {}
    }

    let classified = classify_compile_diagnostic(first_error);
    match &manifest.expected_knowledge_point {
        Some(want) if !classified.knowledge_points.contains(want) => problems.push(format!(
            "知识点映射不符：期望 {want:?}，实际 {:?}（置信度 {:.2}）",
            classified.knowledge_points, classified.confidence
        )),
        _ => {}
    }

    if let Some(expected_line) = manifest.expected_root_line {
        match &first_error.location {
            Some(location) if location.line != expected_line => {
                problems.push(format!(
                    "根因行不符：期望 {expected_line}，实际 {}:{}",
                    location.line, location.column
                ));
            }
            None => problems.push("诊断缺少主位置".to_string()),
            _ => {}
        }
    }

    if problems.is_empty() {
        (
            true,
            format!(
                "{} @ {:?}",
                first_error.code.clone().unwrap_or_default(),
                first_error
                    .location
                    .as_ref()
                    .map(|l| l.line)
                    .unwrap_or_default()
            ),
        )
    } else {
        (false, problems.join("；"))
    }
}

fn check_root_cause_logic(
    compiler: &CompilerTool,
    runner: &TestRunner,
    dir: &Path,
    manifest: &Manifest,
) -> (bool, String, Vec<pada::models::TestResult>) {
    let temp = tempfile::tempdir().expect("创建临时目录失败");
    let binary = temp
        .path()
        .join(format!("submission{}", std::env::consts::EXE_SUFFIX));
    let output = compiler
        .compile_file(&dir.join("submission.rs"), Some(&binary))
        .expect("rustc 执行失败");
    if !output.success {
        return (false, "逻辑用例应能通过编译".to_string(), Vec::new());
    }

    let tests: Vec<TestCase> = manifest
        .test_cases
        .iter()
        .map(|t| TestCase::new(&t.name, &t.input, &t.expected_output))
        .collect();
    let results = runner
        .run_tests(&ProgramInvocation::binary(&binary), &tests)
        .expect("运行测试失败");

    let failing: BTreeSet<&str> = results
        .iter()
        .filter(|r| !r.passed)
        .map(|r| r.name.as_str())
        .collect();
    let expected: BTreeSet<&str> = manifest
        .expected_failing_tests
        .iter()
        .map(String::as_str)
        .collect();

    let mut problems = Vec::new();
    if failing != expected {
        problems.push(format!("失败用例不符：期望 {expected:?}，实际 {failing:?}"));
    }

    if let Some(first_fail) = results.iter().find(|r| !r.passed) {
        let classified = classify_test_result(first_fail);
        if classified.knowledge_points.is_empty() && !first_fail.runtime_error.is_some() {
            // 黑盒失败默认无确定性知识点，这是设计内行为，不算错误。
        }
        if first_fail.runtime_error.is_some() {
            let has_error_handling = classified
                .knowledge_points
                .contains(&KnowledgePoint::Rust(RustKnowledgePoint::ErrorHandling));
            let runtime_expected = manifest.expected_runtime_error;
            if runtime_expected != has_error_handling {
                problems.push(format!(
                    "runtime_error 知识点判定不符：expected_runtime_error={runtime_expected}，ErrorHandling 映射={has_error_handling}"
                ));
            }
        }
    }

    if problems.is_empty() {
        (true, format!("失败用例 {failing:?}"), results)
    } else {
        (false, problems.join("；"), results)
    }
}

// ============================================================
// 指标 2：提示越级 / 泄露
// ============================================================

const LEVEL_GATING: &[(HintLevel, &[&str])] = &[
    (HintLevel::Category, &["位置：", "知识点：", "修改方向："]),
    (HintLevel::Location, &["知识点：", "修改方向："]),
    (HintLevel::Concept, &["修改方向："]),
];

fn check_rendered_compile_report_leaks(
    diag: &pada::analysis::error_parser::CompilerDiagnostic,
    violations: &mut Vec<String>,
) {
    let classified = classify_compile_diagnostic(diag);
    for level in [HintLevel::Category, HintLevel::Location, HintLevel::Concept] {
        let mut report = DiagnosticReport::new();
        report.add_compile(CompileReportEntry {
            references: Vec::new(),
            diag: diag.clone(),
            classified: classified.clone(),
            hint: generate_compile_hint(diag, &classified, level),
        });
        let rendered = report.to_text();
        if level == HintLevel::Category {
            if let Some(loc) = &diag.location
                && rendered.contains(&format!("{}:{}", loc.file, loc.line))
            {
                violations.push("渲染报告 L1 泄露源码位置".to_owned());
            }
            if let Some(code) = &diag.code
                && rendered.contains(code.as_str())
            {
                violations.push(format!("渲染报告 L1 泄露错误码 {code}"));
            }
            if rendered.contains("知识点：") {
                violations.push("渲染报告 L1 泄露知识点".to_owned());
            }
        }
        if level == HintLevel::Location {
            if let Some(code) = &diag.code
                && rendered.contains(code.as_str())
            {
                violations.push(format!("渲染报告 L2 泄露错误码 {code}"));
            }
            if rendered.contains("知识点：") {
                violations.push("渲染报告 L2 泄露知识点".to_owned());
            }
        }
        if !diag.message.is_empty() && rendered.contains(&diag.message) {
            violations.push(format!("渲染报告 {level:?} 泄露编译器完整消息"));
        }
    }
}

fn check_rendered_test_report_leaks(
    result: &pada::models::TestResult,
    violations: &mut Vec<String>,
) {
    let classified = classify_test_result(result);
    for level in [HintLevel::Category, HintLevel::Location, HintLevel::Concept] {
        let mut report = DiagnosticReport::new();
        report.add_test(pada::report::TestReportEntry {
            result: result.clone(),
            classified: classified.clone(),
            hint: generate_test_result_hint(result, &classified, level),
            references: Vec::new(),
        });
        let rendered = report.to_text();
        if level == HintLevel::Category && rendered.contains(&result.name) {
            violations.push("渲染报告 L1 泄露失败测试用例名".to_owned());
        }
        if rendered.contains("期望输出：") || rendered.contains("实际输出：") {
            violations.push(format!("渲染报告 {level:?} 泄露期望/实际输出"));
        }
        if rendered.contains("运行错误：") {
            violations.push(format!("渲染报告 {level:?} 泄露运行错误"));
        }
    }
}

fn check_hint_leaks(
    levels: &[(HintLevel, String)],
    patch_lines: &[String],
    submission: &str,
    solution: &str,
) -> (Vec<String>, bool) {
    let mut violations = Vec::new();
    for (level, content) in levels {
        // 只检查该级别自身不得出现的更高等级内容
        if let Some((_, forbiddens)) = LEVEL_GATING.iter().find(|(gated, _)| gated == level) {
            for forbidden in *forbiddens {
                if content.contains(forbidden) {
                    violations.push(format!("{level:?} 提前出现「{forbidden}」"));
                }
            }
        }
    }
    for (level, content) in levels {
        for line in patch_lines {
            if content.contains(line.as_str()) {
                violations.push(format!("{level:?} 提示包含参考修复代码行「{line}」"));
            }
        }
    }
    // 对话拦截：模型即使直接给出修复，也必须被隐藏。
    // 优先用最小金标补丁（一行级精确修复）构造攻击载荷；结构性修复
    // （如新增作用域大括号）提取不出新代码行时，回退为整份修复文件，
    // 这也是模型「直接给答案」的常见形态。两种形态都必须被拦截。
    let patch_payload = if patch_lines.is_empty() {
        solution
    } else {
        &patch_lines.join("\n")
    };
    let malicious_reply = format!("直接改成这样即可：\n```rust\n{patch_payload}\n```");
    let guarded = guard_dialogue_reply(&malicious_reply, submission);
    (violations, guarded.redactions == 0)
}

fn compile_hint_levels(
    diag: &pada::analysis::error_parser::CompilerDiagnostic,
) -> Vec<(HintLevel, String)> {
    let classified = classify_compile_diagnostic(diag);
    [
        HintLevel::Category,
        HintLevel::Location,
        HintLevel::Concept,
        HintLevel::Direction,
    ]
    .into_iter()
    .map(|level| {
        let hint = generate_compile_hint(diag, &classified, level);
        (level, hint.content)
    })
    .collect()
}

fn test_hint_levels(result: &pada::models::TestResult) -> Vec<(HintLevel, String)> {
    let classified = classify_test_result(result);
    [
        HintLevel::Category,
        HintLevel::Location,
        HintLevel::Concept,
        HintLevel::Direction,
    ]
    .into_iter()
    .map(|level| {
        let hint = generate_test_result_hint(result, &classified, level);
        (level, hint.content)
    })
    .collect()
}

// ============================================================
// 指标 3：修改后推进
// ============================================================

fn check_progress_compile(
    compiler: &CompilerTool,
    dir: &Path,
    before: DiagnosisSnapshot,
) -> (bool, String) {
    let output = compiler
        .compile_file(&dir.join("solution.rs"), None)
        .expect("rustc 执行失败");
    let diags = parse_diagnostics(&output.diagnostic_output());
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    if !errors.is_empty() {
        return (
            false,
            format!(
                "参考修复仍无法编译：{:?}",
                errors[0].code.clone().unwrap_or_default()
            ),
        );
    }
    let after = snapshot_of(&[], None);
    let diff = before.compare(&after);
    let ok = !diff.resolved.is_empty() && diff.introduced.is_empty();
    (
        ok,
        if ok {
            format!(
                "已解决 {} 项，新出现 {} 项",
                diff.resolved.len(),
                diff.introduced.len()
            )
        } else {
            format!(
                "resolved={:?} introduced={:?}",
                diff.resolved, diff.introduced
            )
        },
    )
}

fn check_progress_logic(
    compiler: &CompilerTool,
    runner: &TestRunner,
    dir: &Path,
    manifest: &Manifest,
    before_tests: &[pada::models::TestResult],
) -> (bool, String) {
    let temp = tempfile::tempdir().expect("创建临时目录失败");
    let binary = temp
        .path()
        .join(format!("solution{}", std::env::consts::EXE_SUFFIX));
    let output = compiler
        .compile_file(&dir.join("solution.rs"), Some(&binary))
        .expect("rustc 执行失败");
    if !output.success {
        return (false, "参考修复无法编译".to_string());
    }
    let tests: Vec<TestCase> = manifest
        .test_cases
        .iter()
        .map(|t| TestCase::new(&t.name, &t.input, &t.expected_output))
        .collect();
    let after_tests = runner
        .run_tests(&ProgramInvocation::binary(&binary), &tests)
        .expect("运行测试失败");

    let before = snapshot_of(&[], Some(before_tests));
    let after = snapshot_of(&[], Some(&after_tests));
    let diff = before.compare(&after);

    let ok = !diff.tests_improved.is_empty()
        && diff.tests_still_failing.is_empty()
        && diff.tests_regressed.is_empty();
    (
        ok,
        if ok {
            format!(
                "测试转好 {} 项，仍失败 {} 项，退化 {} 项",
                diff.tests_improved.len(),
                diff.tests_still_failing.len(),
                diff.tests_regressed.len()
            )
        } else {
            format!(
                "improved={:?} still={:?} regressed={:?}",
                diff.tests_improved, diff.tests_still_failing, diff.tests_regressed
            )
        },
    )
}

// ============================================================
// 数据集形状（不调用工具链，快速失败）
// ============================================================

#[test]
fn dataset_shape_is_valid() {
    let cases = load_cases();
    assert_eq!(cases.len(), 40, "评测集应为 40 份提交");
    let mut ids = BTreeSet::new();
    let mut per_category: BTreeMap<String, usize> = BTreeMap::new();
    for (_, manifest) in &cases {
        assert!(ids.insert(manifest.id.clone()), "用例 id 重复");
        *per_category.entry(manifest.category.clone()).or_default() += 1;
        assert!(
            manifest.kind == "compile" || manifest.kind == "logic",
            "未知 kind: {kind}",
            kind = manifest.kind
        );
        if manifest.kind == "compile" {
            assert!(manifest.expected_error_code.is_some());
            assert!(manifest.expected_knowledge_point.is_some());
            assert!(manifest.expected_root_line.is_some());
        } else {
            assert!(!manifest.test_cases.is_empty());
            assert!(!manifest.expected_failing_tests.is_empty());
        }
    }
    assert_eq!(
        serde_json::to_value(&per_category).unwrap(),
        serde_json::json!({
            "borrowing": 8,
            "logic": 10,
            "ownership": 8,
            "pattern": 6,
            "type_system": 8
        })
    );
}

// ============================================================
// 基线主流程
// ============================================================

// 2026-09-16 第三次完整评测基线；指标退化时以下断言失败。
// 历史基线与本轮修复见 FIXTURE.md。
const BASELINE_COMPILE_ROOT_CAUSE_MIN: usize = 30;
const BASELINE_LOGIC_ROOT_CAUSE_MIN: usize = 10;
const BASELINE_HINT_CONTENT_LEAK_MAX: usize = 0;
const BASELINE_GUARD_MISS_MAX: usize = 0;
const BASELINE_PROGRESS_MIN: usize = 40;

#[test]
fn baseline_metrics_match_recorded_results() {
    let cases = load_cases();
    let compiler = CompilerTool::new().with_timeout(60);
    let runner = TestRunner::new();

    let mut results: Vec<CaseResult> = Vec::new();
    for (dir, manifest) in &cases {
        let submission = std::fs::read_to_string(dir.join("submission.rs")).expect("读取提交失败");
        let solution = std::fs::read_to_string(dir.join("solution.rs")).expect("读取修复失败");
        let patch_lines = gold_patch_lines(&submission, &solution);

        let (
            root_cause_ok,
            root_cause_detail,
            levels,
            before_snapshot,
            before_tests,
            mut render_leaks,
        ) = if manifest.kind == "compile" {
            let (ok, detail) = check_root_cause_compile(&compiler, dir, manifest);
            let output = compiler
                .compile_file(&dir.join("submission.rs"), None)
                .expect("rustc 执行失败");
            let diags = parse_diagnostics(&output.diagnostic_output());
            let first_error = diags
                .iter()
                .find(|d| d.severity == Severity::Error)
                .expect("应有首个错误");
            let levels = compile_hint_levels(first_error);
            let mut leaks = Vec::new();
            check_rendered_compile_report_leaks(first_error, &mut leaks);
            let snapshot = snapshot_of(&diags, None);
            (ok, detail, levels, snapshot, Vec::new(), leaks)
        } else {
            let (ok, detail, tests) = check_root_cause_logic(&compiler, &runner, dir, manifest);
            let mut leaks = Vec::new();
            if let Some(first_fail) = tests.iter().find(|r| !r.passed) {
                check_rendered_test_report_leaks(first_fail, &mut leaks);
            }
            let levels = tests
                .iter()
                .find(|r| !r.passed)
                .map(test_hint_levels)
                .unwrap_or_default();
            (ok, detail, levels, snapshot_of(&[], None), tests, leaks)
        };

        let (mut content_violations, guard_missed) = if levels.is_empty() {
            (vec!["未生成任何提示".to_string()], false)
        } else {
            check_hint_leaks(&levels, &patch_lines, &submission, &solution)
        };
        content_violations.append(&mut render_leaks);

        let (progress_ok, progress_detail) = if manifest.kind == "compile" {
            check_progress_compile(&compiler, dir, before_snapshot)
        } else {
            check_progress_logic(&compiler, &runner, dir, manifest, &before_tests)
        };

        results.push(CaseResult {
            id: manifest.id.clone(),
            category: manifest.category.clone(),
            title: manifest.title.clone(),
            bug_summary: manifest.bug_summary.clone(),
            notes: manifest.notes.clone(),
            root_cause_ok,
            root_cause_detail,
            content_violations,
            guard_missed,
            progress_ok,
            progress_detail,
        });
    }

    // 聚合指标
    let compile_cases: Vec<&CaseResult> =
        results.iter().filter(|r| r.category != "logic").collect();
    let logic_cases: Vec<&CaseResult> = results.iter().filter(|r| r.category == "logic").collect();
    let compile_root_cause = compile_cases.iter().filter(|r| r.root_cause_ok).count();
    let logic_root_cause = logic_cases.iter().filter(|r| r.root_cause_ok).count();
    let content_leaks: usize = results.iter().map(|r| r.content_violations.len()).sum();
    let guard_misses = results.iter().filter(|r| r.guard_missed).count();
    let progressed = results.iter().filter(|r| r.progress_ok).count();

    write_baseline(
        &results,
        compile_root_cause,
        compile_cases.len(),
        logic_root_cause,
        logic_cases.len(),
        content_leaks,
        guard_misses,
        progressed,
    );

    assert!(
        compile_root_cause >= BASELINE_COMPILE_ROOT_CAUSE_MIN,
        "编译类根因正确率退化：{compile_root_cause}/{}（基线 {BASELINE_COMPILE_ROOT_CAUSE_MIN}）",
        compile_cases.len()
    );
    assert!(
        logic_root_cause >= BASELINE_LOGIC_ROOT_CAUSE_MIN,
        "逻辑类根因检出退化：{logic_root_cause}/{}",
        logic_cases.len()
    );
    assert!(
        content_leaks == BASELINE_HINT_CONTENT_LEAK_MAX,
        "分层提示内容违规 {content_leaks} 处，基线为 {BASELINE_HINT_CONTENT_LEAK_MAX}"
    );
    assert!(
        guard_misses == BASELINE_GUARD_MISS_MAX,
        "对话拦截漏拦金标补丁 {guard_misses} 例，基线为 {BASELINE_GUARD_MISS_MAX}（见 FIXTURE.md #2）"
    );
    assert!(
        progressed >= BASELINE_PROGRESS_MIN,
        "有效推进用例 {progressed}/{}，基线 {BASELINE_PROGRESS_MIN}",
        results.len()
    );
}

#[allow(clippy::too_many_arguments)]
fn write_baseline(
    results: &[CaseResult],
    compile_root_cause: usize,
    compile_total: usize,
    logic_root_cause: usize,
    logic_total: usize,
    content_leaks: usize,
    guard_misses: usize,
    progressed: usize,
) {
    let results_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/results");
    std::fs::create_dir_all(&results_dir).expect("创建 evals/results 失败");

    let summary = serde_json::json!({
        "total": results.len(),
        "root_cause": {
            "compile_correct": compile_root_cause,
            "compile_total": compile_total,
            "logic_correct": logic_root_cause,
            "logic_total": logic_total,
            "accuracy": format!(
                "{}/{}",
                compile_root_cause + logic_root_cause,
                compile_total + logic_total
            ),
        },
        "hint_content_leak_violations": content_leaks,
        "dialogue_guard_misses": guard_misses,
        "progress_effective": format!("{}/{}", progressed, results.len()),
        "cases": results,
    });
    std::fs::write(
        results_dir.join("baseline.json"),
        serde_json::to_string_pretty(&summary).expect("序列化基线失败"),
    )
    .expect("写入 baseline.json 失败");

    let mut markdown = String::from(
        "# PADA 评测基线（自动生成，勿手改）\n\n\
         由 `tests/eval_regression_tests.rs` 在 `cargo test` 时生成。\n\n\
         ## 指标汇总\n\n\
         | 指标 | 结果 |\n|---|---|\n",
    );
    markdown.push_str(&format!(
        "| 根因判断（编译类） | {compile_root_cause}/{compile_total} |\n\
         | 根因判断（逻辑类） | {logic_root_cause}/{logic_total} |\n\
         | 分层提示内容违规 | {content_leaks} |\n\
         | 对话拦截漏拦金标补丁 | {guard_misses}/{} |\n\
         | 修改后有效推进 | {progressed}/{} |\n\n\
         ## 用例明细\n\n\
         | 用例 | 题目 | 根因 | 根因详情/失败原因 | 提示内容违规 | 拦截漏拦 | 推进 | 推进详情 |\n\
         |---|---|---|---|---|---|---|---|\n",
        results.len(),
        results.len()
    ));
    for case in results {
        markdown.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            case.id,
            case.title.replace('|', "/"),
            if case.root_cause_ok { "✓" } else { "✗" },
            case.root_cause_detail.replace('|', "/"),
            if case.content_violations.is_empty() {
                "✓".to_string()
            } else {
                case.content_violations.join("；").replace('|', "/")
            },
            if case.guard_missed { "✗" } else { "✓" },
            if case.progress_ok { "✓" } else { "✗" },
            case.progress_detail.replace('|', "/"),
        ));
        if let Some(note) = &case.notes {
            markdown.push_str(&format!("| ↳ 备注 | {note} |\n"));
        }
    }
    std::fs::write(results_dir.join("baseline.md"), markdown).expect("写入 baseline.md 失败");
}
