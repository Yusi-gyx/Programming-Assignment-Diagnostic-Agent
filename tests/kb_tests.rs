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

fn install_python_fixture(store: &KbStore) {
    let html_exc = r#"
        <html><body>
        <dl class="py exception">
          <dt class="sig sig-object py" id="ZeroDivisionError"><em>exception </em>ZeroDivisionError</dt>
          <dd><p>Raised when the second argument of a division or modulo operation is zero.</p></dd>
        </dl>
        <dl class="py exception">
          <dt class="sig sig-object py" id="IndexError"><em>exception </em>IndexError</dt>
          <dd><p>Raised when a sequence subscript is out of range.</p></dd>
        </dl>
        </body></html>
    "#;
    let html_tut = r#"
        <html><body>
        <section id="more-on-lists">
          <h2>5.1. More on Lists</h2>
          <p>Python list methods include append, pop, and list comprehensions for sequence processing.</p>
        </section>
        </body></html>
    "#;
    let mut chunks = pada::kb::index::chunk_python_exceptions_page(
        html_exc,
        "python-official:exceptions",
        "Python Built-in Exceptions",
        "https://docs.python.org/3/library/exceptions.html",
        "3.12",
    );
    let exc_count = chunks.len();
    let tut_chunks = pada::kb::index::chunk_print_page(
        html_tut,
        "python-official:datastructures",
        "Python Tutorial: Data Structures",
        "https://docs.python.org/3/tutorial/datastructures.html",
        "3.12",
    );
    let tut_count = tut_chunks.len();
    chunks.extend(tut_chunks);

    let manifest = pada::kb::KbManifest {
        sources: vec![
            pada::kb::KbSourceRecord {
                id: "python-official:exceptions".into(),
                name: "Python Built-in Exceptions".into(),
                url: "https://docs.python.org/3/library/exceptions.html".into(),
                license: "PSF-2.0 / 0BSD".into(),
                version: "3.12".into(),
                synced_at: 100,
                chunks: exc_count,
                content_sha256: "py1".into(),
            },
            pada::kb::KbSourceRecord {
                id: "python-official:datastructures".into(),
                name: "Python Tutorial: Data Structures".into(),
                url: "https://docs.python.org/3/tutorial/datastructures.html".into(),
                license: "PSF-2.0 / 0BSD".into(),
                version: "3.12".into(),
                synced_at: 100,
                chunks: tut_count,
                content_sha256: "py2".into(),
            },
        ],
        generated_at: 100,
    };
    pada::kb::index::write_index(&store.root().join("python-official"), &manifest, &chunks)
        .unwrap();
}

fn install_c_and_cpp_fixtures(store: &KbStore) {
    let c_html = r#"
        <html><body>
        <h2 id="Pointers">3.4 Pointers</h2>
        <p>A pointer holds a memory address in C. Dereferencing a null or dangling pointer causes undefined behavior and crashes the program.</p>
        <h2 id="Arrays">3.2 Arrays</h2>
        <p>Arrays in C are zero-indexed contiguous memory blocks. Accessing an element past the allocated length triggers out-of-bounds undefined behavior.</p>
        </body></html>
    "#;
    let c_chunks = pada::kb::index::chunk_print_page(
        c_html,
        "c-official:gnu-c-manual",
        "The GNU C Reference Manual",
        "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html",
        "0.2.5",
    );
    let c_manifest = pada::kb::KbManifest {
        sources: vec![pada::kb::KbSourceRecord {
            id: "c-official:gnu-c-manual".into(),
            name: "The GNU C Reference Manual".into(),
            url: "https://www.gnu.org/software/gnu-c-manual/gnu-c-manual.html".into(),
            license: "GFDL-1.3-or-later".into(),
            version: "0.2.5".into(),
            synced_at: 100,
            chunks: c_chunks.len(),
            content_sha256: "c1".into(),
        }],
        generated_at: 100,
    };
    pada::kb::index::write_index(&store.root().join("c-official"), &c_manifest, &c_chunks).unwrap();

    let cpp_html = r#"
        <html><body>
        <h2 id="Rf-in">F.16: For in parameters, pass cheaply-copied types by value and others by reference to const</h2>
        <p>Passing large objects like std::vector or std::string by const reference avoids unnecessary copies while preventing unintended mutation.</p>
        <h2 id="S-resource">R: Resource Management</h2>
        <p>Use RAII smart pointers like std::unique_ptr and containers to manage dynamic memory safely instead of raw new and delete calls.</p>
        </body></html>
    "#;
    let cpp_chunks = pada::kb::index::chunk_print_page(
        cpp_html,
        "cpp-official:core-guidelines",
        "C++ Core Guidelines",
        "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines",
        "2026",
    );
    let cpp_manifest = pada::kb::KbManifest {
        sources: vec![pada::kb::KbSourceRecord {
            id: "cpp-official:core-guidelines".into(),
            name: "C++ Core Guidelines".into(),
            url: "https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines".into(),
            license: "MIT".into(),
            version: "2026".into(),
            synced_at: 100,
            chunks: cpp_chunks.len(),
            content_sha256: "cpp1".into(),
        }],
        generated_at: 100,
    };
    pada::kb::index::write_index(
        &store.root().join("cpp-official"),
        &cpp_manifest,
        &cpp_chunks,
    )
    .unwrap();
}

#[test]
fn python_exception_exact_hit_and_sphinx_chunking() {
    let (store, _temp) = fixture_store();
    install_python_fixture(&store);

    let q = pada::kb::parse_search_query(Language::Python, "ZeroDivisionError");
    assert_eq!(q.error_code.as_deref(), Some("ZeroDivisionError"));
    let hits = store.search(&q).unwrap();
    assert!(!hits.is_empty());
    assert_eq!(
        hits[0].doc_id,
        "python-official:exceptions:ZeroDivisionError"
    );
    assert_eq!(
        hits[0].url,
        "https://docs.python.org/3/library/exceptions.html#ZeroDivisionError"
    );
    assert_eq!(hits[0].license, "PSF-2.0 / 0BSD");
    assert!(hits[0].score >= 100.0);
    assert!(hits[0].summary.contains("division or modulo"));

    // 中文同义词检索 Sphinx <section id="..."> 章节
    let list_q = pada::kb::parse_search_query(Language::Python, "列表");
    let list_hits = store.search(&list_q).unwrap();
    assert!(
        list_hits.iter().any(|h| h.url.contains("#more-on-lists")),
        "中文查询「列表」应命中 Sphinx 教程列表章节: {list_hits:?}"
    );
}

#[test]
fn c_and_cpp_curated_and_bm25_hits() {
    use pada::models::{CKnowledgePoint, CppKnowledgePoint};

    let (store, _temp) = fixture_store();
    install_c_and_cpp_fixtures(&store);

    let mut cq = query(Language::C);
    cq.knowledge_points = vec![KnowledgePoint::C(CKnowledgePoint::Pointers)];
    cq.text = Some("指针".into());
    let c_hits = store.search(&cq).unwrap();
    assert!(!c_hits.is_empty());
    assert!(c_hits[0].source_id.starts_with("c-official"));
    assert_eq!(c_hits[0].license, "GFDL-1.3-or-later");
    assert!(c_hits[0].url.contains("gnu-c-manual.html#Pointers"));

    let mut cppq = query(Language::Cpp);
    cppq.knowledge_points = vec![KnowledgePoint::Cpp(CppKnowledgePoint::MemoryManagement)];
    cppq.text = Some("内存管理".into());
    let cpp_hits = store.search(&cppq).unwrap();
    assert!(!cpp_hits.is_empty());
    assert!(cpp_hits[0].source_id.starts_with("cpp-official"));
    assert_eq!(cpp_hits[0].license, "MIT");
    assert!(cpp_hits[0].url.contains("CppCoreGuidelines#S-resource"));
}

#[test]
fn strict_language_isolation_when_all_four_synced() {
    use pada::models::{CKnowledgePoint, CppKnowledgePoint, PythonKnowledgePoint};

    let (store, _temp) = fixture_store();
    install_fixture(&store);
    install_python_fixture(&store);
    install_c_and_cpp_fixtures(&store);

    let status = store.status().unwrap();
    assert!(status.synced);
    assert_eq!(status.languages.len(), 4);
    assert!(status.languages.iter().all(|l| l.synced));
    assert_eq!(
        status.total_chunks,
        status
            .languages
            .iter()
            .map(|l| l.total_chunks)
            .sum::<usize>()
    );

    // 跨语言查询绝不泄漏其他语言文档
    let cases = [
        (
            Language::Rust,
            "rust-official",
            Some("ZeroDivisionError"),
            vec![KnowledgePoint::Python(PythonKnowledgePoint::Exceptions)],
            Some("pointers unique_ptr"),
        ),
        (
            Language::Python,
            "python-official",
            Some("E0382"),
            vec![KnowledgePoint::Rust(RustKnowledgePoint::Ownership)],
            Some("ownership borrow"),
        ),
        (
            Language::C,
            "c-official",
            Some("E0382"),
            vec![KnowledgePoint::Cpp(CppKnowledgePoint::Templates)],
            Some("ZeroDivisionError"),
        ),
        (
            Language::Cpp,
            "cpp-official",
            Some("IndexError"),
            vec![KnowledgePoint::C(CKnowledgePoint::Pointers)],
            Some("E0382"),
        ),
    ];

    for (lang, expected_prefix, code, kps, text) in cases {
        let hits = store
            .search(&KbQuery {
                language: lang,
                error_code: code.map(str::to_owned),
                knowledge_points: kps,
                text: text.map(str::to_owned),
            })
            .unwrap();
        for hit in &hits {
            assert!(
                hit.source_id.starts_with(expected_prefix),
                "{lang} 查询返回了跨语言来源 {}: {hit:?}",
                hit.source_id
            );
        }
    }
}

#[test]
fn enrich_lesson_with_kb_respects_language_isolation() {
    let (store, _temp) = fixture_store();
    // 仅同步 Rust 时，Python 课程不得获得 Rust 资料
    install_fixture(&store);
    let py_lesson = pada::learn::find_lesson("python-exceptions", Some(Language::Python)).unwrap();
    assert!(pada::learn::enrich_lesson_with_kb(py_lesson, store.root()).is_empty());

    // 同步 Python 后，Python 课程获得 Python 官方资料且绝不混入 Rust 链接
    install_python_fixture(&store);
    let refs = pada::learn::enrich_lesson_with_kb(py_lesson, store.root());
    assert!(!refs.is_empty(), "同步 Python KB 后课程应附带官方推荐");
    assert!(
        refs.iter().all(|r| r.url.contains("docs.python.org")),
        "Python 课程推荐应全部来自 Python 官方文档: {refs:?}"
    );
}
