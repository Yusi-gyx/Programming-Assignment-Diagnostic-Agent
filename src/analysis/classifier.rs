//! 错误分类与知识点映射
//!
//! 职责（开发计划第 6 步）：
//! - 将 rustc 错误码映射到 [`KnowledgePoint`]
//! - 对编译诊断分类为 [`ErrorCategory`]
//! - 生成 [`Diagnostic`] 结构（供第 7 步分层提示使用）
//!
//! 设计原则（AGENTS.md）：错误分类与知识点映射属于确定性逻辑，
//! 由 Rust 完成，不依赖 LLM。LLM 仅在后续把结果自然语言化。
//!
//! 未在表中映射的错误码返回 `None`；默认保持待分析，上层可按提示等级选择模型增强。

use crate::analysis::error_parser::CompilerDiagnostic;
use crate::language::Language;
use crate::models::{
    CKnowledgePoint, CppKnowledgePoint, Diagnostic, ErrorCategory, KnowledgePoint,
    PythonKnowledgePoint, RustKnowledgePoint, TestResult,
};

// ============================================================
// 错误码 → 知识点
// ============================================================

/// 将 rustc 错误码（如 `"E0382"`）映射到知识点。
///
/// 返回 `None` 表示该错误码未在静态表中。
///
/// 映射按初学者需要掌握的首要知识点分组。一个错误可能涉及多个概念；
/// 此函数只返回主知识点，消息规则会再补充 Option、Result、Iterator 等
/// 相关知识点。
pub fn code_to_knowledge_point(code: &str) -> Option<KnowledgePoint> {
    match code {
        // 函数调用、类型推断、运算、字段访问和转换。
        "E0054" | "E0057" | "E0061" | "E0063" | "E0070" | "E0071" | "E0271" | "E0282" | "E0283"
        | "E0284" | "E0308" | "E0368" | "E0369" | "E0600" | "E0605" | "E0606" | "E0608"
        | "E0609" | "E0610" | "E0614" | "E0615" | "E0618" | "E0631" => {
            Some(KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem))
        }

        // 名称、作用域、导入、模块和可见性。
        "E0252" | "E0255" | "E0364" | "E0365" | "E0405" | "E0412" | "E0422" | "E0423" | "E0424"
        | "E0425" | "E0428" | "E0432" | "E0433" | "E0573" | "E0574" | "E0575" | "E0583"
        | "E0601" | "E0603" | "E0659" | "E0761" => {
            Some(KnowledgePoint::Rust(RustKnowledgePoint::NameResolution))
        }

        // Trait 定义、实现、约束、关联项和方法查找。
        "E0034" | "E0038" | "E0046" | "E0049" | "E0050" | "E0053" | "E0117" | "E0119" | "E0185"
        | "E0186" | "E0191" | "E0195" | "E0201" | "E0220" | "E0221" | "E0222" | "E0223"
        | "E0224" | "E0225" | "E0275" | "E0276" | "E0277" | "E0326" | "E0404" | "E0407"
        | "E0437" | "E0599" | "E0790" => Some(KnowledgePoint::Rust(RustKnowledgePoint::Trait)),

        // 模式的形状、绑定规则和穷尽性。
        "E0004" | "E0005" | "E0023" | "E0025" | "E0026" | "E0027" | "E0164" | "E0408" | "E0409"
        | "E0530" | "E0531" | "E0532" | "E0533" => {
            Some(KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching))
        }

        // 泛型参数的数量、声明与使用位置。
        "E0107" | "E0207" | "E0243" | "E0401" | "E0747" => {
            Some(KnowledgePoint::Rust(RustKnowledgePoint::Generic))
        }

        // 引用有效期与生命周期标注。
        "E0106" | "E0309" | "E0310" | "E0311" | "E0515" | "E0521" | "E0597" | "E0621" | "E0623"
        | "E0716" => Some(KnowledgePoint::Rust(RustKnowledgePoint::Lifetime)),

        // 不可变绑定重新赋值与借用冲突是不同的学习概念。
        "E0384" => Some(KnowledgePoint::Rust(RustKnowledgePoint::Mutability)),
        "E0499" | "E0500" | "E0501" | "E0502" | "E0503" | "E0505" | "E0506" | "E0510" | "E0524"
        | "E0594" | "E0596" => Some(KnowledgePoint::Rust(RustKnowledgePoint::Borrowing)),

        // 值的移动和从借用/特殊类型中移出。
        "E0381" | "E0382" | "E0507" | "E0508" | "E0509" => {
            Some(KnowledgePoint::Rust(RustKnowledgePoint::Ownership))
        }

        // 常见的语法形态或仅在特定工具链可用的语言能力。
        "E0554" | "E0584" | "E0753" | "E0762" | "E0765" | "E0767" | "E0768" | "E0769" => {
            Some(KnowledgePoint::Rust(RustKnowledgePoint::Syntax))
        }
        _ => None,
    }
}

// ============================================================
// 分类
// ============================================================

/// 对单条编译诊断分类，生成 [`Diagnostic`]；按诊断来源语言分派。
pub fn classify_compile_diagnostic(diag: &CompilerDiagnostic) -> Diagnostic {
    match diag.language {
        crate::language::Language::Rust => classify_rust_diagnostic(diag),
        crate::language::Language::C => classify_c_diagnostic(diag),
        crate::language::Language::Cpp => classify_cpp_diagnostic(diag),
        crate::language::Language::Python => classify_python_diagnostic(diag),
    }
}

/// 检查消息中是否包含完整英文单词（避免 `"new"` 命中 `"newline"`、`"map"` 命中 `"bitmap"`）。
fn has_word(message: &str, word: &str) -> bool {
    message
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|token| token == word)
}

/// C 诊断的消息关键词映射；未知消息保持空列表，避免伪造高置信度标签。
fn c_message_knowledge_points(message: &str) -> Vec<CKnowledgePoint> {
    use CKnowledgePoint as P;
    let mut points = Vec::new();
    let has = |pat: &str| message.contains(pat);
    if has("dereferenc")
        || has("pointer")
        || has("incompatible pointer")
        || (has("unary") && has("*"))
    {
        points.push(P::Pointers);
    }
    if has("expected") || has("expected declaration") || has("before") || has("token") {
        points.push(P::Syntax);
    }
    if has("undeclared") || has("not declared") || has("redeclared") || has("scope") {
        points.push(P::Declarations);
    }
    if has("incompatible type")
        || has("conflicting types")
        || has("integer conversion")
        || has("implicit conversion")
        || has("makes pointer")
    {
        points.push(P::Types);
    }
    if has("array") || has("subscript") {
        points.push(P::Arrays);
    }
    if has("character constant") || has("string") {
        points.push(P::Strings);
    }
    if has_word(message, "malloc")
        || has_word(message, "free")
        || has("memory")
        || has("segmentation")
    {
        points.push(P::MemoryManagement);
    }
    if has("implicit declaration") || has("too few arguments") || has("too many arguments") {
        points.push(P::Functions);
    }
    if has("undefined reference")
        || has("undefined symbol")
        || has("multiple definition")
        || has("cannot find -l")
    {
        points.push(P::Linkage);
    }
    if has("#include") || has("preprocess") || has("macro") || has("no such file or directory") {
        points.push(P::Preprocessor);
    }
    if has("printf") || has("scanf") || has("format") {
        points.push(P::InputOutput);
    }
    points
}

/// C++ 诊断的消息关键词映射；未知消息保持空列表，避免伪造高置信度标签。
fn cpp_message_knowledge_points(message: &str) -> Vec<CppKnowledgePoint> {
    use CppKnowledgePoint as P;
    let mut points = Vec::new();
    let has = |pat: &str| message.contains(pat);
    let is_linker = has("undefined reference")
        || has("undefined symbol")
        || has("multiple definition")
        || has("cannot find -l");
    if is_linker {
        points.push(P::Linkage);
    }
    if has("template") || has("substitution") || has("no match") {
        points.push(P::Templates);
    }
    if has("std::")
        || has_word(message, "vector")
        || has("std::map")
        || has("unordered_map")
        || (has("std::string") && !has("character"))
    {
        points.push(P::Stl);
    }
    if has_word(message, "class")
        || has_word(message, "virtual")
        || has_word(message, "override")
        || has("constructor")
    {
        points.push(P::Oop);
    }
    if has("dereferenc") || has("pointer") || has_word(message, "nullptr") {
        points.push(P::Pointers);
    }
    if !is_linker && (has_word(message, "reference") || has("cannot bind") || has("lvalue")) {
        points.push(P::References);
    }
    if has_word(message, "new")
        || has_word(message, "delete")
        || has_word(message, "malloc")
        || has_word(message, "free")
        || has("memory")
        || has("unique_ptr")
        || has("shared_ptr")
    {
        points.push(P::MemoryManagement);
    }
    if has("exception") || has_word(message, "catch") || has_word(message, "throw") {
        points.push(P::Exceptions);
    }
    if has_word(message, "const") || has("discards qualifiers") {
        points.push(P::ConstCorrectness);
    }
    if has("expected") || has("before") || has("token") {
        points.push(P::Syntax);
    }
    if has("undeclared") || has("not declared") || has("scope") || has("namespace") {
        points.push(P::Declarations);
    }
    if has("incompatible") || has("no known conversion") || has("invalid conversion") {
        points.push(P::Types);
    }
    points
}

/// Python 诊断的消息关键词映射（输入已统一转为小写）。
fn python_message_knowledge_points(message: &str) -> Vec<PythonKnowledgePoint> {
    use PythonKnowledgePoint as P;
    let mut points = Vec::new();
    if message.starts_with("indentationerror") || message.starts_with("taberror") {
        points.push(P::Indentation);
    } else if message.starts_with("syntaxerror") {
        points.push(P::Syntax);
    }
    if message.contains("nameerror")
        || message.contains("unboundlocalerror")
        || message.contains("not defined")
    {
        points.push(P::Declarations);
    }
    if message.contains("typeerror") || message.contains("attributeerror") {
        points.push(P::Types);
    }
    if message.contains("indexerror")
        || message.contains("keyerror")
        || has_word(message, "list")
        || has_word(message, "dict")
    {
        points.push(P::DataStructures);
    }
    if message.contains("zerodivisionerror")
        || message.contains("valueerror")
        || message.contains("recursionerror")
        || message.contains("runtimeerror")
        || message.contains("exception")
    {
        points.push(P::Exceptions);
    }
    if message.contains("importerror") || message.contains("modulenotfound") {
        points.push(P::Modules);
    }
    if message.contains("generator")
        || message.contains("iterator")
        || message.contains("stopiteration")
    {
        points.push(P::Iterators);
    }
    points
}

fn classify_native_diagnostic<P, F>(diag: &CompilerDiagnostic, map: F) -> Diagnostic
where
    P: Copy + Into<KnowledgePoint>,
    F: Fn(&str) -> Vec<P>,
{
    let combined = if diag.notes.is_empty() {
        diag.message.to_lowercase()
    } else {
        format!("{} {}", diag.message, diag.notes.join(" ")).to_lowercase()
    };
    let knowledge_points: Vec<KnowledgePoint> =
        map(&combined).into_iter().map(Into::into).collect();
    let confidence = if knowledge_points.is_empty() {
        0.4
    } else {
        0.75
    };
    Diagnostic {
        category: ErrorCategory::CompileError,
        knowledge_points,
        confidence,
    }
}

fn classify_c_diagnostic(diag: &CompilerDiagnostic) -> Diagnostic {
    classify_native_diagnostic(diag, c_message_knowledge_points)
}

fn classify_cpp_diagnostic(diag: &CompilerDiagnostic) -> Diagnostic {
    classify_native_diagnostic(diag, cpp_message_knowledge_points)
}

fn classify_python_diagnostic(diag: &CompilerDiagnostic) -> Diagnostic {
    classify_native_diagnostic(diag, python_message_knowledge_points)
}

/// 对一条 rustc 编译诊断分类，生成 [`Diagnostic`]。
///
/// 分类规则：
/// - 来自 rustc 的诊断（无论 error / warning）均为 [`ErrorCategory::CompileError`]
/// - 通过 [`code_to_knowledge_point`] 映射知识点；未映射则为空
/// - 置信度（confidence）启发式：
///   - 有错误码且已映射知识点：高置信度（如 0.95，编译器是权威）
///   - 有错误码但未映射：中置信度（如 0.5，需 LLM 补充）
///   - 无错误码：低置信度（如 0.3，需 LLM 判断）
fn classify_rust_diagnostic(diag: &CompilerDiagnostic) -> Diagnostic {
    let category = ErrorCategory::CompileError;
    let mut knowledge_points: Vec<KnowledgePoint> = Vec::new();
    let mut confidence: f32 = 0.95;
    match diag.code.as_ref() {
        Some(code) => match code_to_knowledge_point(code) {
            Some(knowledge_point) => {
                knowledge_points.push(knowledge_point);
            }
            None => {
                confidence = 0.5;
            }
        },
        None => {
            confidence = 0.3;
        }
    }
    let message = diag.message.to_lowercase();
    if knowledge_points.is_empty()
        && let Some(point) = message_to_primary_knowledge_point(&message)
    {
        knowledge_points.push(point);
        confidence = 0.75;
    }
    let related_text = std::iter::once(diag.message.as_str())
        .chain(diag.spans.iter().filter_map(|span| span.label.as_deref()))
        .chain(diag.children.iter().map(|child| child.message.as_str()))
        .chain(
            diag.children
                .iter()
                .flat_map(|child| child.spans.iter())
                .filter_map(|span| span.label.as_deref()),
        )
        .chain(diag.notes.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    for point in message_to_related_knowledge_points(&related_text) {
        if !knowledge_points.contains(&point) {
            knowledge_points.push(point);
        }
    }
    Diagnostic {
        category,
        knowledge_points,
        confidence,
    }
}

fn message_to_primary_knowledge_point(message: &str) -> Option<KnowledgePoint> {
    if message.contains("mismatched types") || message.contains("type annotations needed") {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::TypeSystem))
    } else if message.contains("unclosed delimiter")
        || message.contains("mismatched closing delimiter")
        || message.contains("unexpected token")
        || message.contains("expected one of")
        || message.contains("expected expression")
        || message.contains("expected item")
    {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Syntax))
    } else if message.contains("cannot find") || message.contains("unresolved import") {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::NameResolution))
    } else if message.contains("borrow") {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Borrowing))
    } else if message.contains("moved value") || message.contains("use of moved") {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Ownership))
    } else if message.contains("lifetime") || message.contains("may not live long enough") {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::Lifetime))
    } else if message.contains("non-exhaustive patterns") {
        Some(KnowledgePoint::Rust(RustKnowledgePoint::PatternMatching))
    } else {
        None
    }
}

fn message_to_related_knowledge_points(message: &str) -> Vec<KnowledgePoint> {
    let mut points = Vec::new();
    if message.contains("option<") || message.contains("option`") {
        points.push(KnowledgePoint::Rust(RustKnowledgePoint::Option));
    }
    if message.contains("result<") || message.contains("result`") {
        points.push(KnowledgePoint::Rust(RustKnowledgePoint::Result));
    }
    if message.contains("is not an iterator")
        || [
            "`iter`",
            "`iter_mut`",
            "`into_iter`",
            "`map`",
            "`filter`",
            "`collect`",
        ]
        .iter()
        .any(|method| message.contains(method))
    {
        points.push(KnowledgePoint::Rust(RustKnowledgePoint::Iterator));
    }
    points
}

/// 对多条编译诊断批量分类。
///
/// 仅处理 [`crate::analysis::error_parser::Severity::Error`] 级别的诊断
/// （warning 通常不构成诊断目标），返回对应的 [`Diagnostic`] 列表。
pub fn classify_compile_diagnostics(diags: &[CompilerDiagnostic]) -> Vec<Diagnostic> {
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    for diag in diags.iter() {
        if diag.severity == crate::analysis::error_parser::Severity::Warning {
            continue;
        }
        diagnostics.push(classify_compile_diagnostic(diag));
    }
    diagnostics
}

/// 根据测试失败结果分类，生成 [`Diagnostic`]。
///
/// 测试失败通常属于 [`ErrorCategory::LogicError`]。
/// 但具体知识点（如 Iterator / AlgorithmLogic）无法从输出确定性判断，
/// 需 LLM 后续补充，因此 knowledge_points 留空、confidence 较低。
///
/// 这是为第 7 步分层提示预留的接口。
pub fn classify_test_failure(name: &str, actual: &str, expected: &str) -> Diagnostic {
    let _ = (name, actual, expected);
    Diagnostic {
        category: ErrorCategory::LogicError,
        knowledge_points: vec![],
        confidence: 0.3,
    }
}

/// 编译通过后发现的问题统一归为逻辑错误；按语言归属映射运行异常知识点，
/// 杜绝 Rust 知识点泄露到 C/C++/Python 诊断。
pub fn classify_test_result_for_language(result: &TestResult, language: Language) -> Diagnostic {
    let Some(error) = result.runtime_error.as_deref() else {
        return classify_test_failure(&result.name, &result.actual_output, &result.expected_output);
    };
    let points: Vec<KnowledgePoint> = match language {
        Language::Rust => vec![KnowledgePoint::Rust(RustKnowledgePoint::ErrorHandling)],
        Language::C => {
            let mut list = Vec::new();
            if let Some(rt) = crate::analysis::native_parser::parse_native_runtime_error(error) {
                match rt.kind.as_str() {
                    "index-out-of-bounds" => {
                        list.push(KnowledgePoint::C(CKnowledgePoint::Arrays));
                        list.push(KnowledgePoint::C(CKnowledgePoint::MemoryManagement));
                    }
                    "null-pointer-dereference"
                    | "heap-buffer-overflow"
                    | "stack-buffer-overflow"
                    | "heap-use-after-free"
                    | "SEGV" => {
                        list.push(KnowledgePoint::C(CKnowledgePoint::Pointers));
                        list.push(KnowledgePoint::C(CKnowledgePoint::MemoryManagement));
                    }
                    "signed-integer-overflow" | "division-by-zero" | "invalid-shift" => {
                        list.push(KnowledgePoint::C(CKnowledgePoint::Types));
                        list.push(KnowledgePoint::C(CKnowledgePoint::AlgorithmLogic));
                    }
                    _ => list.push(KnowledgePoint::C(CKnowledgePoint::MemoryManagement)),
                }
            } else {
                let lower = error.to_ascii_lowercase();
                if lower.contains("segmentation")
                    || lower.contains("sigsegv")
                    || lower.contains("null")
                {
                    list.push(KnowledgePoint::C(CKnowledgePoint::Pointers));
                    list.push(KnowledgePoint::C(CKnowledgePoint::MemoryManagement));
                } else if lower.contains("buffer") || lower.contains("bounds") {
                    list.push(KnowledgePoint::C(CKnowledgePoint::Arrays));
                } else {
                    list.push(KnowledgePoint::C(CKnowledgePoint::MemoryManagement));
                }
            }
            list
        }
        Language::Cpp => {
            if let Some(rt) = crate::analysis::native_parser::parse_native_runtime_error(error) {
                match rt.kind.as_str() {
                    "index-out-of-bounds" => vec![
                        KnowledgePoint::Cpp(CppKnowledgePoint::Stl),
                        KnowledgePoint::Cpp(CppKnowledgePoint::MemoryManagement),
                    ],
                    "null-pointer-dereference"
                    | "heap-buffer-overflow"
                    | "stack-buffer-overflow"
                    | "heap-use-after-free"
                    | "SEGV" => vec![
                        KnowledgePoint::Cpp(CppKnowledgePoint::MemoryManagement),
                        KnowledgePoint::Cpp(CppKnowledgePoint::Pointers),
                    ],
                    "signed-integer-overflow" | "division-by-zero" | "invalid-shift" => vec![
                        KnowledgePoint::Cpp(CppKnowledgePoint::Types),
                        KnowledgePoint::Cpp(CppKnowledgePoint::AlgorithmLogic),
                    ],
                    _ => vec![KnowledgePoint::Cpp(CppKnowledgePoint::MemoryManagement)],
                }
            } else {
                let lower = error.to_ascii_lowercase();
                if lower.contains("segmentation")
                    || lower.contains("sigsegv")
                    || lower.contains("heap")
                {
                    vec![
                        KnowledgePoint::Cpp(CppKnowledgePoint::MemoryManagement),
                        KnowledgePoint::Cpp(CppKnowledgePoint::Pointers),
                    ]
                } else {
                    vec![KnowledgePoint::Cpp(CppKnowledgePoint::Exceptions)]
                }
            }
        }
        Language::Python => {
            let mut list: Vec<KnowledgePoint> = if let Some(runtime) =
                crate::analysis::python_parser::parse_python_runtime_traceback(error)
            {
                let combined =
                    format!("{}: {}", runtime.exception_type, runtime.message).to_ascii_lowercase();
                python_message_knowledge_points(&combined)
                    .into_iter()
                    .map(Into::into)
                    .collect()
            } else {
                python_message_knowledge_points(&error.to_ascii_lowercase())
                    .into_iter()
                    .map(Into::into)
                    .collect()
            };
            if list.is_empty() {
                list.push(KnowledgePoint::Python(PythonKnowledgePoint::Exceptions));
            }
            list
        }
    };
    Diagnostic {
        category: ErrorCategory::LogicError,
        knowledge_points: points,
        confidence: 0.9,
    }
}

/// 兼容旧调用：按 Rust 语义对测试结果分类。
pub fn classify_test_result(result: &TestResult) -> Diagnostic {
    classify_test_result_for_language(result, Language::Rust)
}
