//! 环境诊断（`pada doctor` 与 Web `GET /api/doctor` 共享）。

use crate::config::model::Config;
use crate::kb::KbStore;
use crate::language::Language;
use crate::storage::DataStore;
use crate::tools::{native, python};
use serde::Serialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorStatus {
    Ok,
    Warning,
    Missing,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: DoctorStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
    pub any_language_ready: bool,
    pub data_dir: String,
}

impl DoctorReport {
    pub fn to_text(&self) -> String {
        let mut out = String::from("PADA 环境检查（按语言检查对应工具链）\n\n");
        for check in &self.checks {
            let icon = match check.status {
                DoctorStatus::Ok => "✓",
                DoctorStatus::Warning => "!",
                DoctorStatus::Missing => "✗",
            };
            out.push_str(&format!("{icon} {:<10} {}\n", check.name, check.detail));
        }
        out.push_str(&format!("\n数据目录：{}\n", self.data_dir));
        if !self.any_language_ready {
            out.push_str(
                "未检测到任何可用语言工具链；请至少安装 Rust、Clang/GCC 或 Python 3 之一。\n",
            );
        }
        out
    }
}

fn command_version_first_line(command: &Path) -> String {
    let mut cmd = Command::new(command);
    cmd.arg("--version");
    crate::tools::process::hide_console_window(&mut cmd);
    cmd.output()
        .map(|output| {
            let text = String::from_utf8_lossy(&output.stdout);
            let line = text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default();
            if line.is_empty() {
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or_default()
                    .to_owned()
            } else {
                line.to_owned()
            }
        })
        .unwrap_or_default()
}

pub fn run_doctor_checks(store: &DataStore) -> DoctorReport {
    let mut checks = Vec::new();
    let mut any_language_ready = false;

    for tool in ["rustc", "cargo"] {
        let mut cmd = Command::new(tool);
        cmd.arg("--version");
        crate::tools::process::hide_console_window(&mut cmd);
        match cmd.output() {
            Ok(output) if output.status.success() => {
                let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                checks.push(DoctorCheck {
                    name: tool.into(),
                    status: DoctorStatus::Ok,
                    detail: version,
                });
                any_language_ready = true;
            }
            _ => checks.push(DoctorCheck {
                name: tool.into(),
                status: DoctorStatus::Missing,
                detail: "未找到或无法运行（Rust 诊断需要 rustc/cargo）".into(),
            }),
        }
    }

    if let Some(cc) = native::detect_native_compiler(Language::C) {
        checks.push(DoctorCheck {
            name: "cc".into(),
            status: DoctorStatus::Ok,
            detail: format!(
                "{}（{}，C 诊断）",
                command_version_first_line(&cc),
                cc.display()
            ),
        });
        any_language_ready = true;
    } else {
        checks.push(DoctorCheck {
            name: "cc".into(),
            status: DoctorStatus::Missing,
            detail: "未找到 Clang/GCC（C 诊断需要其一）".into(),
        });
    }

    if let Some(cxx) = native::detect_native_compiler(Language::Cpp) {
        checks.push(DoctorCheck {
            name: "cxx".into(),
            status: DoctorStatus::Ok,
            detail: format!(
                "{}（{}，C++ 诊断）",
                command_version_first_line(&cxx),
                cxx.display()
            ),
        });
        any_language_ready = true;
    } else {
        checks.push(DoctorCheck {
            name: "cxx".into(),
            status: DoctorStatus::Missing,
            detail: "未找到 Clang++/G++（C++ 诊断需要其一）".into(),
        });
    }

    if native::detect_cmake() {
        checks.push(DoctorCheck {
            name: "cmake".into(),
            status: DoctorStatus::Ok,
            detail: format!(
                "{}（CMake 项目诊断）",
                command_version_first_line(Path::new("cmake"))
            ),
        });
    } else {
        checks.push(DoctorCheck {
            name: "cmake".into(),
            status: DoctorStatus::Warning,
            detail: "CMake 不可用；C/C++ 多文件项目诊断需要它".into(),
        });
    }

    if let Some(py) = python::detect_python_interpreter() {
        checks.push(DoctorCheck {
            name: "python3".into(),
            status: DoctorStatus::Ok,
            detail: format!("{}（Python 诊断）", command_version_first_line(&py)),
        });
        any_language_ready = true;
        let mut pytest_cmd = Command::new(&py);
        pytest_cmd.args(["-m", "pytest", "--version"]);
        crate::tools::process::hide_console_window(&mut pytest_cmd);
        let pytest_ok = pytest_cmd.output().is_ok_and(|out| out.status.success());
        if pytest_ok {
            checks.push(DoctorCheck {
                name: "pytest".into(),
                status: DoctorStatus::Ok,
                detail: "可用（支持 Python 项目 --native-tests）".into(),
            });
        } else {
            checks.push(DoctorCheck {
                name: "pytest".into(),
                status: DoctorStatus::Warning,
                detail: "未安装；仅影响 Python --native-tests，不影响基础语法与外部用例诊断".into(),
            });
        }
    } else {
        checks.push(DoctorCheck {
            name: "python3".into(),
            status: DoctorStatus::Missing,
            detail: "未找到 Python 3（Python 诊断需要它）".into(),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let mut bwrap_cmd = Command::new("bwrap");
        bwrap_cmd.arg("--version");
        match bwrap_cmd.output() {
            Ok(output) if output.status.success() => checks.push(DoctorCheck {
                name: "sandbox".into(),
                status: DoctorStatus::Ok,
                detail: format!(
                    "{}（bubblewrap 沙箱可用）",
                    String::from_utf8_lossy(&output.stdout).trim()
                ),
            }),
            _ => checks.push(DoctorCheck {
                name: "sandbox".into(),
                status: DoctorStatus::Warning,
                detail: "未检测到 bubblewrap (bwrap)；auto 模式下将回退为 rlimit + 超时保护".into(),
            }),
        }
    }
    #[cfg(target_os = "macos")]
    checks.push(DoctorCheck {
        name: "sandbox".into(),
        status: DoctorStatus::Ok,
        detail: "macOS 原生进程组回收 + 超时与输出限制已启用（不支持 Linux bubblewrap）".into(),
    });
    #[cfg(target_os = "windows")]
    checks.push(DoctorCheck {
        name: "sandbox".into(),
        status: DoctorStatus::Ok,
        detail: "Windows Job Object 进程树回收 + 超时与输出限制已启用（不闪烁控制台窗口）".into(),
    });
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    checks.push(DoctorCheck {
        name: "sandbox".into(),
        status: DoctorStatus::Warning,
        detail: "当前平台仅启用超时与输出上限保护".into(),
    });

    let config_path = store.config_path();
    if config_path.is_file() {
        match Config::load(&config_path) {
            Ok(config) if !config.profiles.is_empty() => checks.push(DoctorCheck {
                name: "config".into(),
                status: DoctorStatus::Ok,
                detail: format!(
                    "{}（当前 profile：{}，共 {} 个）",
                    config_path.display(),
                    if config.active_profile.is_empty() {
                        "未激活"
                    } else {
                        &config.active_profile
                    },
                    config.profiles.len()
                ),
            }),
            Ok(_) => checks.push(DoctorCheck {
                name: "config".into(),
                status: DoctorStatus::Warning,
                detail: format!(
                    "{} 尚未配置模型 profile；可运行 `pada config`",
                    config_path.display()
                ),
            }),
            Err(error) => checks.push(DoctorCheck {
                name: "config".into(),
                status: DoctorStatus::Warning,
                detail: format!("{} 无法解析: {error}", config_path.display()),
            }),
        }
    } else {
        checks.push(DoctorCheck {
            name: "config".into(),
            status: DoctorStatus::Warning,
            detail: "尚未配置模型（离线基础诊断可用；运行 `pada config` 开启 LLM 提示增强）".into(),
        });
    }

    let kb = KbStore::new(store.kb_dir());
    match kb.status() {
        Ok(status) if status.synced => {
            let synced_langs: Vec<&str> = status
                .languages
                .iter()
                .filter(|l| l.synced)
                .map(|l| l.language.label())
                .collect();
            checks.push(DoctorCheck {
                name: "kb".into(),
                status: DoctorStatus::Ok,
                detail: format!(
                    "已同步 {}/{} 种语言（{}），共 {} 个来源 / {} 个文档块",
                    synced_langs.len(),
                    status.languages.len(),
                    synced_langs.join("、"),
                    status.sources.len(),
                    status.total_chunks
                ),
            });
        }
        Ok(_) => checks.push(DoctorCheck {
            name: "kb".into(),
            status: DoctorStatus::Warning,
            detail:
                "官方知识库尚未同步；可按需运行 `pada kb sync rust-official|python-official|c-official|cpp-official|all`"
                    .into(),
        }),
        Err(error) => checks.push(DoctorCheck {
            name: "kb".into(),
            status: DoctorStatus::Warning,
            detail: format!("读取知识库状态失败: {error}"),
        }),
    }

    DoctorReport {
        checks,
        any_language_ready,
        data_dir: store.root().display().to_string(),
    }
}
