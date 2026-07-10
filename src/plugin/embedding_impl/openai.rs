//! OpenAI Embedding 插件
//!
//! 支持 OpenAI Embedding API，支持文本向量化。
//! API 地址：https://api.openai.com/v1/embeddings

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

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
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config.text_model.clone().unwrap_or_else(|| "text-embedding-3-small".into()),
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
            _ => Err(format!("OpenAI 不支持 {:?} 类型的向量化", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl OpenAIEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        // SSRF 防护：验证URL安全性
        crate::net_guard::validate_safe_url(&self.endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            // 当 feature 未启用时，这些变量显示为未使用，添加下划线前缀
            let _text = text;
            return Err("OpenAI向量化需要启用remote-embed feature".to_string());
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
                .map_err(|e| format!("创建HTTP客户端失败: {}", e))?;

            let resp = client
                .post(&self.endpoint)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .map_err(|e| format!("HTTP请求失败: {}", e))?;

            if !resp.status().is_success() {
                return Err(format!("API返回错误状态: {}", resp.status()));
            }

            let resp_json: serde_json::Value = resp
                .json()
                .map_err(|e| format!("解析响应失败: {}", e))?;

            // 解析OpenAI格式: {"data": [{"embedding": [...]}]}
            let embedding = resp_json
                .get("data")
                .and_then(|d| d.get(0))
                .and_then(|d| d.get("embedding"))
                .and_then(|e| e.as_array())
                .ok_or_else(|| "无效的响应格式".to_string())?;

            let vec: Vec<f32> = embedding
                .iter()
                .filter_map(|v| v.as_f64())
                .map(|v| v as f32)
                .collect();

            if vec.is_empty() {
                return Err("向量化结果为空".to_string());
            }

            Ok(vec)
        }
    }
}
