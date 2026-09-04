//! Cohere Embedding 插件
//!
//! 支持 Cohere Embed v3 API，支持文本和图片向量化。
//! API 地址：https://api.cohere.com/v1/embed

use pks_plugin_core::embedding::EmbeddingPluginConfig;
use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin};
use pks_plugin_core::registry::{Plugin, PluginCategory};

/// Cohere Embedding 插件
pub struct CohereEmbeddingPlugin {
    dimension: usize,
    #[cfg(feature = "remote-embed")]
    api_key: String,
    #[cfg(feature = "remote-embed")]
    text_model: String,
    #[cfg(feature = "remote-embed")]
    image_model: String,
}

impl CohereEmbeddingPlugin {
    /// 从配置创建插件
    #[cfg_attr(not(feature = "remote-embed"), allow(unused_variables))]
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            dimension: 1024,
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config
                .text_model
                .clone()
                .unwrap_or_else(|| "embed-english-v3.0".into()),
            #[cfg(feature = "remote-embed")]
            image_model: config
                .image_model
                .clone()
                .unwrap_or_else(|| "embed-english-v3.0".into()),
        }
    }
}

impl Plugin for CohereEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:cohere.embed"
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

impl EmbeddingPlugin for CohereEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![ContentType::Text, ContentType::Image]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            ContentType::Image => self.embed_image(content),
            _ => Err(format!("Cohere does not support embedding of {:?} content type", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl CohereEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://api.cohere.com/v1/embed";

        // SSRF 防护：验证URL安全性
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            Err("Cohere embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            // 构造请求体（Cohere API格式）
            let body = serde_json::json!({
                "texts": [text],
                "model": self.text_model,
                "input_type": "search_document"
            });

            // 使用reqwest客户端发送HTTP POST请求
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            // 解析Cohere格式: {"responses": [{"embedding": [...]}]}
            crate::plugin::embedding_impl::response_parse::parse_cohere(&resp_json)
        }
    }

    fn embed_image(&self, image_url: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://api.cohere.com/v1/embed";

        // SSRF 防护：验证URL安全性
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        // 图片URL SSRF防护：验证图片来源URL安全性
        pks_obs::net_guard::validate_safe_url(image_url).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _image_url = image_url;
            Err("Cohere image embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            // 构造请求体（Cohere API格式）
            let body = serde_json::json!({
                "images": [image_url],
                "model": self.image_model,
                "input_type": "search_document"
            });

            // 使用reqwest客户端发送HTTP POST请求
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP request failed: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API returned error status: {}", resp.status()));
            }

            let resp_json: serde_json::Value =
                resp.json().map_err(|e| format!("failed to parse response: {}", e))?;

            // 解析Cohere格式: {"responses": [{"embedding": [...]}]}
            crate::plugin::embedding_impl::response_parse::parse_cohere(&resp_json)
        }
    }
}
