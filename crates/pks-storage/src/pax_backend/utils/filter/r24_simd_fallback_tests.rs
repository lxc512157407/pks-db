use super::*;

use crate::columnar_store::types::TypedColumn;

use std::sync::Arc;

fn i32_col(vals: Vec<i32>) -> ColumnBlock {
    let n = vals.len();

    ColumnBlock {
        data: TypedColumn::I32(Arc::new(vals)),

        pending: Vec::new(),

        null_bitmap: vec![false; n],

        zone_map: None,
            gin: None,

        encoding: crate::columnar_store::Encoding::Plain,

        row_count: n,
    }
}

/// 非 I64 backing → 逐行解包回退臂（44-57）+ simd_cmp_i64 六比较（67-75）。

#[test]

fn r24_fallback_and_cmp_matrix() {
    let col = i32_col(vec![1, -5, 3]);

    assert_eq!(simd_filter_i64(&col, 3, SimdCmp::Eq), vec![2]);

    assert_eq!(simd_filter_i64(&col, 3, SimdCmp::Ne), vec![0, 1]);

    assert_eq!(simd_filter_i64(&col, 0, SimdCmp::Gt), vec![0, 2]);

    assert_eq!(simd_filter_i64(&col, 1, SimdCmp::Gte), vec![0, 2]);

    assert_eq!(simd_filter_i64(&col, 0, SimdCmp::Lt), vec![1]);

    assert_eq!(simd_filter_i64(&col, 1, SimdCmp::Lte), vec![0, 1]);

    // 向后兼容包装器

    assert_eq!(simd_filter_i64_eq(&col, -5), vec![1]);

    // 空 I32 列回退

    assert!(simd_filter_i64(&i32_col(vec![]), 1, SimdCmp::Eq).is_empty());
}
