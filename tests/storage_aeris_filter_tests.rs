//! AerisFilter 集成测试（铁律 16：public API 测试必须在 tests/）
//!
//! 原测试位于 src/storage/aeris_filter.rs 内嵌 #[cfg(test)]，
//! 因 AerisFilter 是 pub struct 且测试使用 test_ 前缀，违反铁律 16 和 17。

use pks_db::storage::aeris_filter::AerisFilter;

/// 空 filter 查询任意范围应返回空结果
#[test]
fn empty_filter_returns_no_candidates() {
    let f = AerisFilter::new();
    assert!(f.query_range(0, 100).is_empty());
}

/// 单块点查：命中范围内返回块 ID，范围外返回空
#[test]
fn single_block_point_query_hits_expected_block() {
    let f = AerisFilter::build(vec![0], vec![100]);
    assert_eq!(f.query_point(50), vec![0]);
    assert!(f.query_point(200).is_empty());
}

/// 十块范围查询：[250, 350] 应只返回块 2 和 3
#[test]
fn ten_blocks_range_query_filters_correctly() {
    let mins: Vec<i64> = (0..10).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i * 100 + 99).collect();
    let f = AerisFilter::build(mins, maxs);

    let c = f.query_range(250, 350);
    assert!(c.contains(&2));
    assert!(c.contains(&3));
    assert!(!c.contains(&0));
    assert!(!c.contains(&9));
}

/// 增量 add_block 后范围查询应正确返回
#[test]
fn incremental_add_block_then_query() {
    let mut f = AerisFilter::new();
    for i in 0..10 {
        f.add_block(i * 100, i * 100 + 99);
    }
    let c = f.query_range(250, 350);
    assert!(c.contains(&2));
    assert!(c.contains(&3));
}
