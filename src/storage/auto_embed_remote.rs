//! RemoteProvider — 远程 API 嵌入
//!
//! 调用 OpenAI / Cohere / 自建 embedding API。
//! 使用 HTTP POST 请求，支持 OpenAI 兼容格式。
//!
//! 需要启用 feature "remote-embed"（引入 reqwest 依赖）。
//! 未启用时回退到 DummyProvider 实现。

use super::*;
use std::collections::HashMap;
use std::sync::Mutex;
#[cfg(feature = "remote-embed")]
use std::time::Duration;

/// 远程 API 嵌入 Provider 配置
pub struct RemoteProviderConfig {
    /// API 端点 URL
    pub endpoint: String,
    /// API Key
    pub api_key: String,
    /// 模型名称
    pub model: String,
    /// 输出维度
    pub dimension: usize,
    /// 请求超时（毫秒）
    pub timeout_ms: u64,
}

/// 远程 API 嵌入 Provider
///
/// 调用 OpenAI / Cohere / 自建 embedding API。
/// 使用 HTTP POST 请求，支持 OpenAI 兼容格式。
///
/// 需要启用 feature "remote-embed"（引入 reqwest 依赖）。
/// 未启用时回退到 DummyProvider 实现。
pub struct RemoteProvider {
    config: RemoteProviderConfig,
    /// 缓存：text hash → vector（避免重复调用 API）
    cache: Mutex<HashMap<u64, Vec<f32>>>,
    #[cfg(feature = "remote-embed")]
    client: reqwest::blocking::Client,
}

impl RemoteProvider {
    pub fn new(config: RemoteProviderConfig) -> Self {
        RemoteProvider {
            config,
            cache: Mutex::new(HashMap::new()),
            #[cfg(feature = "remote-embed")]
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_millis(config.timeout_ms))
                .build()
                .unwrap_or_default(),
        }
    }

    fn text_hash(text: &str) -> u64 {
        DummyProvider::fnv1a_hash(text.as_bytes())
    }

    /// 实际 HTTP 调用远程嵌入 API（需要 remote-embed feature）
    #[cfg(feature = "remote-embed")]
    fn call_remote_api(&self, text: &str) -> Result<Vec<f32>, String> {
        use serde_json::json;

        crate::net_guard::validate_safe_url(&self.config.endpoint).map_err(|e| e.to_string())?;

        let body = json!({
            "input": text,
            "model": self.config.model,
            "encoding_format": "float"
        });

        let resp = self
            .client
            .post(&self.config.endpoint)
            .header("Authorization", format!("Bearer {}", self.config.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .map_err(|e| format!("HTTP request failed: {}", e))?;

        if !resp.status().is_success() {
            return Err(format!("API returned status: {}", resp.status()));
        }

        let resp_json: serde_json::Value = resp
            .json()
            .map_err(|e| format!("Failed to parse response: {}", e))?;

        // 解析 OpenAI 兼容格式: {"data": [{"embedding": [...]}]}
        let embedding = resp_json
            .get("data")
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("embedding"))
            .and_then(|e| e.as_array())
            .ok_or_else(|| "Invalid response format".to_string())?;

        let vec: Vec<f32> = embedding
            .iter()
            .map(|v| v.as_f64().unwrap_or(0.0) as f32)
            .collect();

        if vec.len() != self.config.dimension {
            return Err(format!(
                "Dimension mismatch: expected {}, got {}",
                self.config.dimension,
                vec.len()
            ));
        }

        Ok(vec)
    }
}

impl EmbeddingProvider for RemoteProvider {
    fn embed(&self, text: &str) -> Vec<f32> {
        let hash = Self::text_hash(text);

        // 检查缓存
        if let Some(cached) = crate::lock_util::lock_or_recover(&self.cache).get(&hash) {
            return cached.clone();
        }

        // 实际 HTTP 调用（需要 remote-embed feature）
        #[cfg(feature = "remote-embed")]
        {
            match self.call_remote_api(text) {
                Ok(vec) => {
                    crate::lock_util::lock_or_recover(&self.cache).insert(hash, vec.clone());
                    return vec;
                }
                Err(e) => {
                    tracing::warn!("Remote embedding failed: {}, falling back to dummy", e);
                }
            }
        }

        // 回退到 Dummy 实现
        let dummy = DummyProvider::new(self.config.dimension);
        let vec = dummy.embed(text);

        // 缓存结果
        crate::lock_util::lock_or_recover(&self.cache).insert(hash, vec.clone());

        vec
    }

    fn dimension(&self) -> usize {
        self.config.dimension
    }

    fn name(&self) -> &str {
        #[cfg(feature = "remote-embed")]
        {
            "remote-api"
        }
        #[cfg(not(feature = "remote-embed"))]
        {
            "remote-api-fallback"
        }
    }
}
