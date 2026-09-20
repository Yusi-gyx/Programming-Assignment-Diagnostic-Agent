use pada::history::{Session, SessionContext};
use pada::memory::KnowledgeProfile;
use pada::models::{KnowledgePoint, RustKnowledgePoint};
use pada::storage::DataStore;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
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

fn request(address: SocketAddr, method: &str, path: &str, body: Option<&Value>) -> (u16, String) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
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

fn wait_for_server(address: SocketAddr) {
    let started = Instant::now();
    loop {
        if let Ok(mut stream) = TcpStream::connect(address) {
            let _ = stream.write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\n\r\n");
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn snapshot(address: SocketAddr, id: &str) -> Value {
    let (status, body) = request(address, "GET", &format!("/api/sessions/{id}"), None);
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn wait_for_output(address: SocketAddr, id: &str, expected: &str) -> Value {
    let started = Instant::now();
    loop {
        let value = snapshot(address, id);
        if value["output"]
            .as_str()
            .unwrap_or_default()
            .contains(expected)
        {
            return value;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waiting for {expected}: {value}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_for_input_after(address: SocketAddr, id: &str, previous_output_len: usize) -> Value {
    let started = Instant::now();
    loop {
        let value = snapshot(address, id);
        if value["input_ready"].as_bool() == Some(true)
            && value["output"].as_str().unwrap_or_default().len() > previous_output_len
        {
            return value;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waiting for input readiness after byte {previous_output_len}: {value}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_for_session_end(address: SocketAddr, id: &str) -> Value {
    let started = Instant::now();
    loop {
        let value = snapshot(address, id);
        if value["running"].as_bool() == Some(false) {
            return value;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waiting for session end: {value}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn web_server_serves_ui_and_reuses_the_interactive_cli_workflow() {
    let temp = tempfile::tempdir().unwrap();
    let address = unused_address();
    let child = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args([
            "--data-dir",
            temp.path().to_str().unwrap(),
            "web",
            "--bind",
            &address.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _server = ServerGuard(child);
    wait_for_server(address);

    let (status, page) = request(address, "GET", "/", None);
    assert_eq!(status, 200);
    assert!(page.contains("PADA Web"));
    assert!(page.contains("/config"));
    assert!(page.contains("输出字体大小"));
    assert!(page.contains("pada-output-font-size"));
    assert!(page.contains("可视化管理 Profile"));
    assert!(page.contains("model-config-overlay"));
    assert!(page.contains("statistics-panel"));
    assert!(page.contains("statistics-resizer"));
    assert!(page.contains("session-context"));
    assert!(page.contains("pada-statistics-width"));
    assert!(page.contains("pada-statistics-visible"));
    assert!(page.contains("syncInputAvailability"));
    assert!(page.contains("data.input_ready"));
    assert!(page.contains("历史会话"));
    assert!(page.contains("执行轨迹"));
    assert!(page.contains("只读查看历史"));
    assert!(page.contains("learning-open"));
    assert!(page.contains("learning-overlay"));
    assert!(page.contains("/api/learning-progress"));
    assert!(page.contains("renderResumeHistory"));
    assert!(page.contains("renderHistoryList"));
    assert!(page.contains("closeModelConfig();toast"));

    let problem = temp.path().join("problem.md");
    std::fs::write(&problem, "编译一个有效程序").unwrap();
    let code =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rust/valid/hello.rs");
    let start = json!({
        "args": [
            "diagnose", "--problem", problem, "--code", code,
            "--sandbox", "off"
        ]
    });
    let (status, body) = request(address, "POST", "/api/sessions", Some(&start));
    assert_eq!(status, 201, "{body}");
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ready = wait_for_input_after(address, &id, 0);
    assert!(ready["output"].as_str().unwrap().contains("pada[1]>"));
    let initial_output_len = ready["output"].as_str().unwrap().len();

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "/status\n/exit" })),
    );
    assert_eq!(status, 400, "{body}");

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "" })),
    );
    assert_eq!(status, 200, "{body}");
    let ready = wait_for_input_after(address, &id, initial_output_len);
    let previous_output_len = ready["output"].as_str().unwrap().len();

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "/status" })),
    );
    assert_eq!(status, 200, "{body}");
    wait_for_input_after(address, &id, previous_output_len);

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "/exit" })),
    );
    assert_eq!(status, 200, "{body}");
    let started = Instant::now();
    loop {
        let value = snapshot(address, &id);
        if !value["running"].as_bool().unwrap() {
            assert_eq!(value["exit_code"], 0);
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn web_learning_progress_is_available_without_a_tutor_session() {
    let temp = tempfile::tempdir().unwrap();
    let address = unused_address();
    let child = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args([
            "--data-dir",
            temp.path().to_str().unwrap(),
            "web",
            "--bind",
            &address.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _server = ServerGuard(child);
    wait_for_server(address);

    let (status, body) = request(address, "GET", "/api/learning-progress", None);
    assert_eq!(status, 200, "{body}");
    let empty: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(empty["weak_count"], 0);
    assert!(empty["points"].as_array().unwrap().is_empty());

    let store = DataStore::new(temp.path().to_path_buf());
    let mut profile = KnowledgeProfile::default();
    profile.record_feedback(
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing),
        false,
        pada::memory::now_timestamp(),
    );
    profile.save(&store.learning_profile_path()).unwrap();
    let (status, body) = request(address, "GET", "/api/learning-progress", None);
    assert_eq!(status, 200, "{body}");
    let progress: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(progress["weak_count"], 1);
    assert_eq!(progress["points"][0]["name"], "借用 / Borrow");
    assert_eq!(progress["points"][0]["practice_count"], 1);
    assert!(progress["points"][0]["score_percent"].as_u64().unwrap() < 60);
}

#[test]
fn web_resume_reports_input_readiness_and_history_trace_is_explicitly_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let store = DataStore::new(temp.path().to_path_buf());
    let problem = temp.path().join("problem.md");
    let code = temp.path().join("main.rs");
    std::fs::write(&problem, "编译一个有效程序").unwrap();
    std::fs::write(&code, "fn main() { println!(\"ok\"); }").unwrap();
    let mut saved = Session::new("可恢复历史");
    saved.set_context(SessionContext {
        problem,
        code: Some(code),
        ..Default::default()
    });
    store.save_auto_session(&saved).unwrap();

    let address = unused_address();
    let child = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args([
            "--data-dir",
            temp.path().to_str().unwrap(),
            "web",
            "--bind",
            &address.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _server = ServerGuard(child);
    wait_for_server(address);

    let (status, body) = request(
        address,
        "POST",
        "/api/sessions",
        Some(&json!({ "args": ["resume", "--last"] })),
    );
    assert_eq!(status, 201, "{body}");
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let resumed = wait_for_input_after(address, &id, 0);
    assert!(resumed["running"].as_bool().unwrap());
    assert!(resumed["output"].as_str().unwrap().contains("pada[1]>"));

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "/exit" })),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(wait_for_session_end(address, &id)["exit_code"], 0);

    let (status, body) = request(
        address,
        "POST",
        "/api/sessions",
        Some(&json!({ "args": ["resume"] })),
    );
    assert_eq!(status, 201, "{body}");
    let selection_id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let selection = wait_for_input_after(address, &selection_id, 0);
    assert!(
        selection["output"]
            .as_str()
            .unwrap()
            .contains("请选择会话序号")
    );
    let selection_output_len = selection["output"].as_str().unwrap().len();
    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{selection_id}/input"),
        Some(&json!({ "input": "1" })),
    );
    assert_eq!(status, 200, "{body}");
    let selected = wait_for_input_after(address, &selection_id, selection_output_len);
    assert!(selected["output"].as_str().unwrap().contains("pada[1]>"));
    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{selection_id}/input"),
        Some(&json!({ "input": "/exit" })),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(wait_for_session_end(address, &selection_id)["exit_code"], 0);

    let (status, body) = request(
        address,
        "POST",
        "/api/sessions",
        Some(&json!({ "args": ["history"] })),
    );
    assert_eq!(status, 201, "{body}");
    let history_id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let history = wait_for_output(address, &history_id, "最近的诊断会话");
    assert_eq!(history["input_ready"], false);

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{history_id}/input"),
        Some(&json!({ "input": "1" })),
    );
    assert_eq!(status, 409, "{body}");
}

#[test]
fn web_model_config_api_manages_profiles_without_exposing_api_keys() {
    let temp = tempfile::tempdir().unwrap();
    let address = unused_address();
    let child = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args([
            "--data-dir",
            temp.path().to_str().unwrap(),
            "web",
            "--bind",
            &address.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _server = ServerGuard(child);
    wait_for_server(address);

    let (status, body) = request(address, "GET", "/api/config", None);
    assert_eq!(status, 200, "{body}");
    let initial = serde_json::from_str::<Value>(&body).unwrap();
    assert!(initial["profiles"].as_array().unwrap().is_empty());
    assert_eq!(initial["presets"].as_array().unwrap().len(), 3);

    let profile = json!({
        "profile_name": "work",
        "endpoint": "https://proxy.example/v1",
        "api_key": "super-secret-value",
        "model_name": "coder-model",
        "context_length": 32768,
        "reasoning": true,
        "reasoning_protocol": "compatible",
        "input_price": 1.25,
        "output_price": 3.5,
        "activate": true
    });
    let (status, body) = request(address, "POST", "/api/config/profiles", Some(&profile));
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("super-secret-value"));
    let value = serde_json::from_str::<Value>(&body).unwrap();
    assert_eq!(value["active_profile"], "work");
    assert_eq!(
        value["profiles"][0]["endpoint"],
        "https://proxy.example/v1/chat/completions"
    );
    assert_eq!(value["profiles"][0]["has_api_key"], true);
    assert!(value["profiles"][0].get("api_key").is_none());

    let edit_without_key = json!({
        "original_name": "work",
        "profile_name": "work-renamed",
        "endpoint": "https://proxy.example/v1/chat/completions",
        "model_name": "coder-model-v2",
        "context_length": 65536,
        "reasoning": false,
        "reasoning_protocol": "auto",
        "input_price": 1.25,
        "output_price": 3.5
    });
    let (status, body) = request(
        address,
        "POST",
        "/api/config/profiles",
        Some(&edit_without_key),
    );
    assert_eq!(status, 200, "{body}");
    let saved = pada::config::model::Config::load(&temp.path().join("config.toml")).unwrap();
    assert_eq!(saved.active_profile, "work-renamed");
    assert_eq!(saved.active().unwrap().api_key, "super-secret-value");
    assert_eq!(saved.active().unwrap().model_name, "coder-model-v2");

    let (status, body) = request(
        address,
        "DELETE",
        "/api/config/profiles",
        Some(&json!({ "profile_name": "work-renamed" })),
    );
    assert_eq!(status, 200, "{body}");
    let value = serde_json::from_str::<Value>(&body).unwrap();
    assert_eq!(value["active_profile"], "");
    assert!(value["profiles"].as_array().unwrap().is_empty());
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
