//! ConfigOverride 单元测试（S1.25 迁移自 src/config/override.rs）
//!
//! 注意：ConfigOverride 属于操作层类型，按 DSQP 铁律只能用二进制序列化
//! （postcard 经 `pks_codec` 适配层），不能用 TOML。原内嵌测试用
//! `toml::from_str` 违反了该铁律，迁移时已修正为二进制往返；
//! 后续 bincode→postcard 迁移将底层切换到 `pks_codec`。
use pks_db::config::{Bm25ConfigOverride, ConfigOverride, PksConfig};
use pks_db::storage::binary_codec;

/// ConfigOverride 经二进制序列化往返后字段一致，且合法零值（b=0.0）保留
#[test]
fn override_serde_roundtrip() {
    let original = ConfigOverride {
        bm25: Some(Bm25ConfigOverride {
            k1: Some(2.0),
            b: Some(0.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let bytes = binary_codec::serialize(&original).expect("序列化失败");
    let restored: ConfigOverride = binary_codec::deserialize(&bytes).expect("反序列化失败");
    assert_eq!(original, restored);
    // 合法零值保留
    let bm25 = restored.bm25.expect("bm25 覆盖应存在");
    assert_eq!(bm25.k1, Some(2.0));
    assert_eq!(bm25.b, Some(0.0));
}

/// apply 将显式零值（b=0.0）应用到 base，不被默认值覆盖
#[test]
fn override_apply_preserves_zero_values() {
    let mut base = PksConfig::default();
    base.bm25.b = 0.75;

    let o = ConfigOverride {
        bm25: Some(Bm25ConfigOverride {
            b: Some(0.0),
            ..Default::default()
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);
    assert!((applied.bm25.b - 0.0).abs() < f32::EPSILON);
}

/// apply 对 None 字段回退到 base 值
#[test]
fn override_apply_none_falls_back() {
    let mut base = PksConfig::default();
    base.bm25.k1 = 1.2;

    let o = ConfigOverride::default();
    let applied = o.apply(&base);
    assert!((applied.bm25.k1 - 1.2).abs() < f32::EPSILON);
}
