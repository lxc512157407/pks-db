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
    text_model: String,
    image_model: String,
    dimension: usize,
}

impl OllamaEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            endpoint: config.extra.get("endpoint")
                .cloned()
                .unwrap_or_else(|| "http://localhost:11434".into()),
            text_model: config.text_model.clone().unwrap_or_else(|| "nomic-embed-text".into()),
            image_model: config.image_model.clone().unwrap_or_else(|| "llava".into()),
            dimension: 768,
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
        // TODO: 实现 Ollama 文本向量化 API 调用
        // POST http://localhost:11434/api/embeddings
        // {
        //     "model": "nomic-embed-text",
        //     "prompt": text
        // }
        Err("Ollama 文本向量化未实现".into())
    }

    fn embed_image(&self, image_path: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现 Ollama 图片向量化 API 调用
        // POST http://localhost:11434/api/embeddings
        // {
        //     "model": "llava",
        //     "prompt": "describe this image",
        //     "images": [image_path]
        // }
        Err("Ollama 图片向量化未实现".into())
    }
}
