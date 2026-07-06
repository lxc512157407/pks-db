//! Embedding 插件 trait — 向量化服务的抽象接口
//!
//! 所有 Embedding 服务（Cohere、阿里通义、火山引擎、LlamaIndex、Ollama 等）
//! 均需实现此 trait，由 PluginRegistry 统一管理，用户按配置选择服务。
//!
//! 设计原则：
//!   - 数据库核心只负责存储和搜索向量
//!   - Embedding 插件负责将内容转换为向量
//!   - 支持多种内容类型（文本、图片、音频、视频、文档）
//!   - 支持云厂商 API、AI 框架、本地模型

use crate::plugin::registry::{Plugin, PluginCategory};
use std::collections::HashMap;

/// 内容类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContentType {
    /// 文本
    Text,
    /// 图片（URL 或 base64）
    Image,
    /// 音频（URL 或 base64）
    Audio,
    /// 视频（URL 或 base64）
    Video,
    /// 文档（PDF/Word/HTML）
    Document,
}

impl ContentType {
    /// 从字符串解析
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "text" => Some(Self::Text),
            "image" | "img" => Some(Self::Image),
            "audio" | "sound" => Some(Self::Audio),
            "video" | "vid" => Some(Self::Video),
            "document" | "doc" | "pdf" | "word" => Some(Self::Document),
            _ => None,
        }
    }

    /// 转换为字符串
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Document => "document",
        }
    }
}

/// Embedding 插件接口
///
/// 所有 Embedding 服务必须实现此 trait。
/// 继承 Plugin trait，提供向量化能力。
pub trait EmbeddingPlugin: Plugin {
    /// 支持的内容类型
    fn supported_content_types(&self) -> Vec<ContentType>;

    /// 向量化单条内容
    ///
    /// # 参数
    /// - `content`: 内容（文本、图片 URL、音频 URL 等）
    /// - `content_type`: 内容类型
    ///
    /// # 返回
    /// 向量（Vec<f32>）
    fn embed(&self, content: &str, content_type: ContentType) -> Result<Vec<f32>, String>;

    /// 批量向量化
    fn embed_batch(
        &self,
        contents: &[&str],
        content_type: ContentType,
    ) -> Result<Vec<Vec<f32>>, String> {
        contents
            .iter()
            .map(|c| self.embed(c, content_type))
            .collect()
    }

    /// 向量维度
    fn dimension(&self, content_type: ContentType) -> usize;

    /// 是否支持指定内容类型
    fn supports(&self, content_type: ContentType) -> bool {
        self.supported_content_types().contains(&content_type)
    }
}

/// Embedding 插件配置
#[derive(Debug, Clone)]
pub struct EmbeddingPluginConfig {
    /// 插件名称（如 "cohere", "zhipu", "volcengine"）
    pub provider: String,
    /// API Key
    pub api_key: Option<String>,
    /// 文本模型
    pub text_model: Option<String>,
    /// 图片模型
    pub image_model: Option<String>,
    /// 音频模型
    pub audio_model: Option<String>,
    /// 视频模型
    pub video_model: Option<String>,
    /// 文档模型
    pub document_model: Option<String>,
    /// 自定义配置
    pub extra: HashMap<String, String>,
}

impl Default for EmbeddingPluginConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            api_key: None,
            text_model: None,
            image_model: None,
            audio_model: None,
            video_model: None,
            document_model: None,
            extra: HashMap::new(),
        }
    }
}
