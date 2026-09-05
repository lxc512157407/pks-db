//! block 单元测试（simd_agg_tests，自 block.rs 平移，第十八拆）。

use super::*;

#[test]
fn sum_f64_no_nulls() {
    let data = vec![1.5, 2.5, 3.5, 4.5, 5.5];
    let nulls = vec![false; 5];
    let result = sum_f64_with_nullmask(&data, &nulls);
    assert!((result - 17.5).abs() < 1e-9);
}

#[test]
fn sum_f64_with_nulls() {
    let data = vec![1.0, 2.0, 3.0, 4.0, 5.0];
    // null at index 1 and 3
    let nulls = vec![false, true, false, true, false];
    let result = sum_f64_with_nullmask(&data, &nulls);
    assert!((result - 9.0).abs() < 1e-9); // 1+3+5
}

#[test]
fn sum_i64_no_nulls() {
    let data = vec![10i64, 20, 30, 40, 50, 60, 70];
    let nulls = vec![false; 7];
    let result = sum_i64_with_nullmask(&data, &nulls);
    assert_eq!(result, 280);
}

#[test]
fn sum_i64_with_nulls() {
    let data = vec![10i64, 20, 30, 40, 50];
    let nulls = vec![false, true, false, true, false];
    let result = sum_i64_with_nullmask(&data, &nulls);
    assert_eq!(result, 90); // 10+30+50
}

#[test]
fn extrema_min_f64_no_nulls() {
    let data = vec![3.0, 1.0, 4.0, 1.5, 9.0];
    let nulls = vec![false; 5];
    let result = extrema_f64(&data, &nulls, &|a, b| a < b);
    assert_eq!(result, Some(1.0));
}

#[test]
fn extrema_max_f64_with_nulls() {
    let data = vec![3.0, 1.0, 4.0, 1.5, 9.0];
    // null at 1.0 and 9.0
    let nulls = vec![false, true, false, false, true];
    let result = extrema_f64(&data, &nulls, &|a, b| a > b);
    assert_eq!(result, Some(4.0));
}

#[test]
fn extrema_i64_no_nulls() {
    let data = vec![-5i64, 10, 0, 42, -100];
    let nulls = vec![false; 5];
    let min = extrema_i64(&data, &nulls, &|a, b| a < b);
    let max = extrema_i64(&data, &nulls, &|a, b| a > b);
    assert_eq!(min, Some(-100));
    assert_eq!(max, Some(42));
}

#[test]
fn sum_empty() {
    let data: Vec<f64> = vec![];
    let nulls: Vec<bool> = vec![];
    assert_eq!(sum_f64_with_nullmask(&data, &nulls), 0.0);
}

#[test]
fn extrema_empty() {
    let data: Vec<i64> = vec![];
    let nulls: Vec<bool> = vec![];
    assert_eq!(extrema_i64(&data, &nulls, &|a, b| a < b), None);
}

#[test]
fn pack_bitmask() {
    // 64 elements, bit 0 and bit 63 set
    let mut nulls = vec![false; 64];
    nulls[0] = true;
    nulls[63] = true;
    let mask = pack_null_bitmap_to_bitmask(&nulls);
    assert_eq!(mask.len(), 1);
    assert_eq!(mask[0], 1u64 | (1u64 << 63));
}

#[test]
fn sum_large_no_nulls() {
    // 测试 AVX2 分块（4 元素一组）+ 尾部处理
    let data: Vec<i64> = (0..1001).map(|i| i as i64).collect();
    let nulls = vec![false; 1001];
    let result = sum_i64_with_nullmask(&data, &nulls);
    assert_eq!(result, 1001 * 1000 / 2);
}
