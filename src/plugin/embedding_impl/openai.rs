//! OpenAI Embedding 插件
//!
//! 支持 OpenAI Embedding API，支持文本向量化。
//! API 地址：https://api.openai.com/v1/embeddings

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

/// OpenAI Embedding 插件
pub struct OpenAIEmbeddingPlugin {
    api_key: String,
    text_model: String,
    dimension: usize,
}

impl OpenAIEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            api_key: config.api_key.clone().unwrap_or_default(),
            text_model: config.text_model.clone().unwrap_or_else(|| "text-embedding-3-small".into()),
            dimension: 1536,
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
        // TODO: 实现 OpenAI 文本向量化 API 调用
        // POST https://api.openai.com/v1/embeddings
        // {
        //     "model": "text-embedding-3-small",
        //     "input": [text]
        // }
        Err("OpenAI 文本向量化未实现".into())
    }
}
