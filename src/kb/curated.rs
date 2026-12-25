//! Rust 知识点到官方章节的策划映射。
//!
//! 每条映射都指向真实存在的官方页面（已逐一验证 HTTP 200），并附带
//! mdBook `print.html` 对应的 anchor，便于直接命中本地已同步的真实分块。
//! 检索第 2 层：知识点 → 策划章节，作为错误码精确映射的补充。

use crate::models::{KnowledgePoint, RustKnowledgePoint};

/// 一条策划映射。
pub struct CuratedEntry {
    pub point: RustKnowledgePoint,
    pub url: &'static str,
    pub anchor: Option<&'static str>,
    pub section: &'static str,
    pub reason: &'static str,
}

/// 全部策划映射（AlgorithmLogic 无稳定对应章节，不提供）。
pub fn curated_entries() -> Vec<CuratedEntry> {
    use RustKnowledgePoint::*;
    vec![
        CuratedEntry {
            point: Ownership,
            url: "https://doc.rust-lang.org/stable/book/ch04-01-what-is-ownership.html",
            anchor: Some("what-is-ownership"),
            section: "什么是所有权",
            reason: "与当前诊断的知识点「所有权 / Move」直接相关",
        },
        CuratedEntry {
            point: Borrowing,
            url: "https://doc.rust-lang.org/stable/book/ch04-02-references-and-borrowing.html",
            anchor: Some("references-and-borrowing"),
            section: "引用与借用",
            reason: "与当前诊断的知识点「借用 / Borrow」直接相关",
        },
        CuratedEntry {
            point: Lifetime,
            url: "https://doc.rust-lang.org/stable/book/ch10-03-lifetime-syntax.html",
            anchor: Some("validating-references-with-lifetimes"),
            section: "生命周期语法",
            reason: "与当前诊断的知识点「生命周期 / Lifetime」直接相关",
        },
        CuratedEntry {
            point: TypeSystem,
            url: "https://doc.rust-lang.org/stable/book/ch03-02-data-types.html",
            anchor: Some("data-types"),
            section: "数据类型",
            reason: "与当前诊断的知识点「类型系统 / TypeSystem」直接相关",
        },
        CuratedEntry {
            point: Mutability,
            url: "https://doc.rust-lang.org/stable/book/ch03-01-variables-and-mutability.html",
            anchor: Some("variables-and-mutability"),
            section: "变量与可变性",
            reason: "与当前诊断的知识点「变量绑定与可变性 / Mutability」直接相关",
        },
        CuratedEntry {
            point: Syntax,
            url: "https://doc.rust-lang.org/stable/reference/statements-and-expressions.html",
            anchor: Some("statements-and-expressions"),
            section: "语句与表达式",
            reason: "与当前诊断的知识点「语法 / Syntax」直接相关",
        },
        CuratedEntry {
            point: NameResolution,
            url: "https://doc.rust-lang.org/stable/book/ch07-03-paths-for-referring-to-an-item-in-the-module-tree.html",
            anchor: Some("paths-for-referring-to-an-item-in-the-module-tree"),
            section: "引用模块树中的项的路径",
            reason: "与当前诊断的知识点「名称解析与模块 / NameResolution」直接相关",
        },
        CuratedEntry {
            point: Trait,
            url: "https://doc.rust-lang.org/stable/book/ch10-02-traits.html",
            anchor: Some("traits-defining-shared-behavior"),
            section: "Trait：定义共享行为",
            reason: "与当前诊断的知识点「Trait」直接相关",
        },
        CuratedEntry {
            point: Generic,
            url: "https://doc.rust-lang.org/stable/book/ch10-01-syntax.html",
            anchor: Some("generic-data-types"),
            section: "泛型数据类型",
            reason: "与当前诊断的知识点「泛型 / Generic」直接相关",
        },
        CuratedEntry {
            point: Iterator,
            url: "https://doc.rust-lang.org/stable/book/ch13-02-iterators.html",
            anchor: Some("processing-a-series-of-items-with-iterators"),
            section: "使用迭代器处理一系列条目",
            reason: "与当前诊断的知识点「迭代器 / Iterator」直接相关",
        },
        CuratedEntry {
            point: Option,
            url: "https://doc.rust-lang.org/std/option/",
            anchor: Some("the-option-enum-and-its-advantages-over-null-values"),
            section: "std::option::Option",
            reason: "与当前诊断的知识点「Option」直接相关",
        },
        CuratedEntry {
            point: Result,
            url: "https://doc.rust-lang.org/std/result/",
            anchor: Some("recoverable-errors-with-result"),
            section: "std::result::Result",
            reason: "与当前诊断的知识点「Result」直接相关",
        },
        CuratedEntry {
            point: PatternMatching,
            url: "https://doc.rust-lang.org/stable/book/ch19-00-patterns.html",
            anchor: Some("patterns-and-matching"),
            section: "模式与匹配",
            reason: "与当前诊断的知识点「模式匹配」直接相关",
        },
        CuratedEntry {
            point: Collection,
            url: "https://doc.rust-lang.org/stable/book/ch08-00-common-collections.html",
            anchor: Some("common-collections"),
            section: "常用集合",
            reason: "与当前诊断的知识点「集合 / Collection」直接相关",
        },
        CuratedEntry {
            point: ErrorHandling,
            url: "https://doc.rust-lang.org/stable/book/ch09-00-error-handling.html",
            anchor: Some("error-handling"),
            section: "错误处理",
            reason: "与当前诊断的知识点「错误处理」直接相关",
        },
    ]
}

/// 按统一知识点查找策划映射；只接受 Rust 知识点。
pub fn curated_for(point: &KnowledgePoint) -> Option<CuratedEntry> {
    let KnowledgePoint::Rust(point) = point else {
        return None;
    };
    curated_entries()
        .into_iter()
        .find(|entry| entry.point == *point)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ownership_entry() {
        let entry = curated_for(&KnowledgePoint::Rust(RustKnowledgePoint::Ownership))
            .expect("ownership entry exists");
        assert!(entry.url.contains("ch04-01"));
        assert_eq!(entry.anchor, Some("what-is-ownership"));
        assert!(entry.reason.contains("所有权"));
    }

    #[test]
    fn ignores_non_rust_points() {
        use crate::models::PythonKnowledgePoint;
        assert!(curated_for(&KnowledgePoint::Python(PythonKnowledgePoint::Syntax)).is_none());
    }

    #[test]
    fn algorithm_logic_has_no_entry() {
        assert!(curated_for(&KnowledgePoint::Rust(RustKnowledgePoint::AlgorithmLogic)).is_none());
    }
}
