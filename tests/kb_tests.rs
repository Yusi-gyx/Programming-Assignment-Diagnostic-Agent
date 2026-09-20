//! 知识库单元与集成测试：使用固定的本地 fixture，不依赖公网。

use pada::kb::{KbQuery, KbStore};
use pada::language::Language;
use pada::models::{KnowledgePoint, RustKnowledgePoint};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kb")
}

/// 构造一个指向固定 fixture 的 KbStore。
fn fixture_store() -> (KbStore, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let store = KbStore::new(temp.path().to_path_buf());
    (store, temp)
}

/// 把 fixture 拷贝为 store 的已同步索引。
fn install_fixture(store: &KbStore) {
    let target = store.root().join("rust-official");
    std::fs::create_dir_all(&target).unwrap();
    for name in ["manifest.json", "chunks.json"] {
        std::fs::copy(fixture_dir().join(name), target.join(name)).unwrap();
    }
}

fn query(language: Language) -> KbQuery {
    KbQuery {
        language,
        error_code: None,
        knowledge_points: Vec::new(),
        text: None,
    }
}

#[test]
fn status_on_empty_dir_reports_not_synced() {
    let (store, _temp) = fixture_store();
    let status = store.status().unwrap();
    assert!(!status.synced);
    assert!(status.sources.is_empty());
    assert_eq!(status.total_chunks, 0);
}

#[test]
fn search_returns_empty_when_not_synced() {
    let (store, _temp) = fixture_store();
    let hits = store.search(&query(Language::Rust)).unwrap();
    assert!(hits.is_empty());
}

#[test]
fn error_code_exact_hit_comes_first() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    let mut q = query(Language::Rust);
    q.error_code = Some("E0382".into());
    let hits = store.search(&q).unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].doc_id, "rust-official:E0382");
    assert_eq!(
        hits[0].url,
        "https://doc.rust-lang.org/error_codes/E0382.html"
    );
    assert!(hits[0].reason.contains("E0382"));
    assert_eq!(hits[0].license, "MIT OR Apache-2.0");
    assert!(hits[0].summary.contains("moved elsewhere"));
    assert!(hits[0].score >= 100.0);
}

#[test]
fn error_code_duplicates_are_deduplicated() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    let mut q = query(Language::Rust);
    q.error_code = Some("E0382".into());
    let hits = store.search(&q).unwrap();
    let e0382_count = hits
        .iter()
        .filter(|hit| hit.doc_id.contains("E0382"))
        .count();
    assert_eq!(e0382_count, 1, "同一错误码块只应保留一次: {hits:?}");
}

#[test]
fn knowledge_point_curated_hit() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    let mut q = query(Language::Rust);
    q.knowledge_points = vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)];
    let hits = store.search(&q).unwrap();
    assert!(!hits.is_empty());
    let ownership = hits
        .iter()
        .find(|hit| hit.doc_id.contains("ownership"))
        .expect("curated ownership chapter hit");
    assert!(ownership.reason.contains("所有权"));
}

#[test]
fn full_text_search_finds_matching_chunk() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    let mut q = query(Language::Rust);
    q.text = Some("ownership memory rules".into());
    let hits = store.search(&q).unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().any(|hit| hit.doc_id.contains("ownership")));
}

#[test]
fn non_rust_language_never_returns_rust_docs() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    for language in [Language::C, Language::Cpp, Language::Python] {
        let mut q = query(language);
        q.error_code = Some("E0382".into());
        q.knowledge_points = vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)];
        q.text = Some("ownership".into());
        assert!(
            store.search(&q).unwrap().is_empty(),
            "{language} 诊断不应获得 Rust 资料"
        );
    }
}

#[test]
fn search_results_are_capped() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    let mut q = query(Language::Rust);
    q.error_code = Some("E0382".into());
    q.knowledge_points = vec![
        KnowledgePoint::Rust(RustKnowledgePoint::Ownership),
        KnowledgePoint::Rust(RustKnowledgePoint::Borrowing),
        KnowledgePoint::Rust(RustKnowledgePoint::Trait),
    ];
    q.text = Some("reference value moved ownership rules".into());
    let hits = store.search(&q).unwrap();
    assert!(hits.len() <= 5, "结果数量必须受限: {hits:?}");
}

#[test]
fn sync_rejects_unknown_source_without_network() {
    let (store, _temp) = fixture_store();
    let mut progress = |_message: &str| {};
    let cancel = AtomicBool::new(false);
    let error = store
        .sync("java-official", &mut progress, &cancel)
        .unwrap_err();
    assert!(error.to_string().contains("未知知识库来源"));
}

#[test]
fn sync_rejects_source_without_touching_existing_index() {
    let (store, _temp) = fixture_store();
    install_fixture(&store);
    let mut progress = |_message: &str| {};
    let cancel = AtomicBool::new(false);
    store
        .sync("does-not-exist", &mut progress, &cancel)
        .unwrap_err();
    // 原有索引不受失败影响。
    let status = store.status().unwrap();
    assert!(status.synced);
    assert_eq!(status.total_chunks, 3);
}

#[test]
fn manifest_and_chunks_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("rust-official");
    let manifest = pada::kb::KbManifest {
        sources: vec![pada::kb::KbSourceRecord {
            id: "rust-official:test".into(),
            name: "Test".into(),
            url: "https://example.com".into(),
            license: "MIT OR Apache-2.0".into(),
            version: "v1".into(),
            synced_at: 42,
            chunks: 0,
            content_sha256: "abc".into(),
        }],
        generated_at: 42,
    };
    pada::kb::index::write_index(&dir, &manifest, &[]).unwrap();
    let loaded = pada::kb::index::read_manifest(&dir).unwrap();
    assert_eq!(loaded.generated_at, 42);
    assert_eq!(loaded.sources[0].id, "rust-official:test");
    let chunks = pada::kb::index::read_chunks(&dir).unwrap();
    assert!(chunks.is_empty());
}

#[test]
fn model_citation_validation_rejects_unknown_urls() {
    use pada::agent::llm::validate_model_citations;
    let allowed = vec!["https://doc.rust-lang.org/error_codes/E0382.html".to_owned()];
    // 合法引用
    assert_eq!(
        validate_model_citations(
            "参考 https://doc.rust-lang.org/error_codes/E0382.html 学习所有权",
            &allowed
        ),
        0
    );
    // 编造的链接
    assert_eq!(
        validate_model_citations(
            "参考 https://example.com/fake 和 https://doc.rust-lang.org/error_codes/E0382.html",
            &allowed
        ),
        1
    );
    // 无链接
    assert_eq!(validate_model_citations("没有链接", &allowed), 0);
}
