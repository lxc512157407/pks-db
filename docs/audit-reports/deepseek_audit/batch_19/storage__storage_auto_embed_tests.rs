/// auto_embed 模块测试
use crate::storage::auto_embed::{
    AutoEmbedManager, DummyProvider, EmbedConfig, EmbeddingProvider, PassthroughProvider,
    RemoteProvider, RemoteProviderConfig,
};

#[test]
fn test_passthrough_provider() {
    let p = PassthroughProvider;
    assert_eq!(p.dimension(), 0);
    assert!(p.embed("hello").unwrap().is_empty());
    assert_eq!(p.name(), "passthrough");
}

#[test]
fn test_dummy_provider_deterministic() {
    let p = DummyProvider::new(64);
    let v1 = p.embed("hello world").unwrap();
    let v2 = p.embed("hello world").unwrap();
    assert_eq!(v1.len(), 64);
    assert_eq!(v1, v2, "same text should produce same vector");
}

#[test]
fn test_dummy_provider_normalized() {
    let p = DummyProvider::new(128);
    let v = p.embed("test text").unwrap();
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (norm - 1.0).abs() < 0.01,
        "vector should be normalized, norm = {}",
        norm
    );
}

#[test]
fn test_dummy_provider_different_texts() {
    let p = DummyProvider::new(64);
    let v1 = p.embed("hello").unwrap();
    let v2 = p.embed("world").unwrap();
    assert_ne!(v1, v2, "different texts should produce different vectors");
}

#[test]
fn test_dummy_batch() {
    let p = DummyProvider::new(32);
    let vecs = p.embed_batch(&["a", "b", "c"]).unwrap();
    assert_eq!(vecs.len(), 3);
    assert_eq!(vecs[0].len(), 32);
}

#[test]
fn test_auto_embed_manager_default() {
    let mgr = AutoEmbedManager::new();
    assert!(!mgr.is_enabled());
    assert_eq!(mgr.provider_name(), "passthrough");
}

#[test]
fn test_auto_embed_manager_dummy() {
    let mgr = AutoEmbedManager::new_dummy(64);
    assert!(mgr.is_enabled());
    assert_eq!(mgr.dimension(), 64);
    let v = mgr.embed("test").unwrap();
    assert_eq!(v.len(), 64);
}

#[test]
fn test_auto_embed_manager_switch_provider() {
    let mut mgr = AutoEmbedManager::new();
    assert!(!mgr.is_enabled());
    mgr.set_provider(Box::new(DummyProvider::new(128)));
    assert!(mgr.is_enabled());
    assert_eq!(mgr.dimension(), 128);
}

#[test]
fn test_embed_config() {
    let config = EmbedConfig::dummy(64, vec!["content", "title"]);
    assert!(config.enabled);
    assert_eq!(config.dimension, 64);
    assert_eq!(config.target_fields, vec!["content", "title"]);

    let mgr = config.create_manager().unwrap();
    assert!(mgr.is_enabled());
}

#[test]
fn test_remote_provider_caching() {
    let config = RemoteProviderConfig {
        endpoint: "http://localhost:8080/embed".to_string(),
        api_key: "test".to_string(),
        model: "test-model".to_string(),
        dimension: 32,
        timeout_ms: 5000,
        cache_capacity: 10_000,
    };
    let p = RemoteProvider::new(config);
    let v1 = p.embed("hello").unwrap();
    let v2 = p.embed("hello").unwrap();
    assert_eq!(v1, v2, "cached result should be identical");
    assert_eq!(v1.len(), 32);
}
