//! Embedding 响应解析 —— 纯函数，无 HTTP/reqwest 依赖，始终编译可单测。
//!
//! 各云厂商返回的 JSON 路径不同，但「定位数组 → 逐元素 as_f64 → 空则报错」尾段逻辑相同。
//! 抽出为始终编译的纯函数，便于用 fixture 穷尽测试（不依赖 `remote-embed` feature，
//! 也不需要 mock HTTP 服务），这是 provider 最易出 bug 的核心逻辑（路径错 / 空向量 / 非数字元素）。

use serde_json::Value;

/// 从 JSON 数组提取 f32 向量：逐元素 `as_f64()` 转 `f32`；空（或全部非数字）→ Err。
///
/// 行为文档化：非数字元素被 `filter_map` **静默丢弃**，不报错；仅当结果为空时才报
/// 「embedding result is empty」。调用方若需严格校验，应在上游断言。
pub fn extract_f32_array(arr: &[Value]) -> Result<Vec<f32>, String> {
    let vec: Vec<f32> = arr
        .iter()
        .filter_map(|v| v.as_f64())
        .map(|v| v as f32)
        .collect();
    if vec.is_empty() {
        return Err("embedding result is empty".to_string());
    }
    Ok(vec)
}

// === 各 provider 响应路径导航 ===
//
// 路径汇总（从各 provider 原内联解析迁移而来，逻辑等价）：
//   cohere      : responses[0].embedding
//   ollama      : embedding
//   openai/智谱/火山 : data[0].embedding
//   通义        : output.embeddings[0].embedding

/// Cohere 格式：`{"responses": [{"embedding": [...]}]}`
///
/// 审计 12 🔴-1 修复：原实现是 cargo-mutants 残留——永远返回空向量，
/// 导致 Cohere provider 嵌入结果被静默丢弃。现按文档路径 `responses[0].embedding`
/// 解析，复用 `extract_f32_array` 尾段逻辑（与 parse_ollama 等一致）。
pub fn parse_cohere(resp: &Value) -> Result<Vec<f32>, String> {
    let arr = resp
        .get("responses")
        .and_then(|r| r.get(0))
        .and_then(|r| r.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "invalid response format".to_string())?;
    extract_f32_array(arr)
}

/// Ollama 格式：`{"embedding": [...]}`
pub fn parse_ollama(resp: &Value) -> Result<Vec<f32>, String> {
    let arr = resp
        .get("embedding")
        .and_then(|e| e.as_array())
        .ok_or_else(|| "invalid response format".to_string())?;
    extract_f32_array(arr)
}

/// OpenAI / 智谱 / 火山引擎 格式：`{"data": [{"embedding": [...]}]}`
pub fn parse_data_embedding(resp: &Value) -> Result<Vec<f32>, String> {
    let arr = resp
        .get("data")
        .and_then(|d| d.get(0))
        .and_then(|d| d.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "invalid response format".to_string())?;
    extract_f32_array(arr)
}

/// 阿里通义格式：`{"output": {"embeddings": [{"embedding": [...]}]}}`
pub fn parse_tongyi(resp: &Value) -> Result<Vec<f32>, String> {
    let arr = resp
        .get("output")
        .and_then(|o| o.get("embeddings"))
        .and_then(|e| e.get(0))
        .and_then(|e| e.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "invalid response format".to_string())?;
    extract_f32_array(arr)
}
