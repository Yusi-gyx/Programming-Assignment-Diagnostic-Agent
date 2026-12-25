//! 分层提示生成
//!
//! 职责（开发计划第 7 步）：
//! - 根据诊断结果与用户选择的 [`HintLevel`] 生成对应级别的提示
//! - 提供提示级别控制（升级 / 数值转换）
//!
//! 设计原则（AGENTS.md）：
//! - 提示级别控制是确定性逻辑，由 Rust 完成
//! - Level 1-2（类别 / 位置）完全由程序从诊断数据中提取
//! - Level 3-4 先由程序给出确定性基础提示，配置模型后在上层进行教学增强
//! - Level 5（参考方案）在上层配置模型后由 LLM 生成；未配置时给出配置指引
//!
//! # 提示级别（DESIGN.md §3.3）
//!
//! | 级别 | 名称     | 数据来源            |
//! |------|----------|---------------------|
//! | 1    | Category | 错误类别            |
//! | 2    | Location | 错误位置            |
//! | 3    | Concept  | 相关知识点          |
//! | 4    | Direction| 修改方向            |
//! | 5    | Solution | 参考方案            |

use crate::analysis::error_parser::{CompilerDiagnostic, SourceLocation};
use crate::models::{
    Diagnostic, ErrorCategory, HintLevel, KnowledgePoint, RustKnowledgePoint, TestResult,
};

// ============================================================
// 提示级别控制（已实现，供上层调用）
// ============================================================

/// 升级到下一级提示。
///
/// `Solution` 已是最高级，返回 `None`。
///
/// 对应交互命令 `\next`（DESIGN.md §5.4）。
pub fn next_hint_level(level: HintLevel) -> Option<HintLevel> {
    match level {
        HintLevel::Category => Some(HintLevel::Location),
        HintLevel::Location => Some(HintLevel::Concept),
        HintLevel::Concept => Some(HintLevel::Direction),
        HintLevel::Direction => Some(HintLevel::Solution),
        HintLevel::Solution => None,
    }
}

/// 将 [`HintLevel`] 转为数值 1-5（对应 `--hint <level>` 参数）。
pub fn hint_level_as_number(level: HintLevel) -> u8 {
    match level {
        HintLevel::Category => 1,
        HintLevel::Location => 2,
        HintLevel::Concept => 3,
        HintLevel::Direction => 4,
        HintLevel::Solution => 5,
    }
}

/// 将数值 1-5 转为 [`HintLevel`]，越界返回 `None`。
pub fn hint_level_from_number(n: u8) -> Option<HintLevel> {
    match n {
        1 => Some(HintLevel::Category),
        2 => Some(HintLevel::Location),
        3 => Some(HintLevel::Concept),
        4 => Some(HintLevel::Direction),
        5 => Some(HintLevel::Solution),
        _ => None,
    }
}

// ============================================================
// 提示内容
// ============================================================

/// 一条分层提示
#[derive(Debug, Clone)]
pub struct Hint {
    /// 该提示对应的级别
    pub level: HintLevel,
    /// 提示文本
    pub content: String,
}

impl Hint {
    pub fn new(level: HintLevel, content: impl Into<String>) -> Self {
        Self {
            level,
            content: content.into(),
        }
    }
}

/// 将错误类别转为中文描述（供 Level 1 使用）。
pub fn error_category_text(category: ErrorCategory) -> &'static str {
    match category {
        ErrorCategory::CompileError => "编译错误",
        ErrorCategory::LogicError => "逻辑错误",
    }
}

/// 将知识点转为中文描述（供 Level 3 使用）。
pub fn knowledge_point_text(point: &KnowledgePoint) -> &'static str {
    match point {
        KnowledgePoint::Rust(point) => rust_knowledge_point_text(*point),
        KnowledgePoint::C(point) => c_knowledge_point_text(*point),
        KnowledgePoint::Cpp(point) => cpp_knowledge_point_text(*point),
        KnowledgePoint::Python(point) => python_knowledge_point_text(*point),
    }
}

pub fn rust_knowledge_point_text(point: RustKnowledgePoint) -> &'static str {
    match point {
        RustKnowledgePoint::TypeSystem => "类型系统 / TypeSystem",
        RustKnowledgePoint::Mutability => "变量绑定与可变性 / Mutability",
        RustKnowledgePoint::Syntax => "语法 / Syntax",
        RustKnowledgePoint::NameResolution => "名称解析与模块 / NameResolution",
        RustKnowledgePoint::Ownership => "所有权 / Move",
        RustKnowledgePoint::Borrowing => "借用 / Borrow",
        RustKnowledgePoint::Lifetime => "生命周期 / Lifetime",
        RustKnowledgePoint::Trait => "Trait",
        RustKnowledgePoint::Generic => "泛型 / Generic",
        RustKnowledgePoint::Iterator => "迭代器 / Iterator",
        RustKnowledgePoint::Option => "Option",
        RustKnowledgePoint::Result => "Result",
        RustKnowledgePoint::PatternMatching => "模式匹配",
        RustKnowledgePoint::Collection => "集合 / Collection",
        RustKnowledgePoint::ErrorHandling => "错误处理",
        RustKnowledgePoint::AlgorithmLogic => "算法逻辑",
    }
}

pub fn c_knowledge_point_text(point: crate::models::CKnowledgePoint) -> &'static str {
    use crate::models::CKnowledgePoint as P;
    match point {
        P::Syntax => "语法 / Syntax",
        P::Types => "类型 / Types",
        P::Declarations => "声明与作用域 / Declarations",
        P::Pointers => "指针 / Pointers",
        P::MemoryManagement => "内存管理 / MemoryManagement",
        P::Arrays => "数组 / Arrays",
        P::Strings => "字符串 / Strings",
        P::Functions => "函数 / Functions",
        P::Preprocessor => "预处理 / Preprocessor",
        P::InputOutput => "输入输出 / IO",
        P::Linkage => "链接 / Linkage",
        P::AlgorithmLogic => "算法逻辑",
    }
}

pub fn cpp_knowledge_point_text(point: crate::models::CppKnowledgePoint) -> &'static str {
    use crate::models::CppKnowledgePoint as P;
    match point {
        P::Syntax => "语法 / Syntax",
        P::Types => "类型 / Types",
        P::Declarations => "声明与作用域 / Declarations",
        P::Templates => "模板 / Templates",
        P::Oop => "面向对象 / OOP",
        P::Pointers => "指针 / Pointers",
        P::References => "引用 / References",
        P::MemoryManagement => "内存管理 / MemoryManagement",
        P::Stl => "标准库 / STL",
        P::Exceptions => "异常 / Exceptions",
        P::ConstCorrectness => "常量正确性 / ConstCorrectness",
        P::Linkage => "链接 / Linkage",
        P::AlgorithmLogic => "算法逻辑",
    }
}

pub fn python_knowledge_point_text(point: crate::models::PythonKnowledgePoint) -> &'static str {
    use crate::models::PythonKnowledgePoint as P;
    match point {
        P::Syntax => "语法 / Syntax",
        P::Indentation => "缩进 / Indentation",
        P::Types => "类型 / Types",
        P::Declarations => "名称与作用域 / Declarations",
        P::DataStructures => "数据结构 / DataStructures",
        P::Functions => "函数 / Functions",
        P::Exceptions => "异常 / Exceptions",
        P::Classes => "类与对象 / Classes",
        P::Modules => "模块 / Modules",
        P::Iterators => "迭代器与生成器 / Iterators",
        P::AlgorithmLogic => "算法逻辑",
    }
}

/// 将位置格式化为 `file:line:col` 字符串（供 Level 2 使用）。
pub fn format_location(loc: &SourceLocation) -> String {
    format!("{}:{}:{}", loc.file, loc.line, loc.column)
}

// ============================================================
// 编译错误提示
// ============================================================

/// 为编译诊断生成指定级别的提示。
///
/// 各级别内容来源：
/// - **Category (1)**：来自 `classified.category`（如「这是一个编译错误」）
/// - **Location (2)**：来自 `diag.location`（如「位置：file:line:col」）
/// - **Concept (3)**：来自 `classified.knowledge_points`（如「知识点：所有权 / Move」）
/// - **Direction (4)**：来自 [`code_to_direction`] 基于错误码的通用方向
/// - **Solution (5)**：先返回模型配置指引，上层配置模型时替换为实际生成内容
pub fn generate_compile_hint(
    diag: &CompilerDiagnostic,
    classified: &Diagnostic,
    level: HintLevel,
) -> Hint {
    match &level {
        HintLevel::Category => Hint::new(
            level,
            format!("这是一个{}", error_category_text(classified.category)),
        ),
        HintLevel::Location => match &diag.location {
            Some(loc) => Hint::new(level, format!("位置：{}", format_location(loc))),
            None => Hint::new(level, "位置信息缺失".to_string()),
        },
        HintLevel::Concept => {
            if classified.knowledge_points.is_empty() {
                Hint::new(level, "知识点待分析（无明确映射）".to_string())
            } else {
                let kps: Vec<_> = classified
                    .knowledge_points
                    .iter()
                    .map(|k| knowledge_point_text(k))
                    .collect();
                Hint::new(level, format!("知识点：{}", kps.join("、")))
            }
        }
        HintLevel::Direction => match diagnostic_direction(diag) {
            Some(dir) => Hint::new(level, format!("修改方向：{dir}")),
            None => Hint::new(level, "修改方向待分析".to_string()),
        },
        HintLevel::Solution => Hint::new(level, "参考方案待生成。"),
    }
}

/// 按诊断语言分派修改方向；Rust 用错误码表，其他语言用消息关键词表。
pub fn diagnostic_direction(diag: &CompilerDiagnostic) -> Option<String> {
    match diag.language {
        crate::language::Language::Rust => diag
            .code
            .as_deref()
            .and_then(code_to_direction)
            .map(str::to_owned),
        crate::language::Language::C => c_message_direction(&diag.message.to_lowercase()),
        crate::language::Language::Cpp => cpp_message_direction(&diag.message.to_lowercase()),
        crate::language::Language::Python => python_message_direction(&diag.message.to_lowercase()),
    }
}

fn c_message_direction(message: &str) -> Option<String> {
    if message.contains("expected ';'") {
        return Some("检查上一条语句是否缺少分号".into());
    }
    if message.contains("undeclared") || message.contains("not declared") {
        return Some("检查变量或函数名的拼写、声明位置与作用域".into());
    }
    if message.contains("incompatible pointer") {
        return Some("核对指针指向的类型，必要时使用显式类型转换".into());
    }
    if message.contains("dereferenc") {
        return Some("确认指针已正确初始化后再解引用".into());
    }
    if message.contains("conflicting types") || message.contains("incompatible type") {
        return Some("核对函数或变量的声明与实际使用的类型是否一致".into());
    }
    if message.contains("undefined reference") || message.contains("undefined symbol") {
        return Some("检查被调用函数是否已定义、是否漏写实现或链接目标".into());
    }
    if message.contains("implicit declaration") {
        return Some("先声明或引入函数原型，再使用该函数".into());
    }
    if message.contains("format") && (message.contains("printf") || message.contains("scanf")) {
        return Some("检查格式字符串与实际参数的类型和数量是否匹配".into());
    }
    None
}

fn cpp_message_direction(message: &str) -> Option<String> {
    if message.contains("template") || message.contains("substitution") {
        return Some("检查模板参数是否满足要求，以及实例化时传入的具体类型".into());
    }
    if message.contains("no match") {
        return Some("核对函数或重载的参数类型，必要时进行显式转换".into());
    }
    if message.contains("std::") || message.contains("vector") || message.contains("map") {
        return Some("检查标准库容器的头文件包含与元素类型".into());
    }
    if message.contains("cannot bind") || message.contains("lvalue") {
        return Some("区分左值与右值；不能把临时值绑定到非 const 引用".into());
    }
    if message.contains("namespace") || message.contains("not declared") {
        return Some("检查命名空间限定、头文件包含和标识符拼写".into());
    }
    c_message_direction(message)
}

fn python_message_direction(message: &str) -> Option<String> {
    if message.starts_with("indentationerror")
        || message.starts_with("taberror")
        || message.contains("expected an indented block")
    {
        return Some("统一使用相同数量和类型的缩进（建议 4 个空格）".into());
    }
    if message.contains("never closed") || message.contains("invalid syntax") {
        return Some("检查括号、引号是否闭合，以及该行附近的语句结构".into());
    }
    if message.contains("f-string") {
        return Some("检查 f-string 的引号与表达式写法".into());
    }
    None
}

// ============================================================
// 测试失败提示
// ============================================================

/// 为测试失败生成指定级别的提示。
///
/// 各级别内容来源：
/// - **Category (1)**：「这是一个逻辑错误（测试未通过）」
/// - **Location (2)**：失败的测试用例名称
/// - **Concept (3)**：知识点无法从输出确定性判断，提示「待分析」
/// - **Direction (4)**：描述输入 / 期望 / 实际的对照
/// - **Solution (5)**：先返回模型配置指引，上层配置模型时替换为实际生成内容
pub fn generate_test_hint(name: &str, actual: &str, expected: &str, level: HintLevel) -> Hint {
    generate_test_hint_with_points(name, actual, expected, level, &[])
}

pub fn generate_test_hint_with_points(
    name: &str,
    actual: &str,
    expected: &str,
    level: HintLevel,
    points: &[KnowledgePoint],
) -> Hint {
    match &level {
        HintLevel::Category => Hint::new(level, "这是一个逻辑错误（测试未通过）".to_string()),
        HintLevel::Location => Hint::new(level, format!("失败的测试用例： {}", name)),
        HintLevel::Concept => {
            if points.is_empty() {
                Hint::new(level, "知识点待分析")
            } else {
                Hint::new(
                    level,
                    format!(
                        "知识点：{}",
                        points
                            .iter()
                            .map(|point| knowledge_point_text(point))
                            .collect::<Vec<_>>()
                            .join("、")
                    ),
                )
            }
        }
        HintLevel::Direction => Hint::new(
            level,
            format!(
                "输入对应期望输出为「{}」，但实际输出为「{}」",
                expected.trim(),
                actual.trim()
            ),
        ),
        HintLevel::Solution => Hint::new(level, "参考方案待生成。"),
    }
}

/// 使用完整执行结果生成提示。顶层类别保持为逻辑错误，同时通过执行
/// 证据明确指出 panic/异常退出，避免丢失更具体的原因。
pub fn generate_test_result_hint(
    result: &TestResult,
    classified: &Diagnostic,
    level: HintLevel,
) -> Hint {
    match level {
        HintLevel::Category => Hint::new(
            level,
            if result.runtime_error.is_some() {
                "这是一个逻辑错误（程序未正常退出）"
            } else {
                "这是一个逻辑错误（测试未通过）"
            },
        ),
        HintLevel::Location => Hint::new(level, format!("失败的测试用例：{}", result.name)),
        HintLevel::Concept => {
            if classified.knowledge_points.is_empty() {
                Hint::new(level, "知识点待分析")
            } else {
                Hint::new(
                    level,
                    format!(
                        "知识点：{}",
                        classified
                            .knowledge_points
                            .iter()
                            .map(|point| knowledge_point_text(point))
                            .collect::<Vec<_>>()
                            .join("、")
                    ),
                )
            }
        }
        HintLevel::Direction => {
            if let Some(error) = &result.runtime_error {
                Hint::new(
                    level,
                    format!(
                        "程序未正常退出；先根据运行错误定位 panic 或异常路径：{}",
                        error.trim()
                    ),
                )
            } else {
                Hint::new(
                    level,
                    format!(
                        "输入对应期望输出为「{}」，但实际输出为「{}」",
                        result.expected_output.trim(),
                        result.actual_output.trim()
                    ),
                )
            }
        }
        HintLevel::Solution => Hint::new(level, "参考方案待生成。"),
    }
}

// ============================================================
// 错误码 → 修改方向
// ============================================================

/// 将 rustc 错误码映射到通用修改方向。
///
/// 这是 Level 4 提示的数据来源，属于确定性逻辑。
/// 返回 `None` 表示无通用方向，需 LLM 分析。
///
/// # 已知方向（参考示例）
///
/// | 错误码 | 修改方向 |
/// |--------|----------|
/// | E0382 | 在移动值之前克隆，或重新设计所有权结构 |
/// | E0499 | 确保同一时间只有一个可变借用 |
/// | E0502 | 避免同时存在可变与不可变借用 |
/// | E0106 | 为引用参数添加生命周期标注 |
/// | E0597 | 检查被引用数据的生命周期是否足够长 |
/// | E0277 | 为类型实现所需 trait 或调整 trait bound |
pub fn code_to_direction(code: &str) -> Option<&'static str> {
    match code {
        "E0057" | "E0061" | "E0618" | "E0631" => {
            Some("核对函数或闭包是否可调用，以及参数的数量和类型")
        }
        "E0063" => Some("构造结构体或枚举变体时补齐所有必需字段"),
        "E0308" | "E0070" | "E0071" => {
            Some("核对表达式的期望类型与实际类型，并在数据产生处统一类型")
        }
        "E0282" | "E0284" | "E0283" => Some("补充必要的类型标注或泛型参数，消除类型推断歧义"),
        "E0054" => Some("数值类型不能直接用 as 转为 bool；先明确判断条件，再得到布尔值"),
        "E0605" | "E0606" => Some("使用该类型支持的显式转换方式，避免无效的 as 转换"),
        "E0368" | "E0369" | "E0600" | "E0608" | "E0614" | "E0271" => {
            Some("检查运算对象是否实现所需能力，并核对两侧或关联类型的约束")
        }
        "E0609" | "E0610" | "E0615" => Some("核对值的类型、字段或方法名称以及调用写法"),
        "E0252" | "E0255" | "E0405" | "E0412" | "E0422" | "E0423" | "E0424" | "E0425" | "E0428"
        | "E0573" | "E0574" | "E0575" | "E0601" | "E0659" => {
            Some("检查名称拼写、重复定义、定义位置和当前作用域中的导入")
        }
        "E0364" | "E0365" | "E0432" | "E0433" | "E0583" | "E0603" | "E0761" => {
            Some("检查模块路径、mod 声明、use 导入以及条目的可见性")
        }
        "E0034" | "E0038" | "E0046" | "E0049" | "E0050" | "E0053" | "E0117" | "E0119" | "E0185"
        | "E0186" | "E0191" | "E0195" | "E0201" | "E0220" | "E0221" | "E0222" | "E0223"
        | "E0224" | "E0225" | "E0275" | "E0276" | "E0277" | "E0326" | "E0404" | "E0407"
        | "E0437" | "E0599" | "E0790" => {
            Some("检查 Trait 实现、约束和方法可用条件是否完整且无冲突")
        }
        "E0004" | "E0005" | "E0023" | "E0025" | "E0026" | "E0027" | "E0164" | "E0408" | "E0409"
        | "E0530" | "E0531" | "E0532" | "E0533" => {
            Some("核对模式形状和绑定方式，并确保分支覆盖所有可能值")
        }
        "E0107" | "E0207" | "E0243" | "E0401" | "E0747" => {
            Some("核对泛型参数数量、种类、声明位置和实际约束")
        }
        "E0309" | "E0310" | "E0311" | "E0515" | "E0521" | "E0621" | "E0623" | "E0716" => {
            Some("核对引用来源与使用范围，调整生命周期标注或延长所有者作用域")
        }
        "E0384" => Some("检查需要再次赋值的变量绑定是否声明为可变，并区分重新赋值与遮蔽"),
        "E0506" | "E0594" | "E0596" => Some("检查绑定的可变性，并在赋值前结束冲突的借用"),
        "E0500" | "E0501" | "E0503" | "E0505" | "E0510" | "E0524" => {
            Some("调整闭包、使用或所有权转移的时机，使现有借用先结束")
        }
        "E0381" | "E0382" => Some("确保值初始化后再使用，并避免在移动后继续使用它"),
        "E0507" | "E0508" | "E0509" => {
            Some("不要从借用、数组切片或 Drop 类型中直接移出值；可改为借用或显式克隆")
        }
        "E0499" => Some("确保同一时间只有一个可变借用"),
        "E0502" => Some("避免同时存在可变与不可变借用"),
        "E0106" => Some("为引用参数添加生命周期标注"),
        "E0597" => Some("检查被引用数据的生命周期是否足够长"),
        "E0554" => Some("移除稳定版不支持的 feature 属性，或改用稳定语言能力"),
        "E0584" | "E0753" | "E0762" | "E0765" | "E0767" | "E0768" | "E0769" => {
            Some("检查报错位置附近的注释、字符串、字符、标签或数字字面量语法")
        }
        _ => None,
    }
}

/// 为 Level 3（知识点）生成确定性的「想一想」自检问题，不依赖模型。
pub fn self_check_question_for(
    language: crate::language::Language,
    code: Option<&str>,
    points: &[KnowledgePoint],
) -> Option<&'static str> {
    use crate::models::{
        CKnowledgePoint as C, CppKnowledgePoint as Cpp, PythonKnowledgePoint as Py,
        RustKnowledgePoint as R,
    };

    if let Some(code) = code {
        match code {
            "E0382" | "E0507" | "E0508" | "E0509" => {
                return Some("哪一步把这个值的所有权交给了新的所有者？后续是否只需要借用它？");
            }
            "E0499" | "E0502" | "E0506" | "E0503" | "E0505" => {
                return Some("这一行之前是否还有尚未结束的可变或不可变借用？能否缩短它的作用域？");
            }
            "E0384" | "E0594" | "E0596" => {
                return Some("这个变量或引用需要修改值吗？它声明时是否带有 mut？");
            }
            "E0106" | "E0597" | "E0515" => {
                return Some("这个引用指向的数据在引用结束之前还活着吗？");
            }
            "E0308" => {
                return Some("表达式实际产出的是什么类型？期望类型又是从哪里推出来的？");
            }
            "E0277" | "E0599" => {
                return Some("当前类型是否实现了这个操作或方法要求的 Trait？");
            }
            "E0004" => {
                return Some("有哪些枚举变体或边界取值还没有被 match 分支覆盖到？");
            }
            _ => {}
        }
    }

    if let Some(first) = points.first() {
        return Some(match first {
            KnowledgePoint::Rust(R::Ownership) => {
                "哪一步把这个值交给了新的所有者？如果只想读取，能不能传引用？"
            }
            KnowledgePoint::Rust(R::Borrowing) => {
                "此刻是否存在同时读写同一份数据的借用？哪一个借用可以更早结束？"
            }
            KnowledgePoint::Rust(R::Lifetime) => {
                "返回或保存的引用指向谁？它的所有者会不会提前离开作用域？"
            }
            KnowledgePoint::Rust(R::TypeSystem) => {
                "等号两侧或函数实参与形参的类型分别是什么？哪里发生了隐式期待？"
            }
            KnowledgePoint::Rust(R::Mutability) => {
                "这个绑定为什么被禁止修改？需要加 mut，还是应该创建新绑定？"
            }
            KnowledgePoint::Rust(R::PatternMatching | R::Option | R::Result) => {
                "当值为 None、Err 或其他变体时，程序应该怎么处理？"
            }
            KnowledgePoint::Rust(R::Iterator | R::Collection) => {
                "这次遍历需要消费集合元素，还是只需要借用元素引用？"
            }
            KnowledgePoint::Rust(R::Trait | R::Generic) => {
                "泛型或变量上调用的操作，需要哪些 Trait 约束才能成立？"
            }
            KnowledgePoint::Rust(R::NameResolution) => {
                "这个名称是在当前作用域定义的，还是需要正确的 use 路径或模块可见性？"
            }
            KnowledgePoint::Rust(R::Syntax) => {
                "这一行和前一行之间，括号、分号或语句结构是否完整闭合？"
            }
            KnowledgePoint::Rust(R::ErrorHandling) => {
                "遇到错误结果时，应该向上传播、安全回退，还是避免直接 unwrap？"
            }
            KnowledgePoint::Rust(R::AlgorithmLogic) => {
                "如果给程序输入空数据、最小值或边界值，哪一步的判断会偏离题意？"
            }
            KnowledgePoint::C(C::Pointers) => {
                "解引用或传递这个指针前，它指向的类型和有效内存区域确定吗？"
            }
            KnowledgePoint::C(C::MemoryManagement) => {
                "这块内存是什么时候分配的？有没有越界、悬空或重复释放的风险？"
            }
            KnowledgePoint::C(C::Strings | C::Arrays) => {
                "数组下标有没有越界？字符串末尾是否保留了 '\\0' 终止符空间？"
            }
            KnowledgePoint::C(C::Declarations | C::Functions | C::Linkage) => {
                "调用前是否声明了正确的函数原型，且定义和声明签名完全一致？"
            }
            KnowledgePoint::C(C::Types | C::InputOutput) => {
                "变量类型与 printf/scanf 的格式说明符（以及取地址 &）一一对应吗？"
            }
            KnowledgePoint::C(C::Syntax | C::Preprocessor) => {
                "上一行末尾的分号、大括号以及头文件包含是否完整？"
            }
            KnowledgePoint::C(C::AlgorithmLogic) => {
                "手工带入一个最小边界输入，循环条件和累加初值是否都正确？"
            }
            KnowledgePoint::Cpp(Cpp::Templates) => {
                "实例化这个模板时传入的具体类型，是否满足模板内部调用的所有操作？"
            }
            KnowledgePoint::Cpp(Cpp::References | Cpp::ConstCorrectness) => {
                "这里绑定的是临时值还是常量对象？参数或成员函数是否缺少 const？"
            }
            KnowledgePoint::Cpp(Cpp::Pointers | Cpp::MemoryManagement) => {
                "这个指针或动态对象的所有权归谁？是否存在空指针或悬垂引用？"
            }
            KnowledgePoint::Cpp(Cpp::Stl) => {
                "是否包含了对应标准库头文件、加上 std::，并核对容器迭代器和元素类型？"
            }
            KnowledgePoint::Cpp(Cpp::Oop | Cpp::Exceptions) => {
                "类成员的访问权限、构造方式或异常捕获路径是否符合设计？"
            }
            KnowledgePoint::Cpp(Cpp::Syntax | Cpp::Types | Cpp::Declarations | Cpp::Linkage) => {
                "命名空间、符号声明顺序与函数重载参数类型是否完全匹配？"
            }
            KnowledgePoint::Cpp(Cpp::AlgorithmLogic) => {
                "拿一个极小用例手推一遍，边界条件或容器下标在哪里偏离了预期？"
            }
            KnowledgePoint::Python(Py::Indentation) => {
                "这一行逻辑上属于哪一个代码块？缩进空格数是否与同级语句完全一致？"
            }
            KnowledgePoint::Python(Py::Syntax) => {
                "语句末尾是否漏掉冒号，或者括号、引号在上一行没有正确闭合？"
            }
            KnowledgePoint::Python(Py::Types) => {
                "参与运算的变量此时真的是你以为的类型（如 int 而不是 str）吗？"
            }
            KnowledgePoint::Python(Py::Declarations) => {
                "这个变量在读取之前是否保证在每条分支里都已赋值？"
            }
            KnowledgePoint::Python(Py::DataStructures | Py::Iterators) => {
                "访问列表下标、字典键或遍历集合时，元素是否存在且未被中途修改？"
            }
            KnowledgePoint::Python(Py::Functions | Py::Classes | Py::Modules) => {
                "函数参数、默认值（尤其是可变默认参数）或模块导入名是否写对？"
            }
            KnowledgePoint::Python(Py::Exceptions) => {
                "抛出异常的那一行收到了什么输入？应该如何提前检查或处理该边界？"
            }
            KnowledgePoint::Python(Py::AlgorithmLogic) => {
                "试着用最简单的边界输入（空列表、0、单元素）在纸上推一遍变量变化。"
            }
        });
    }

    match language {
        crate::language::Language::Rust => Some("先确认这一行涉及哪些变量的类型和所有权状态。"),
        crate::language::Language::C => Some("先核对报错行附近的声明、类型和指针边界。"),
        crate::language::Language::Cpp => Some("先核对报错行附近的类型、引用与头文件/命名空间。"),
        crate::language::Language::Python => Some("先核对报错行的缩进、变量类型与边界输入。"),
    }
}
