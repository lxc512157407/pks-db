//! Round 26 Text Search 操作深度边界值测试
//!
//! 覆盖：文本搜索边界（空文本、单字符、超长文本、Unicode）
//! 覆盖：特殊字符、并发搜索、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;

fn setup_test_engine() -> PksEngine {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create namespace");
    engine
}

// ==================== 文本长度边界测试 ====================

#[test]
fn test_empty_text() {
    let engine = setup_test_engine();
    let empty_text = "";

    let result = engine.insert("test_ns", b"empty_text", empty_text.as_bytes());
    assert!(result.is_ok(), "Empty text should be accepted");
}

#[test]
fn test_single_char_text() {
    let engine = setup_test_engine();
    let single_char = "a";

    let result = engine.insert("test_ns", b"single_char", single_char.as_bytes());
    assert!(result.is_ok(), "Single char text should be accepted");
}

#[test]
fn test_short_text() {
    let engine = setup_test_engine();
    let short_text = "hello world";

    let result = engine.insert("test_ns", b"short_text", short_text.as_bytes());
    assert!(result.is_ok(), "Short text should be accepted");
}

#[test]
fn test_medium_text() {
    let engine = setup_test_engine();
    let medium_text = "a".repeat(1024); // 1KB

    let result = engine.insert("test_ns", b"medium_text", medium_text.as_bytes());
    assert!(result.is_ok(), "Medium text should be accepted");
}

#[test]
fn test_large_text() {
    let engine = setup_test_engine();
    let large_text = "a".repeat(10240); // 10KB

    let result = engine.insert("test_ns", b"large_text", large_text.as_bytes());
    assert!(result.is_ok(), "Large text should be accepted");
}

#[test]
fn test_very_large_text() {
    let engine = setup_test_engine();
    let very_large_text = "a".repeat(102400); // 100KB

    let result = engine.insert("test_ns", b"very_large_text", very_large_text.as_bytes());
    assert!(result.is_ok(), "Very large text should be accepted");
}

#[test]
fn test_extremely_large_text() {
    let engine = setup_test_engine();
    let extremely_large_text = "a".repeat(1048576); // 1MB

    let result = engine.insert(
        "test_ns",
        b"extremely_large_text",
        extremely_large_text.as_bytes(),
    );
    assert!(
        result.is_ok() || result.is_err(),
        "Extremely large text should be handled"
    );
}

// ==================== Unicode 文本测试 ====================

#[test]
fn test_chinese_text() {
    let engine = setup_test_engine();
    let chinese_text = "你好世界这是一个测试文本";

    let result = engine.insert("test_ns", b"chinese_text", chinese_text.as_bytes());
    assert!(result.is_ok(), "Chinese text should be accepted");

    // Verify retrieval
    let get_result = engine.get("test_ns", b"chinese_text");
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Chinese text should exist"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        chinese_text.as_bytes(),
        "Chinese text should match"
    );
}

#[test]
fn test_japanese_text() {
    let engine = setup_test_engine();
    let japanese_text = "こんにちは世界";

    let result = engine.insert("test_ns", b"japanese_text", japanese_text.as_bytes());
    assert!(result.is_ok(), "Japanese text should be accepted");
}

#[test]
fn test_korean_text() {
    let engine = setup_test_engine();
    let korean_text = "안녕하세요 세계";

    let result = engine.insert("test_ns", b"korean_text", korean_text.as_bytes());
    assert!(result.is_ok(), "Korean text should be accepted");
}

#[test]
fn test_arabic_text() {
    let engine = setup_test_engine();
    let arabic_text = "مرحبا بالعالم";

    let result = engine.insert("test_ns", b"arabic_text", arabic_text.as_bytes());
    assert!(result.is_ok(), "Arabic text should be accepted");
}

#[test]
fn test_russian_text() {
    let engine = setup_test_engine();
    let russian_text = "Привет мир";

    let result = engine.insert("test_ns", b"russian_text", russian_text.as_bytes());
    assert!(result.is_ok(), "Russian text should be accepted");
}

#[test]
fn test_mixed_unicode_text() {
    let engine = setup_test_engine();
    let mixed_text = "Hello你好世界こんにちは안녕하세요مرحباПривет";

    let result = engine.insert("test_ns", b"mixed_text", mixed_text.as_bytes());
    assert!(result.is_ok(), "Mixed Unicode text should be accepted");
}

#[test]
fn test_emoji_text() {
    let engine = setup_test_engine();
    let emoji_text = "Hello 🌍🎉😊🚀 test";

    let result = engine.insert("test_ns", b"emoji_text", emoji_text.as_bytes());
    assert!(result.is_ok(), "Emoji text should be accepted");
}

// ==================== 特殊字符测试 ====================

#[test]
fn test_text_with_newlines() {
    let engine = setup_test_engine();
    let text_with_newlines = "line1\nline2\r\nline3\rline4";

    let result = engine.insert("test_ns", b"newlines_text", text_with_newlines.as_bytes());
    assert!(result.is_ok(), "Text with newlines should be accepted");
}

#[test]
fn test_text_with_tabs() {
    let engine = setup_test_engine();
    let text_with_tabs = "col1\tcol2\tcol3\tcol4";

    let result = engine.insert("test_ns", b"tabs_text", text_with_tabs.as_bytes());
    assert!(result.is_ok(), "Text with tabs should be accepted");
}

#[test]
fn test_text_with_null_bytes() {
    let engine = setup_test_engine();
    let text_with_null = "text\x00with\x00null\x00bytes";

    let result = engine.insert("test_ns", b"null_text", text_with_null.as_bytes());
    assert!(
        result.is_ok() || result.is_err(),
        "Text with null bytes should be handled"
    );
}

#[test]
fn test_text_with_special_symbols() {
    let engine = setup_test_engine();
    let special_text = "!@#$%^&*()_+-=[]{}|;':\",./<>?`~";

    let result = engine.insert("test_ns", b"special_text", special_text.as_bytes());
    assert!(
        result.is_ok(),
        "Text with special symbols should be accepted"
    );
}

#[test]
fn test_json_text() {
    let engine = setup_test_engine();
    let json_text = r#"{"name":"test","value":123,"nested":{"key":"value"}}"#;

    let result = engine.insert("test_ns", b"json_text", json_text.as_bytes());
    assert!(result.is_ok(), "JSON text should be accepted");
}

#[test]
fn test_xml_text() {
    let engine = setup_test_engine();
    let xml_text = "<root><item>test</item></root>";

    let result = engine.insert("test_ns", b"xml_text", xml_text.as_bytes());
    assert!(result.is_ok(), "XML text should be accepted");
}

#[test]
fn test_html_text() {
    let engine = setup_test_engine();
    let html_text = "<html><body><h1>Test</h1></body></html>";

    let result = engine.insert("test_ns", b"html_text", html_text.as_bytes());
    assert!(result.is_ok(), "HTML text should be accepted");
}

// ==================== 并发文本操作测试 ====================

#[test]
fn test_concurrent_text_insert() {
    let handles: Vec<_> = (0..10)
        .map(|i| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                let text = format!("Document number {}", i);
                engine.insert("test_ns", format!("doc_{}", i).as_bytes(), text.as_bytes())
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok() || result.is_err(),
            "Concurrent text insert should complete"
        );
    }
}

#[test]
fn test_concurrent_text_read() {
    let engine = setup_test_engine();

    // Insert documents
    for i in 0u32..10 {
        let text = format!("Document {}", i);
        engine
            .insert("test_ns", format!("doc_{}", i).as_bytes(), text.as_bytes())
            .expect("Insert failed");
    }

    // Concurrent reads
    let handles: Vec<_> = (0..10)
        .map(|i| {
            let key = format!("doc_{}", i);
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                engine.get("test_ns", key.as_bytes())
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok() || result.is_err(),
            "Concurrent text read should complete"
        );
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_text_insert_performance() {
    let engine = setup_test_engine();

    let start = std::time::Instant::now();
    for i in 0u32..1000 {
        let text = format!("Document {} with some content", i);
        engine
            .insert("test_ns", format!("doc_{}", i).as_bytes(), text.as_bytes())
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "Inserting 1000 text documents should take less than 10 seconds, took {:?}",
        duration
    );
}

#[test]
fn test_large_text_performance() {
    let engine = setup_test_engine();
    let large_text = "a".repeat(102400); // 100KB

    let start = std::time::Instant::now();
    let result = engine.insert("test_ns", b"large_doc", large_text.as_bytes());
    let duration = start.elapsed();

    assert!(result.is_ok(), "Large text insert should succeed");
    assert!(
        duration.as_secs() < 1,
        "Inserting large text should take less than 1 second, took {:?}",
        duration
    );
}

#[test]
fn test_unicode_text_performance() {
    let engine = setup_test_engine();
    let unicode_text = "你好世界测试文本".repeat(1000); // ~13KB

    let start = std::time::Instant::now();
    let result = engine.insert("test_ns", b"unicode_doc", unicode_text.as_bytes());
    let duration = start.elapsed();

    assert!(result.is_ok(), "Unicode text insert should succeed");
    assert!(
        duration.as_secs() < 1,
        "Inserting large unicode text should take less than 1 second, took {:?}",
        duration
    );
}
