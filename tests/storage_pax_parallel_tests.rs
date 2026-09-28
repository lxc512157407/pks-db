//! pax_parallel.rs 专项覆盖测试
//!
//! 覆盖目标：parallel_scan_blocks / parallel_scan_filtered_blocks /
//! available_parallelism / adaptive_threshold 的全部分支。

use pks_db::storage::pax_parallel::{
    adaptive_threshold, available_parallelism, parallel_scan_blocks, parallel_scan_filtered_blocks,
};
use pks_db::storage::pks_backend::Row;
use std::sync::Arc;

use smallvec::smallvec;

// ─── 辅助函数 ───

fn make_row(key: i64, val: i64) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["col".into()]),
        values: smallvec![pks_db::storage::pks_backend::CompactValue::I64(val)],
     system_values: std::collections::HashMap::new()}
}

// ─── parallel_scan_blocks ───

#[test]
fn parallel_scan_blocks_empty() {
    let result = parallel_scan_blocks(0, |_| vec![]);
    assert!(result.is_empty(), "0 块应返回空");
}

#[test]
fn parallel_scan_blocks_single_thread_below_threshold() {
    // 块数 < 4 → 单线程路径
    let result = parallel_scan_blocks(3, |i| vec![make_row(i as i64, 0)]);
    assert_eq!(result.len(), 3, "3 块每块 1 行应有 3 行");
    // 验证所有 key 都在结果中
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert!(keys.contains(&0));
    assert!(keys.contains(&1));
    assert!(keys.contains(&2));
}

#[test]
fn parallel_scan_blocks_parallel_above_threshold() {
    // 块数 >= 4 → 并行路径
    let result = parallel_scan_blocks(10, |i| vec![make_row(i as i64, 0)]);
    assert_eq!(result.len(), 10, "10 块每块 1 行应有 10 行");
}

#[test]
fn parallel_scan_blocks_multiple_rows_per_block() {
    let result = parallel_scan_blocks(5, |i| {
        vec![make_row(i as i64 * 2, 0), make_row(i as i64 * 2 + 1, 0)]
    });
    assert_eq!(result.len(), 10, "5 块每块 2 行应有 10 行");
}

#[test]
fn parallel_scan_blocks_empty_rows_from_closure() {
    // 闭包返回空 → 结果为空
    let result = parallel_scan_blocks(10, |_| vec![]);
    assert!(result.is_empty());
}

// ─── parallel_scan_filtered_blocks ───

#[test]
fn parallel_scan_filtered_blocks_empty() {
    let result = parallel_scan_filtered_blocks(&[], |_| vec![]);
    assert!(result.is_empty());
}

#[test]
fn parallel_scan_filtered_blocks_single_thread() {
    // 候选数 < 4 → 单线程
    let indices = vec![0, 1, 2];
    let result = parallel_scan_filtered_blocks(&indices, |i| vec![make_row(i as i64, 0)]);
    assert_eq!(result.len(), 3);
}

#[test]
fn parallel_scan_filtered_blocks_parallel() {
    // 候选数 >= 4 → 并行
    let indices: Vec<usize> = (0..20).collect();
    let result = parallel_scan_filtered_blocks(&indices, |i| vec![make_row(i as i64, 0)]);
    assert_eq!(result.len(), 20, "20 候选每块 1 行应有 20 行");
}

#[test]
fn parallel_scan_filtered_blocks_sparse_indices() {
    // 稀疏候选索引
    let indices = vec![5, 10, 15, 20, 25, 30];
    let result = parallel_scan_filtered_blocks(&indices, |i| vec![make_row(i as i64, 0)]);
    assert_eq!(result.len(), 6);
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert!(keys.contains(&5));
    assert!(keys.contains(&30));
}

// ─── available_parallelism ───

#[test]
fn available_parallelism_returns_at_least_1() {
    let n = available_parallelism();
    assert!(n >= 1, "可用并行度至少为 1，实际 {n}");
}

// ─── adaptive_threshold ───

#[test]
fn adaptive_threshold_returns_sensible_value() {
    let threshold = adaptive_threshold();
    let cores = available_parallelism();
    match cores {
        0..=2 => assert_eq!(threshold, usize::MAX, "1-2 核应禁用并行（阈值 MAX）"),
        3..=4 => assert_eq!(threshold, 4, "3-4 核阈值应为 4"),
        _ => assert_eq!(threshold, 2, "8+ 核阈值应为 2"),
    }
}

#[test]
fn adaptive_threshold_consistent_with_parallelism() {
    // 多次调用应一致
    let t1 = adaptive_threshold();
    let t2 = adaptive_threshold();
    assert_eq!(t1, t2, "多次调用应返回一致结果");
}
