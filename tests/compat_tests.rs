//! 兼容性测试：旧 Rust 会话与旧知识画像在多语言改造后仍可加载。

use pada::history::Session;
use pada::language::Language;
use pada::models::KnowledgePoint;
use std::path::PathBuf;

fn legacy_session_path() -> PathBuf {
    // 生成一个旧格式的会话文件：无 language/entry/toolchain 字段。
    // 用纳秒时间戳保证并行测试互不干扰。
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy-session.json");
    let _unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let legacy = serde_json::json!({
        "id": "session_legacy",
        "title": "legacy",
        "created_at": 1700000000_u64,
        "updated_at": 1700000000_u64,
        "steps": [],
        "usage_records": [],
        "context": {
            "problem": "/tmp/problem.md",
            "code": "/tmp/main.rs",
            "project": null,
            "bin": null,
            "compile_timeout_secs": 120,
            "run_timeout_secs": 10,
            "sandbox": "off",
            "compile_memory_mib": 2048,
            "run_memory_mib": 256,
            "process_limit": 64,
            "max_output_kib": 1024,
            "tests": null,
            "config": null,
            "profile": null,
            "memory": null,
            "hint": 1,
            "budget": null,
            "generate_tests": false,
            "effort": "medium"
        }
    });
    std::fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();
    // TempDir 会在函数结束时清理；把内容拷贝到持久位置
    let persistent = std::env::temp_dir().join(format!("pada-legacy-session-{_unique}.json"));
    std::fs::copy(&path, &persistent).unwrap();
    persistent
}

#[test]
fn legacy_rust_session_loads_with_rust_default() {
    let path = legacy_session_path();
    let session = Session::load(&path).expect("旧会话应能加载");
    let context = session.context.expect("旧会话有上下文");
    // 旧会话没有 language 字段；恢复时按 auto 处理，
    // .rs 单文件会被确定性识别为 Rust。
    assert!(context.language.is_none());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn legacy_session_restores_to_rust_target() {
    let path = legacy_session_path();
    let session = Session::load(&path).unwrap();
    let context = session.context.unwrap();
    let language =
        pada::language::resolve_language_arg(context.language.as_deref().unwrap_or("auto"))
            .unwrap();
    let target = pada::agent::workflow::SubmissionTarget::detect(
        context.code.as_deref(),
        context.project.as_deref(),
        language,
        context.entry.as_deref(),
        context.target.as_deref().or(context.bin.as_deref()),
    )
    .unwrap();
    assert_eq!(target.language(), Language::Rust);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn legacy_knowledge_point_labels_load_as_rust() {
    // 旧学习画像使用裸标签（如 "Ownership"）；反序列化后归属 Rust。
    assert_eq!(
        serde_json::from_str::<KnowledgePoint>("\"Ownership\"").unwrap(),
        KnowledgePoint::Rust(pada::models::RustKnowledgePoint::Ownership)
    );
    assert_eq!(
        serde_json::from_str::<KnowledgePoint>("\"AlgorithmLogic\"").unwrap(),
        KnowledgePoint::Rust(pada::models::RustKnowledgePoint::AlgorithmLogic)
    );
    // 新语言带前缀标签。
    assert_eq!(
        serde_json::from_str::<KnowledgePoint>("\"C:Pointers\"").unwrap(),
        KnowledgePoint::C(pada::models::CKnowledgePoint::Pointers)
    );
    assert!(serde_json::from_str::<KnowledgePoint>("\"Bogus\"").is_err());
}

#[test]
fn legacy_diagnostic_without_language_defaults_to_rust() {
    let diagnostic: pada::analysis::error_parser::CompilerDiagnostic = serde_json::from_str(
        r#"{"severity":"Error","code":"E0382","message":"moved","location":null,"notes":[]}"#,
    )
    .expect("旧诊断无 language/tool 字段应能加载");
    assert_eq!(diagnostic.language, Language::Rust);
}
