//! 核心数据结构
//!
//! 对应 DESIGN.md §8.4。这些类型贯穿整个诊断流程，
//! 是各模块之间交换信息的基础。
//!
//! 本模块只定义数据形状，不含业务逻辑。
//! 业务逻辑（知识点映射、提示生成等）在后续步骤实现。

use crate::language::Language;
use serde::{Deserialize, Serialize};

// ============================================================
// 题目与提交
// ============================================================

/// 编程作业题目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assignment {
    /// 题目标题
    pub title: String,
    /// 题目描述（Markdown）
    pub description: String,
}

/// 学生提交
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Submission {
    /// 源代码内容
    pub source_code: String,
    /// 关联的测试结果
    pub test_results: Vec<TestResult>,
}

// ============================================================
// 测试结果
// ============================================================

/// 单个测试用例的执行结果
///
/// 在 DESIGN.md §8.4 基础上增加 `expected_output`，
/// 以支持 §4.1 中「期望输出 / 实际输出」对照展示。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    /// 用例名称
    pub name: String,
    /// 是否通过
    pub passed: bool,
    /// 实际输出
    pub actual_output: String,
    /// 期望输出（用于诊断展示）
    pub expected_output: String,
    /// 程序未正常退出或运行器失败时的错误信息。
    #[serde(default)]
    pub runtime_error: Option<String>,
}

// ============================================================
// 诊断结果
// ============================================================

/// 诊断结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    /// 错误类别
    pub category: ErrorCategory,
    /// 关联的 Rust 知识点
    pub knowledge_points: Vec<KnowledgePoint>,
    /// 置信度 [0, 1]
    pub confidence: f32,
}

/// 主要错误类别
///
/// 面向初学者只区分代码能否通过编译：编译阶段的问题归为
/// `CompileError`，编译通过后由测试或运行发现的问题统一归为
/// `LogicError`。运行异常、边界条件和算法实现问题仍可在诊断证据和
/// 知识点中细分，但不再成为独立的顶层错误类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCategory {
    /// 编译错误（语法 / 类型 / 所有权等）
    CompileError,
    /// 逻辑错误（输出不符合预期、panic、边界条件等）
    ///
    /// aliases 用于兼容加载旧版本保存的会话；重新保存时统一写为
    /// `LogicError`。
    #[serde(
        alias = "RuntimeError",
        alias = "BoundaryCondition",
        alias = "AlgorithmError"
    )]
    LogicError,
}

/// Rust 知识点（历史枚举值保持同名序列化，旧学习画像可直接加载）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RustKnowledgePoint {
    TypeSystem,
    Mutability,
    Syntax,
    NameResolution,
    Ownership,
    Borrowing,
    Lifetime,
    Trait,
    Generic,
    Iterator,
    Option,
    Result,
    PatternMatching,
    Collection,
    ErrorHandling,
    AlgorithmLogic,
}

/// C 知识点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CKnowledgePoint {
    Syntax,
    Types,
    Declarations,
    Pointers,
    MemoryManagement,
    Arrays,
    Strings,
    Functions,
    Preprocessor,
    InputOutput,
    Linkage,
    AlgorithmLogic,
}

/// C++ 知识点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CppKnowledgePoint {
    Syntax,
    Types,
    Declarations,
    Templates,
    Oop,
    Pointers,
    References,
    MemoryManagement,
    Stl,
    Exceptions,
    ConstCorrectness,
    Linkage,
    AlgorithmLogic,
}

/// Python 知识点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PythonKnowledgePoint {
    Syntax,
    Indentation,
    Types,
    Declarations,
    DataStructures,
    Functions,
    Exceptions,
    Classes,
    Modules,
    Iterators,
    AlgorithmLogic,
}

impl RustKnowledgePoint {
    /// 历史序列化标签（与旧版 `KnowledgePoint` 变体名一致）。
    pub fn label(&self) -> &'static str {
        match self {
            Self::TypeSystem => "TypeSystem",
            Self::Mutability => "Mutability",
            Self::Syntax => "Syntax",
            Self::NameResolution => "NameResolution",
            Self::Ownership => "Ownership",
            Self::Borrowing => "Borrowing",
            Self::Lifetime => "Lifetime",
            Self::Trait => "Trait",
            Self::Generic => "Generic",
            Self::Iterator => "Iterator",
            Self::Option => "Option",
            Self::Result => "Result",
            Self::PatternMatching => "PatternMatching",
            Self::Collection => "Collection",
            Self::ErrorHandling => "ErrorHandling",
            Self::AlgorithmLogic => "AlgorithmLogic",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Some(match label {
            "TypeSystem" => Self::TypeSystem,
            "Mutability" => Self::Mutability,
            "Syntax" => Self::Syntax,
            "NameResolution" => Self::NameResolution,
            "Ownership" => Self::Ownership,
            "Borrowing" => Self::Borrowing,
            "Lifetime" => Self::Lifetime,
            "Trait" => Self::Trait,
            "Generic" => Self::Generic,
            "Iterator" => Self::Iterator,
            "Option" => Self::Option,
            "Result" => Self::Result,
            "PatternMatching" => Self::PatternMatching,
            "Collection" => Self::Collection,
            "ErrorHandling" => Self::ErrorHandling,
            "AlgorithmLogic" => Self::AlgorithmLogic,
            _ => return None,
        })
    }
}

/// 带语言命名空间的知识点。
///
/// Rust 变体序列化为历史同名标签（如 `"Ownership"`），
/// 其他语言带前缀（如 `"C:Pointers"`、`"Cpp:Templates"`、`"Python:Indentation"`），
/// 保证旧会话、旧报告与旧学习画像可以继续加载。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnowledgePoint {
    Rust(RustKnowledgePoint),
    C(CKnowledgePoint),
    Cpp(CppKnowledgePoint),
    Python(PythonKnowledgePoint),
}

impl From<RustKnowledgePoint> for KnowledgePoint {
    fn from(point: RustKnowledgePoint) -> Self {
        Self::Rust(point)
    }
}

impl From<CKnowledgePoint> for KnowledgePoint {
    fn from(point: CKnowledgePoint) -> Self {
        Self::C(point)
    }
}

impl From<CppKnowledgePoint> for KnowledgePoint {
    fn from(point: CppKnowledgePoint) -> Self {
        Self::Cpp(point)
    }
}

impl From<PythonKnowledgePoint> for KnowledgePoint {
    fn from(point: PythonKnowledgePoint) -> Self {
        Self::Python(point)
    }
}

impl KnowledgePoint {
    /// 归属语言。
    pub fn language(&self) -> Language {
        match self {
            Self::Rust(_) => Language::Rust,
            Self::C(_) => Language::C,
            Self::Cpp(_) => Language::Cpp,
            Self::Python(_) => Language::Python,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Rust(point) => point.label().to_owned(),
            Self::C(point) => format!("C:{point:?}"),
            Self::Cpp(point) => format!("Cpp:{point:?}"),
            Self::Python(point) => format!("Python:{point:?}"),
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        if let Some(point) = RustKnowledgePoint::from_label(label) {
            return Some(Self::Rust(point));
        }
        let (prefix, rest) = label.split_once(':')?;
        match prefix.to_ascii_lowercase().as_str() {
            "c" => Some(Self::C(serde_plain_enum(rest)?)),
            "cpp" | "c++" => Some(Self::Cpp(serde_plain_enum(rest)?)),
            "python" => Some(Self::Python(serde_plain_enum(rest)?)),
            _ => None,
        }
    }
}

// 辅助：用 serde 自己的枚举命名规则反查变体名（Debug 命名与序列化一致）。
fn serde_plain_enum<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// 供模型使用的知识点标签清单（按语言命名空间）。
///
/// Rust 使用历史英文标签（兼容既有模型输出校验）；其他语言使用
/// 带前缀的标签（如 `C:Pointers`），解析时强制校验语言归属。
pub fn knowledge_point_model_labels(language: Language) -> Vec<&'static str> {
    const RUST: &[&str] = &[
        "TypeSystem",
        "Mutability",
        "Syntax",
        "NameResolution",
        "Ownership",
        "Borrowing",
        "Lifetime",
        "Trait",
        "Generic",
        "Iterator",
        "Option",
        "Result",
        "PatternMatching",
        "Collection",
        "ErrorHandling",
        "AlgorithmLogic",
    ];
    const C: &[&str] = &[
        "C:Syntax",
        "C:Types",
        "C:Declarations",
        "C:Pointers",
        "C:MemoryManagement",
        "C:Arrays",
        "C:Strings",
        "C:Functions",
        "C:Preprocessor",
        "C:InputOutput",
        "C:Linkage",
        "C:AlgorithmLogic",
    ];
    const CPP: &[&str] = &[
        "Cpp:Syntax",
        "Cpp:Types",
        "Cpp:Declarations",
        "Cpp:Templates",
        "Cpp:Oop",
        "Cpp:Pointers",
        "Cpp:References",
        "Cpp:MemoryManagement",
        "Cpp:Stl",
        "Cpp:Exceptions",
        "Cpp:ConstCorrectness",
        "Cpp:Linkage",
        "Cpp:AlgorithmLogic",
    ];
    const PYTHON: &[&str] = &[
        "Python:Syntax",
        "Python:Indentation",
        "Python:Types",
        "Python:Declarations",
        "Python:DataStructures",
        "Python:Functions",
        "Python:Exceptions",
        "Python:Classes",
        "Python:Modules",
        "Python:Iterators",
        "Python:AlgorithmLogic",
    ];
    match language {
        Language::Rust => RUST.to_vec(),
        Language::C => C.to_vec(),
        Language::Cpp => CPP.to_vec(),
        Language::Python => PYTHON.to_vec(),
    }
}

impl Serialize for KnowledgePoint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.label())
    }
}

impl<'de> Deserialize<'de> for KnowledgePoint {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let label = String::deserialize(deserializer)?;
        Self::from_label(&label)
            .ok_or_else(|| serde::de::Error::custom(format!("未知知识点标签: {label}")))
    }
}

/// 分层提示级别（由低到高）
///
/// 对应 DESIGN.md §3.3。默认从低级别开始，
/// 用户逐步请求更详细的提示，直至参考方案。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HintLevel {
    /// 1. 错误类别
    Category,
    /// 2. 错误位置
    Location,
    /// 3. 相关知识点
    Concept,
    /// 4. 修改方向
    Direction,
    /// 5. 参考方案
    Solution,
}
