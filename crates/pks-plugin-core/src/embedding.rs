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

use crate::registry::Plugin;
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
    #[allow(clippy::should_implement_trait)]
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
#[derive(Debug, Clone, Default)]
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// ContentType from_str 解析矩阵
    #[test]
    fn test_content_type_from_str() {
        assert_eq!(ContentType::from_str("text"), Some(ContentType::Text));
        assert_eq!(ContentType::from_str("TEXT"), Some(ContentType::Text));
        assert_eq!(ContentType::from_str("image"), Some(ContentType::Image));
        assert_eq!(ContentType::from_str("img"), Some(ContentType::Image));
        assert_eq!(ContentType::from_str("audio"), Some(ContentType::Audio));
        assert_eq!(ContentType::from_str("sound"), Some(ContentType::Audio));
        assert_eq!(ContentType::from_str("video"), Some(ContentType::Video));
        assert_eq!(ContentType::from_str("vid"), Some(ContentType::Video));
        assert_eq!(ContentType::from_str("document"), Some(ContentType::Document));
        assert_eq!(ContentType::from_str("doc"), Some(ContentType::Document));
        assert_eq!(ContentType::from_str("pdf"), Some(ContentType::Document));
        assert_eq!(ContentType::from_str("word"), Some(ContentType::Document));
        assert_eq!(ContentType::from_str("unknown"), None);
        assert_eq!(ContentType::from_str(""), None);
    }

    /// ContentType as_str 往返
    #[test]
    fn test_content_type_as_str_roundtrip() {
        for ct in [
            ContentType::Text,
            ContentType::Image,
            ContentType::Audio,
            ContentType::Video,
            ContentType::Document,
        ] {
            let s = ct.as_str();
            assert_eq!(ContentType::from_str(s), Some(ct));
        }
    }

    /// ContentType 变体完整性 + 比较
    #[test]
    fn test_content_type_variants() {
        assert_eq!(ContentType::Text, ContentType::Text);
        assert_ne!(ContentType::Text, ContentType::Image);
    }

    /// EmbeddingPluginConfig 构造与默认值
    #[test]
    fn test_embedding_plugin_config_defaults() {
        let config = EmbeddingPluginConfig::default();
        assert!(config.provider.is_empty());
        assert!(config.api_key.is_none());
        assert!(config.extra.is_empty());
    }

    /// EmbeddingPluginConfig 全字段构造
    #[test]
    fn test_embedding_plugin_config_full() {
        let mut extra = HashMap::new();
        extra.insert("timeout".to_string(), "30".to_string());

        let config = EmbeddingPluginConfig {
            provider: "openai".to_string(),
            api_key: Some("sk-xxx".to_string()),
            text_model: Some("text-embedding-3-small".to_string()),
            image_model: Some("dall-e-3".to_string()),
            audio_model: Some("whisper-1".to_string()),
            video_model: None,
            document_model: Some("doc-layout-reader".to_string()),
            extra,
        };

        assert_eq!(config.provider, "openai");
        assert_eq!(config.api_key, Some("sk-xxx".to_string()));
        assert_eq!(config.text_model.as_deref(), Some("text-embedding-3-small"));
        assert_eq!(config.extra.get("timeout"), Some(&"30".to_string()));
    }
}
