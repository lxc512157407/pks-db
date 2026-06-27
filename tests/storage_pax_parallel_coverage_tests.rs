//! PKS-DB PaxParallel 覆盖率测试
//!
//! 覆盖并行扫描函数、自适应阈值、CPU 核心数检测。

use std::sync::Arc;

use pks_db::storage::pax_parallel::{
    adaptive_threshold, available_parallelism, parallel_scan_blocks, parallel_scan_filtered_blocks,
};
use pks_db::storage::pks_backend::{CompactValue, Row};

/// 构造最小 Row：key = 块索引 * 100 + 行号
fn make_row(block_idx: usize, row_in_block: usize) -> Row {
    Row {
        key: (block_idx * 100 + row_in_block) as i64,
        field_names: Arc::new(vec!["value".to_string()]),
        values: smallvec::smallvec![CompactValue::I64((block_idx * 100 + row_in_block) as i64)],
    }
}

// ==================== parallel_scan_blocks ====================

/// 单线程路径：num_blocks = 0 → 空结果
#[test]
fn parallel_scan_blocks_zero_blocks() {
    let rows = parallel_scan_blocks(0, |_idx| vec![]);
    assert!(rows.is_empty());
}

/// 单线程路径：num_blocks = 1 < 4 → 单线程
#[test]
fn parallel_scan_blocks_single_block_single_thread() {
    let rows = parallel_scan_blocks(1, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, 0);
}

/// 单线程路径：num_blocks = 3 < 4 → 单线程（结果合并正确）
#[test]
fn parallel_scan_blocks_three_blocks_single_thread() {
    let rows = parallel_scan_blocks(3, |idx| vec![make_row(idx, 0), make_row(idx, 1)]);
    assert_eq!(rows.len(), 6);
    // 顺序保持：block 0, block 1, block 2
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![0, 1, 100, 101, 200, 201]);
}

/// 空块（某些 block 返回空 Vec）合并正确
#[test]
fn parallel_scan_blocks_empty_blocks_merged() {
    let rows = parallel_scan_blocks(3, |idx| {
        if idx == 1 {
            vec![]
        } else {
            vec![make_row(idx, 0)]
        }
    });
    assert_eq!(rows.len(), 2);
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![0, 200]);
}

/// 并行路径：num_blocks >= 4 → 并行（至少不走单线程退化）
#[test]
fn parallel_scan_blocks_parallel_path() {
    let rows = parallel_scan_blocks(4, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 4);
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    // 顺序保持（flat_map 保证顺序）
    assert_eq!(keys, vec![0, 100, 200, 300]);
}

/// 大量块并行路径：100 个块每块 2 行
#[test]
fn parallel_scan_blocks_large_parallel() {
    let rows = parallel_scan_blocks(100, |idx| vec![make_row(idx, 0), make_row(idx, 1)]);
    assert_eq!(rows.len(), 200);
    // 验证顺序
    for (i, row) in rows.iter().enumerate() {
        let block_idx = i / 2;
        let row_in_block = i % 2;
        let expected_key = (block_idx * 100 + row_in_block) as i64;
        assert_eq!(
            row.key, expected_key,
            "索引 {} 期望 key={}, 实际 key={}",
            i, expected_key, row.key
        );
    }
}

// ==================== parallel_scan_filtered_blocks ====================

/// 空候选列表 → 空结果
#[test]
fn parallel_scan_filtered_empty_candidates() {
    let candidates: Vec<usize> = vec![];
    let rows = parallel_scan_filtered_blocks(&candidates, |_idx| vec![]);
    assert!(rows.is_empty());
}

/// 单线程路径：1 个候选 < 4
#[test]
fn parallel_scan_filtered_single_candidate() {
    let candidates = vec![5];
    let rows = parallel_scan_filtered_blocks(&candidates, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, 500); // block 5, row 0
}

/// 单线程路径：3 个候选 < 4
#[test]
fn parallel_scan_filtered_three_candidates() {
    let candidates = vec![0, 2, 4];
    let rows =
        parallel_scan_filtered_blocks(&candidates, |idx| vec![make_row(idx, 0), make_row(idx, 1)]);
    assert_eq!(rows.len(), 6);
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![0, 1, 200, 201, 400, 401]);
}

/// 并行路径：4 个候选 >= 4
#[test]
fn parallel_scan_filtered_four_candidates_parallel() {
    let candidates = vec![0, 1, 2, 3];
    let rows = parallel_scan_filtered_blocks(&candidates, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 4);
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![0, 100, 200, 300]);
}

/// 大量候选并行路径：100 候选
#[test]
fn parallel_scan_filtered_large_candidates() {
    let candidates: Vec<usize> = (0..100).collect();
    let rows = parallel_scan_filtered_blocks(&candidates, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 100);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.key, (i * 100) as i64);
    }
}

/// 候选列表为引用切片（非 Vec），验证 borrowed 路径
#[test]
fn parallel_scan_filtered_slice_candidates() {
    let candidates = [10, 20, 30];
    let rows = parallel_scan_filtered_blocks(&candidates, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 3);
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1000, 2000, 3000]);
}

/// 候选顺序与扫描顺序一致
#[test]
fn parallel_scan_filtered_preserves_order() {
    let candidates = vec![7, 3, 5, 1];
    let rows = parallel_scan_filtered_blocks(&candidates, |idx| vec![make_row(idx, 0)]);
    assert_eq!(rows.len(), 4);
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    // 顺序保持 candidates 原始顺序
    assert_eq!(keys, vec![700, 300, 500, 100]);
}

// ==================== available_parallelism ====================

/// 至少返回 1
#[test]
fn available_parallelism_at_least_one() {
    let n = available_parallelism();
    assert!(n >= 1, "应至少返回 1，实际 {} 核", n);
}

/// 多次调用一致
#[test]
fn available_parallelism_consistent() {
    let a = available_parallelism();
    let b = available_parallelism();
    assert_eq!(a, b);
}

// ==================== adaptive_threshold ====================

/// 返回合法值之一
#[test]
fn adaptive_threshold_valid_value() {
    let t = adaptive_threshold();
    let n = available_parallelism();
    match n {
        0..=2 => assert_eq!(t, usize::MAX),
        3..=4 => assert_eq!(t, 4),
        _ => assert_eq!(t, 2),
    }
}

/// adaptive_threshold 与 available_parallelism 的关系
#[test]
fn adaptive_threshold_relation_to_cores() {
    let t = adaptive_threshold();
    let n = available_parallelism();

    if n <= 2 {
        assert_eq!(t, usize::MAX, "{} 核应禁用并行", n);
    } else if n <= 4 {
        assert_eq!(t, 4, "{} 核阈值应为 4", n);
    } else {
        assert_eq!(t, 2, "{} 核阈值应为 2", n);
    }
}
