/// Auto-Embedding 自动向量化管线
///
/// 设计原则：
///   - 零侵入：默认 PassthroughProvider（不做任何嵌入），现有代码无变化
///   - 嵌入式优先：DummyProvider 纯 Rust 本地推理，零外部依赖
///   - 可扩展：EmbeddingProvider trait 支持 ONNX/REST/自定义实现
///   - 批量友好：embed_batch() 支持攒批后一次性推理
///
/// 三种 Provider：
///   1. PassthroughProvider — 默认，直接透传用户提供的向量（零开销）
///   2. DummyProvider — 简单哈希嵌入，纯 Rust，用于测试和演示
///   3. RemoteProvider — 调用远程 API（OpenAI/Cohere 等），需要 `remote-embed` feature
///
/// 写入路径集成：
///   HybridSearcher::insert() → 检测 text 字段 → provider.embed(text) → 自动生成向量

use std::collections::HashMap;
use std::sync::Mutex;
#[cfg(feature = "remote-embed")]
use std::time::Duration;

// ========================================================================
// EmbeddingProvider trait — 统一嵌入接口
// ========================================================================

/// 嵌入模型提供者 trait
///
/// 所有嵌入模型（ONNX/Remote/Dummy）都实现此接口。
/// 调用方通过 `embed()` / `embed_batch()` 获取向量。
pub trait EmbeddingProvider: Send + Sync {
    /// 嵌入单条文本，返回向量
    fn embed(&self, text: &str) -> Vec<f32>;

    /// 批量嵌入（攒批推理更高效）
    fn embed_batch(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        texts.iter().map(|t| self.embed(t)).collect()
    }

    /// 输出向量维度
    fn dimension(&self) -> usize;

    /// Provider 名称
    fn name(&self) -> &str;
}

// ========================================================================
// PassthroughProvider — 默认，透传用户向量
// ========================================================================

/// 透传 Provider（默认）
///
/// 不做任何嵌入，用户需要自己提供向量。
/// 这是 PKS-DB v3.3 之前的行为，零开销。
pub struct PassthroughProvider;

impl EmbeddingProvider for PassthroughProvider {
    fn embed(&self, _text: &str) -> Vec<f32> {
        Vec::new()
    }

    fn embed_batch(&self, _texts: &[&str]) -> Vec<Vec<f32>> {
        Vec::new()
    }

    fn dimension(&self) -> usize {
        0
    }

    fn name(&self) -> &str {
        "passthrough"
    }
}

// ========================================================================
// DummyProvider — 简单哈希嵌入（纯 Rust，零依赖）
// ========================================================================

/// 简单哈希嵌入 Provider
///
/// 使用 FNV-1a 哈希将文本映射到固定维度向量，然后归一化。
/// 不用于生产环境，但可以验证 Auto-Embedding 管线是否工作。
///
/// 特性：
///   - 确定性：相同文本 → 相同向量
///   - 快速：~10µs/text
///   - 零依赖：纯 Rust 实现
pub struct DummyProvider {
    dim: usize,
}

impl DummyProvider {
    pub fn new(dim: usize) -> Self {
        DummyProvider { dim }
    }

    /// FNV-1a 哈希
    fn fnv1a_hash(data: &[u8]) -> u64 {
        let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01B3);
        }
        hash
    }

    /// 基于哈希生成伪随机 f32 向量
    fn hash_to_vector(&self, text: &str) -> Vec<f32> {
        let bytes = text.as_bytes();
        let mut vec = Vec::with_capacity(self.dim);
        for i in 0..self.dim {
            // 每个维度用不同的 seed
            let seed = Self::fnv1a_hash(&[
                (i as u64).to_le_bytes().as_slice(),
                bytes,
            ].concat());
            // 映射到 [-1, 1] 然后乘以权重
            let val = ((seed as f64) / (u64::MAX as f64) * 2.0 - 1.0) as f32;
            vec.push(val);
        }

        // 归一化
        let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for v in vec.iter_mut() {
                *v /= norm;
            }
        }

        vec
    }
}

impl EmbeddingProvider for DummyProvider {
    fn embed(&self, text: &str) -> Vec<f32> {
        self.hash_to_vector(text)
    }

    fn dimension(&self) -> usize {
        self.dim
    }

    fn name(&self) -> &str {
        "dummy-hash"
    }
}

// ========================================================================
// RemoteProvider — 远程 API 嵌入
// ========================================================================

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

        let body = json!({
            "input": text,
            "model": self.config.model,
            "encoding_format": "float"
        });

        let resp = self.client
            .post(&self.config.endpoint)
            .header("Authorization", format!("Bearer {}", self.config.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .map_err(|e| format!("HTTP request failed: {}", e))?;

        if !resp.status().is_success() {
            return Err(format!("API returned status: {}", resp.status()));
        }

        let resp_json: serde_json::Value = resp.json()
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
        if let Some(cached) = self.cache.lock().unwrap().get(&hash) {
            return cached.clone();
        }

        // 实际 HTTP 调用（需要 remote-embed feature）
        #[cfg(feature = "remote-embed")]
        {
            match self.call_remote_api(text) {
                Ok(vec) => {
                    self.cache.lock().unwrap().insert(hash, vec.clone());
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
        self.cache.lock().unwrap().insert(hash, vec.clone());

        vec
    }

    fn dimension(&self) -> usize {
        self.config.dimension
    }

    fn name(&self) -> &str {
        #[cfg(feature = "remote-embed")]
        { "remote-api" }
        #[cfg(not(feature = "remote-embed"))]
        { "remote-api-fallback" }
    }
}

// ========================================================================
// AutoEmbedManager — 全局自动嵌入管理器
// ========================================================================

/// 自动嵌入管理器
///
/// 持有当前激活的 EmbeddingProvider，提供统一的嵌入接口。
/// 默认 Passthrough（不做嵌入），可切换为 Dummy/Remote/自定义。
///
/// 使用方式：
///   let mgr = AutoEmbedManager::new();
///   mgr.set_provider(Box::new(DummyProvider::new(128)));
///   let vec = mgr.embed("hello world");
pub struct AutoEmbedManager {
    provider: Box<dyn EmbeddingProvider>,
}

impl AutoEmbedManager {
    /// 创建默认管理器（Passthrough，不做嵌入）
    pub fn new() -> Self {
        AutoEmbedManager {
            provider: Box::new(PassthroughProvider),
        }
    }

    /// 创建带 Dummy Provider 的管理器（用于测试）
    pub fn new_dummy(dim: usize) -> Self {
        AutoEmbedManager {
            provider: Box::new(DummyProvider::new(dim)),
        }
    }

    /// 切换嵌入 Provider
    pub fn set_provider(&mut self, provider: Box<dyn EmbeddingProvider>) {
        self.provider = provider;
    }

    /// 嵌入单条文本
    pub fn embed(&self, text: &str) -> Vec<f32> {
        self.provider.embed(text)
    }

    /// 批量嵌入
    pub fn embed_batch(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        self.provider.embed_batch(texts)
    }

    /// 当前 Provider 的输出维度
    pub fn dimension(&self) -> usize {
        self.provider.dimension()
    }

    /// 是否启用了自动嵌入（非 Passthrough）
    pub fn is_enabled(&self) -> bool {
        self.provider.dimension() > 0
    }

    /// Provider 名称
    pub fn provider_name(&self) -> &str {
        self.provider.name()
    }
}

impl Default for AutoEmbedManager {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// EmbedConfig — 嵌入配置（DSQP 协议扩展用）
// ========================================================================

/// 嵌入配置
///
/// 对应 DSQP 协议中的 `embedding_config` 操作。
/// 用户可通过 DSQP 语句配置自动嵌入策略。
#[derive(Debug, Clone)]
pub struct EmbedConfig {
    /// 是否启用自动嵌入
    pub enabled: bool,
    /// Provider 类型：passthrough / dummy / remote
    pub provider_type: String,
    /// 向量维度
    pub dimension: usize,
    /// 需要自动嵌入的字段名列表
    pub target_fields: Vec<String>,
    /// 远程 API 端点（仅 remote provider）
    pub remote_endpoint: Option<String>,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        EmbedConfig {
            enabled: false,
            provider_type: "passthrough".to_string(),
            dimension: 0,
            target_fields: Vec::new(),
            remote_endpoint: None,
        }
    }
}

impl EmbedConfig {
    /// 创建 Dummy 配置（测试用）
    pub fn dummy(dim: usize, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "dummy".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: None,
        }
    }

    /// 创建 Remote 配置
    pub fn remote(dim: usize, endpoint: &str, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "remote".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: Some(endpoint.to_string()),
        }
    }

    /// 根据配置创建 AutoEmbedManager
    pub fn create_manager(&self) -> AutoEmbedManager {
        if !self.enabled {
            return AutoEmbedManager::new();
        }
        match self.provider_type.as_str() {
            "dummy" => AutoEmbedManager::new_dummy(self.dimension),
            _ => AutoEmbedManager::new(),
        }
    }
}

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_passthrough_provider() {
        let p = PassthroughProvider;
        assert_eq!(p.dimension(), 0);
        assert!(p.embed("hello").is_empty());
        assert_eq!(p.name(), "passthrough");
    }

    #[test]
    fn test_dummy_provider_deterministic() {
        let p = DummyProvider::new(64);
        let v1 = p.embed("hello world");
        let v2 = p.embed("hello world");
        assert_eq!(v1.len(), 64);
        assert_eq!(v1, v2, "same text should produce same vector");
    }

    #[test]
    fn test_dummy_provider_normalized() {
        let p = DummyProvider::new(128);
        let v = p.embed("test text");
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 0.01, "vector should be normalized, norm = {}", norm);
    }

    #[test]
    fn test_dummy_provider_different_texts() {
        let p = DummyProvider::new(64);
        let v1 = p.embed("hello");
        let v2 = p.embed("world");
        assert_ne!(v1, v2, "different texts should produce different vectors");
    }

    #[test]
    fn test_dummy_batch() {
        let p = DummyProvider::new(32);
        let vecs = p.embed_batch(&["a", "b", "c"]);
        assert_eq!(vecs.len(), 3);
        assert_eq!(vecs[0].len(), 32);
    }

    #[test]
    fn test_auto_embed_manager_default() {
        let mgr = AutoEmbedManager::new();
        assert!(!mgr.is_enabled());
        assert_eq!(mgr.provider_name(), "passthrough");
    }

    #[test]
    fn test_auto_embed_manager_dummy() {
        let mgr = AutoEmbedManager::new_dummy(64);
        assert!(mgr.is_enabled());
        assert_eq!(mgr.dimension(), 64);
        let v = mgr.embed("test");
        assert_eq!(v.len(), 64);
    }

    #[test]
    fn test_auto_embed_manager_switch_provider() {
        let mut mgr = AutoEmbedManager::new();
        assert!(!mgr.is_enabled());
        mgr.set_provider(Box::new(DummyProvider::new(128)));
        assert!(mgr.is_enabled());
        assert_eq!(mgr.dimension(), 128);
    }

    #[test]
    fn test_embed_config() {
        let config = EmbedConfig::dummy(64, vec!["content", "title"]);
        assert!(config.enabled);
        assert_eq!(config.dimension, 64);
        assert_eq!(config.target_fields, vec!["content", "title"]);

        let mgr = config.create_manager();
        assert!(mgr.is_enabled());
    }

    #[test]
    fn test_remote_provider_caching() {
        let config = RemoteProviderConfig {
            endpoint: "http://localhost:8080/embed".to_string(),
            api_key: "test".to_string(),
            model: "test-model".to_string(),
            dimension: 32,
            timeout_ms: 5000,
        };
        let p = RemoteProvider::new(config);
        let v1 = p.embed("hello");
        let v2 = p.embed("hello");
        assert_eq!(v1, v2, "cached result should be identical");
        assert_eq!(v1.len(), 32);
    }
}
