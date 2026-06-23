//! 嵌入模型提供者定义
//!
//! 包含 EmbeddingProvider trait、PassthroughProvider（默认透传）
//! 和 DummyProvider（简单哈希嵌入，纯 Rust 实现）。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_EMBED_CACHE_ENTRIES: usize = 10_000;
static DUMMY_PROVIDER_SALT_COUNTER: AtomicU64 = AtomicU64::new(0);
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
///   - 实例内确定性：同一 Provider 实例中相同文本 → 相同向量
///   - 快速：~10µs/text
///   - 零依赖：纯 Rust 实现
pub struct DummyProvider {
    dim: usize,
    salt: u64,
}

impl DummyProvider {
    pub fn new(dim: usize) -> Self {
        DummyProvider {
            dim,
            salt: Self::generate_salt(),
        }
    }

    fn generate_salt() -> u64 {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_else(|e| {
                // B128: 系统时间异常时记录告警，依赖 counter 保证盐值唯一性
                tracing::warn!(
                    error = %e,
                    "B128: 系统时间异常，DummyProvider 盐值依赖原子计数器保证唯一性"
                );
                std::time::Duration::ZERO
            });
        // B128: counter 是单调递增的原子计数器，即使 duration 为零也能保证盐值唯一
        let counter = DUMMY_PROVIDER_SALT_COUNTER.fetch_add(1, Ordering::Relaxed);
        Self::fnv1a_hash(
            &[
                duration.as_nanos().to_le_bytes().as_slice(),
                counter.to_le_bytes().as_slice(),
            ]
            .concat(),
        )
    }

    /// FNV-1a 哈希
    pub fn fnv1a_hash(data: &[u8]) -> u64 {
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
            // 每个维度用不同的 seed，并混入实例级 salt，避免跨实例指纹一致。
            let seed = Self::fnv1a_hash(
                &[
                    self.salt.to_le_bytes().as_slice(),
                    (i as u64).to_le_bytes().as_slice(),
                    bytes,
                ]
                .concat(),
            );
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

struct EmbedCache {
    entries: HashMap<u64, Vec<f32>>,
    order: VecDeque<u64>,
}

impl EmbedCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, hash: u64) -> Option<Vec<f32>> {
        let cached = self.entries.get(&hash).cloned()?;
        self.order.retain(|&key| key != hash);
        self.order.push_back(hash);
        Some(cached)
    }

    fn insert(&mut self, hash: u64, vec: Vec<f32>) {
        if self.entries.contains_key(&hash) {
            self.order.retain(|&key| key != hash);
        } else if self.entries.len() >= MAX_EMBED_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }

        self.order.push_back(hash);
        self.entries.insert(hash, vec);
    }
}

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
    cache: Mutex<EmbedCache>,
    #[cfg(feature = "remote-embed")]
    client: reqwest::blocking::Client,
}

impl RemoteProvider {
    pub fn new(config: RemoteProviderConfig) -> Self {
        // 先取出 timeout_ms，避免 config move 进结构体后再使用（E0382）
        #[cfg(feature = "remote-embed")]
        let timeout_ms = config.timeout_ms;
        RemoteProvider {
            config,
            cache: Mutex::new(EmbedCache::new()),
            #[cfg(feature = "remote-embed")]
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_millis(timeout_ms))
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

        // A-76：SSRF 防护——拦截内网/回环/云元数据地址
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
        if let Ok(mut cache) = self.cache.lock() {
            if let Some(cached) = cache.get(hash) {
                return cached;
            }
        }

        // 实际 HTTP 调用（需要 remote-embed feature）
        #[cfg(feature = "remote-embed")]
        {
            match self.call_remote_api(text) {
                Ok(vec) => {
                    if let Ok(mut cache) = self.cache.lock() {
                        cache.insert(hash, vec.clone());
                    }
                    return vec;
                }
                Err(e) => {
                    // M18 修复：远程 API 失败时不缓存降级结果，防止缓存投毒
                    tracing::error!(
                        "Remote embedding failed: {}, 降级为 DummyProvider（不缓存降级结果）",
                        e
                    );
                    let dummy = DummyProvider::new(self.config.dimension);
                    return dummy.embed(text);
                }
            }
        }

        // 回退到 Dummy 实现（仅 feature 未启用时）
        #[cfg(not(feature = "remote-embed"))]
        {
            tracing::error!(
                "RemoteProvider 已配置但 remote-embed feature 未启用，静默降级为 DummyProvider。请在 Cargo.toml 启用 remote-embed feature 或更换 provider 配置"
            );
            let dummy = DummyProvider::new(self.config.dimension);
            let vec = dummy.embed(text);
            // feature 未启用时的降级可以缓存（不是 API 故障）
            if let Ok(mut cache) = self.cache.lock() {
                cache.insert(hash, vec.clone());
            }
            return vec;
        }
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
