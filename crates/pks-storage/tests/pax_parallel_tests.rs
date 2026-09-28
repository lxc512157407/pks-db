//! Plan 9 测试迁移：storage::pax_parallel 集成测试（迁移自 src/storage/pax_parallel.rs）。
//!
//! 验证并行扫描运行时的基本契约：
//! - available_parallelism 永远 >= 1
//! - adaptive_threshold 在不同核心数下都 >= 1
//! - parallel_scan_blocks 在多块输入下能完整汇齐所有行

use pks_storage::pax_parallel::{
    adaptive_threshold, available_parallelism, parallel_scan_blocks,
};
use pks_common::value::{CompactValue, Row};
use std::sync::Arc;

/// 自适应阈值在任何硬件下都应是 >= 1 的合法 usize。
#[test]
fn pax_parallel_adaptive_threshold_is_at_least_one() {
    // Act
    let threshold = adaptive_threshold();

    // Assert
    assert!(threshold >= 1);
}

/// available_parallelism 在任何环境下都应返回 >= 1。
#[test]
fn pax_parallel_available_parallelism_is_at_least_one() {
    // Act
    let cores = available_parallelism();

    // Assert
    assert!(cores >= 1);
}

/// 对 10 个块做并行扫描，应汇总得到 10 行结果（每块 1 行）。
#[test]
fn pax_parallel_scan_blocks_collects_all_rows() {
    // Arrange — 每块产出 1 行 (key=i, I64=i)
    let num_blocks = 10;

    // Act
    let results = parallel_scan_blocks(num_blocks, |i| {
        vec![Row {
            key: i as i64,
            field_names: Arc::new(vec!["id".to_string()]),
            values: smallvec::smallvec![CompactValue::I64(i as i64)],
         system_values: std::collections::HashMap::new()}]
    });

    // Assert
    assert_eq!(results.len(), num_blocks);
}
