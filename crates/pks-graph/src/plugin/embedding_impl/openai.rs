//! OpenAI Embedding 插件
//!
//! 支持 OpenAI Embedding API，支持文本向量化。
//! API 地址：https://api.openai.com/v1/embeddings

use pks_plugin_core::embedding::EmbeddingPluginConfig;
use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin};
use pks_plugin_core::registry::{Plugin, PluginCategory};

/// OpenAI Embedding 插件
pub struct OpenAIEmbeddingPlugin {
    dimension: usize,
    endpoint: String,
    #[cfg(feature = "remote-embed")]
    api_key: String,
    #[cfg(feature = "remote-embed")]
    text_model: String,
}

impl OpenAIEmbeddingPlugin {
    /// 从配置创建插件
    #[cfg_attr(not(feature = "remote-embed"), allow(unused_variables))]
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config
                .text_model
                .clone()
                .unwrap_or_else(|| "text-embedding-3-small".into()),
            dimension: 1536,
            endpoint: "https://api.openai.com/v1/embeddings".to_string(),
        }
    }
}

impl Plugin for OpenAIEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:openai.api"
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

impl EmbeddingPlugin for OpenAIEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![ContentType::Text]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            _ => Err(format!("OpenAI does not support embedding of {:?} content type", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl OpenAIEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        // SSRF 防护：验证URL安全性
        pks_obs::net_guard::validate_safe_url(&self.endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            // 当 feature 未启用时，这些变量显示为未使用，添加下划线前缀
            let _text = text;
            Err("OpenAI embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            // 构造请求体（OpenAI API格式）
            let body = serde_json::json!({
                "input": [text],
                "model": self.text_model,
                "encoding_format": "float"
            });

            // 使用reqwest客户端发送HTTP POST请求
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| format!("failed to create HTTP client: {}", e))?;

            let resp = client
                .post(&self.endpoint)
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

            // 解析OpenAI格式: {"data": [{"embedding": [...]}]}
            crate::plugin::embedding_impl::response_parse::parse_data_embedding(&resp_json)
        }
    }
}
