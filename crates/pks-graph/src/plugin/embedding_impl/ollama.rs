//! Ollama Embedding 插件
//!
//! 支持本地 Ollama 服务，支持文本和图片向量化。
//! API 地址：http://localhost:11434/api/embeddings

use pks_plugin_core::embedding::EmbeddingPluginConfig;
use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin};
use pks_plugin_core::registry::{Plugin, PluginCategory};

/// 判断 endpoint 是否指向本地回环（Ollama 默认本地服务，放行不触发 SSRF 拦截）。
/// 审计 12 🟠-3：原 starts_with 前缀匹配可被 localhost.evil.com / 127.0.0.1@evil.com 绕过，
/// 改为精确提取 URL authority host（剥离 scheme/path/userinfo/port）后比对。
fn is_local_loopback_endpoint(endpoint: &str) -> bool {
    let after_scheme = endpoint
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(endpoint);
    let authority = after_scheme
        .split_once('/')
        .map(|(a, _)| a)
        .unwrap_or(after_scheme);
    let host = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    host == "localhost" || host == "127.0.0.1"
}

/// Ollama Embedding 插件
pub struct OllamaEmbeddingPlugin {
    endpoint: String,
    dimension: usize,
    #[cfg(feature = "remote-embed")]
    text_model: String,
    #[cfg(feature = "remote-embed")]
    image_model: String,
}

impl OllamaEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            endpoint: config
                .extra
                .get("endpoint")
                .cloned()
                .unwrap_or_else(|| "http://localhost:11434/api/embeddings".into()),
            dimension: 768,
            #[cfg(feature = "remote-embed")]
            text_model: config
                .text_model
                .clone()
                .unwrap_or_else(|| "nomic-embed-text".into()),
            #[cfg(feature = "remote-embed")]
            image_model: config.image_model.clone().unwrap_or_else(|| "llava".into()),
        }
    }
}

impl Plugin for OllamaEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:ollama.local"
    }

    fn version(&self) -> (u32, u32, u32) {
        (1, 0, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Embedding
    }

    fn as_embedding_plugin(&self) -> Option<&dyn EmbeddingPlugin> {
        Some(self)
    }
}

impl EmbeddingPlugin for OllamaEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![ContentType::Text, ContentType::Image]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            ContentType::Image => self.embed_image(content),
            _ => Err(format!("Ollama does not support embedding of {:?} content type", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl OllamaEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        let endpoint = self.endpoint.as_str();

        // SSRF 防护：验证URL安全性（本地localhost除外）
        if !is_local_loopback_endpoint(endpoint) {
            pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        }

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            Err("Ollama embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            // 构造请求体（Ollama API格式）
            let body = serde_json::json!({
                "model": self.text_model,
                "prompt": text
            });

            // 使用reqwest客户端发送HTTP POST请求
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            // 解析Ollama格式: {"embedding": [...]}
            crate::plugin::embedding_impl::response_parse::parse_ollama(&resp_json)
        }
    }

    fn embed_image(&self, image_path: &str) -> Result<Vec<f32>, String> {
        let endpoint = self.endpoint.as_str();

        // SSRF 防护：本地URL允许
        if !is_local_loopback_endpoint(endpoint) {
            pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        }

        #[cfg(not(feature = "remote-embed"))]
        {
            let _image_path = image_path;
            Err("Ollama image embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            // 构造请求体（Ollama图片API格式）
            let body = serde_json::json!({
                "model": self.image_model,
                "prompt": "describe this image",
                "images": [image_path]
            });

            // 使用reqwest客户端发送HTTP POST请求
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            // 解析Ollama格式: {"embedding": [...]}
            crate::plugin::embedding_impl::response_parse::parse_ollama(&resp_json)
        }
    }
}
