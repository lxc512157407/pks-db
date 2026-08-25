//! Embedding 响应解析的 fixture 测试（response_parse 纯函数）。
//!
//! `response_parse` 始终编译，但仅由 `#[cfg(feature = "remote-embed")]` 的 provider
//! 调用，默认 feature 下无调用方。本文件用 fixture 直接测试各 provider 的 JSON 路径
//! 解析 + `extract_f32_array`，覆盖 provider 最易出 bug 的核心逻辑（路径错 / 空向量 /
//! 非数字元素）—— 无需 remote-embed feature、无需 mock HTTP。

use crate::plugin::embedding_impl::response_parse::{
    extract_f32_array, parse_cohere, parse_data_embedding, parse_ollama, parse_tongyi,
};
use serde_json::json;

// === extract_f32_array 共享尾段逻辑 ===

/// 全数字数组 → Ok（值原样保留，用 f32 可精确表示的值断言）。
#[test]
fn extract_f32_array_numeric_returns_ok() {
    let v = json!([1.0, 2.0, 0.5]);
    assert_eq!(
        extract_f32_array(v.as_array().unwrap()).unwrap(),
        vec![1.0_f32, 2.0, 0.5]
    );
}

/// 空数组 → Err「向量化结果为空」。
#[test]
fn extract_f32_array_empty_returns_err() {
    let v = json!([]);
    let err = extract_f32_array(v.as_array().unwrap()).unwrap_err();
    assert!(
        err.contains("embedding result is empty") || err.contains("向量化结果为空"),
        "实际: {err}"
    );
}

/// 混合：非数字被静默丢弃；全非数字 → 结果空 → Err。
#[test]
fn extract_f32_array_drops_non_numeric() {
    // Arrange — 数字 + 字符串混合
    let mixed = json!([1.0, "x", 2.0]);

    // Act & Assert — 非数字丢弃，数字保留
    assert_eq!(
        extract_f32_array(mixed.as_array().unwrap()).unwrap(),
        vec![1.0_f32, 2.0]
    );

    // 全非数字 → collect 得空 → Err
    let all_str = json!(["a", "b"]);
    assert!(extract_f32_array(all_str.as_array().unwrap()).is_err());
}

// === 各 provider 合法响应 ===

#[test]
fn parse_cohere_valid_response() {
    let resp = json!({"responses": [{"embedding": [1.0, 2.0, 0.25]}]});
    assert_eq!(parse_cohere(&resp).unwrap(), vec![1.0_f32, 2.0, 0.25]);
}

#[test]
fn parse_ollama_valid_response() {
    let resp = json!({"embedding": [0.5, 0.25]});
    assert_eq!(parse_ollama(&resp).unwrap(), vec![0.5_f32, 0.25]);
}

/// OpenAI / 智谱 / 火山引擎 共用 data[0].embedding 路径。
#[test]
fn parse_data_embedding_valid_response() {
    let resp = json!({"data": [{"embedding": [1.0, 2.0]}]});
    assert_eq!(parse_data_embedding(&resp).unwrap(), vec![1.0_f32, 2.0]);
}

#[test]
fn parse_tongyi_valid_response() {
    let resp = json!({"output": {"embeddings": [{"embedding": [1.0]}]}});
    assert_eq!(parse_tongyi(&resp).unwrap(), vec![1.0_f32]);
}

// === 各 provider 错误格式 / 边界 ===

/// Cohere 缺 responses 键（错路径）→ Err「无效的响应格式」。
#[test]
fn parse_cohere_wrong_path_returns_err() {
    let resp = json!({"data": [{}]});
    let err = parse_cohere(&resp).unwrap_err();
    assert!(
        err.contains("invalid response format") || err.contains("无效的响应格式"),
        "实际: {err}"
    );
}

/// embedding 字段为空数组 → Err「向量化结果为空」。
#[test]
fn parse_data_embedding_empty_embedding_returns_empty_err() {
    let resp = json!({"data": [{"embedding": []}]});
    let err = parse_data_embedding(&resp).unwrap_err();
    assert!(
        err.contains("embedding result is empty") || err.contains("向量化结果为空"),
        "实际: {err}"
    );
}

/// data[0] 缺 embedding 字段 → Err。
#[test]
fn parse_data_embedding_missing_embedding_field_returns_err() {
    let resp = json!({"data": [{}]});
    assert!(parse_data_embedding(&resp).is_err());
}

/// 通义缺 output 键 → Err。
#[test]
fn parse_tongyi_missing_output_returns_err() {
    let resp = json!({"data": [{}]});
    assert!(parse_tongyi(&resp).is_err());
}

/// Ollama embedding 非数组 → Err。
#[test]
fn parse_ollama_non_array_returns_err() {
    let resp = json!({"embedding": "not-an-array"});
    assert!(parse_ollama(&resp).is_err());
}

/// Ollama 缺 embedding 键 → Err。
#[test]
fn parse_ollama_missing_key_returns_err() {
    let resp = json!({"other": 1});
    assert!(parse_ollama(&resp).is_err());
}
