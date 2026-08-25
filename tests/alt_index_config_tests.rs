#![cfg(feature = "learned-index")]
//! storage::alt_index 配置/统计类型集成测试
//! 覆盖 storage/alt_index/index/types.rs：AltIndexConfig（Default + serde）、AltIndexStats（构造 + serde）。

use pks_db::storage::alt_index::{AltIndexConfig, AltIndexStats};

#[test]
fn alt_index_config_default_values() {
    // Act
    let c = AltIndexConfig::default();

    // Assert
    assert_eq!(c.max_error, 8);
    assert!(c.use_art_fallback);
}

#[test]
fn alt_index_config_serde_roundtrip_preserves_fields() {
    // Arrange
    let c = AltIndexConfig {
        max_error: 16,
        use_art_fallback: false,
    };

    // Act
    let v = serde_json::to_value(&c).unwrap();
    let back: AltIndexConfig = serde_json::from_value(v).unwrap();

    // Assert
    assert_eq!(back.max_error, c.max_error);
    assert_eq!(back.use_art_fallback, c.use_art_fallback);
}

#[test]
fn alt_index_stats_serde_roundtrip_preserves_fields() {
    // Arrange
    let s = AltIndexStats {
        num_segments: 3,
        num_keys: 100,
        learned_hits: 80,
        art_hits: 20,
        learned_ratio: 0.8,
    };

    // Act
    let v = serde_json::to_value(&s).unwrap();
    let back: AltIndexStats = serde_json::from_value(v).unwrap();

    // Assert
    assert_eq!(back.num_segments, s.num_segments);
    assert_eq!(back.num_keys, s.num_keys);
    assert_eq!(back.learned_ratio, s.learned_ratio);
}
