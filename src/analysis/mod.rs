//! 错误分析模块
//!
//! - error_parser: 解析 rustc JSON / 文本诊断
//! - native_parser: 解析 GCC/Clang 文本诊断
//! - python_parser: 解析 Python SyntaxError / IndentationError
//! - classifier: 错误分类与按语言知识点映射
//! - hint: 分层提示生成
//! - diff: 跨轮稳定差异

pub mod classifier;
pub mod diff;
pub mod error_parser;
pub mod hint;
pub mod native_parser;
pub mod python_parser;
pub mod trace;
