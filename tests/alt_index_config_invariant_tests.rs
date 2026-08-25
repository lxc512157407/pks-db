#![cfg(feature = "learned-index")]
//! storage::alt_index 配置/统计 serde 不变量（铁律 29 阶段 2 加固）
//! AltIndexConfig / AltIndexStats serde 往返保持字段（随机 max_error / ratio）。

use proptest::prelude::*;

use pks_db::storage::alt_index::{AltIndexConfig, AltIndexStats};

proptest! {
    /// 不变量 1：AltIndexConfig serde 往返保持 max_error / use_art_fallback
    #[test]
    fn alt_index_config_serde_roundtrip(
        max_error in 0usize..10_000usize,
        use_art_fallback in any::<bool>(),
    ) {
        let c = AltIndexConfig {
            max_error,
            use_art_fallback,
        };
        let v = serde_json::to_value(&c).unwrap();
        let back: AltIndexConfig = serde_json::from_value(v).unwrap();
        prop_assert_eq!(back.max_error, c.max_error);
        prop_assert_eq!(back.use_art_fallback, c.use_art_fallback);
    }

    /// 不变量 2：AltIndexStats serde 往返保持 num_segments / num_keys / learned_ratio
    #[test]
    fn alt_index_stats_serde_roundtrip(
        num_segments in 0u64..5_000u64,
        num_keys in 0u64..1_000_000u64,
        learned_ratio in 0.0f64..1.0f64,
    ) {
        let s = AltIndexStats {
            num_segments: num_segments as usize,
            num_keys: num_keys as usize,
            learned_hits: 0,
            art_hits: 0,
            learned_ratio,
        };
        let v = serde_json::to_value(&s).unwrap();
        let back: AltIndexStats = serde_json::from_value(v).unwrap();
        prop_assert_eq!(back.num_segments, s.num_segments);
        prop_assert_eq!(back.num_keys, s.num_keys);
        prop_assert_eq!(back.learned_ratio, s.learned_ratio);
    }
}

#[test]
fn alt_index_config_default_is_art_fallback_on() {
    // 不变量 3：默认配置 use_art_fallback=true、max_error=8（稳定默认）
    let d = AltIndexConfig::default();
    assert!(d.use_art_fallback);
    assert_eq!(d.max_error, 8);
}
