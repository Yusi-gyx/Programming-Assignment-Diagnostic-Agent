//! 静态 Web 资源嵌入（模块化 ES2022 JS / CSS / HTML，无需 npm build，仍单二进制发布）。

const INDEX_HTML: &str = include_str!("../../web/index.html");
const STYLES_CSS: &str = include_str!("../../web/styles.css");
const JS_APP: &str = include_str!("../../web/js/app.js");
const JS_DESKTOP: &str = include_str!("../../web/js/desktop.js");
const JS_ICONS: &str = include_str!("../../web/js/icons.js");
const JS_SSE: &str = include_str!("../../web/js/sse.js");
const JS_RENDER: &str = include_str!("../../web/js/render.js");
const JS_DIAGNOSE: &str = include_str!("../../web/js/diagnose.js");
const JS_CONFIG: &str = include_str!("../../web/js/config.js");
const JS_KB: &str = include_str!("../../web/js/kb.js");
const JS_LEARN: &str = include_str!("../../web/js/learn.js");
const JS_NOTEBOOK: &str = include_str!("../../web/js/notebook.js");
const JS_PRACTICE: &str = include_str!("../../web/js/practice.js");
const JS_HISTORY: &str = include_str!("../../web/js/history.js");
const JS_PROGRESS: &str = include_str!("../../web/js/progress.js");

/// 注入本进程 CSRF Token 与当前会话目录提示到入口 HTML。
pub fn render_index_html(csrf_token: &str, commands_json: &str) -> String {
    INDEX_HTML
        .replace("__PADA_CSRF_TOKEN__", csrf_token)
        .replace("__PADA_COMMANDS_JSON__", commands_json)
}

/// 根据 `/assets/...` 路径返回 `(Content-Type, body)`。
pub fn resolve_asset(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "/assets/styles.css" => Some(("text/css; charset=utf-8", STYLES_CSS)),
        "/assets/js/app.js" => Some(("application/javascript; charset=utf-8", JS_APP)),
        "/assets/js/desktop.js" => Some(("application/javascript; charset=utf-8", JS_DESKTOP)),
        "/assets/js/icons.js" => Some(("application/javascript; charset=utf-8", JS_ICONS)),
        "/assets/js/sse.js" => Some(("application/javascript; charset=utf-8", JS_SSE)),
        "/assets/js/render.js" => Some(("application/javascript; charset=utf-8", JS_RENDER)),
        "/assets/js/diagnose.js" => Some(("application/javascript; charset=utf-8", JS_DIAGNOSE)),
        "/assets/js/config.js" => Some(("application/javascript; charset=utf-8", JS_CONFIG)),
        "/assets/js/kb.js" => Some(("application/javascript; charset=utf-8", JS_KB)),
        "/assets/js/learn.js" => Some(("application/javascript; charset=utf-8", JS_LEARN)),
        "/assets/js/notebook.js" => Some(("application/javascript; charset=utf-8", JS_NOTEBOOK)),
        "/assets/js/practice.js" => Some(("application/javascript; charset=utf-8", JS_PRACTICE)),
        "/assets/js/history.js" => Some(("application/javascript; charset=utf-8", JS_HISTORY)),
        "/assets/js/progress.js" => Some(("application/javascript; charset=utf-8", JS_PROGRESS)),
        _ => None,
    }
}
