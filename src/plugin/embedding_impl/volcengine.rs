//! 火山引擎 Embedding 插件
//!
//! 支持火山引擎方舟平台 API，支持文本和图片向量化。
//! API 地址：https://ark.cn-beijing.volces.com/api/v3/embeddings

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

/// 火山引擎 Embedding 插件
pub struct VolcEngineEmbeddingPlugin {
    api_key: String,
    text_model: String,
    image_model: String,
    dimension: usize,
}

impl VolcEngineEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            api_key: config.api_key.clone().unwrap_or_default(),
            text_model: config.text_model.clone().unwrap_or_else(|| "doubao-embedding".into()),
            image_model: config.image_model.clone().unwrap_or_else(|| "doubao-embedding-vision".into()),
            dimension: 2048,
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
        // TODO: 实现火山引擎文本向量化 API 调用
        // POST https://ark.cn-beijing.volces.com/api/v3/embeddings
        // {
        //     "model": "doubao-embedding",
        //     "input": [text]
        // }
        Err("火山引擎文本向量化未实现".into())
    }

    fn embed_image(&self, image_url: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现火山引擎图片向量化 API 调用
        // POST https://ark.cn-beijing.volces.com/api/v3/embeddings
        // {
        //     "model": "doubao-embedding-vision",
        //     "input": {"image": image_url}
        // }
        Err("火山引擎图片向量化未实现".into())
    }
}
