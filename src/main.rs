//! PADA CLI 入口（遵循 AGENTS.md：保持 `main.rs` 精简，核心逻辑位于库模块）。

use std::io::IsTerminal;

fn main() {
    if let Err(error) = pada::cli::run_cli() {
        let colored = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        if colored {
            eprintln!("\x1b[31;1m错误:\x1b[0m {error}");
        } else {
            eprintln!("错误: {error}");
        }
        std::process::exit(1);
    }
}
