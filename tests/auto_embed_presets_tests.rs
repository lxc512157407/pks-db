//! Auto-Embed 预设配置测试
//!
//! 测试内容：
//! 1. 预设解析
//! 2. 配置创建
//! 3. 智能降级
//! 4. per-table 配置

use pks_db::storage::auto_embed::{
    EmbedCacheConfig, EmbedFallbackConfig, EmbedGlobalConfig, EmbedPreset, EmbedServiceConfig,
    TableEmbedConfig,
};
use std::str::FromStr;

#[test]
fn test_embed_preset_from_str() {
    // 国内服务
    assert_eq!(EmbedPreset::from_str("zhipu").unwrap(), EmbedPreset::Zhipu);
    assert_eq!(EmbedPreset::from_str("智谱").unwrap(), EmbedPreset::Zhipu);
    assert_eq!(
        EmbedPreset::from_str("tongyi").unwrap(),
        EmbedPreset::Tongyi
    );
    assert_eq!(EmbedPreset::from_str("通义").unwrap(), EmbedPreset::Tongyi);
    assert_eq!(
        EmbedPreset::from_str("volcengine").unwrap(),
        EmbedPreset::VolcEngine
    );
    assert_eq!(
        EmbedPreset::from_str("火山").unwrap(),
        EmbedPreset::VolcEngine
    );
    assert_eq!(
        EmbedPreset::from_str("volc").unwrap(),
        EmbedPreset::VolcEngine
    );
    assert_eq!(
        EmbedPreset::from_str("bytedance").unwrap(),
        EmbedPreset::VolcEngine
    );
    assert_eq!(
        EmbedPreset::from_str("字节").unwrap(),
        EmbedPreset::VolcEngine
    );
    assert_eq!(EmbedPreset::from_str("qwen").unwrap(), EmbedPreset::Qwen);
    assert_eq!(EmbedPreset::from_str("千问").unwrap(), EmbedPreset::Qwen);
    assert_eq!(
        EmbedPreset::from_str("moonshot").unwrap(),
        EmbedPreset::Moonshot
    );
    assert_eq!(
        EmbedPreset::from_str("kimi").unwrap(),
        EmbedPreset::Moonshot
    );
    assert_eq!(EmbedPreset::from_str("baidu").unwrap(), EmbedPreset::Baidu);
    assert_eq!(EmbedPreset::from_str("百度").unwrap(), EmbedPreset::Baidu);
    assert_eq!(EmbedPreset::from_str("wenxin").unwrap(), EmbedPreset::Baidu);
    assert_eq!(
        EmbedPreset::from_str("hunyuan").unwrap(),
        EmbedPreset::Hunyuan
    );
    assert_eq!(EmbedPreset::from_str("混元").unwrap(), EmbedPreset::Hunyuan);
    assert_eq!(
        EmbedPreset::from_str("tencent").unwrap(),
        EmbedPreset::Hunyuan
    );
    assert_eq!(EmbedPreset::from_str("腾讯").unwrap(), EmbedPreset::Hunyuan);
    assert_eq!(
        EmbedPreset::from_str("siliconflow").unwrap(),
        EmbedPreset::SiliconFlow
    );
    assert_eq!(
        EmbedPreset::from_str("硅基").unwrap(),
        EmbedPreset::SiliconFlow
    );
    assert_eq!(
        EmbedPreset::from_str("silicon").unwrap(),
        EmbedPreset::SiliconFlow
    );

    // 本地服务
    assert_eq!(
        EmbedPreset::from_str("ollama").unwrap(),
        EmbedPreset::Ollama
    );
    assert_eq!(
        EmbedPreset::from_str("localai").unwrap(),
        EmbedPreset::LocalAI
    );

    // 海外服务
    assert_eq!(
        EmbedPreset::from_str("openai").unwrap(),
        EmbedPreset::OpenAI
    );
    assert_eq!(
        EmbedPreset::from_str("cohere").unwrap(),
        EmbedPreset::Cohere
    );

    // 特殊值
    assert_eq!(
        EmbedPreset::from_str("passthrough").unwrap(),
        EmbedPreset::Passthrough
    );
    assert_eq!(EmbedPreset::from_str("dummy").unwrap(), EmbedPreset::Dummy);

    // 未知值
    assert!(EmbedPreset::from_str("unknown").is_err());
}

#[test]
fn test_embed_preset_default_dimension() {
    assert_eq!(EmbedPreset::Zhipu.default_dimension(), 2048);
    assert_eq!(EmbedPreset::Tongyi.default_dimension(), 1024);
    assert_eq!(EmbedPreset::VolcEngine.default_dimension(), 2048);
    assert_eq!(EmbedPreset::Qwen.default_dimension(), 1024);
    assert_eq!(EmbedPreset::Moonshot.default_dimension(), 1024);
    assert_eq!(EmbedPreset::Baidu.default_dimension(), 1024);
    assert_eq!(EmbedPreset::Hunyuan.default_dimension(), 1024);
    assert_eq!(EmbedPreset::SiliconFlow.default_dimension(), 1024);
    assert_eq!(EmbedPreset::Ollama.default_dimension(), 768);
    assert_eq!(EmbedPreset::LocalAI.default_dimension(), 1536);
    assert_eq!(EmbedPreset::OpenAI.default_dimension(), 1536);
    assert_eq!(EmbedPreset::Cohere.default_dimension(), 1024);
    assert_eq!(EmbedPreset::Dummy.default_dimension(), 256);
    assert_eq!(EmbedPreset::Passthrough.default_dimension(), 0);
}

#[test]
fn test_embed_preset_is_remote() {
    assert!(EmbedPreset::Zhipu.is_remote());
    assert!(EmbedPreset::Tongyi.is_remote());
    assert!(EmbedPreset::VolcEngine.is_remote());
    assert!(EmbedPreset::Qwen.is_remote());
    assert!(EmbedPreset::Moonshot.is_remote());
    assert!(EmbedPreset::Baidu.is_remote());
    assert!(EmbedPreset::Hunyuan.is_remote());
    assert!(EmbedPreset::SiliconFlow.is_remote());
    assert!(EmbedPreset::OpenAI.is_remote());
    assert!(EmbedPreset::Cohere.is_remote());

    assert!(!EmbedPreset::Ollama.is_remote());
    assert!(!EmbedPreset::LocalAI.is_remote());
    assert!(!EmbedPreset::Dummy.is_remote());
    assert!(!EmbedPreset::Passthrough.is_remote());
}

#[test]
fn test_embed_preset_is_local() {
    assert!(EmbedPreset::Ollama.is_local());
    assert!(EmbedPreset::LocalAI.is_local());

    assert!(!EmbedPreset::Zhipu.is_local());
    assert!(!EmbedPreset::VolcEngine.is_local());
    assert!(!EmbedPreset::Qwen.is_local());
    assert!(!EmbedPreset::Hunyuan.is_local());
    assert!(!EmbedPreset::SiliconFlow.is_local());
    assert!(!EmbedPreset::Dummy.is_local());
    assert!(!EmbedPreset::Passthrough.is_local());
}

#[test]
fn test_embed_service_config_from_preset() {
    let config = EmbedServiceConfig::from_preset(&EmbedPreset::Zhipu);
    assert_eq!(config.provider, "zhipu");
    assert!(config.api_key.is_none());
}

#[test]
fn test_embed_service_config_to_remote_config_without_api_key() {
    let config = EmbedServiceConfig {
        provider: "zhipu".into(),
        api_key: None,
        secret_key: None,
        model: None,
        dimension: None,
        base_url: None,
        batch_size: None,
        timeout_ms: None,
        max_retries: None,
    };

    // 远程服务需要 api_key
    assert!(config.to_remote_config().is_err());
}

#[test]
fn test_embed_service_config_to_remote_config_with_api_key() {
    let config = EmbedServiceConfig {
        provider: "zhipu".into(),
        api_key: Some("test-key".into()),
        secret_key: None,
        model: None,
        dimension: None,
        base_url: None,
        batch_size: None,
        timeout_ms: None,
        max_retries: None,
    };

    let remote_config = config.to_remote_config().unwrap();
    assert_eq!(remote_config.api_key, "test-key");
    assert_eq!(remote_config.model, "embedding-3");
    assert_eq!(remote_config.dimension, 2048);
}

#[test]
fn test_embed_service_config_to_remote_config_with_custom_model() {
    let config = EmbedServiceConfig {
        provider: "openai".into(),
        api_key: Some("test-key".into()),
        secret_key: None,
        model: Some("text-embedding-ada-002".into()),
        dimension: Some(1536),
        base_url: None,
        batch_size: None,
        timeout_ms: None,
        max_retries: None,
    };

    let remote_config = config.to_remote_config().unwrap();
    assert_eq!(remote_config.model, "text-embedding-ada-002");
    assert_eq!(remote_config.dimension, 1536);
}

#[test]
fn test_table_embed_config_default() {
    let config = TableEmbedConfig::default();
    assert_eq!(config.provider, "passthrough");
    assert_eq!(config.dimension, 0);
    assert!(config.vectorize_fields.is_empty());
    assert!(config.skip_fields.is_empty());
}

#[test]
fn test_embed_global_config_default() {
    let config = EmbedGlobalConfig::default();
    assert_eq!(config.provider, "passthrough");
    assert_eq!(config.dimension, 0);
    assert!(config.tables.is_empty());
    assert!(config.cache.enabled);
    assert_eq!(config.cache.capacity, 10000);
    assert_eq!(config.cache.ttl_secs, 3600);
    assert!(config.fallback.enabled);
    assert_eq!(config.fallback.strategy, "bm25");
    assert!(config.fallback.warn_user);
}

#[test]
fn test_embed_global_config_get_table_config() {
    let mut config = EmbedGlobalConfig::default();

    // 添加 per-table 配置
    config.tables.insert(
        "articles".into(),
        TableEmbedConfig {
            provider: "zhipu".into(),
            dimension: 2048,
            vectorize_fields: vec!["title".into(), "content".into()],
            skip_fields: vec!["id".into()],
        },
    );

    // 获取 per-table 配置
    let articles_config = config.get_table_config("articles");
    assert_eq!(articles_config.provider, "zhipu");
    assert_eq!(articles_config.dimension, 2048);
    assert_eq!(articles_config.vectorize_fields.len(), 2);

    // 获取默认配置
    let users_config = config.get_table_config("users");
    assert_eq!(users_config.provider, "passthrough");
    assert_eq!(users_config.dimension, 0);
}

#[test]
fn test_embed_global_config_get_service_config() {
    let mut config = EmbedGlobalConfig::default();

    // 添加服务配置
    config.zhipu = Some(EmbedServiceConfig {
        provider: "zhipu".into(),
        api_key: Some("test-key".into()),
        secret_key: None,
        model: None,
        dimension: None,
        base_url: None,
        batch_size: None,
        timeout_ms: None,
        max_retries: None,
    });

    // 获取服务配置
    let zhipu_config = config.get_service_config("zhipu");
    assert!(zhipu_config.is_some());
    assert_eq!(zhipu_config.unwrap().api_key, Some("test-key".into()));

    // 获取不存在的服务配置
    let openai_config = config.get_service_config("openai");
    assert!(openai_config.is_none());
}

#[test]
fn test_embed_cache_config_default() {
    let config = EmbedCacheConfig::default();
    assert!(config.enabled);
    assert_eq!(config.capacity, 10000);
    assert_eq!(config.ttl_secs, 3600);
}

#[test]
fn test_embed_fallback_config_default() {
    let config = EmbedFallbackConfig::default();
    assert!(config.enabled);
    assert_eq!(config.strategy, "bm25");
    assert!(config.warn_user);
}
