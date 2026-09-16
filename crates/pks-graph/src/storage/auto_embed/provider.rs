//! 嵌入模型提供者定义
//!
//! 包含 EmbeddingProvider trait、PassthroughProvider（默认透传）
//! 和 DummyProvider（简单哈希嵌入，纯 Rust 实现）。

use std::collections::{HashMap, VecDeque};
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
    ///
    /// B127 真正修复：远程嵌入失败必须通过 Result 传播，禁止 panic 或静默降级。
    fn embed(&self, text: &str) -> Result<Vec<f32>, String>;

    /// 批量嵌入（攒批推理更高效）
    fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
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
    fn embed(&self, _text: &str) -> Result<Vec<f32>, String> {
        Ok(Vec::new())
    }

    // 不再 override embed_batch：原 override 返回 Ok(Vec::new())（0 个向量），
    // 违反 trait 契约"每文本一向量"（默认实现按文本映射），
    // 调用方 zip(texts, vecs) 会静默错位。默认实现语义等价且维度正确。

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

/// DummyProvider 的固定 salt。
///
/// 🔴-2 修复（审计报告 26）：原实现用 `SystemTime::now()` + 全局计数器生成 salt，
/// 导致每次进程重启（乃至每次 `new()`）salt 不同 → 同一文本生成完全不同的向量 →
/// 持久化的 `$vector` 在重启后与新插入的向量不可比较，向量索引静默损坏。
/// 改为固定常量，保证跨重启/跨实例的确定性。（非语义性是 DummyProvider 的已知
/// 设计权衡，文档已说明如需语义级嵌入请切换 RemoteProvider。）
pub const DUMMY_PROVIDER_SALT: u64 = 0xA5A5_A5A5_A5A5_A5A5;

impl DummyProvider {
    pub fn new(dim: usize) -> Self {
        DummyProvider {
            dim,
            salt: DUMMY_PROVIDER_SALT,
        }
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
    fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        Ok(self.hash_to_vector(text))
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
    /// 容量上限（仅在 remote-embed 下用于 insert 的 LRU 驱逐）
    #[cfg(feature = "remote-embed")]
    capacity: usize,
}

impl EmbedCache {
    fn with_capacity(_capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            #[cfg(feature = "remote-embed")]
            capacity: _capacity.max(1),
        }
    }

    fn get(&mut self, hash: u64) -> Option<Vec<f32>> {
        let cached = self.entries.get(&hash).cloned()?;
        self.order.retain(|&key| key != hash);
        self.order.push_back(hash);
        Some(cached)
    }

    #[cfg(feature = "remote-embed")]
    fn insert(&mut self, hash: u64, vec: Vec<f32>) {
        if self.entries.contains_key(&hash) {
            self.order.retain(|&key| key != hash);
        } else if self.entries.len() >= self.capacity {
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
    /// LRU 缓存容量（减少重复 API 调用），默认 10_000
    pub cache_capacity: usize,
}

/// 远程 API 嵌入 Provider
///
/// 调用 OpenAI / Cohere / 自建 embedding API。
/// 使用 HTTP POST 请求，支持 OpenAI 兼容格式。
///
/// 需要启用 feature "remote-embed"（引入 reqwest 依赖）。
/// 未启用时拒绝执行，避免静默降级。
pub struct RemoteProvider {
    config: RemoteProviderConfig,
    /// 失败重试次数（plan23 接线：`EmbedServiceConfig.max_retries` 经引擎启动
    /// 路径 `with_max_retries` 应用）。默认 0 = 单次尝试即失败（B127 fail-fast
    /// 语义不变）。仅在 remote-embed feature 下被读取。
    #[cfg_attr(not(feature = "remote-embed"), allow(dead_code))]
    max_retries: u32,
    /// 缓存：text hash → vector（避免重复调用 API）
    cache: Mutex<EmbedCache>,
    #[cfg(feature = "remote-embed")]
    client: reqwest::blocking::Client,
    /// B127: 降级标记 — 远程 API 不可用或 feature 未启用时置 true，并立即失败
    pub degraded: std::sync::atomic::AtomicBool,
}

impl RemoteProvider {
    pub fn new(config: RemoteProviderConfig) -> Self {
        // 先取出 timeout_ms 和 cache_capacity，避免 config move 进结构体后再使用（E0382）
        #[cfg(feature = "remote-embed")]
        let timeout_ms = config.timeout_ms;
        let cache_capacity = config.cache_capacity;
        RemoteProvider {
            config,
            max_retries: 0,
            cache: Mutex::new(EmbedCache::with_capacity(cache_capacity)),
            #[cfg(feature = "remote-embed")]
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_millis(timeout_ms))
                .redirect(reqwest::redirect::Policy::none()) // A4：禁跟随重定向，堵 redirect SSRF
                .build()
                .unwrap_or_default(),
            degraded: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn text_hash(text: &str) -> u64 {
        DummyProvider::fnv1a_hash(text.as_bytes())
    }

    /// 设置失败重试次数（默认 0 = 不重试）。
    ///
    /// plan23 接线：配置文件 `[embed.<service>].max_retries` 经引擎启动路径
    /// `init_embed_manager` 应用到此处。重试为立即重试（无退避）；全部尝试
    /// 失败后仍按 B127 立即失败并置 degraded，不降级 DummyProvider。
    pub fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// 实际 HTTP 调用远程嵌入 API（需要 remote-embed feature）
    #[cfg(feature = "remote-embed")]
    fn call_remote_api(&self, text: &str) -> Result<Vec<f32>, String> {
        use serde_json::json;

        // A-76 + A4：SSRF 防护——文本校验 + DNS 解析复检（堵 DNS rebinding）
        // 🟠-1：resolve_and_validate 返回解析地址，reqwest 场景暂未 pinning。
        let _safe_addrs = pks_obs::net_guard::resolve_and_validate(&self.config.endpoint)
            .map_err(|e| e.to_string())?;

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
    fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        let hash = Self::text_hash(text);

        // 检查缓存
        if let Ok(mut cache) = self.cache.lock()
            && let Some(cached) = cache.get(hash)
        {
            return Ok(cached);
        }

        // 实际 HTTP 调用（需要 remote-embed feature）；
        // max_retries > 0 时失败立即重试，重试耗尽仍按 B127 失败（不降级）。
        #[cfg(feature = "remote-embed")]
        {
            let mut attempt: u32 = 0;
            loop {
                match self.call_remote_api(text) {
                    Ok(vec) => {
                        if let Ok(mut cache) = self.cache.lock() {
                            cache.insert(hash, vec.clone());
                        }
                        return Ok(vec);
                    }
                    Err(e) => {
                        if attempt >= self.max_retries {
                            self.degraded
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                            return Err(format!(
                                "B127: remote embedding failed after {} attempt(s); silent degradation to DummyProvider is forbidden: {}",
                                attempt + 1,
                                e
                            ));
                        }
                        attempt += 1;
                        tracing::warn!(
                            attempt,
                            retries = self.max_retries,
                            error = %e,
                            "remote embedding failed, retrying immediately"
                        );
                    }
                }
            }
        }

        #[cfg(not(feature = "remote-embed"))]
        {
            self.degraded
                .store(true, std::sync::atomic::Ordering::Relaxed);
            Err("B127: RemoteProvider is configured but the remote-embed feature is disabled; silent degradation to DummyProvider is forbidden".to_string())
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

#[cfg(test)]
mod dummy_provider_determinism_tests {
    use super::*;

    #[test]
    fn fnv1a_known_vector_and_snowball() {
        // FNV-1a 64 位标准测试向量：空串 = offset basis
        assert_eq!(DummyProvider::fnv1a_hash(b""), 0xCBF2_9CE4_8422_2325);
        assert_eq!(DummyProvider::fnv1a_hash(b"a"), 0xAF63_DC4C_8601_EC8C);
        assert_ne!(
            DummyProvider::fnv1a_hash(b"abc"),
            DummyProvider::fnv1a_hash(b"abd"),
            "雪崩"
        );
    }

    #[test]
    fn same_text_same_vector_across_instances() {
        // 🔴-2：固定 salt——跨实例确定性（重启后持久化向量仍可比）
        let a = DummyProvider::new(8);
        let b = DummyProvider::new(8);
        let va = a.embed("hello").unwrap();
        let vb = b.embed("hello").unwrap();
        assert_eq!(va, vb, "跨实例同文本同向量");
    }

    #[test]
    fn different_text_different_vector() {
        let p = DummyProvider::new(16);
        let v1 = p.embed("alpha").unwrap();
        let v2 = p.embed("beta").unwrap();
        assert_ne!(v1, v2, "文本区分度");
    }

    #[test]
    fn embed_dimension_and_normalized() {
        let p = DummyProvider::new(12);
        let v = p.embed("norm probe").unwrap();
        assert_eq!(v.len(), 12);
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "归一化: {norm}");
    }
}
