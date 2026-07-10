//! Ollama Embedding 插件
//!
//! 支持本地 Ollama 服务，支持文本和图片向量化。
//! API 地址：http://localhost:11434/api/embeddings

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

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
            endpoint: config.extra.get("endpoint")
                .cloned()
                .unwrap_or_else(|| "http://localhost:11434".into()),
            dimension: 768,
            #[cfg(feature = "remote-embed")]
            text_model: config.text_model.clone().unwrap_or_else(|| "nomic-embed-text".into()),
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
            _ => Err(format!("Ollama 不支持 {:?} 类型的向量化", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl OllamaEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        let endpoint = "http://localhost:11434/api/embeddings";

        // SSRF 防护：验证URL安全性（本地localhost除外）
        if !endpoint.starts_with("http://localhost:") && !endpoint.starts_with("http://127.0.0.1:") {
            crate::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        }

        #[cfg(not(feature = "remote-embed"))]
        {
            let _text = text;
            return Err("Ollama向量化需要启用remote-embed feature".to_string());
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
                .map_err(|e| format!("创建HTTP客户端失败: {}", e))?;

            let resp = client
                .post(endpoint)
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

            // 解析Ollama格式: {"embedding": [...]}
            let embedding = resp_json
                .get("embedding")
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

    fn embed_image(&self, image_path: &str) -> Result<Vec<f32>, String> {
        let endpoint = "http://localhost:11434/api/embeddings";

        // SSRF 防护：本地URL允许
        if !endpoint.starts_with("http://localhost:") && !endpoint.starts_with("http://127.0.0.1:") {
            crate::net_guard::validate_safe_url(endpoint).map_err(|e| e.to_string())?;
        }

        #[cfg(not(feature = "remote-embed"))]
        {
            let _image_path = image_path;
            return Err("Ollama图片向量化需要启用remote-embed feature".to_string());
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
                .map_err(|e| format!("创建HTTP客户端失败: {}", e))?;

            let resp = client
                .post(endpoint)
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

            // 解析Ollama格式: {"embedding": [...]}
            let embedding = resp_json
                .get("embedding")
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
