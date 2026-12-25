//! 多语言知识点到官方文档章节的策划映射（Rust / C / C++ / Python）。
//!
//! 每条映射均带语言归属与真实官方 URL/anchor，严格按语言隔离：
//! 绝不将 Rust 资料映射给 C/C++/Python，反之亦然。
//! 检索第 2 层：知识点 → 官方策划章节，作为错误码/异常精确映射的补充。

use crate::language::Language;
use crate::models::{
    CKnowledgePoint, CppKnowledgePoint, KnowledgePoint, PythonKnowledgePoint, RustKnowledgePoint,
};

/// 一条多语言策划映射。
#[derive(Debug, Clone, Copy)]
pub struct CuratedEntry {
    pub language: Language,
    pub point: KnowledgePoint,
    pub source_id: &'static str,
    pub source_name: &'static str,
    pub license: &'static str,
    pub url: &'static str,
    pub anchor: Option<&'static str>,
    pub section: &'static str,
    pub reason: &'static str,
}

/// 全部四语言策划映射（各语言的 `AlgorithmLogic` 无稳定单一文档章节，不提供）。
pub fn curated_entries() -> Vec<CuratedEntry> {
    use CKnowledgePoint as C;
    use CppKnowledgePoint as Cpp;
    use PythonKnowledgePoint as Py;
    use RustKnowledgePoint as R;

    const RUST_SRC: &str = "rust-official";
    const RUST_NAME: &str = "The Rust Programming Language";
    const RUST_LIC: &str = "MIT OR Apache-2.0";

    const PY_SRC: &str = "python-official";
    const PY_NAME: &str = "Python 3 官方文档";
    const PY_LIC: &str = "PSF-2.0 / 0BSD";

    const C_SRC: &str = "c-official";
    const C_NAME: &str = "GNU C Manual";
    const C_LIC: &str = "GFDL-1.3-or-later";

    const CPP_SRC: &str = "cpp-official";
    const CPP_NAME: &str = "C++ Core Guidelines";
    const CPP_LIC: &str = "MIT";

    vec![
        // ==================== Rust ====================
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Ownership),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch04-01-what-is-ownership.html",
            anchor: Some("what-is-ownership"),
            section: "什么是所有权",
            reason: "与当前诊断的知识点「所有权 / Move」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Borrowing),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch04-02-references-and-borrowing.html",
            anchor: Some("references-and-borrowing"),
            section: "引用与借用",
            reason: "与当前诊断的知识点「借用 / Borrow」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Lifetime),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch10-03-lifetime-syntax.html",
            anchor: Some("validating-references-with-lifetimes"),
            section: "生命周期语法",
            reason: "与当前诊断的知识点「生命周期 / Lifetime」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::TypeSystem),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch03-02-data-types.html",
            anchor: Some("data-types"),
            section: "数据类型",
            reason: "与当前诊断的知识点「类型系统 / TypeSystem」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Mutability),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch03-01-variables-and-mutability.html",
            anchor: Some("variables-and-mutability"),
            section: "变量与可变性",
            reason: "与当前诊断的知识点「变量绑定与可变性 / Mutability」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Syntax),
            source_id: RUST_SRC,
            source_name: "The Rust Reference",
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/reference/statements-and-expressions.html",
            anchor: Some("statements-and-expressions"),
            section: "语句与表达式",
            reason: "与当前诊断的知识点「语法 / Syntax」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::NameResolution),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch07-03-paths-for-referring-to-an-item-in-the-module-tree.html",
            anchor: Some("paths-for-referring-to-an-item-in-the-module-tree"),
            section: "引用模块树中的项的路径",
            reason: "与当前诊断的知识点「名称解析与模块 / NameResolution」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Trait),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch10-02-traits.html",
            anchor: Some("traits-defining-shared-behavior"),
            section: "Trait：定义共享行为",
            reason: "与当前诊断的知识点「Trait」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Generic),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch10-01-syntax.html",
            anchor: Some("generic-data-types"),
            section: "泛型数据类型",
            reason: "与当前诊断的知识点「泛型 / Generic」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Iterator),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch13-02-iterators.html",
            anchor: Some("processing-a-series-of-items-with-iterators"),
            section: "使用迭代器处理一系列条目",
            reason: "与当前诊断的知识点「迭代器 / Iterator」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Option),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/std/option/",
            anchor: Some("the-option-enum-and-its-advantages-over-null-values"),
            section: "std::option::Option",
            reason: "与当前诊断的知识点「Option」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Result),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/std/result/",
            anchor: Some("recoverable-errors-with-result"),
            section: "std::result::Result",
            reason: "与当前诊断的知识点「Result」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::PatternMatching),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch19-00-patterns.html",
            anchor: Some("patterns-and-matching"),
            section: "模式与匹配",
            reason: "与当前诊断的知识点「模式匹配」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::Collection),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch08-00-common-collections.html",
            anchor: Some("common-collections"),
            section: "常用集合",
            reason: "与当前诊断的知识点「集合 / Collection」直接相关",
        },
        CuratedEntry {
            language: Language::Rust,
            point: KnowledgePoint::Rust(R::ErrorHandling),
            source_id: RUST_SRC,
            source_name: RUST_NAME,
            license: RUST_LIC,
            url: "https://doc.rust-lang.org/stable/book/ch09-00-error-handling.html",
            anchor: Some("error-handling"),
            section: "错误处理",
            reason: "与当前诊断的知识点「错误处理」直接相关",
        },
        // ==================== Python ====================
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Syntax),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/errors.html",
            anchor: Some("syntax-errors"),
            section: "Syntax Errors",
            reason: "与当前诊断的知识点「Python 语法 / Syntax」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Indentation),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/introduction.html",
            anchor: Some("first-steps-towards-programming"),
            section: "Indentation and Code Blocks",
            reason: "与当前诊断的知识点「Python 缩进 / Indentation」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Types),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/introduction.html",
            anchor: Some("using-python-as-a-calculator"),
            section: "Numbers, Text, and Types",
            reason: "与当前诊断的知识点「Python 类型 / Types」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Declarations),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/classes.html",
            anchor: Some("python-scopes-and-namespaces"),
            section: "Python Scopes and Namespaces",
            reason: "与当前诊断的知识点「Python 名称与作用域 / Declarations」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::DataStructures),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/datastructures.html",
            anchor: Some("data-structures"),
            section: "Data Structures (Lists, Dicts, Sets)",
            reason: "与当前诊断的知识点「Python 数据结构 / DataStructures」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Functions),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/controlflow.html",
            anchor: Some("defining-functions"),
            section: "Defining Functions and Default Arguments",
            reason: "与当前诊断的知识点「Python 函数 / Functions」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Exceptions),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/errors.html",
            anchor: Some("handling-exceptions"),
            section: "Handling Exceptions",
            reason: "与当前诊断的知识点「Python 异常 / Exceptions」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Classes),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/classes.html",
            anchor: Some("a-first-look-at-classes"),
            section: "A First Look at Classes",
            reason: "与当前诊断的知识点「Python 类与对象 / Classes」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Modules),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/modules.html",
            anchor: Some("modules"),
            section: "Modules and Imports",
            reason: "与当前诊断的知识点「Python 模块 / Modules」直接相关",
        },
        CuratedEntry {
            language: Language::Python,
            point: KnowledgePoint::Python(Py::Iterators),
            source_id: PY_SRC,
            source_name: PY_NAME,
            license: PY_LIC,
            url: "https://docs.python.org/3/tutorial/classes.html",
            anchor: Some("iterators"),
            section: "Iterators and Generators",
            reason: "与当前诊断的知识点「Python 迭代器与生成器 / Iterators」直接相关",
        },
        // ==================== C ====================
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Syntax),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Statements"),
            section: "Statements",
            reason: "与当前诊断的知识点「C 语法 / Syntax」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Types),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Primitive-Types"),
            section: "Primitive Types",
            reason: "与当前诊断的知识点「C 类型 / Types」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Declarations),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Declaring-Variables"),
            section: "Declaring Variables",
            reason: "与当前诊断的知识点「C 声明与作用域 / Declarations」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Pointers),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Pointers"),
            section: "Pointers",
            reason: "与当前诊断的知识点「C 指针 / Pointers」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::MemoryManagement),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Storage-Class-Specifiers"),
            section: "Storage and Memory Lifetime",
            reason: "与当前诊断的知识点「C 内存管理 / MemoryManagement」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Arrays),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Arrays"),
            section: "Arrays",
            reason: "与当前诊断的知识点「C 数组 / Arrays」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Strings),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("String-Constants"),
            section: "String Constants",
            reason: "与当前诊断的知识点「C 字符串 / Strings」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Functions),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Functions"),
            section: "Functions",
            reason: "与当前诊断的知识点「C 函数 / Functions」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Preprocessor),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Preprocessing-Directives"),
            section: "Preprocessing Directives",
            reason: "与当前诊断的知识点「C 预处理 / Preprocessor」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::InputOutput),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Library-Functions"),
            section: "Standard Library and IO",
            reason: "与当前诊断的知识点「C 输入输出 / IO」直接相关",
        },
        CuratedEntry {
            language: Language::C,
            point: KnowledgePoint::C(C::Linkage),
            source_id: C_SRC,
            source_name: C_NAME,
            license: C_LIC,
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
            anchor: Some("Program-Structure-and-Functions"),
            section: "Program Structure and Functions",
            reason: "与当前诊断的知识点「C 链接 / Linkage」直接相关",
        },
        // ==================== C++ ====================
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Syntax),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-expressions"),
            section: "ES: Expressions and Statements",
            reason: "与当前诊断的知识点「C++ 语法 / Syntax」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Types),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-expressions"),
            section: "ES: Type Safety and Conversions",
            reason: "与当前诊断的知识点「C++ 类型 / Types」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Declarations),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-source"),
            section: "SF: Source Files and Namespaces",
            reason: "与当前诊断的知识点「C++ 声明与作用域 / Declarations」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Templates),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-templates"),
            section: "T: Templates and Generic Programming",
            reason: "与当前诊断的知识点「C++ 模板 / Templates」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Oop),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-class"),
            section: "C: Classes and Class Hierarchies",
            reason: "与当前诊断的知识点「C++ 面向对象 / OOP」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Pointers),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-resource"),
            section: "R: Resource Management and Pointers",
            reason: "与当前诊断的知识点「C++ 指针 / Pointers」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::References),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-functions"),
            section: "F: Functions and Parameter Passing",
            reason: "与当前诊断的知识点「C++ 引用 / References」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::MemoryManagement),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-resource"),
            section: "R: Resource Management (RAII)",
            reason: "与当前诊断的知识点「C++ 内存管理 / MemoryManagement」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Stl),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-stdlib"),
            section: "SL: The Standard Library",
            reason: "与当前诊断的知识点「C++ 标准库 / STL」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Exceptions),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-errors"),
            section: "E: Error Handling",
            reason: "与当前诊断的知识点「C++ 异常 / Exceptions」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::ConstCorrectness),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-const"),
            section: "Con: Constants and Immutability",
            reason: "与当前诊断的知识点「C++ 常量正确性 / ConstCorrectness」直接相关",
        },
        CuratedEntry {
            language: Language::Cpp,
            point: KnowledgePoint::Cpp(Cpp::Linkage),
            source_id: CPP_SRC,
            source_name: CPP_NAME,
            license: CPP_LIC,
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
            anchor: Some("S-source"),
            section: "SF: Declarations and Linkage",
            reason: "与当前诊断的知识点「C++ 链接 / Linkage」直接相关",
        },
    ]
}

/// 按统一知识点查找严格同语言的官方策划映射。
pub fn curated_for(point: &KnowledgePoint) -> Option<CuratedEntry> {
    let lang = point.language();
    curated_entries()
        .into_iter()
        .find(|entry| entry.language == lang && entry.point == *point)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ownership_entry() {
        let entry = curated_for(&KnowledgePoint::Rust(RustKnowledgePoint::Ownership))
            .expect("ownership entry exists");
        assert_eq!(entry.language, Language::Rust);
        assert!(entry.url.contains("ch04-01"));
        assert_eq!(entry.anchor, Some("what-is-ownership"));
        assert!(entry.reason.contains("所有权"));
    }

    #[test]
    fn maps_c_cpp_and_python_points_with_strict_language_isolation() {
        let py = curated_for(&KnowledgePoint::Python(PythonKnowledgePoint::Exceptions))
            .expect("python exceptions entry exists");
        assert_eq!(py.language, Language::Python);
        assert!(py.url.contains("docs.python.org"));

        let c = curated_for(&KnowledgePoint::C(CKnowledgePoint::Pointers))
            .expect("c pointers entry exists");
        assert_eq!(c.language, Language::C);
        assert!(c.url.contains("gnu.org"));

        let cpp = curated_for(&KnowledgePoint::Cpp(CppKnowledgePoint::Templates))
            .expect("cpp templates entry exists");
        assert_eq!(cpp.language, Language::Cpp);
        assert!(cpp.url.contains("CppCoreGuidelines"));
    }

    #[test]
    fn algorithm_logic_has_no_entry_for_any_language() {
        assert!(curated_for(&KnowledgePoint::Rust(RustKnowledgePoint::AlgorithmLogic)).is_none());
        assert!(curated_for(&KnowledgePoint::C(CKnowledgePoint::AlgorithmLogic)).is_none());
        assert!(curated_for(&KnowledgePoint::Cpp(CppKnowledgePoint::AlgorithmLogic)).is_none());
        assert!(
            curated_for(&KnowledgePoint::Python(
                PythonKnowledgePoint::AlgorithmLogic
            ))
            .is_none()
        );
    }
}
