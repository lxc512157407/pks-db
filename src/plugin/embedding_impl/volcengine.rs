//! 火山引擎 Embedding 插件
//!
//! 支持火山引擎方舟平台 API，支持文本和图片向量化。
//! API 地址：https://ark.cn-beijing.volces.com/api/v3/embeddings

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

/// 火山引擎 Embedding 插件
pub struct VolcEngineEmbeddingPlugin {
    dimension: usize,
    #[cfg(feature = "remote-embed")]
    api_key: String,
    #[cfg(feature = "remote-embed")]
    text_model: String,
    #[cfg(feature = "remote-embed")]
    image_model: String,
}

impl VolcEngineEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            dimension: 2048,
            #[cfg(feature = "remote-embed")]
            api_key: config.api_key.clone().unwrap_or_default(),
            #[cfg(feature = "remote-embed")]
            text_model: config.text_model.clone().unwrap_or_else(|| "doubao-embedding".into()),
            #[cfg(feature = "remote-embed")]
            image_model: config.image_model.clone().unwrap_or_else(|| "doubao-embedding-vision".into()),
        }
    }
}

impl Plugin for VolcEngineEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:volcengine.ark"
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

impl EmbeddingPlugin for VolcEngineEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![ContentType::Text, ContentType::Image]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            ContentType::Image => self.embed_image(content),
            _ => Err(format!("火山引擎不支持 {:?} 类型的向量化", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl VolcEngineEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://ark.cn-beijing.volces.com/api/v3/embeddings";

        // SSRF 防护
        crate::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            return Err("火山引擎向量化需要启用remote-embed feature".to_string());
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

    fn embed_image(&self, image_url: &str) -> Result<Vec<f32>, String> {
        let endpoint = "https://ark.cn-beijing.volces.com/api/v3/embeddings";

        // SSRF 防护
        crate::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        crate::net_guard::validate_safe_url(image_url).map_err(|e| e.to_string())?;

        #[cfg(not(feature = "remote-embed"))]
        {
            let _image_url = image_url;
            return Err("火山引擎图片向量化需要启用remote-embed feature".to_string());
        }

        #[cfg(feature = "remote-embed")]
        {
            let body = serde_json::json!({
                "model": self.image_model,
                "input": {
                    "image": image_url
                }
            });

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
