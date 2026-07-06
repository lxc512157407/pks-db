//! 阿里通义千问 Embedding 插件
//!
//! 支持 DashScope API，支持文本、图片、音频、视频向量化。
//! API 地址：https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding

use crate::plugin::registry::{Plugin, PluginCategory};
use crate::plugin::embedding::{ContentType, EmbeddingPlugin};
use crate::plugin::embedding::EmbeddingPluginConfig;

/// 阿里通义千问 Embedding 插件
pub struct TongyiEmbeddingPlugin {
    api_key: String,
    text_model: String,
    image_model: String,
    audio_model: String,
    video_model: String,
    dimension: usize,
}

impl TongyiEmbeddingPlugin {
    /// 从配置创建插件
    pub fn from_config(config: &EmbeddingPluginConfig) -> Self {
        Self {
            api_key: config.api_key.clone().unwrap_or_default(),
            text_model: config.text_model.clone().unwrap_or_else(|| "text-embedding-v3".into()),
            image_model: config.image_model.clone().unwrap_or_else(|| "multimodal-embedding-v1".into()),
            audio_model: config.audio_model.clone().unwrap_or_else(|| "qwen-audio".into()),
            video_model: config.video_model.clone().unwrap_or_else(|| "qwen-vl".into()),
            dimension: 1024,
        }
    }
}

impl Plugin for TongyiEmbeddingPlugin {
    fn name(&self) -> &str {
        "embedding:tongyi.dashscope"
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

impl EmbeddingPlugin for TongyiEmbeddingPlugin {
    fn supported_content_types(&self) -> Vec<ContentType> {
        vec![
            ContentType::Text,
            ContentType::Image,
            ContentType::Audio,
            ContentType::Video,
        ]
    }

    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String> {
        match content_type {
            ContentType::Text => self.embed_text(content),
            ContentType::Image => self.embed_image(content),
            ContentType::Audio => self.embed_audio(content),
            ContentType::Video => self.embed_video(content),
            _ => Err(format!("阿里通义不支持 {:?} 类型的向量化", content_type)),
        }
    }

    fn dimension(&self, _content_type: ContentType) -> usize {
        self.dimension
    }
}

impl TongyiEmbeddingPlugin {
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现 DashScope 文本向量化 API 调用
        // POST https://dashscope.aliyuncs.com/api/v1/services/embeddings/text-embedding
        // {
        //     "model": "text-embedding-v3",
        //     "input": {"texts": [text]},
        //     "parameters": {"dimension": 1024}
        // }
        Err("阿里通义文本向量化未实现".into())
    }

    fn embed_image(&self, image_url: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现 DashScope 多模态向量化 API 调用
        // POST https://dashscope.aliyuncs.com/api/v1/services/embeddings/multimodal-embedding
        // {
        //     "model": "multimodal-embedding-v1",
        //     "input": {"image": image_url}
        // }
        Err("阿里通义图片向量化未实现".into())
    }

    fn embed_audio(&self, audio_url: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现 DashScope 音频向量化 API 调用
        Err("阿里通义音频向量化未实现".into())
    }

    fn embed_video(&self, video_url: &str) -> Result<Vec<f32>, String> {
        // TODO: 实现 DashScope 视频向量化 API 调用
        Err("阿里通义视频向量化未实现".into())
    }
}
