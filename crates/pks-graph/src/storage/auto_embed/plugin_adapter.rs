//! Embedding 插件 → AutoEmbedProvider 适配器
//!
//! 将 `EmbeddingPlugin` trait 适配为 `EmbeddingProvider` trait，
//! 使 `auto_embed` 系统可以直接使用 `embedding_impl` 中的云厂商插件。

use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin};
use crate::storage::auto_embed::provider::EmbeddingProvider;

/// 将 `Arc<dyn EmbeddingPlugin>` 包装为 `EmbeddingProvider`
///
/// 所有文本嵌入统一使用 `ContentType::Text`。
/// 如果底层插件不支持 Text 类型，embed 会返回 Err。
pub struct PluginEmbeddingProvider {
    plugin: std::sync::Arc<dyn EmbeddingPlugin>,
}

impl PluginEmbeddingProvider {
    /// 从插件引用创建适配器
    pub fn new(plugin: std::sync::Arc<dyn EmbeddingPlugin>) -> Self {
        Self { plugin }
    }
}

impl EmbeddingProvider for PluginEmbeddingProvider {
    fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        self.plugin.embed(text, ContentType::Text)
    }

    fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        // EmbeddingPlugin::embed_batch 接收 &[&str] + ContentType
        self.plugin.embed_batch(texts, ContentType::Text)
    }

    fn dimension(&self) -> usize {
        self.plugin.dimension(ContentType::Text)
    }

    fn name(&self) -> &str {
        self.plugin.name()
    }
}
