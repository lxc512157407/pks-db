//! Cohere Embedding 插件
//!
//! 支持 Cohere Embed v3 API，支持文本和图片向量化。
//! API 地址：https://api.cohere.com/v1/embed

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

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
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            dimension: 1024,
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config.text_model.clone().unwrap_or_else(|| "embed-english-v3.0".into()),
            #[cfg(feature = "remote-embed")]
            image_model: config.image_model.clone().unwrap_or_else(|| "embed-english-v3.0".into()),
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
            _ => Err(format!("Cohere 不支持 {:?} 类型的向量化", content_type)),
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
        crate::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            return Err("Cohere向量化需要启用remote-embed feature".to_string());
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
                .map_err(|e| format!("创建HTTP客户端失败: {}", e))?;

            let resp = client
                .post(endpoint)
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

            // 解析Cohere格式: {"responses": [{"embedding": [...]}]}
            let embedding = resp_json
                .get("responses")
                .and_then(|r| r.get(0))
                .and_then(|r| r.get("embedding"))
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

    fn embed_image(&self, image_url: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://api.cohere.com/v1/embed";

        // SSRF 防护：验证URL安全性
        crate::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        // 图片URL SSRF防护：验证图片来源URL安全性
        crate::net_guard::validate_safe_url(image_url).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _image_url = image_url;
            return Err("Cohere图片向量化需要启用remote-embed feature".to_string());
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
                .map_err(|e| format!("创建HTTP客户端失败: {}", e))?;

            let resp = client
                .post(endpoint)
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

            // 解析Cohere格式: {"responses": [{"embedding": [...]}]}
            let embedding = resp_json
                .get("responses")
                .and_then(|r| r.get(0))
                .and_then(|r| r.get("embedding"))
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
