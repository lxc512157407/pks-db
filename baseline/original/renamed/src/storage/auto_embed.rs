/// Auto-Embedding 鑷姩鍚戦噺鍖栫绾?///
/// 璁捐鍘熷垯锛?///   - 闆朵镜鍏ワ細榛樿 PassthroughProvider锛堜笉鍋氫换浣曞祵鍏ワ級锛岀幇鏈変唬鐮佹棤鍙樺寲
///   - 宓屽叆寮忎紭鍏堬細DummyProvider 绾?Rust 鏈湴鎺ㄧ悊锛岄浂澶栭儴渚濊禆
///   - 鍙墿灞曪細EmbeddingProvider trait 鏀寔 ONNX/REST/鑷畾涔夊疄鐜?///   - 鎵归噺鍙嬪ソ锛歟mbed_batch() 鏀寔鏀掓壒鍚庝竴娆℃€ф帹鐞?///
/// 涓夌 Provider锛?///   1. PassthroughProvider 鈥?榛樿锛岀洿鎺ラ€忎紶鐢ㄦ埛鎻愪緵鐨勫悜閲忥紙闆跺紑閿€锛?///   2. DummyProvider 鈥?绠€鍗曞搱甯屽祵鍏ワ紝绾?Rust锛岀敤浜庢祴璇曞拰婕旂ず
///   3. RemoteProvider 鈥?璋冪敤杩滅▼ API锛圤penAI/Cohere 绛夛級锛岄渶瑕?`remote-embed` feature
///
/// 鍐欏叆璺緞闆嗘垚锛?///   HybridSearcher::insert() 鈫?妫€娴?text 瀛楁 鈫?provider.embed(text) 鈫?鑷姩鐢熸垚鍚戦噺

use std::collections::HashMap;
use std::sync::Mutex;
#[cfg(feature = "remote-embed")]
use std::time::Duration;

// ========================================================================
// EmbeddingProvider trait 鈥?缁熶竴宓屽叆鎺ュ彛
// ========================================================================

/// 宓屽叆妯″瀷鎻愪緵鑰?trait
///
/// 鎵€鏈夊祵鍏ユā鍨嬶紙ONNX/Remote/Dummy锛夐兘瀹炵幇姝ゆ帴鍙ｃ€?/// 璋冪敤鏂归€氳繃 `embed()` / `embed_batch()` 鑾峰彇鍚戦噺銆?pub trait EmbeddingProvider: Send + Sync {
    /// 宓屽叆鍗曟潯鏂囨湰锛岃繑鍥炲悜閲?    fn embed(&self, text: &str) -> Vec<f32>;

    /// 鎵归噺宓屽叆锛堟敀鎵规帹鐞嗘洿楂樻晥锛?    fn embed_batch(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        texts.iter().map(|t| self.embed(t)).collect()
    }

    /// 杈撳嚭鍚戦噺缁村害
    fn dimension(&self) -> usize;

    /// Provider 鍚嶇О
    fn name(&self) -> &str;
}

// ========================================================================
// PassthroughProvider 鈥?榛樿锛岄€忎紶鐢ㄦ埛鍚戦噺
// ========================================================================

/// 閫忎紶 Provider锛堥粯璁わ級
///
/// 涓嶅仛浠讳綍宓屽叆锛岀敤鎴烽渶瑕佽嚜宸辨彁渚涘悜閲忋€?/// 杩欐槸 PKS-DB v3.3 涔嬪墠鐨勮涓猴紝闆跺紑閿€銆?pub struct PassthroughProvider;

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
// DummyProvider 鈥?绠€鍗曞搱甯屽祵鍏ワ紙绾?Rust锛岄浂渚濊禆锛?// ========================================================================

/// 绠€鍗曞搱甯屽祵鍏?Provider
///
/// 浣跨敤 FNV-1a 鍝堝笇灏嗘枃鏈槧灏勫埌鍥哄畾缁村害鍚戦噺锛岀劧鍚庡綊涓€鍖栥€?/// 涓嶇敤浜庣敓浜х幆澧冿紝浣嗗彲浠ラ獙璇?Auto-Embedding 绠＄嚎鏄惁宸ヤ綔銆?///
/// 鐗规€э細
///   - 纭畾鎬э細鐩稿悓鏂囨湰 鈫?鐩稿悓鍚戦噺
///   - 蹇€燂細~10碌s/text
///   - 闆朵緷璧栵細绾?Rust 瀹炵幇
pub struct DummyProvider {
    dim: usize,
}

impl DummyProvider {
    pub fn new(dim: usize) -> Self {
        DummyProvider { dim }
    }

    /// FNV-1a 鍝堝笇
    fn fnv1a_hash(data: &[u8]) -> u64 {
        let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01B3);
        }
        hash
    }

    /// 鍩轰簬鍝堝笇鐢熸垚浼殢鏈?f32 鍚戦噺
    fn hash_to_vector(&self, text: &str) -> Vec<f32> {
        let bytes = text.as_bytes();
        let mut vec = Vec::with_capacity(self.dim);
        for i in 0..self.dim {
            // 姣忎釜缁村害鐢ㄤ笉鍚岀殑 seed
            let seed = Self::fnv1a_hash(&[
                (i as u64).to_le_bytes().as_slice(),
                bytes,
            ].concat());
            // 鏄犲皠鍒?[-1, 1] 鐒跺悗涔樹互鏉冮噸
            let val = ((seed as f64) / (u64::MAX as f64) * 2.0 - 1.0) as f32;
            vec.push(val);
        }

        // 褰掍竴鍖?        let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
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
// RemoteProvider 鈥?杩滅▼ API 宓屽叆
// ========================================================================

/// 杩滅▼ API 宓屽叆 Provider 閰嶇疆
pub struct RemoteProviderConfig {
    /// API 绔偣 URL
    pub endpoint: String,
    /// API Key
    pub api_key: String,
    /// 妯″瀷鍚嶇О
    pub model: String,
    /// 杈撳嚭缁村害
    pub dimension: usize,
    /// 璇锋眰瓒呮椂锛堟绉掞級
    pub timeout_ms: u64,
}

/// 杩滅▼ API 宓屽叆 Provider
///
/// 璋冪敤 OpenAI / Cohere / 鑷缓 embedding API銆?/// 浣跨敤 HTTP POST 璇锋眰锛屾敮鎸?OpenAI 鍏煎鏍煎紡銆?///
/// 闇€瑕佸惎鐢?feature "remote-embed"锛堝紩鍏?reqwest 渚濊禆锛夈€?/// 鏈惎鐢ㄦ椂鍥為€€鍒?DummyProvider 瀹炵幇銆?pub struct RemoteProvider {
    config: RemoteProviderConfig,
    /// 缂撳瓨锛歵ext hash 鈫?vector锛堥伩鍏嶉噸澶嶈皟鐢?API锛?    cache: Mutex<HashMap<u64, Vec<f32>>>,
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

    /// 瀹為檯 HTTP 璋冪敤杩滅▼宓屽叆 API锛堥渶瑕?remote-embed feature锛?    #[cfg(feature = "remote-embed")]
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

        // 瑙ｆ瀽 OpenAI 鍏煎鏍煎紡: {"data": [{"embedding": [...]}]}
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

        // 妫€鏌ョ紦瀛?        if let Some(cached) = self.cache.lock().unwrap().get(&hash) {
            return cached.clone();
        }

        // 瀹為檯 HTTP 璋冪敤锛堥渶瑕?remote-embed feature锛?        #[cfg(feature = "remote-embed")]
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

        // 鍥為€€鍒?Dummy 瀹炵幇
        let dummy = DummyProvider::new(self.config.dimension);
        let vec = dummy.embed(text);

        // 缂撳瓨缁撴灉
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
// AutoEmbedManager 鈥?鍏ㄥ眬鑷姩宓屽叆绠＄悊鍣?// ========================================================================

/// 鑷姩宓屽叆绠＄悊鍣?///
/// 鎸佹湁褰撳墠婵€娲荤殑 EmbeddingProvider锛屾彁渚涚粺涓€鐨勫祵鍏ユ帴鍙ｃ€?/// 榛樿 Passthrough锛堜笉鍋氬祵鍏ワ級锛屽彲鍒囨崲涓?Dummy/Remote/鑷畾涔夈€?///
/// 浣跨敤鏂瑰紡锛?///   let mgr = AutoEmbedManager::new();
///   mgr.set_provider(Box::new(DummyProvider::new(128)));
///   let vec = mgr.embed("hello world");
pub struct AutoEmbedManager {
    provider: Box<dyn EmbeddingProvider>,
}

impl AutoEmbedManager {
    /// 鍒涘缓榛樿绠＄悊鍣紙Passthrough锛屼笉鍋氬祵鍏ワ級
    pub fn new() -> Self {
        AutoEmbedManager {
            provider: Box::new(PassthroughProvider),
        }
    }

    /// 鍒涘缓甯?Dummy Provider 鐨勭鐞嗗櫒锛堢敤浜庢祴璇曪級
    pub fn new_dummy(dim: usize) -> Self {
        AutoEmbedManager {
            provider: Box::new(DummyProvider::new(dim)),
        }
    }

    /// 鍒囨崲宓屽叆 Provider
    pub fn set_provider(&mut self, provider: Box<dyn EmbeddingProvider>) {
        self.provider = provider;
    }

    /// 宓屽叆鍗曟潯鏂囨湰
    pub fn embed(&self, text: &str) -> Vec<f32> {
        self.provider.embed(text)
    }

    /// 鎵归噺宓屽叆
    pub fn embed_batch(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        self.provider.embed_batch(texts)
    }

    /// 褰撳墠 Provider 鐨勮緭鍑虹淮搴?    pub fn dimension(&self) -> usize {
        self.provider.dimension()
    }

    /// 鏄惁鍚敤浜嗚嚜鍔ㄥ祵鍏ワ紙闈?Passthrough锛?    pub fn is_enabled(&self) -> bool {
        self.provider.dimension() > 0
    }

    /// Provider 鍚嶇О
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
// EmbedConfig 鈥?宓屽叆閰嶇疆锛圖SQP 鍗忚鎵╁睍鐢級
// ========================================================================

/// 宓屽叆閰嶇疆
///
/// 瀵瑰簲 DSQP 鍗忚涓殑 `embedding_config` 鎿嶄綔銆?/// 鐢ㄦ埛鍙€氳繃 DSQP 璇彞閰嶇疆鑷姩宓屽叆绛栫暐銆?#[derive(Debug, Clone)]
pub struct EmbedConfig {
    /// 鏄惁鍚敤鑷姩宓屽叆
    pub enabled: bool,
    /// Provider 绫诲瀷锛歱assthrough / dummy / remote
    pub provider_type: String,
    /// 鍚戦噺缁村害
    pub dimension: usize,
    /// 闇€瑕佽嚜鍔ㄥ祵鍏ョ殑瀛楁鍚嶅垪琛?    pub target_fields: Vec<String>,
    /// 杩滅▼ API 绔偣锛堜粎 remote provider锛?    pub remote_endpoint: Option<String>,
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
    /// 鍒涘缓 Dummy 閰嶇疆锛堟祴璇曠敤锛?    pub fn dummy(dim: usize, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "dummy".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: None,
        }
    }

    /// 鍒涘缓 Remote 閰嶇疆
    pub fn remote(dim: usize, endpoint: &str, fields: Vec<&str>) -> Self {
        EmbedConfig {
            enabled: true,
            provider_type: "remote".to_string(),
            dimension: dim,
            target_fields: fields.iter().map(|s| s.to_string()).collect(),
            remote_endpoint: Some(endpoint.to_string()),
        }
    }

    /// 鏍规嵁閰嶇疆鍒涘缓 AutoEmbedManager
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
// 娴嬭瘯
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
