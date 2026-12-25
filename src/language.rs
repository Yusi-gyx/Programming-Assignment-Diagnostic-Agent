//! 诊断目标语言：强类型语言标识与确定性识别。
//!
//! 语言识别只使用确定性规则（扩展名、清单文件、显式参数），
//! 无法唯一判断时返回 [`PadaError::Config`]，要求用户显式指定，
//! 不做启发式猜测。

use crate::error::{PadaError, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// PADA 支持的诊断语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ValueEnum)]
pub enum Language {
    // 旧会话与旧报告没有语言字段；serde 默认回退为 Rust，
    // 保证历史数据可继续加载。
    #[default]
    Rust,
    C,
    Cpp,
    Python,
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl Language {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Python => "Python",
        }
    }

    /// 供 CLI 参数与查询串使用的规范小写语言名（`rust` / `c` / `cpp` / `python`）。
    pub fn cli_name(&self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Python => "python",
        }
    }

    /// CLI `--language` 参数值。
    pub fn from_cli(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Self::Rust),
            "c" => Some(Self::C),
            "cpp" | "c++" | "cxx" => Some(Self::Cpp),
            "python" | "py" | "python3" => Some(Self::Python),
            _ => None,
        }
    }

    /// 按文件扩展名确定性识别单文件语言。
    ///
    /// 大写 `.C` 按惯例视为 C++；`.h`/`.hpp` 头文件在 C 与 C++ 之间有歧义，
    /// 不做自动判断，需要显式 `--language`。
    pub fn from_extension(extension: &str) -> Option<Self> {
        if extension == "C" {
            return Some(Self::Cpp);
        }
        match extension.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "c" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "cp" | "c++" => Some(Self::Cpp),
            "py" | "pyw" => Some(Self::Python),
            _ => None,
        }
    }

    /// 与单文件扩展名是否一致；用于校验显式指定的语言。
    pub fn matches_extension(&self, extension: &str) -> bool {
        match Self::from_extension(extension) {
            Some(language) => language == *self,
            None => true, // 未知扩展名允许显式指定语言
        }
    }
}

/// 检测单文件路径的语言；未知扩展名时返回 None。
pub fn detect_single_file_language(path: &Path) -> Option<Language> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .and_then(Language::from_extension)
}

/// 解析 `--language auto|rust|c|cpp|python` 参数值。
pub fn resolve_language_arg(value: &str) -> Result<Option<Language>> {
    if value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    Language::from_cli(value).map(Some).ok_or_else(|| {
        PadaError::Config(format!(
            "不支持的语言「{value}」；可用值：auto / rust / c / cpp / python"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_language_from_extension() {
        assert_eq!(
            detect_single_file_language(Path::new("a.rs")),
            Some(Language::Rust)
        );
        assert_eq!(
            detect_single_file_language(Path::new("a.c")),
            Some(Language::C)
        );
        assert_eq!(
            detect_single_file_language(Path::new("a.cpp")),
            Some(Language::Cpp)
        );
        assert_eq!(
            detect_single_file_language(Path::new("a.CC")),
            Some(Language::Cpp)
        );
        assert_eq!(
            detect_single_file_language(Path::new("a.py")),
            Some(Language::Python)
        );
        assert_eq!(detect_single_file_language(Path::new("a.txt")), None);
    }

    #[test]
    fn resolves_language_arg() {
        assert_eq!(resolve_language_arg("auto").unwrap(), None);
        assert_eq!(resolve_language_arg("rust").unwrap(), Some(Language::Rust));
        assert_eq!(resolve_language_arg("C++").unwrap(), Some(Language::Cpp));
        assert!(resolve_language_arg("java").is_err());
    }

    #[test]
    fn defaults_to_rust_for_legacy_data() {
        assert_eq!(Language::default(), Language::Rust);
    }
}
