//! Embedding 插件系统测试
//!
//! 测试内容：
//! 1. 插件分类和命名
//! 2. 插件注册和查找
//! 3. 内容类型解析

use crate::plugin::{
    CohereEmbeddingPlugin, ContentType, EmbeddingPlugin, EmbeddingPluginConfig,
    OllamaEmbeddingPlugin, OpenAIEmbeddingPlugin, Plugin, PluginCategory, PluginRegistry,
    TongyiEmbeddingPlugin, VolcEngineEmbeddingPlugin, ZhipuEmbeddingPlugin,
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
    assert_eq!(
        ContentType::from_str("document"),
        Some(ContentType::Document)
    );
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

// === 覆盖率补缺：feature 关闭下的 embed/embed_batch/as_embedding_plugin 路径 ===
//
// 六个 Embedding 插件的 embed*() HTTP 体均在 #[cfg(feature="remote-embed")] 下，
// 默认 feature 关闭时不编译；但每个 embed*() 方法的入口 + #[cfg(not(remote-embed))]
// 早返回 Err 分支会编译且此前无测试调用，故全部计为未覆盖。下列用例在离线、无 API Key
// 的条件下驱动这些路径：embed 支持类型 → validate_safe_url(公网端点) 通过 → 早返回
// remote-embed 错误；不支持类型 → embed() 的 `_ =>` 分支；embed_batch → 默认实现逐条
// 调用 embed；as_embedding_plugin → 各 provider 的 override 返回 Some(self)。
// embedding.rs 默认 embed_batch 实现（L74-83）由 embed_batch 调用一并覆盖。

/// 公网示例载荷：embed_text 忽略内容、embed_image/audio/video 经 validate_safe_url
/// 校验内容 URL，故用合法公网 URL 作为统一载荷，确保 SSRF 前置校验通过后进入
/// feature-off 早返回分支。
const FEATURE_OFF_PAYLOAD: &str = "https://example.com/resource";

/// 通用校验：任意 Embedding 插件在默认（remote-embed 关闭）feature 下的 embed 行为。
fn assert_feature_off_embed_paths<P: EmbeddingPlugin>(plugin: &P) {
    let supported = plugin.supported_content_types();
    assert!(!supported.is_empty(), "provider 应至少支持一种内容类型");

    // Plugin::version() — 六个 provider 均声明 (1,0,0)
    assert_eq!(plugin.version(), (1, 0, 0));

    // 每个声明支持的内容类型 → 进入对应 embed_* 方法 → 返回 remote-embed 错误
    for ct in &supported {
        let err = plugin
            .embed(FEATURE_OFF_PAYLOAD, *ct)
            .expect_err("feature 关闭时支持类型的 embed 应返回 Err");
        assert!(
            err.contains("remote-embed"),
            "支持类型 {:?} 应返回 remote-embed 提示，实际: {err}",
            ct
        );
    }

    // 所有 provider 均不支持 Document → embed() 的 `_ =>` 分支
    let err = plugin
        .embed(FEATURE_OFF_PAYLOAD, ContentType::Document)
        .expect_err("不支持的内容类型应返回 Err");
    assert!(
        err.contains("does not support") || err.contains("不支持"),
        "Document 应触发 `_ =>` 不支持错误，实际: {err}"
    );

    // embed_batch 默认实现逐条调用 embed → 整批失败
    let first = supported[0];
    assert!(
        plugin.embed_batch(&["a", "b", "c"], first).is_err(),
        "embed_batch 应随单条 embed 失败而失败"
    );

    // as_embedding_plugin override → Some(self)
    assert!(
        plugin.as_embedding_plugin().is_some(),
        "Embedding 插件应 override as_embedding_plugin 返回 Some"
    );
}

/// Cohere：feature 关闭下 embed/embed_batch/as_embedding_plugin 路径。
#[test]
fn cohere_embed_returns_err_when_feature_off() {
    let plugin = CohereEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "cohere".into(),
        ..Default::default()
    });
    assert_feature_off_embed_paths(&plugin);
}

/// Ollama：feature 关闭下 embed 路径。
#[test]
fn ollama_embed_returns_err_when_feature_off() {
    let plugin = OllamaEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "ollama".into(),
        ..Default::default()
    });
    assert_feature_off_embed_paths(&plugin);
}

/// OpenAI：feature 关闭下 embed 路径。
#[test]
fn openai_embed_returns_err_when_feature_off() {
    let plugin = OpenAIEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "openai".into(),
        ..Default::default()
    });
    assert_feature_off_embed_paths(&plugin);
}

/// 通义：feature 关闭下 embed 路径（覆盖 embed_text/image/audio/video 四个方法）。
#[test]
fn tongyi_embed_returns_err_when_feature_off() {
    let plugin = TongyiEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "tongyi".into(),
        ..Default::default()
    });
    assert_feature_off_embed_paths(&plugin);
}

/// 火山引擎：feature 关闭下 embed 路径。
#[test]
fn volcengine_embed_returns_err_when_feature_off() {
    let plugin = VolcEngineEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "volcengine".into(),
        ..Default::default()
    });
    assert_feature_off_embed_paths(&plugin);
}

/// 智谱：feature 关闭下 embed 路径。
#[test]
fn zhipu_embed_returns_err_when_feature_off() {
    let plugin = ZhipuEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "zhipu".into(),
        ..Default::default()
    });
    assert_feature_off_embed_paths(&plugin);
}

/// embed_batch 空输入边界：默认实现对空切片返回 Ok(空向量)。
#[test]
fn embed_batch_empty_input_returns_empty_ok() {
    let plugin = CohereEmbeddingPlugin::from_config(&EmbeddingPluginConfig {
        provider: "cohere".into(),
        ..Default::default()
    });

    let result = plugin.embed_batch(&[], ContentType::Text);

    assert!(result.is_ok(), "空批次应成功: {:?}", result.err());
    assert!(result.unwrap().is_empty(), "空批次应返回空向量");
}

/// Ollama 配置非本地端点时，embed_text/embed_image 走 SSRF 校验分支（validate_safe_url）。
///
/// 覆盖 ollama.rs embed_text/embed_image 中 `if !endpoint.starts_with("http://localhost:")`
/// 为真时的 validate_safe_url 分支（L78/L141）。OllamaEmbeddingPlugin.endpoint 经
/// `config.extra["endpoint"]` 配置；默认本地端点时该守卫恒假（不可达），非本地端点才触发。
#[test]
fn ollama_validates_non_localhost_endpoint_via_embed() {
    use std::collections::HashMap;

    // Arrange — 配置非本地端点（公网，validate_safe_url 应放行）
    let config = EmbeddingPluginConfig {
        provider: "ollama".into(),
        extra: HashMap::from([(
            "endpoint".to_string(),
            "https://api.example.com/embeddings".to_string(),
        )]),
        ..Default::default()
    };
    let plugin = OllamaEmbeddingPlugin::from_config(&config);

    // Act & Assert — embed_text：非本地端点 → validate_safe_url 分支执行（公网通过）→ cfg-not Err
    let err = plugin
        .embed("payload", ContentType::Text)
        .expect_err("feature 关闭时 embed 应返回 Err");
    assert!(
        err.contains("remote-embed"),
        "非本地端点 SSRF 校验通过后应返回 remote-embed 提示，实际: {err}"
    );

    // embed_image 同理（覆盖 embed_image 的 validate_safe_url 分支）
    let err = plugin
        .embed("https://example.com/image.png", ContentType::Image)
        .expect_err("feature 关闭时图片 embed 应返回 Err");
    assert!(
        err.contains("remote-embed"),
        "图片 embed 非本地端点应返回 remote-embed 提示，实际: {err}"
    );
}
