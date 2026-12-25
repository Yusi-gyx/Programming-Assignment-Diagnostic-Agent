//! PADA Tauri 2 跨平台桌面应用入口（Windows / Linux / macOS）。
//!
//! 架构要点：
//! - 直接链接进程内 `pada` 核心库，在 `127.0.0.1:0` 随机空闲端口拉起嵌入式 HTTP/SSE 服务；
//! - 100% 复用 `src/app/` 引擎与 `web/` ES2022 前端，确保 CLI / Web / 桌面端单一事实来源；
//! - 提供原生文件与目录选择器、窗口拖放路径归类、原生 Markdown 保存框与系统浏览器外链打开；
//! - 应用退出或关闭主窗口时平滑关闭所有活跃会话并回收全部子进程。

use pada::storage::DataStore;
use pada::web::api::clean_display_path;
use pada::web::{EmbeddedServer, EmbeddedWebOptions, start_embedded_server};
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Mutex;
use tauri::{
    AppHandle, DragDropEvent, Emitter, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

struct DesktopState {
    server: Mutex<Option<EmbeddedServer>>,
}

impl DesktopState {
    fn shutdown_server(&self) {
        let mut guard = self
            .server
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(mut server) = guard.take() {
            server.shutdown();
        }
    }
}

#[derive(Serialize, Clone)]
struct DroppedPathItem {
    path: String,
    is_dir: bool,
}

#[derive(Serialize, Clone)]
struct FileDropPayload {
    items: Vec<DroppedPathItem>,
}

#[tauri::command]
async fn pada_pick_path(
    app: AppHandle,
    directory: bool,
    title: Option<String>,
) -> Result<Option<String>, String> {
    let dialog_title = title.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        if directory {
            "选择作业项目目录".into()
        } else {
            "选择题目或源码文件".into()
        }
    });

    tauri::async_runtime::spawn_blocking(move || {
        let builder = app.dialog().file().set_title(&dialog_title);
        let picked = if directory {
            builder.blocking_pick_folder()
        } else {
            builder.blocking_pick_file()
        };
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let path = file_path
            .into_path()
            .map_err(|e| format!("无法解析所选本地路径: {e}"))?;
        Ok(Some(clean_display_path(&path)))
    })
    .await
    .map_err(|e| format!("文件选择任务异常终止: {e}"))?
}

#[tauri::command]
async fn pada_save_markdown(
    app: AppHandle,
    default_name: String,
    content: String,
) -> Result<Option<String>, String> {
    let suggested = if default_name.trim().is_empty() {
        "pada-report.md".to_owned()
    } else {
        default_name
    };
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title("保存 Markdown 文件")
            .set_file_name(&suggested)
            .add_filter("Markdown", &["md"])
            .blocking_save_file();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let path = file_path
            .into_path()
            .map_err(|e| format!("无法解析保存路径: {e}"))?;
        std::fs::write(&path, content.as_bytes()).map_err(|e| format!("写入文件失败: {e}"))?;
        Ok(Some(clean_display_path(&path)))
    })
    .await
    .map_err(|e| format!("保存任务异常终止: {e}"))?
}

#[tauri::command]
fn pada_open_external_url(app: AppHandle, url: String) -> Result<(), String> {
    let parsed = Url::parse(url.trim()).map_err(|e| format!("无效链接: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("仅允许打开 http / https 外部文档链接".into());
    }
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|e| format!("无法调用系统浏览器打开链接: {e}"))
}

fn default_working_directory() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let store = DataStore::discover(None).expect("无法确定 PADA 数据目录");
    let bind: SocketAddr = "127.0.0.1:0".parse().expect("有效回环地址");
    let server = start_embedded_server(EmbeddedWebOptions {
        bind,
        allow_remote: false,
        data_dir: store.root().to_path_buf(),
        working_directory: default_working_directory(),
        desktop_mode: true,
    })
    .expect("无法启动 PADA 进程内诊断服务");

    let server_port = server.addr().port();
    let app_url = Url::parse(&server.url()).expect("有效本地服务 URL");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(DesktopState {
            server: Mutex::new(Some(server)),
        })
        .invoke_handler(tauri::generate_handler![
            pada_pick_path,
            pada_save_markdown,
            pada_open_external_url
        ])
        .setup(move |app| {
            let nav_handle = app.handle().clone();
            let drag_handle = app.handle().clone();

            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(app_url))
                .title("PADA — 编程作业诊断与伴学助手")
                .inner_size(1280.0, 820.0)
                .min_inner_size(960.0, 640.0)
                .center()
                .on_navigation(move |target| {
                    let is_local_engine = target.scheme() == "http"
                        && matches!(target.host_str(), Some("127.0.0.1") | Some("localhost"))
                        && target.port() == Some(server_port);
                    if is_local_engine {
                        return true;
                    }
                    if matches!(target.scheme(), "http" | "https") {
                        let _ = nav_handle.opener().open_url(target.as_str(), None::<&str>);
                    }
                    false
                })
                .build()?;

            window.on_window_event(move |event| {
                if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event {
                    let items: Vec<DroppedPathItem> = paths
                        .iter()
                        .map(|p| DroppedPathItem {
                            path: clean_display_path(p),
                            is_dir: p.is_dir(),
                        })
                        .collect();
                    if !items.is_empty() {
                        let _ = drag_handle.emit("pada-file-drop", FileDropPayload { items });
                    }
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("构建 PADA Tauri 桌面应用失败");

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::Exit | RunEvent::ExitRequested { .. }) {
            app_handle.state::<DesktopState>().shutdown_server();
        }
    });
}
