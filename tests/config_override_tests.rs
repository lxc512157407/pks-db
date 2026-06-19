//! ConfigOverride 单元测试（S1.25 迁移自 src/config/override.rs）
//!
//! 注意：ConfigOverride 属于操作层类型，按 DSQP 铁律只能用 bincode
//! 序列化，不能用 TOML。原内嵌测试用 toml::from_str 违反了该铁律，
//! 迁移时已修正为 bincode 往返。
use pks_db::config::{Bm25ConfigOverride, ConfigOverride, PksConfig};

/// ConfigOverride 经 bincode 往返后字段一致，且合法零值（b=0.0）保留
#[test]
fn override_serde_bincode_roundtrip() {
    let original = ConfigOverride {
        bm25: Some(Bm25ConfigOverride {
            k1: Some(2.0),
            b: Some(0.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let bytes = bincode::serialize(&original).expect("bincode 序列化失败");
    let restored: ConfigOverride = bincode::deserialize(&bytes).expect("bincode 反序列化失败");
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
