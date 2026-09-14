use std::process::{Command, Stdio};

fn pada() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pada"))
}

#[test]
fn no_arguments_prints_help_when_stdin_is_not_a_terminal() {
    let output = pada().stdin(Stdio::null()).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("doctor"));
    assert!(stdout.contains("config"));
}

#[test]
fn diagnose_has_exec_alias_and_print_mode() {
    let output = pada().args(["exec", "--help"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("-p, --print"));
    assert!(stdout.contains("--problem"));
}

#[test]
fn resume_supports_last_and_print_mode() {
    let output = pada().args(["resume", "--help"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--last"));
    assert!(stdout.contains("-p, --print"));
}

#[test]
fn doctor_accepts_a_working_directory_override() {
    let temp = tempfile::tempdir().unwrap();
    let output = pada()
        .args(["-C", temp.path().to_str().unwrap(), "doctor"])
        .env("PADA_HOME", temp.path().join("data"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("PADA 环境检查"));
    assert!(stdout.contains("rustc"));
    assert!(stdout.contains(temp.path().to_str().unwrap()));
}

#[test]
fn web_command_is_discoverable_and_local_by_default() {
    let output = pada().args(["web", "--help"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("127.0.0.1:7878"));
    assert!(stdout.contains("--allow-remote"));
}
