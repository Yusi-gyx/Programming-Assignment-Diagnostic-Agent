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
    wait_for_output(address, &id, "pada[1]>");

    let (status, body) = request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "/status" })),
    );
    assert_eq!(status, 200, "{body}");
    wait_for_output(address, &id, "思考模式");

    request(
        address,
        "POST",
        &format!("/api/sessions/{id}/input"),
        Some(&json!({ "input": "/exit" })),
    );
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
fn remote_bind_requires_an_explicit_flag() {
    let output = Command::new(env!("CARGO_BIN_EXE_pada"))
        .args(["web", "--bind", "0.0.0.0:0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--allow-remote"));
}
