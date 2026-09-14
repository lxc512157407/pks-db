/// 分层存储测试
use super::*;
use crate::columnar_store::{ColumnBlock, ColumnValue};
use crate::pax_compress::CompressConfig;
use crate::tiered_store::config::{Tier, TieredConfig};
use crate::tiered_store::warm_block::estimate_column_size;

/// 辅助函数：从值列表创建 ColumnBlock（TypedColumn 迁移后走 from_values）
fn make_column(values: Vec<ColumnValue>) -> ColumnBlock {
    let col = ColumnBlock::from_values(values);
    col
}

#[test]
fn test_estimate_column_size() {
    let col = make_column(vec![
        ColumnValue::I64(42),
        ColumnValue::I64(100),
        ColumnValue::Null,
    ]);
    let size = estimate_column_size(&col);
    assert!(size > 0);
    // 2 * 9 (Int64) + 1 (Null) + 3 (null_bitmap) + 64 (overhead) = 86
    assert_eq!(size, 86);
}

#[test]
fn test_warm_block_roundtrip() {
    let columns = vec![
        make_column(vec![
            ColumnValue::I64(1),
            ColumnValue::I64(2),
            ColumnValue::I64(3),
        ]),
        make_column(vec![
            ColumnValue::Str("hello".into()),
            ColumnValue::Str("world".into()),
            ColumnValue::Null,
        ]),
    ];

    let warm = WarmBlock::from_columns(
        0,
        vec![1, 2, 3],
        vec![false, false, false],
        3,
        &columns,
        &CompressConfig::default(),
    );
    assert!(warm.original_size > 0);
    assert!(warm.compressed_size > 0);

    // 解压回来
    let decompressed = warm.decompress().unwrap();
    assert_eq!(decompressed.len(), 2);
    assert_eq!(decompressed[0].data.len(), 3);
    assert!(matches!(decompressed[0].data.get(0), Some(ColumnValue::I64(1))));
    assert_eq!(decompressed[1].data.len(), 3);
    assert!(matches!(decompressed[1].data.get(0), Some(ColumnValue::Str(_))));
}

#[test]
fn test_tiered_store_basic() {
    let config = TieredConfig {
        hot_budget: 1000,
        warm_budget: 2000,
        compress_config: CompressConfig::default(),
        ..Default::default()
    };
    let mut store = TieredStore::new(config);

    store.register_hot(0, 400);
    store.register_hot(1, 400);
    store.register_hot(2, 400); // 总共 1200 > 1000

    assert!(store.hot_over_budget());
    assert_eq!(store.hot_blocks.len(), 3);
    assert_eq!(store.stats().hot_blocks, 3);
}

#[test]
fn test_tiered_store_demote() {
    let config = TieredConfig {
        hot_budget: 500,
        warm_budget: 5000,
        compress_config: CompressConfig::default(),
        ..Default::default()
    };
    let mut store = TieredStore::new(config);

    store.register_hot(0, 300);
    store.register_hot(1, 300); // 600 > 500

    let needs = store.needs_demotion();
    assert!(!needs.is_empty());
    assert_eq!(needs[0], 0); // 最老的先降级

    let columns = vec![make_column(vec![ColumnValue::I64(1), ColumnValue::I64(2)])];
    store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);

    assert_eq!(store.tier_of(0), Tier::Warm);
    assert_eq!(store.tier_of(1), Tier::Hot);
    assert_eq!(store.stats().demotions, 1);
}

#[test]
fn test_tiered_store_promote() {
    let config = TieredConfig {
        hot_budget: 10000,
        warm_budget: 10000,
        compress_config: CompressConfig::default(),
        ..Default::default()
    };
    let mut store = TieredStore::new(config);

    let columns = vec![make_column(vec![
        ColumnValue::I64(42),
        ColumnValue::I64(99),
    ])];
    store.demote_block(5, vec![1, 2], vec![false, false], 2, &columns);
    assert_eq!(store.tier_of(5), Tier::Warm);

    let (decompressed, keys, _deleted, row_count): (Vec<ColumnBlock>, _, _, _) =
        store.promote_block(5).unwrap();
    assert_eq!(store.tier_of(5), Tier::Hot);
    assert_eq!(keys, vec![1, 2]);
    assert_eq!(row_count, 2);
    assert_eq!(decompressed.len(), 1);
    assert_eq!(store.stats().promotions, 1);
}

#[test]
fn test_tiered_store_evict() {
    let config = TieredConfig {
        hot_budget: 10000,
        warm_budget: 1, // 极小预算，确保超预算,
        compress_config: CompressConfig::default(),
        ..Default::default()
    };
    let mut store = TieredStore::new(config);

    let columns = vec![make_column(vec![ColumnValue::I64(1), ColumnValue::I64(2)])];
    store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);
    store.demote_block(1, vec![3, 4], vec![false, false], 2, &columns);

    assert!(store.warm_over_budget());
    let evicted = store.evict_over_budget();
    assert!(!evicted.is_empty());
    assert_eq!(store.tier_of(evicted[0].block_idx), Tier::Cold);
}

#[test]
fn test_tiered_store_touch_lru() {
    let config = TieredConfig {
        hot_budget: 10000,
        warm_budget: 10000,
        compress_config: CompressConfig::default(),
        ..Default::default()
    };
    let mut store = TieredStore::new(config);

    store.register_hot(0, 100);
    store.register_hot(1, 100);
    store.register_hot(2, 100);

    // Touch 块 0，使其变为最新
    store.touch_hot(0);
    // back() 不存在——用 to_vec 尾部验证（touch 后 0 最新 = 队尾）
    let lru_vec = store.hot_lru.to_vec();
    assert_eq!(*lru_vec.last().unwrap(), 0, "touch 后 0 应在队尾（最新）");

    // 需要降级时，块 1 应该先被选中（最老未 touch 的）
    let needs = store.needs_demotion();
    if !needs.is_empty() {
        assert_eq!(needs[0], 1);
    }
}

#[test]
fn test_tiered_store_stats_summary() {
    let store = TieredStore::new(TieredConfig::default());
    let summary = store.stats_summary();
    assert!(summary.contains("Hot(0 blocks"));
    assert!(summary.contains("Warm(0 blocks"));
}

#[test]
fn test_tiered_store_remove() {
    let mut store = TieredStore::new(TieredConfig::default());
    store.register_hot(0, 100);
    store.register_hot(1, 200);

    store.remove_block(0);
    assert_eq!(store.tier_of(0), Tier::Cold); // 不在任何层
    assert_eq!(store.tier_of(1), Tier::Hot);
    assert_eq!(store.stats().hot_blocks, 1);
}

#[test]
fn test_warm_block_memory_usage() {
    let columns = vec![make_column(vec![
        ColumnValue::I64(1),
        ColumnValue::I64(2),
        ColumnValue::I64(3),
    ])];
    let warm = WarmBlock::from_columns(
        0,
        vec![1, 2, 3],
        vec![false, false, false],
        3,
        &columns,
        &CompressConfig::default(),
    );
    let usage = warm.memory_usage();
    assert!(usage > 0);
    assert!(usage < warm.original_size);
}

#[test]
fn test_config_presets() {
    let default = TieredConfig::default();
    assert_eq!(default.hot_budget, 64 * 1024 * 1024);
    let embedded = TieredConfig::embedded();
    assert_eq!(embedded.hot_budget, 8 * 1024 * 1024);
    let server = TieredConfig::server();
    assert_eq!(server.hot_budget, 512 * 1024 * 1024);
}
