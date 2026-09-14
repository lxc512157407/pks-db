//! pks-config 配置层属性测试
//!
//! Plan41 §11.18：proptest 扩面——配置 crate（此前 0 proptest）
//!
//! 属性清单：
//! 1. ConfigOverride::apply 无操作语义：空覆盖（全 None）→ base 原样返回
//! 2. ConfigOverride::apply 覆盖确定性：同一 (override, base) 二元组 → 同一结果
//! 3. ConfigOverride::apply Some 字段精确覆盖——覆盖值必须出现在结果里
//! 4. ConfigHierarchy 三级覆盖优先级：table > instance > global
//! 5. TOML 序列化往返：PksConfig → TOML → PksConfig 等值还原
//! 6. ConfigOverride serde 往返

use pks_config::{ConfigHierarchy, ConfigOverride, PksConfig};
use pks_config::override_types::BitcaskConfigOverride;
use proptest::prelude::*;

/// 任意 BitcaskConfigOverride（Option 字段全组合探索）
fn any_bitcask_override() -> impl Strategy<Value = pks_config::BitcaskConfigOverride> {
    use pks_config::BitcaskConfigOverride;
    (
        proptest::option::of(proptest::num::u64::ANY),
        proptest::option::of(proptest::num::usize::ANY),
        proptest::option::of(proptest::num::u64::ANY),
        proptest::option::of(proptest::num::u64::ANY),
        proptest::option::of(proptest::bool::ANY),
        proptest::option::of("[a-z]{1,8}".prop_map(|s| s)),
        proptest::option::of(proptest::bool::ANY),
    )
        .prop_map(|(a, b, c, d, e, f, g)| BitcaskConfigOverride {
            region_size_mb: a,
            gc_threshold_regions: b,
            flush_interval_ms: c,
            batch_buffer_kb: d,
            enable_encryption: e,
            crypto_provider: f,
            enable_compression: g,
        })
}

proptest! {
    /// 属性 1：空覆盖 → base 原样返回（None 字段不覆盖语义）
    #[test]
    fn prop_empty_override_is_identity(seed in proptest::num::u64::ANY) {
        let mut base = PksConfig::default();
        base.bitcask.flush_interval_ms = 100 + seed % 50;

        let empty = ConfigOverride::default();
        let applied = empty.apply(&base);
        prop_assert_eq!(applied, base, "empty override must be identity");
    }

    /// 属性 2：覆盖应用确定性
    #[test]
    fn prop_override_apply_deterministic(
        ovr in any_bitcask_override(),
        seed in proptest::num::u64::ANY,
    ) {
        let mut base = PksConfig::default();
        base.bitcask.flush_interval_ms = 10 + seed % 100;

        let mut ovr_full = ConfigOverride::default();
        ovr_full.bitcask = Some(ovr.clone());

        let r1 = ovr_full.apply(&base);
        let r2 = ovr_full.apply(&base);
        prop_assert_eq!(r1, r2, "apply must be deterministic");
    }

    /// 属性 3：Some 字段精确覆盖——覆盖值必须出现在结果里
    #[test]
    fn prop_override_some_fields_take_effect(
        flush_ms in proptest::num::u64::ANY,
        region_mb in proptest::num::u64::ANY,
    ) {
        let base = PksConfig::default();

        use pks_config::override_types::BitcaskConfigOverride;
        let mut ovr = ConfigOverride::default();
        ovr.bitcask = Some(BitcaskConfigOverride {
            flush_interval_ms: Some(flush_ms),
            region_size_mb: Some(region_mb),
            ..Default::default()
        });

        let applied = ovr.apply(&base);
        prop_assert_eq!(applied.bitcask.flush_interval_ms, flush_ms);
        prop_assert_eq!(applied.bitcask.region_size_mb, region_mb);
    }

    /// 属性 4：TOML 往返等值
    #[test]
    fn prop_toml_roundtrip(seed in proptest::num::u64::ANY) {
        let mut cfg = PksConfig::default();
        cfg.bitcask.flush_interval_ms = seed % 5000;
        cfg.hnsw.m = 8 + (seed % 32) as usize;

        let toml_str = toml::to_string(&cfg).expect("serialize");
        let back: PksConfig = toml::from_str(&toml_str).expect("deserialize");
        prop_assert_eq!(cfg, back, "TOML roundtrip must preserve config");
    }

    /// 属性 5：ConfigOverride serde 往返（二进制持久化前身的 JSON 面）
    #[test]
    fn prop_override_serde_roundtrip(ovr in any_bitcask_override()) {
        let mut full = ConfigOverride::default();
        full.bitcask = Some(ovr.clone());

        let json = serde_json::to_string(&full).expect("serialize");
        let back: ConfigOverride = serde_json::from_str(&json).expect("deserialize");
        prop_assert_eq!(full, back, "ConfigOverride JSON roundtrip");
    }
}

/// 确定性枚举：三级覆盖优先级 table > instance > global
#[cfg(test)]
mod hierarchy_tests {
    use super::*;
    use pks_config::override_types::BitcaskConfigOverride;

    fn override_with_flush(ms: u64) -> ConfigOverride {
        let mut ovr = ConfigOverride::default();
        ovr.bitcask = Some(BitcaskConfigOverride {
            flush_interval_ms: Some(ms),
            ..Default::default()
        });
        ovr
    }

    #[test]
    fn table_overrides_instance_and_global() {
        let mut h = ConfigHierarchy::new(PksConfig::default());
        h.set_instance("inst1", override_with_flush(11));
        h.set_table("t1", override_with_flush(22));

        let resolved = h.get(Some("inst1"), Some("t1"));
        assert_eq!(resolved.bitcask.flush_interval_ms, 22, "table must win");
    }

    #[test]
    fn instance_overrides_global() {
        let mut h = ConfigHierarchy::new(PksConfig::default());
        h.set_instance("inst1", override_with_flush(33));

        let resolved = h.get(Some("inst1"), None);
        assert_eq!(resolved.bitcask.flush_interval_ms, 33, "instance must apply over global default");
    }

    #[test]
    fn missing_layers_fall_back_to_global() {
        let mut global = PksConfig::default();
        global.bitcask.flush_interval_ms = 77;
        let h = ConfigHierarchy::new(global);

        let resolved = h.get(Some("nonexistent"), Some("unknown"));
        assert_eq!(resolved.bitcask.flush_interval_ms, 77, "must fall back to global");
    }

    #[test]
    fn hierarchy_binary_roundtrip() {
        let mut h = ConfigHierarchy::new(PksConfig::default());
        h.set_instance("i1", override_with_flush(42));
        h.set_table("t1", override_with_flush(99));

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("hierarchy.bin");
        h.save_binary(&path).expect("save");
        let back = ConfigHierarchy::load_binary(&path).expect("load");
        assert_eq!(h, back, "binary roundtrip must preserve hierarchy");
    }
}
