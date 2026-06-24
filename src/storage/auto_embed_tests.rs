use super::*;

#[test]
fn test_passthrough_provider() {
    let p = PassthroughProvider;
    assert_eq!(p.dimension(), 0);
    assert!(p.embed("hello").expect("passthrough embed 应成功").is_empty());
    assert_eq!(p.name(), "passthrough");
}

#[test]
fn test_dummy_provider_deterministic() {
    let p = DummyProvider::new(64);
    let v1 = p.embed("hello world").expect("dummy embed 应成功");
    let v2 = p.embed("hello world").expect("dummy embed 应成功");
    assert_eq!(v1.len(), 64);
    assert_eq!(v1, v2, "same text should produce same vector");
}

#[test]
fn test_dummy_provider_normalized() {
    let p = DummyProvider::new(128);
    let v = p.embed("test text").expect("dummy embed 应成功");
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 0.01, "vector should be normalized, norm = {}", norm);
}

#[test]
fn test_dummy_provider_different_texts() {
    let p = DummyProvider::new(64);
    let v1 = p.embed("hello").expect("dummy embed 应成功");
    let v2 = p.embed("world").expect("dummy embed 应成功");
    assert_ne!(v1, v2, "different texts should produce different vectors");
}

#[test]
fn test_dummy_batch() {
    let p = DummyProvider::new(32);
    let vecs = p.embed_batch(&["a", "b", "c"]).expect("dummy batch embed 应成功");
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
    let v = mgr.embed("test").expect("manager embed 应成功");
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

    let mgr = config.create_manager().expect("create_manager should succeed for valid config");
    assert!(mgr.is_enabled());
}

#[test]
fn remote_provider_without_feature_returns_error() {
    let config = super::auto_embed_remote::RemoteProviderConfig {
        endpoint: "http://localhost:8080/embed".to_string(),
        api_key: "test".to_string(),
        model: "test-model".to_string(),
        dimension: 32,
        timeout_ms: 5000,
    };
    let p = super::auto_embed_remote::RemoteProvider::new(config);
    let err = p.embed("hello").expect_err("remote provider 未启用 feature 时应返回错误");
    assert!(err.contains("B127"), "错误应说明 B127，实际: {}", err);
}
