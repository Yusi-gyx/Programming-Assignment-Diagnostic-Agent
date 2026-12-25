//! Web 服务端集成测试：SSE 事件流、Last-Event-ID 断线续传、带外 /cancel、
//! CSRF 403 校验、endpoint 变更保护 API Key、逻辑错误卡片与静态模块化资源。

use pada::config::model::{Config, ModelConfig};
use pada::history::{Session, SessionContext};
use pada::memory::KnowledgeProfile;
use pada::models::{KnowledgePoint, RustKnowledgePoint};
use pada::storage::DataStore;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct ServerGuard(Child);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn unused_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

fn spawn_web(data_dir: &std::path::Path) -> (ServerGuard, SocketAddr, String) {
    let address = unused_address();
    let child = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args([
            "--data-dir",
            data_dir.to_str().unwrap(),
            "web",
            "--bind",
            &address.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let guard = ServerGuard(child);
    let started = Instant::now();
    loop {
        if TcpStream::connect(address).is_ok() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(20));
    }
    let (status, html) = raw_request(address, "GET", "/", None, &[]);
    assert_eq!(status, 200);
    let token = extract_csrf_token(&html).expect("CSRF token meta tag missing");
    (guard, address, token)
}

fn extract_csrf_token(html: &str) -> Option<String> {
    let marker = r#"<meta name="pada-csrf" content=""#;
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn raw_request(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    extra_headers: &[(&str, &str)],
) -> (u16, String) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\n");
    let has_ct = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if !body.is_empty() && !has_ct {
        req.push_str("Content-Type: application/json\r\n");
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let status = headers
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    (status, body.to_owned())
}

fn authed_request(
    address: SocketAddr,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, String) {
    raw_request(address, method, path, body, &[("X-PADA-Token", token)])
}

/// 读取 SSE 事件直到匹配 `predicate` 或超时，返回收到的所有事件封包。
fn read_sse_until(
    address: SocketAddr,
    session_id: &str,
    last_event_id: u64,
    predicate: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut req = format!(
        "GET /api/sessions/{session_id}/events HTTP/1.1\r\nHost: {address}\r\nAccept: text/event-stream\r\n"
    );
    if last_event_id > 0 {
        req.push_str(&format!("Last-Event-ID: {last_event_id}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut reader = BufReader::new(stream);
    // 跳过 HTTP 响应头
    let mut status_line = String::new();
    reader.read_line(&mut status_line).unwrap();
    assert!(status_line.contains("200"), "{status_line}");
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        if header == "\r\n" || header.is_empty() {
            break;
        }
    }

    let mut events = Vec::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if let Some(json_str) = line.strip_prefix("data:")
                    && let Ok(val) = serde_json::from_str::<Value>(json_str.trim())
                {
                    events.push(val);
                    if predicate(&events) {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    events
}

#[test]
fn web_csrf_rejects_missing_or_forged_tokens_and_foreign_origin() {
    let temp = tempfile::tempdir().unwrap();
    let (_guard, address, token) = spawn_web(temp.path());

    // 缺少 X-PADA-Token -> 403
    let (status, body) = raw_request(
        address,
        "POST",
        "/api/config/activate",
        Some(&json!({ "profile_name": "x" })),
        &[],
    );
    assert_eq!(status, 403, "{body}");

    // 伪造 Origin -> 403
    let (status, body) = raw_request(
        address,
        "POST",
        "/api/config/activate",
        Some(&json!({ "profile_name": "x" })),
        &[("X-PADA-Token", &token), ("Origin", "https://evil.example")],
    );
    assert_eq!(status, 403, "{body}");

    // 错误 Content-Type -> 403
    let (status, body) = raw_request(
        address,
        "POST",
        "/api/config/activate",
        Some(&json!({ "profile_name": "x" })),
        &[("X-PADA-Token", &token), ("Content-Type", "text/plain")],
    );
    assert_eq!(status, 403, "{body}");

    // 静态资产可正常加载且无内联脚本
    let (status, js) = raw_request(address, "GET", "/assets/js/sse.js", None, &[]);
    assert_eq!(status, 200);
    assert!(js.contains("SessionEventStream"));
}

#[test]
fn web_sse_streams_events_supports_last_event_id_and_strict_disclosure() {
    let temp = tempfile::tempdir().unwrap();
    let (_guard, address, token) = spawn_web(temp.path());

    let problem = temp.path().join("problem.md");
    let code = temp.path().join("main.rs");
    let tests = temp.path().join("tests.json");
    std::fs::write(&problem, "输出 42").unwrap();
    std::fs::write(&code, "fn main() { println!(\"0\"); }").unwrap();
    std::fs::write(
        &tests,
        r#"[{"name":"answer_case","input":"","expected_output":"42"}]"#,
    )
    .unwrap();

    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/sessions",
        Some(&json!({
            "problem": problem,
            "code": code,
            "tests": tests,
            "hint": 1,
            "sandbox": "off"
        })),
    );
    assert_eq!(status, 201, "{body}");
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 订阅 SSE 直到首轮进入 awaiting_input
    let first_batch = read_sse_until(address, &id, 0, |evs| {
        evs.iter()
            .any(|e| e["event"]["type"].as_str() == Some("awaiting_input"))
    });
    let report_ev = first_batch
        .iter()
        .find(|e| e["event"]["type"].as_str() == Some("diagnostic_report_ready"))
        .expect("missing diagnostic_report_ready");
    // Level 1 默认逐级隐藏：测试失败卡片隐藏用例名和期望输出
    assert_eq!(report_ev["event"]["disclosure"], "progressive");
    assert_eq!(
        report_ev["event"]["test_entries"][0]["category"],
        "逻辑错误"
    );
    assert!(report_ev["event"]["test_entries"][0]["name"].is_null());
    assert!(report_ev["event"]["test_entries"][0]["expected_output"].is_null());

    let last_id = first_batch.last().unwrap()["id"].as_u64().unwrap();

    // 发送 /hint 4 解锁完整证据，并通过 Last-Event-ID 只接收新事件
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        &format!("/api/sessions/{id}/commands"),
        Some(&json!({ "input": "/hint 4" })),
    );
    assert_eq!(status, 200, "{body}");

    let second_batch = read_sse_until(address, &id, last_id, |evs| {
        evs.iter()
            .any(|e| e["event"]["type"].as_str() == Some("awaiting_input"))
    });
    assert!(
        second_batch
            .iter()
            .all(|e| e["id"].as_u64().unwrap() > last_id)
    );
    let l4_report = second_batch
        .iter()
        .find(|e| e["event"]["type"].as_str() == Some("diagnostic_report_ready"))
        .expect("missing L4 diagnostic_report_ready");
    assert_eq!(l4_report["event"]["test_entries"][0]["name"], "answer_case");
    assert_eq!(
        l4_report["event"]["test_entries"][0]["expected_output"],
        "42"
    );

    // 正常退出会话
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        &format!("/api/sessions/{id}/commands"),
        Some(&json!({ "input": "/exit" })),
    );
    assert_eq!(status, 200, "{body}");
    let end_batch = read_sse_until(
        address,
        &id,
        second_batch.last().unwrap()["id"].as_u64().unwrap(),
        |evs| {
            evs.iter()
                .any(|e| e["event"]["type"].as_str() == Some("session_ended"))
        },
    );
    assert!(
        end_batch
            .iter()
            .any(|e| e["event"]["type"].as_str() == Some("session_ended"))
    );
}

#[test]
fn web_out_of_band_cancel_interrupts_stalled_model_call() {
    let temp = tempfile::tempdir().unwrap();
    let store = DataStore::new(temp.path().to_path_buf());
    let mock_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut cfg = Config::default_template();
    let mut model = ModelConfig::local("slow-mock", 8192);
    model.endpoint = format!("http://{}/v1", mock_listener.local_addr().unwrap());
    cfg.profiles.insert("local".into(), model);
    cfg.save(&store.config_path()).unwrap();

    let (connected_tx, connected_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mock_server = std::thread::spawn(move || {
        let (socket, _) = mock_listener.accept().unwrap();
        let _ = connected_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
        drop(socket);
    });

    let (_guard, address, token) = spawn_web(temp.path());
    let problem = temp.path().join("problem.md");
    std::fs::write(&problem, "所有权练习").unwrap();
    let code = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/rust/ownership/e0382.rs");

    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/sessions",
        Some(&json!({
            "problem": problem,
            "code": code,
            "hint": 3,
            "sandbox": "off"
        })),
    );
    assert_eq!(status, 201, "{body}");
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 等模型请求真正挂起，再通过带外 POST /cancel 立即打断
    connected_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let started = Instant::now();
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        &format!("/api/sessions/{id}/cancel"),
        Some(&json!({})),
    );
    assert_eq!(status, 200, "{body}");

    let events = read_sse_until(address, &id, 0, |evs| {
        evs.iter()
            .any(|e| e["event"]["type"].as_str() == Some("awaiting_input"))
    });
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(
        events.iter().any(|e| {
            e["event"]["type"].as_str() == Some("notice")
                && e["event"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("取消")
        }),
        "expected cancellation notice: {events:?}"
    );
    let _ = release_tx.send(());
    let _ = mock_server.join();
}

#[test]
fn web_config_blocks_api_key_exfiltration_on_endpoint_host_change() {
    let temp = tempfile::tempdir().unwrap();
    let (_guard, address, token) = spawn_web(temp.path());

    let create = json!({
        "profile_name": "work",
        "endpoint": "https://proxy.example/v1",
        "api_key": "super-secret-value",
        "model_name": "coder-model",
        "context_length": 32768,
        "reasoning": false,
        "reasoning_protocol": "compatible",
        "input_price": 1.0,
        "output_price": 2.0,
        "activate": true
    });
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/config/profiles",
        Some(&create),
    );
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("super-secret-value"));

    // 同一主机改名 -> 允许保留原 API Key
    let same_host = json!({
        "original_name": "work",
        "profile_name": "work-v2",
        "endpoint": "https://proxy.example/v1/chat/completions",
        "model_name": "coder-model-v2",
        "context_length": 65536,
        "input_price": 1.0,
        "output_price": 2.0
    });
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/config/profiles",
        Some(&same_host),
    );
    assert_eq!(status, 200, "{body}");

    // 更换主机但不重填/清空 API Key -> 拒绝（B-09）
    let different_host = json!({
        "original_name": "work-v2",
        "profile_name": "work-v2",
        "endpoint": "https://attacker.example/v1/chat/completions",
        "model_name": "coder-model-v2",
        "context_length": 65536,
        "input_price": 1.0,
        "output_price": 2.0
    });
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/config/profiles",
        Some(&different_host),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("不能自动沿用旧 API Key"), "{body}");
}

#[test]
fn web_doctor_history_kb_and_learning_progress_endpoints_work() {
    let temp = tempfile::tempdir().unwrap();
    let store = DataStore::new(temp.path().to_path_buf());
    let mut profile = KnowledgeProfile::default();
    profile.record_feedback(
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing),
        false,
        pada::memory::now_timestamp(),
    );
    profile.save(&store.learning_profile_path()).unwrap();

    let mut saved = Session::new("历史测试会话");
    saved.set_context(SessionContext {
        problem: temp.path().join("p.md"),
        code: Some(temp.path().join("a.rs")),
        ..Default::default()
    });
    store.save_auto_session(&saved).unwrap();

    let (_guard, address, _token) = spawn_web(temp.path());

    let (status, body) = raw_request(address, "GET", "/api/doctor", None, &[]);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("rustc"));

    let (status, body) = raw_request(address, "GET", "/api/learning-progress", None, &[]);
    assert_eq!(status, 200, "{body}");
    let prog: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(prog["weak_count"], 1);

    let (status, body) = raw_request(address, "GET", "/api/history", None, &[]);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("历史测试会话"));

    let (status, body) = raw_request(address, "GET", "/api/kb/status", None, &[]);
    assert_eq!(status, 200, "{body}");
    let kb: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(kb["synced"], false);
}

#[test]
fn remote_bind_requires_an_explicit_flag() {
    let output = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args(["web", "--bind", "0.0.0.0:0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--allow-remote"));
}

#[test]
fn web_learn_notebook_and_practice_endpoints_work_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let (_guard, address, token) = spawn_web(temp.path());

    // 1) Learn: 列出课程、关键词检索、学习路径、查看课程详情、执行真实 Python 沙箱实验
    let (status, body) = raw_request(address, "GET", "/api/learn/topics?language=rust", None, &[]);
    assert_eq!(status, 200, "{body}");
    let topics: Value = serde_json::from_str(&body).unwrap();
    assert!(topics["topics"].as_array().unwrap().len() >= 10);

    let (status, body) = raw_request(address, "GET", "/api/learn/topics?q=E0382", None, &[]);
    assert_eq!(status, 200, "{body}");
    let filtered: Value = serde_json::from_str(&body).unwrap();
    assert!(
        filtered["topics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "rust-ownership")
    );

    let (status, body) = raw_request(address, "GET", "/api/learn/path?language=rust", None, &[]);
    assert_eq!(status, 200, "{body}");
    let path_json: Value = serde_json::from_str(&body).unwrap();
    assert!(path_json["total_nodes"].as_u64().unwrap() >= 10);
    assert!(path_json["next_action"]["lesson_id"].is_string());

    let (status, body) = raw_request(address, "GET", "/api/learn/lesson?topic=E0382", None, &[]);
    assert_eq!(status, 200, "{body}");
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["lesson"]["id"], "rust-ownership");

    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/learn/experiment",
        Some(&json!({
            "language": "python",
            "code": "print(6 * 7)",
            "sandbox": "off"
        })),
    );
    assert_eq!(status, 200, "{body}");
    let exp: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(exp["compiled"], true);
    assert_eq!(exp["stdout"].as_str().unwrap().trim(), "42");

    // 2) Notebook: 回填、查询与导出
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/notebook/backfill",
        Some(&json!({})),
    );
    assert_eq!(status, 200, "{body}");

    let (status, body) = raw_request(address, "GET", "/api/notebook", None, &[]);
    assert_eq!(status, 200, "{body}");
    let nb: Value = serde_json::from_str(&body).unwrap();
    assert!(nb["entries"].is_array());

    // 3) Practice: 列出练习、启动练习工作区、提交正确解判题并更新掌握度
    let (status, body) = raw_request(
        address,
        "GET",
        "/api/practice/drills?language=python",
        None,
        &[],
    );
    assert_eq!(status, 200, "{body}");
    let drills: Value = serde_json::from_str(&body).unwrap();
    let drill_list = drills["drills"].as_array().unwrap();
    assert!(drill_list.len() >= 6);

    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/practice/start",
        Some(&json!({ "language": "python", "topic": "drill-py-syntax-01" })),
    );
    assert_eq!(status, 200, "{body}");
    let started: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(started["drill"]["id"], "drill-py-syntax-01");

    let ref_drill = pada::practice::find_drill("drill-py-syntax-01", None).unwrap();
    let (status, body) = authed_request(
        address,
        &token,
        "POST",
        "/api/practice/check",
        Some(&json!({
            "drill_id": ref_drill.id,
            "code": ref_drill.reference_solution,
            "hint_level": 1,
            "sandbox": "off"
        })),
    );
    assert_eq!(status, 200, "{body}");
    let checked: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(checked["passed_all"], true, "{body}");
}

#[test]
fn web_kb_supports_multi_language_status_and_strict_search_isolation() {
    let temp = tempfile::tempdir().unwrap();
    let store = DataStore::new(temp.path().to_path_buf());
    let kb_root = store.kb_dir();

    // 安装本地 Python 异常知识库索引（不依赖公网）
    let html_exc = r#"
        <html><body>
        <dl class="py exception">
          <dt class="sig sig-object py" id="KeyError"><em>exception </em>KeyError</dt>
          <dd><p>Raised when a mapping (dictionary) key is not found in the set of existing keys.</p></dd>
        </dl>
        </body></html>
    "#;
    let chunks = pada::kb::index::chunk_python_exceptions_page(
        html_exc,
        "python-official:exceptions",
        "Python Built-in Exceptions",
        "https://docs.python.org/3/library/exceptions.html",
        "3.12",
    );
    let manifest = pada::kb::KbManifest {
        sources: vec![pada::kb::KbSourceRecord {
            id: "python-official:exceptions".into(),
            name: "Python Built-in Exceptions".into(),
            url: "https://docs.python.org/3/library/exceptions.html".into(),
            license: "PSF-2.0 / 0BSD".into(),
            version: "3.12".into(),
            synced_at: 200,
            chunks: chunks.len(),
            content_sha256: "webpy".into(),
        }],
        generated_at: 200,
    };
    pada::kb::index::write_index(&kb_root.join("python-official"), &manifest, &chunks).unwrap();

    let (_guard, address, _token) = spawn_web(temp.path());

    // 1) /api/kb/status 返回 4 种语言各自同步状态
    let (status, body) = raw_request(address, "GET", "/api/kb/status", None, &[]);
    assert_eq!(status, 200, "{body}");
    let st: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st["synced"], true);
    let langs = st["languages"].as_array().unwrap();
    assert_eq!(langs.len(), 4);
    let py = langs
        .iter()
        .find(|l| l["source_id"] == "python-official")
        .unwrap();
    assert_eq!(py["synced"], true);
    let rust = langs
        .iter()
        .find(|l| l["source_id"] == "rust-official")
        .unwrap();
    assert_eq!(rust["synced"], false);

    // 2) language=python 精确命中 KeyError
    let (status, body) = raw_request(
        address,
        "GET",
        "/api/kb/search?language=python&q=KeyError",
        None,
        &[],
    );
    assert_eq!(status, 200, "{body}");
    let res: Value = serde_json::from_str(&body).unwrap();
    let hits = res["hits"].as_array().unwrap();
    assert!(!hits.is_empty(), "Python KB 应命中 KeyError: {body}");
    assert!(
        hits[0]["url"]
            .as_str()
            .unwrap()
            .contains("exceptions.html#KeyError")
    );

    // 3) language=rust 未同步，绝不泄漏 Python 资料
    let (status, body) = raw_request(
        address,
        "GET",
        "/api/kb/search?language=rust&q=KeyError",
        None,
        &[],
    );
    assert_eq!(status, 200, "{body}");
    let rust_res: Value = serde_json::from_str(&body).unwrap();
    assert!(
        rust_res["hits"].as_array().unwrap().is_empty(),
        "未同步的 Rust KB 不应泄漏 Python 资料: {body}"
    );
}

#[test]
fn embedded_desktop_server_binds_ephemeral_port_tracks_mtime_and_shuts_down_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let problem = temp.path().join("problem.md");
    let code = temp.path().join("main.py");
    std::fs::write(&problem, "输出 42").unwrap();
    std::fs::write(&code, "def broken(\n    pass\n").unwrap();

    let mut server = pada::web::start_embedded_server(pada::web::EmbeddedWebOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        allow_remote: false,
        data_dir: temp.path().to_path_buf(),
        working_directory: temp.path().to_path_buf(),
        desktop_mode: true,
    })
    .unwrap();
    let addr = server.addr();
    assert_ne!(addr.port(), 0);
    assert_eq!(server.url(), format!("http://{addr}"));
    assert_eq!(server.csrf_token().len(), 32);

    // 1) 健康接口标注 desktop: true，且响应头 CSP 在桌面模式放行 Tauri IPC
    let (status, body) = raw_request(addr, "GET", "/api/health", None, &[]);
    assert_eq!(status, 200, "{body}");
    let health: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["desktop"], true);

    let mut raw_stream = TcpStream::connect(addr).unwrap();
    write!(
        raw_stream,
        "GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw_resp = String::new();
    raw_stream.read_to_string(&mut raw_resp).unwrap();
    assert!(
        raw_resp.contains("ipc.localhost"),
        "桌面模式 CSP 应放行 Tauri IPC: {raw_resp}"
    );

    // 2) 启动会话并检查 /file-mtime 能感知外部保存变更
    let token = server.csrf_token().to_owned();
    let (status, body) = authed_request(
        addr,
        &token,
        "POST",
        "/api/sessions",
        Some(&json!({
            "problem": problem,
            "code": code,
            "language": "python",
            "hint": 1,
            "sandbox": "off"
        })),
    );
    assert_eq!(status, 201, "{body}");
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (status, body) = raw_request(
        addr,
        "GET",
        &format!("/api/sessions/{id}/file-mtime"),
        None,
        &[],
    );
    assert_eq!(status, 200, "{body}");
    let m1 = serde_json::from_str::<Value>(&body).unwrap()["mtime_ms"]
        .as_u64()
        .expect("应返回提交源码的初始修改时间");

    std::thread::sleep(Duration::from_millis(30));
    std::fs::write(&code, "print(42)\n").unwrap();

    let (status, body) = raw_request(
        addr,
        "GET",
        &format!("/api/sessions/{id}/file-mtime"),
        None,
        &[],
    );
    assert_eq!(status, 200, "{body}");
    let m2 = serde_json::from_str::<Value>(&body).unwrap()["mtime_ms"]
        .as_u64()
        .expect("保存后应返回更新的修改时间");
    assert!(m2 >= m1, "文件更新后 mtime 应单调不减: {m1} -> {m2}");

    // 3) 调用 shutdown() 立即优雅退出并停止响应此嵌入式服务的请求
    assert!(server.is_running());
    server.shutdown();
    assert!(!server.is_running());
    // macOS 上并行测试可能在端口释放瞬间复用同一临时端口，或因非原子 FD_CLOEXEC
    // 短暂保留孤立 backlog；因此若 connect 偶然连上，必须验证该端口不再返回本服务的令牌响应。
    if let Ok(mut probe) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
        let _ = probe.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = probe.set_write_timeout(Some(Duration::from_millis(200)));
        let _ = write!(
            probe,
            "GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        );
        let mut resp = String::new();
        let _ = probe.read_to_string(&mut resp);
        assert!(
            !resp.contains(&token),
            "shutdown() 后旧嵌入式服务不应继续响应请求: {resp}"
        );
    }
    // 验证 shutdown() 幂等，重复调用不会阻塞或 panic
    server.shutdown();
}
