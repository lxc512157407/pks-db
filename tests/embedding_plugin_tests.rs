//! Embedding 插件系统测试
//!
//! 测试内容：
//! 1. 插件分类和命名
//! 2. 插件注册和查找
//! 3. 内容类型解析

use pks_db::plugin::{
    ContentType, EmbeddingPlugin, EmbeddingPluginConfig, Plugin, PluginCategory, PluginRegistry,
    CohereEmbeddingPlugin, TongyiEmbeddingPlugin, VolcEngineEmbeddingPlugin,
    ZhipuEmbeddingPlugin, OpenAIEmbeddingPlugin, OllamaEmbeddingPlugin,
};

#[test]
fn test_content_type_from_str() {
    assert_eq!(ContentType::from_str("text"), Some(ContentType::Text));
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
}

#[test]
fn test_content_type_as_str() {
    assert_eq!(ContentType::Text.as_str(), "text");
    assert_eq!(ContentType::Image.as_str(), "image");
    assert_eq!(ContentType::Audio.as_str(), "audio");
    assert_eq!(ContentType::Video.as_str(), "video");
    assert_eq!(ContentType::Document.as_str(), "document");
}

#[test]
fn test_cohere_plugin() {
    let config = EmbeddingPluginConfig {
        provider: "cohere".into(),
        api_key: Some("test-key".into()),
        text_model: Some("embed-english-v3.0".into()),
        image_model: Some("embed-english-v3.0".into()),
        ..Default::default()
    };

    let plugin = CohereEmbeddingPlugin::from_config(&config);

    // 测试 Plugin trait
    assert_eq!(plugin.name(), "embedding:cohere.embed");
    assert_eq!(plugin.version(), (1, 0, 0));
    assert_eq!(plugin.category(), PluginCategory::Embedding);

    // 测试 EmbeddingPlugin trait
    assert!(plugin.supports(ContentType::Text));
    assert!(plugin.supports(ContentType::Image));
    assert!(!plugin.supports(ContentType::Audio));
    assert!(!plugin.supports(ContentType::Video));
    assert!(!plugin.supports(ContentType::Document));

    assert_eq!(plugin.dimension(ContentType::Text), 1024);
    assert_eq!(plugin.dimension(ContentType::Image), 1024);
}

#[test]
fn test_tongyi_plugin() {
    let config = EmbeddingPluginConfig {
        provider: "tongyi".into(),
        api_key: Some("test-key".into()),
        ..Default::default()
    };

    let plugin = TongyiEmbeddingPlugin::from_config(&config);

    // 测试 Plugin trait
    assert_eq!(plugin.name(), "embedding:tongyi.dashscope");
    assert_eq!(plugin.category(), PluginCategory::Embedding);

    // 测试 EmbeddingPlugin trait
    assert!(plugin.supports(ContentType::Text));
    assert!(plugin.supports(ContentType::Image));
    assert!(plugin.supports(ContentType::Audio));
    assert!(plugin.supports(ContentType::Video));
    assert!(!plugin.supports(ContentType::Document));

    assert_eq!(plugin.dimension(ContentType::Text), 1024);
}

#[test]
fn test_volcengine_plugin() {
    let config = EmbeddingPluginConfig {
        provider: "volcengine".into(),
        api_key: Some("test-key".into()),
        ..Default::default()
    };

    let plugin = VolcEngineEmbeddingPlugin::from_config(&config);

    // 测试 Plugin trait
    assert_eq!(plugin.name(), "embedding:volcengine.ark");
    assert_eq!(plugin.category(), PluginCategory::Embedding);

    // 测试 EmbeddingPlugin trait
    assert!(plugin.supports(ContentType::Text));
    assert!(plugin.supports(ContentType::Image));
    assert!(!plugin.supports(ContentType::Audio));
    assert!(!plugin.supports(ContentType::Video));
    assert!(!plugin.supports(ContentType::Document));

    assert_eq!(plugin.dimension(ContentType::Text), 2048);
}

#[test]
fn test_zhipu_plugin() {
    let config = EmbeddingPluginConfig {
        provider: "zhipu".into(),
        api_key: Some("test-key".into()),
        ..Default::default()
    };

    let plugin = ZhipuEmbeddingPlugin::from_config(&config);

    // 测试 Plugin trait
    assert_eq!(plugin.name(), "embedding:zhipu.open");
    assert_eq!(plugin.category(), PluginCategory::Embedding);

    // 测试 EmbeddingPlugin trait
    assert!(plugin.supports(ContentType::Text));
    assert!(!plugin.supports(ContentType::Image));
    assert!(!plugin.supports(ContentType::Audio));
    assert!(!plugin.supports(ContentType::Video));
    assert!(!plugin.supports(ContentType::Document));

    assert_eq!(plugin.dimension(ContentType::Text), 2048);
}

#[test]
fn test_openai_plugin() {
    let config = EmbeddingPluginConfig {
        provider: "openai".into(),
        api_key: Some("test-key".into()),
        ..Default::default()
    };

    let plugin = OpenAIEmbeddingPlugin::from_config(&config);

    // 测试 Plugin trait
    assert_eq!(plugin.name(), "embedding:openai.api");
    assert_eq!(plugin.category(), PluginCategory::Embedding);

    // 测试 EmbeddingPlugin trait
    assert!(plugin.supports(ContentType::Text));
    assert!(!plugin.supports(ContentType::Image));
    assert!(!plugin.supports(ContentType::Audio));
    assert!(!plugin.supports(ContentType::Video));
    assert!(!plugin.supports(ContentType::Document));

    assert_eq!(plugin.dimension(ContentType::Text), 1536);
}

#[test]
fn test_ollama_plugin() {
    let config = EmbeddingPluginConfig {
        provider: "ollama".into(),
        ..Default::default()
    };

    let plugin = OllamaEmbeddingPlugin::from_config(&config);

    // 测试 Plugin trait
    assert_eq!(plugin.name(), "embedding:ollama.local");
    assert_eq!(plugin.category(), PluginCategory::Embedding);

    // 测试 EmbeddingPlugin trait
    assert!(plugin.supports(ContentType::Text));
    assert!(plugin.supports(ContentType::Image));
    assert!(!plugin.supports(ContentType::Audio));
    assert!(!plugin.supports(ContentType::Video));
    assert!(!plugin.supports(ContentType::Document));

    assert_eq!(plugin.dimension(ContentType::Text), 768);
}

#[test]
fn test_plugin_registry_embedding() {
    let registry = PluginRegistry::new();

    // 注册 Cohere 插件
    let config = EmbeddingPluginConfig {
        provider: "cohere".into(),
        api_key: Some("test-key".into()),
        ..Default::default()
    };
    let plugin = CohereEmbeddingPlugin::from_config(&config);
    registry.register(std::sync::Arc::new(plugin)).unwrap();

    // 查找插件
    assert!(registry.contains("embedding:cohere.embed"));
    assert_eq!(
        registry.category_of("embedding:cohere.embed"),
        Some(PluginCategory::Embedding)
    );

    // 按分类查找
    let embedding_plugins = registry.get_by_category(PluginCategory::Embedding);
    assert_eq!(embedding_plugins.len(), 1);
    assert_eq!(embedding_plugins[0], "embedding:cohere.embed");
}
