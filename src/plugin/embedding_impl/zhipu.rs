//! 智谱 AI Embedding 插件
//!
//! 支持智谱 AI 开放平台 API，支持文本向量化。
//! API 地址：https://open.bigmodel.cn/api/paas/v4/embeddings

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

/// 智谱 AI Embedding 插件
pub struct ZhipuEmbeddingPlugin {
    api_key: String,
    text_model: String,
    dimension: usize,
}

impl ZhipuEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            api_key: config.api_key.clone().unwrap_or_default(),
            text_model: config.text_model.clone().unwrap_or_else(|| "embedding-3".into()),
            dimension: 2048,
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
            _ => Err(format!("智谱 AI 不支持 {:?} 类型的向量化", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl ZhipuEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现智谱 AI 文本向量化 API 调用
        // POST https://open.bigmodel.cn/api/paas/v4/embeddings
        // {
        //     "model": "embedding-3",
        //     "input": [text]
        // }
        Err("智谱 AI 文本向量化未实现".into())
    }
}
