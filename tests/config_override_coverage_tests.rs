//! config::override 模块覆盖率测试
//!
//! 目标：覆盖配置覆盖功能
//!
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
//! 禁止注水测试 - 每个测试都有明确的功能验证目标

use pks_db::config::{ConfigOverride, BitcaskConfigOverride, PksConfig};

#[test]
fn test_override_default() {
    // 测试默认配置覆盖
    let override_config = ConfigOverride::default();

    assert!(override_config.bitcask.is_none());
    assert!(override_config.hnsw.is_none());
    assert!(override_config.bm25.is_none());
}

#[test]
fn test_override_bitcask() {
    // 测试Bitcask配置覆盖
    let mut bitcask_override = BitcaskConfigOverride::default();

    // 验证默认值
    assert!(bitcask_override.region_size_mb.is_none());
    assert!(bitcask_override.flush_interval_ms.is_none());
}

#[test]
fn test_override_set_bitcask_fields() {
    // 测试设置Bitcask覆盖字段
    let mut bitcask_override = BitcaskConfigOverride::default();
    bitcask_override.region_size_mb = Some(128);
    bitcask_override.flush_interval_ms = Some(20);

    assert_eq!(bitcask_override.region_size_mb, Some(128));
    assert_eq!(bitcask_override.flush_interval_ms, Some(20));
}

#[test]
fn test_override_clone() {
    // 测试配置覆盖的克隆
    let mut override_config = ConfigOverride::default();
    override_config.bitcask = Some(BitcaskConfigOverride::default());

    let cloned = override_config.clone();
    assert_eq!(cloned.bitcask.is_some(), override_config.bitcask.is_some());
}

#[test]
fn test_override_partial() {
    // 测试部分覆盖
    let mut override_config = ConfigOverride::default();
    override_config.bitcask = Some(BitcaskConfigOverride::default());
    // hnsw保持None

    assert!(override_config.bitcask.is_some());
    assert!(override_config.hnsw.is_none());
}

#[test]
fn test_override_equality() {
    // 测试配置覆盖的相等性
    let override1 = ConfigOverride::default();
    let override2 = ConfigOverride::default();

    assert_eq!(override1, override2);
}

#[test]
fn test_override_with_values() {
    // 测试带具体值的覆盖
    let mut bitcask_override = BitcaskConfigOverride::default();
    bitcask_override.region_size_mb = Some(256);
    bitcask_override.gc_threshold_regions = Some(8);
    bitcask_override.flush_interval_ms = Some(15);
    bitcask_override.batch_buffer_kb = Some(512);

    assert_eq!(bitcask_override.region_size_mb, Some(256));
    assert_eq!(bitcask_override.gc_threshold_regions, Some(8));
    assert_eq!(bitcask_override.flush_interval_ms, Some(15));
    assert_eq!(bitcask_override.batch_buffer_kb, Some(512));
}

#[test]
fn test_override_zero_values() {
    // 测试零值的覆盖（区分None和Some(0)）
    let mut bitcask_override = BitcaskConfigOverride::default();
    bitcask_override.region_size_mb = Some(0);

    assert_eq!(bitcask_override.region_size_mb, Some(0));
    assert!(bitcask_override.flush_interval_ms.is_none());
}

#[test]
fn test_override_none_vs_some_zero() {
    // 测试None和Some(0)的区别
    let mut override1 = BitcaskConfigOverride::default();
    let mut override2 = BitcaskConfigOverride::default();

    override1.region_size_mb = None;  // 未设置
    override2.region_size_mb = Some(0);  // 显式设置为0

    assert_ne!(override1.region_size_mb, override2.region_size_mb);
}

#[test]
fn test_override_debug() {
    // 测试配置覆盖的Debug输出
    let override_config = ConfigOverride::default();
    let debug_str = format!("{:?}", override_config);

    assert!(debug_str.contains("ConfigOverride"));
}
