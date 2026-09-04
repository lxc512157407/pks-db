//! 智谱 AI Embedding 插件
//!
//! 支持智谱 AI 开放平台 API，支持文本向量化。
//! API 地址：https://open.bigmodel.cn/api/paas/v4/embeddings

use pks_plugin_core::embedding::EmbeddingPluginConfig;
use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin};
use pks_plugin_core::registry::{Plugin, PluginCategory};

/// 智谱 AI Embedding 插件
pub struct ZhipuEmbeddingPlugin {
    dimension: usize,
    #[cfg(feature = "remote-embed")]
    api_key: String,
    #[cfg(feature = "remote-embed")]
    text_model: String,
}

impl ZhipuEmbeddingPlugin {
    /// 从配置创建插件
    #[cfg_attr(not(feature = "remote-embed"), allow(unused_variables))]
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            dimension: 2048,
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config
                .text_model
                .clone()
                .unwrap_or_else(|| "embedding-3".into()),
        }
    }
}

impl Plugin for ZhipuEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:zhipu.open"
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

impl EmbeddingPlugin for ZhipuEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![ContentType::Text]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            _ => Err(format!("Zhipu AI does not support embedding of {:?} content type", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl ZhipuEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://open.bigmodel.cn/api/paas/v4/embeddings";

        // SSRF 防护
        pks_obs::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            Err("Zhipu AI embedding requires the remote-embed feature".to_string())
        }

        #[cfg(feature = "remote-embed")]
        {
            let body = serde_json::json!({
                "model": self.text_model,
                "input": [text]
            });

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

            crate::plugin::embedding_impl::response_parse::parse_data_embedding(&resp_json)
        }
    }
}
