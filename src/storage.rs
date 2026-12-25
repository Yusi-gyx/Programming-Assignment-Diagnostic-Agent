//! PADA 用户数据的统一存储目录。

use crate::error::{PadaError, Result};
use crate::history::Session;
use std::path::{Path, PathBuf};

pub const MAX_AUTO_SESSIONS: usize = 20;

#[derive(Debug, Clone)]
pub struct DataStore {
    root: PathBuf,
}

#[derive(Debug)]
pub struct StoredSession {
    pub path: PathBuf,
    pub session: Session,
}

impl DataStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// 优先级：CLI `--data-dir` > `PADA_HOME` > `HOME/.pada` > `USERPROFILE/.pada` > `LOCALAPPDATA/pada` > 当前目录 `.pada`。
    pub fn discover(cli_root: Option<PathBuf>) -> Result<Self> {
        let cwd = std::env::current_dir()?;
        let root = discover_root_from_env(
            cli_root,
            std::env::var_os("PADA_HOME"),
            std::env::var_os("HOME"),
            std::env::var_os("USERPROFILE"),
            std::env::var_os("LOCALAPPDATA"),
            &cwd,
        );
        Ok(Self::new(root))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn reports_dir(&self) -> PathBuf {
        self.root.join("reports")
    }

    pub fn auto_sessions_dir(&self) -> PathBuf {
        self.root.join("sessions").join("auto")
    }

    pub fn exported_sessions_dir(&self) -> PathBuf {
        self.root.join("sessions").join("exported")
    }

    pub fn learning_profile_path(&self) -> PathBuf {
        self.root.join("learning").join("profile.json")
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn usage_history_path(&self) -> PathBuf {
        self.root.join("usage").join("history.json")
    }

    pub fn kb_dir(&self) -> PathBuf {
        self.root.join("kb")
    }

    pub fn notebook_path(&self) -> PathBuf {
        self.root.join("notebook").join("entries.json")
    }

    pub fn practice_dir(&self) -> PathBuf {
        self.root.join("practice")
    }

    pub fn active_practice_dir(&self) -> PathBuf {
        self.practice_dir().join("active")
    }

    /// 显式配置优先；未指定时自动使用统一数据目录中的配置。
    pub fn resolve_config_path(&self, explicit: Option<&Path>) -> Option<PathBuf> {
        explicit.map(Path::to_path_buf).or_else(|| {
            let default = self.config_path();
            default.exists().then_some(default)
        })
    }

    pub fn report_path(&self, requested: &Path) -> PathBuf {
        self.reports_dir()
            .join(safe_file_name(requested, "report.md"))
    }

    pub fn exported_session_path(&self, requested: &Path) -> PathBuf {
        self.exported_sessions_dir()
            .join(safe_file_name(requested, "session.json"))
    }

    pub fn auto_session_path(&self, session: &Session) -> PathBuf {
        self.auto_sessions_dir()
            .join(format!("{}.json", session.id))
    }

    pub fn save_report(&self, requested: &Path, markdown: &str) -> Result<PathBuf> {
        let path = self.report_path(requested);
        atomic_write(&path, markdown.as_bytes())
            .map_err(|e| PadaError::Config(format!("写入报告失败: {e}")))?;
        Ok(path)
    }

    pub fn export_session(&self, requested: &Path, session: &Session) -> Result<PathBuf> {
        let path = self.exported_session_path(requested);
        create_parent(&path)?;
        session.save(&path)?;
        Ok(path)
    }

    pub fn save_auto_session(&self, session: &Session) -> Result<PathBuf> {
        let path = self.auto_session_path(session);
        create_parent(&path)?;
        session.save(&path)?;
        self.prune_auto_sessions(MAX_AUTO_SESSIONS)?;
        Ok(path)
    }

    pub fn recent_sessions(&self) -> Result<Vec<StoredSession>> {
        let dir = self.auto_sessions_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| PadaError::Config(format!("读取自动会话目录失败: {e}")))?;
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|v| v.to_str()) != Some("json") {
                continue;
            }
            if let Ok(session) = Session::load(&path) {
                sessions.push(StoredSession { path, session });
            }
        }
        sessions.sort_by(|a, b| {
            b.session
                .updated_at
                .cmp(&a.session.updated_at)
                .then_with(|| b.session.id.cmp(&a.session.id))
        });
        Ok(sessions)
    }

    fn prune_auto_sessions(&self, keep: usize) -> Result<()> {
        let sessions = self.recent_sessions()?;
        for old in sessions.into_iter().skip(keep) {
            std::fs::remove_file(&old.path).map_err(|e| {
                PadaError::Config(format!("清理旧自动会话 {} 失败: {e}", old.path.display()))
            })?;
        }
        Ok(())
    }
}

fn safe_file_name(requested: &Path, fallback: &str) -> PathBuf {
    requested
        .file_name()
        .filter(|name| !name.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(fallback))
}

fn create_parent(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| PadaError::Config("存储路径缺少父目录".into()))?;
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(parent)
        .map_err(|e| PadaError::Config(format!("创建存储目录 {} 失败: {e}", parent.display())))
}

/// 原子写入文件（临时文件 + rename），避免崩溃或并发写入损坏 JSON/TOML。
pub fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    atomic_write_inner(path, content, false)
}

/// 原子写入敏感文件（Unix 下使用 0600 权限，例如包含 API Key 的 config.toml）。
pub fn atomic_write_restricted(path: &Path, content: &[u8]) -> Result<()> {
    atomic_write_inner(path, content, true)
}

fn atomic_write_inner(path: &Path, content: &[u8], restricted: bool) -> Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| PadaError::Config(format!("创建目录 {} 失败: {e}", parent.display())))?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp.{}.{}.{seq}",
        std::process::id(),
        nanos
    ));

    let write_result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if restricted {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp_path)?;
        file.write_all(content)?;
        let _ = file.sync_all();
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(PadaError::Config(format!(
            "写入临时文件 {} 失败: {error}",
            tmp_path.display()
        )));
    }

    #[cfg(unix)]
    if restricted {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
    }

    if let Err(error) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(PadaError::Config(format!(
            "替换目标文件 {} 失败: {error}",
            path.display()
        )));
    }
    Ok(())
}

fn discover_root_from_env(
    cli_root: Option<PathBuf>,
    pada_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    local_app_data: Option<std::ffi::OsString>,
    cwd: &Path,
) -> PathBuf {
    let root = cli_root
        .or_else(|| pada_home.filter(|v| !v.is_empty()).map(PathBuf::from))
        .or_else(|| {
            home.filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".pada"))
        })
        .or_else(|| {
            userprofile
                .filter(|v| !v.is_empty())
                .map(|u| PathBuf::from(u).join(".pada"))
        })
        .or_else(|| {
            local_app_data
                .filter(|v| !v.is_empty())
                .map(|d| PathBuf::from(d).join("pada"))
        })
        .unwrap_or_else(|| cwd.join(".pada"));
    if root.is_absolute() {
        root
    } else {
        cwd.join(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn discover_root_respects_cross_platform_env_priority() {
        let cwd = PathBuf::from("/workspace");
        // Windows USERPROFILE 回退（无 HOME 时）
        let from_userprofile = discover_root_from_env(
            None,
            None,
            None,
            Some(OsString::from("/Users/alice")),
            Some(OsString::from("/Users/alice/AppData/Local")),
            &cwd,
        );
        assert_eq!(from_userprofile, PathBuf::from("/Users/alice/.pada"));

        // Windows LOCALAPPDATA 回退（无 HOME / USERPROFILE 时）
        let from_local = discover_root_from_env(
            None,
            None,
            None,
            None,
            Some(OsString::from("/Users/alice/AppData/Local")),
            &cwd,
        );
        assert_eq!(from_local, PathBuf::from("/Users/alice/AppData/Local/pada"));

        // PADA_HOME 优先于 HOME/USERPROFILE
        let from_pada_home = discover_root_from_env(
            None,
            Some(OsString::from("/custom/pada")),
            Some(OsString::from("/home/bob")),
            Some(OsString::from("/Users/bob")),
            None,
            &cwd,
        );
        assert_eq!(from_pada_home, PathBuf::from("/custom/pada"));
    }
}
