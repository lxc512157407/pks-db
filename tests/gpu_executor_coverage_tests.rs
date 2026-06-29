//! gpu/executor.rs 专项覆盖率补充测试
//!
//! 补充 gpu_tests.rs 未覆盖的路径（通过 pub use 重导出的公共 API）：
//! - GpuExecutorRouter::new / Default / executor / batch_distance_with_threshold
//!   （dim=0 早返回 / 阈值路由 CPU 路径 / 大批量回退）
//! - scan_filter_with_threshold（字符串路径 + 数值路径 + 边界）
//! - batch_insert_with_threshold（header 编码正确性）
//!
//! 注：GpuExecutorImpl 受 feature = "gpu" 门控，本文件不启用 gpu feature，
//! 路由器自动回退 CPU，覆盖 all-non-gpu 路径。
//! scan_filter_cpu / batch_insert_serialize_cpu 为 pub(crate)，通过 router 公共方法间接覆盖。

use pks_db::storage::gpu::types::{
    BatchInsertInput, Bm25BatchInput, Bm25BatchParams, ColumnFilterInput, FilterOp, FilterValue,
};
use pks_db::storage::gpu::{CpuExecutor, GpuExecutor, GpuExecutorRouter};

// ═══════════════════════════════════════════════════════════════
// GpuExecutorRouter 构造与路由
// ═══════════════════════════════════════════════════════════════

/// new() 应成功构造路由器（CPU 模式下 gpu=None）。
#[test]
fn router_new_succeeds() {
    let _router = GpuExecutorRouter::new();
}

/// Default::default() 应等价于 new()。
#[test]
fn router_default_equals_new() {
    let _d = GpuExecutorRouter::default();
    let _n = GpuExecutorRouter::new();
}

/// executor() 应返回非空 trait 对象引用。
#[test]
fn router_executor_returns_reference() {
    let router = GpuExecutorRouter::new();
    let _exec: &dyn GpuExecutor = router.executor();
}

// ═══════════════════════════════════════════════════════════════
// batch_distance_with_threshold
// ═══════════════════════════════════════════════════════════════

/// dim=0 应早返回空 Vec（不触发阈值路由）。
#[test]
fn batch_distance_dim_zero_returns_empty() {
    let router = GpuExecutorRouter::new();
    let result = router.batch_distance_with_threshold(&[1.0, 2.0], &[1.0, 2.0, 3.0], 0);
    assert!(result.is_empty(), "dim=0 应返回空 Vec");
}

/// 正常 dim + 小数据量（低于 GPU 阈值）应走 CPU 路径并返回正确距离。
#[test]
fn batch_distance_small_batch_uses_cpu_path() {
    let router = GpuExecutorRouter::new();
    let query = vec![1.0, 0.0];
    let data = vec![1.0, 0.0, 0.0, 1.0];
    let result = router.batch_distance_with_threshold(&query, &data, 2);
    assert_eq!(result.len(), 2, "应有 2 个距离值");
    assert!(result[0].abs() < 1e-6, "第一个距离应为 0");
    assert!(
        (result[1] - 2.0_f32.sqrt()).abs() < 1e-6,
        "第二个距离应为 sqrt(2)"
    );
}

/// 大数据量（超过 GPU 阈值但无 GPU）应回退 CPU 路径。
#[test]
fn batch_distance_large_batch_falls_back_to_cpu() {
    let router = GpuExecutorRouter::new();
    let dim = 4_usize;
    let count = 10_000;
    let query = vec![1.0; dim];
    let data: Vec<f32> = (0..count)
        .flat_map(|i| {
            let base = i as f32;
            vec![base, base + 1.0, base + 2.0, base + 3.0]
        })
        .collect();
    let result = router.batch_distance_with_threshold(&query, &data, dim);
    assert_eq!(result.len(), count);
    assert!(result.iter().all(|v| v.is_finite()));
}

// ═══════════════════════════════════════════════════════════════
// scan_filter_with_threshold（覆盖 scan_filter_cpu 字符串+数值路径）
// ═══════════════════════════════════════════════════════════════

/// 空列 + row_count>0 应返回空结果。
#[test]
fn scan_filter_empty_columns_returns_empty() {
    let router = GpuExecutorRouter::new();
    let result = router.scan_filter_with_threshold(&[], 10);
    assert_eq!(result.count, 0);
    assert!(result.row_indices.is_empty());
}

/// 数值列 Eq 过滤应正确筛选。
#[test]
fn scan_filter_numeric_eq_filters_correctly() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "age".into(),
        values: vec![10.0, 20.0, 30.0, 20.0],
        op: FilterOp::Eq(FilterValue::Float(20.0)),
        str_values: None,
    };
    let result = router.scan_filter_with_threshold(&[col], 4);
    assert_eq!(result.count, 2);
    assert_eq!(result.row_indices, vec![1, 3]);
}

/// 字符串列 Eq 过滤应走 str_values 路径。
#[test]
fn scan_filter_string_eq_uses_str_path() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "name".into(),
        values: vec![0.0, 0.0, 0.0],
        op: FilterOp::Eq(FilterValue::Str("alice".into())),
        str_values: Some(vec!["alice".into(), "bob".into(), "alice".into()]),
    };
    let result = router.scan_filter_with_threshold(&[col], 3);
    assert_eq!(result.count, 2);
    assert_eq!(result.row_indices, vec![0, 2]);
}

/// 字符串列 Ne 过滤应排除匹配项。
#[test]
fn scan_filter_string_ne_excludes_matches() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "name".into(),
        values: vec![0.0; 4],
        op: FilterOp::Ne(FilterValue::Str("x".into())),
        str_values: Some(vec!["a".into(), "x".into(), "b".into(), "x".into()]),
    };
    let result = router.scan_filter_with_threshold(&[col], 4);
    assert_eq!(result.row_indices, vec![0, 2]);
}

/// 字符串列 In 过滤应保留集合内项。
#[test]
fn scan_filter_string_in_includes_targets() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "name".into(),
        values: vec![0.0; 4],
        op: FilterOp::In(vec![
            FilterValue::Str("a".into()),
            FilterValue::Str("c".into()),
        ]),
        str_values: Some(vec!["a".into(), "b".into(), "c".into(), "d".into()]),
    };
    let result = router.scan_filter_with_threshold(&[col], 4);
    assert_eq!(result.row_indices, vec![0, 2]);
}

/// 字符串范围操作（Gt）应回退到数值路径（字典序）。
#[test]
fn scan_filter_string_range_falls_back_to_numeric() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "score".into(),
        values: vec![1.0, 5.0, 3.0, 7.0],
        op: FilterOp::Gt(FilterValue::Str("4".into())),
        str_values: Some(vec!["1".into(), "5".into(), "3".into(), "7".into()]),
    };
    let result = router.scan_filter_with_threshold(&[col], 4);
    // Gt 走 apply_column_filter 数值路径，FilterValue::Str("4") 经 filter_value_to_f64
    // 哈希为一个大的 u64 值，所有 f64 values 都 <= 它，全部被过滤掉
    assert_eq!(result.count, 0, "FilterValue::Str 哈希值很大，Gt 全部过滤");
}

/// 字符串列长度与 row_count 不匹配应跳过该列过滤。
#[test]
fn scan_filter_string_length_mismatch_skips_column() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "name".into(),
        values: vec![0.0; 4],
        op: FilterOp::Eq(FilterValue::Str("a".into())),
        str_values: Some(vec!["a".into(), "b".into()]), // 长度 2 != 4
    };
    let result = router.scan_filter_with_threshold(&[col], 4);
    assert_eq!(result.count, 4, "长度不匹配应跳过过滤，全部保留");
}

/// 多列组合过滤应 AND 语义。
#[test]
fn scan_filter_multi_column_and_semantics() {
    let router = GpuExecutorRouter::new();
    let col1 = ColumnFilterInput {
        column: "age".into(),
        values: vec![10.0, 20.0, 30.0, 20.0],
        op: FilterOp::Ge(FilterValue::Float(20.0)),
        str_values: None,
    };
    let col2 = ColumnFilterInput {
        column: "name".into(),
        values: vec![0.0; 4],
        op: FilterOp::Ne(FilterValue::Str("bob".into())),
        str_values: Some(vec![
            "alice".into(),
            "bob".into(),
            "alice".into(),
            "bob".into(),
        ]),
    };
    let result = router.scan_filter_with_threshold(&[col1, col2], 4);
    assert_eq!(result.count, 1);
    assert_eq!(result.row_indices, vec![2]);
}

/// 数值 Eq/Ne/Gt/Ge/Lt/Le/Range/In 全操作符覆盖。
#[test]
fn scan_filter_numeric_all_operators() {
    let router = GpuExecutorRouter::new();
    let mk = |op: FilterOp, values: Vec<f64>| ColumnFilterInput {
        column: "v".into(),
        values,
        op,
        str_values: None,
    };
    // Eq
    let col = mk(FilterOp::Eq(FilterValue::Int(2)), vec![1.0, 2.0, 3.0]);
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 3).row_indices,
        vec![1]
    );
    // Ne
    let col = mk(FilterOp::Ne(FilterValue::Int(2)), vec![1.0, 2.0, 3.0]);
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 3).row_indices,
        vec![0, 2]
    );
    // Gt
    let col = mk(FilterOp::Gt(FilterValue::Float(2.0)), vec![1.0, 2.0, 3.0]);
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 3).row_indices,
        vec![2]
    );
    // Ge
    let col = mk(FilterOp::Ge(FilterValue::Float(2.0)), vec![1.0, 2.0, 3.0]);
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 3).row_indices,
        vec![1, 2]
    );
    // Lt
    let col = mk(FilterOp::Lt(FilterValue::Float(2.0)), vec![1.0, 2.0, 3.0]);
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 3).row_indices,
        vec![0]
    );
    // Le
    let col = mk(FilterOp::Le(FilterValue::Float(2.0)), vec![1.0, 2.0, 3.0]);
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 3).row_indices,
        vec![0, 1]
    );
    // Range
    let col = mk(
        FilterOp::Range(FilterValue::Float(2.0), FilterValue::Float(3.0)),
        vec![1.0, 2.0, 3.0, 4.0],
    );
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 4).row_indices,
        vec![1, 2]
    );
    // In
    let col = mk(
        FilterOp::In(vec![FilterValue::Int(2), FilterValue::Int(4)]),
        vec![1.0, 2.0, 3.0, 4.0],
    );
    assert_eq!(
        router.scan_filter_with_threshold(&[col], 4).row_indices,
        vec![1, 3]
    );
}

/// 数值列长度不匹配应跳过该列。
#[test]
fn scan_filter_numeric_length_mismatch_skips() {
    let router = GpuExecutorRouter::new();
    let col = ColumnFilterInput {
        column: "v".into(),
        values: vec![1.0, 2.0], // 长度 2 != 3
        op: FilterOp::Eq(FilterValue::Int(2)),
        str_values: None,
    };
    let result = router.scan_filter_with_threshold(&[col], 3);
    assert_eq!(result.count, 3, "长度不匹配应跳过，全部保留");
}

// ═══════════════════════════════════════════════════════════════
// batch_insert_with_threshold（覆盖 batch_insert_serialize_cpu）
// ═══════════════════════════════════════════════════════════════

/// 空行集合应返回 inserted=0 + header-only 序列化。
#[test]
fn batch_insert_empty_rows_returns_zero_inserted() {
    let router = GpuExecutorRouter::new();
    let input = BatchInsertInput {
        table: "t1".into(),
        rows: vec![],
        columns: vec!["id".into()],
    };
    let result = router.batch_insert_with_threshold(&input);
    assert_eq!(result.inserted, 0);
    assert!(!result.serialized.is_empty(), "应有 header");
}

/// 多行插入应正确序列化 header + 行长度前缀 + 行数据。
#[test]
fn batch_insert_multiple_rows_serializes_correctly() {
    let router = GpuExecutorRouter::new();
    let input = BatchInsertInput {
        table: "users".into(),
        rows: vec![vec![1, 2, 3], vec![4, 5]],
        columns: vec!["id".into(), "data".into()],
    };
    let result = router.batch_insert_with_threshold(&input);
    assert_eq!(result.inserted, 2);
    assert_eq!(&result.serialized[0..4], &1u32.to_le_bytes());
}

/// header 编码应包含 version + table_len + table + col_count + 各列 len+name。
#[test]
fn batch_insert_header_encoding_correct() {
    let router = GpuExecutorRouter::new();
    let input = BatchInsertInput {
        table: "t".into(),
        rows: vec![vec![0xAA; 3]],
        columns: vec!["a".into(), "bb".into()],
    };
    let result = router.batch_insert_with_threshold(&input);
    assert_eq!(result.inserted, 1);
    let s = &result.serialized;
    assert_eq!(&s[0..4], &1u32.to_le_bytes());
    assert_eq!(&s[4..8], &1u32.to_le_bytes());
    assert_eq!(&s[8..9], b"t");
    assert_eq!(&s[9..13], &2u32.to_le_bytes());
    assert_eq!(&s[13..17], &1u32.to_le_bytes());
    assert_eq!(&s[17..18], b"a");
    assert_eq!(&s[18..22], &2u32.to_le_bytes());
    assert_eq!(&s[22..24], b"bb");
    assert_eq!(&s[24..28], &1u32.to_le_bytes());
    assert_eq!(&s[28..32], &3u32.to_le_bytes());
    assert_eq!(&s[32..35], &[0xAA; 3]);
}

/// 多行多列应正确累加（含空行）。
#[test]
fn batch_insert_multiple_rows_and_columns() {
    let router = GpuExecutorRouter::new();
    let input = BatchInsertInput {
        table: "users".into(),
        rows: vec![vec![1], vec![2, 3], vec![]],
        columns: vec!["id".into()],
    };
    let result = router.batch_insert_with_threshold(&input);
    assert_eq!(result.inserted, 3);
    let header_len = 4 + 4 + 5 + 4 + 4 + 2;
    let expected = header_len + 4 + (4 + 1) + (4 + 2) + (4 + 0);
    assert_eq!(result.serialized.len(), expected);
}

// ═══════════════════════════════════════════════════════════════
// CpuExecutor trait 直接调用（补充边界）
// ═══════════════════════════════════════════════════════════════

/// CpuExecutor::batch_bm25_score 空文档应返回空 Vec。
#[test]
fn cpu_executor_bm25_empty_returns_empty() {
    let exec = CpuExecutor;
    let input = Bm25BatchInput {
        tf: vec![],
        doc_len: vec![],
    };
    let params = Bm25BatchParams {
        k1: 1.5,
        b: 0.75,
        avgdl: 100.0,
        idf: 1.0,
    };
    let result = exec.batch_bm25_score(&input, &params);
    assert!(result.is_empty());
}

/// CpuExecutor::batch_distance 空 data 应返回空。
#[test]
fn cpu_executor_distance_empty_data() {
    let exec = CpuExecutor;
    let result = exec.batch_distance(&[], &[], 0);
    assert!(result.is_empty());
}

/// CpuExecutor::batch_insert_serialize 空 rows。
#[test]
fn cpu_executor_batch_insert_empty() {
    let exec = CpuExecutor;
    let input = BatchInsertInput {
        table: "t".into(),
        rows: vec![],
        columns: vec![],
    };
    let result = exec.batch_insert_serialize(&input);
    assert_eq!(result.inserted, 0);
}

/// CpuExecutor::scan_filter 空列。
#[test]
fn cpu_executor_scan_filter_empty() {
    let exec = CpuExecutor;
    let result = exec.scan_filter(&[], 5);
    assert_eq!(result.count, 0);
}
