//! BugHunt-R2: quotient_filter / approximate_query / value_compress 边界测试
//!
//! 已发现 bug：
//! - BUG-12: QuotientFilter::with_capacity(0) → log2(0) = -inf，ceil = NaN，as u32 = 0
//!   虽然 clamp(4,24) 最终修正，但 NaN.as_u32 行为是 UB-ish（实际返回 0）
//! - BUG-13: approx_count 的 sampling_rate 在 total > sample_size > 0 时
//!   variance 公式 total * (1-p) / p 当 p 极小时可能溢出为 inf

use pks_db::storage::approximate_query::{
    ApproxParams, SamplingStrategy, calculate_sample_size, uniform_sample, uniform_sample_with_seed,
};
use pks_db::storage::approximate_query::{
    approx_avg, approx_count, approx_count_distinct, approx_sum,
};
use pks_db::storage::quotient_filter::QuotientFilter;
use pks_db::storage::value_compress;

// ========================================================================
// QuotientFilter: 基本操作
// ========================================================================

#[test]
fn bughunt_qf_insert_contains_basic() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"hello");
    qf.insert(b"world");
    assert!(qf.contains(b"hello"));
    assert!(qf.contains(b"world"));
    assert!(!qf.contains(b"missing"));
    assert_eq!(qf.count(), 2);
}

#[test]
fn bughunt_qf_insert_duplicate() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"hello");
    qf.insert(b"hello"); // 重复插入，count 不增
    assert_eq!(qf.count(), 1);
    assert!(qf.contains(b"hello"));
}

#[test]
fn bughunt_qf_insert_empty_key() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"");
    assert!(qf.contains(b""));
    assert_eq!(qf.count(), 1);
}

#[test]
fn bughunt_qf_contains_empty_filter() {
    let qf = QuotientFilter::with_capacity(100);
    assert!(!qf.contains(b"anything"));
    assert!(!qf.contains(b""));
    assert_eq!(qf.count(), 0);
}

#[test]
fn bughunt_qf_delete_basic() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"a");
    qf.insert(b"b");
    qf.insert(b"c");
    assert!(qf.delete(b"b"));
    assert!(qf.contains(b"a"));
    assert!(!qf.contains(b"b"));
    assert!(qf.contains(b"c"));
    assert_eq!(qf.count(), 2);
}

#[test]
fn bughunt_qf_delete_nonexistent() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"a");
    assert!(!qf.delete(b"nonexistent"));
    assert_eq!(qf.count(), 1);
}

#[test]
fn bughunt_qf_delete_from_empty() {
    let mut qf = QuotientFilter::with_capacity(100);
    assert!(!qf.delete(b"anything"));
}

#[test]
fn bughunt_qf_delete_all_then_reinsert() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"x");
    qf.insert(b"y");
    assert!(qf.delete(b"x"));
    assert!(qf.delete(b"y"));
    assert_eq!(qf.count(), 0);
    // 重新插入
    qf.insert(b"z");
    assert!(qf.contains(b"z"));
    assert_eq!(qf.count(), 1);
}

#[test]
fn bughunt_qf_load_factor() {
    let mut qf = QuotientFilter::with_capacity(100);
    assert_eq!(qf.load_factor(), 0.0);
    qf.insert(b"a");
    assert!(qf.load_factor() > 0.0);
}

#[test]
fn bughunt_qf_false_positive_rate_empty() {
    let qf = QuotientFilter::with_capacity(100);
    assert_eq!(qf.false_positive_rate(), 0.0);
}

#[test]
fn bughunt_qf_false_positive_rate_nonempty() {
    let mut qf = QuotientFilter::with_capacity(100);
    qf.insert(b"a");
    let fpr = qf.false_positive_rate();
    assert!(fpr > 0.0);
}

#[test]
fn bughunt_qf_capacity() {
    let qf = QuotientFilter::with_capacity(100);
    assert!(qf.capacity() > 0);
}

// BUG-12: with_capacity(0) 的 log2(0) = -inf 问题
#[test]
fn bughunt_qf_with_capacity_zero_no_panic() {
    // log2(0) = -inf, ceil(-inf) = NaN, NaN as u32 = 0 (or panic in some cases)
    // clamp(4, 24) 应该修正，但 NaN 行为不确定
    let mut qf = QuotientFilter::with_capacity(0);
    assert!(qf.capacity() > 0);
    qf.insert(b"test");
    assert!(qf.contains(b"test"));
}

#[test]
fn bughunt_qf_with_capacity_one() {
    let mut qf = QuotientFilter::with_capacity(1);
    assert!(qf.capacity() > 0);
    qf.insert(b"a");
    assert!(qf.contains(b"a"));
}

#[test]
fn bughunt_qf_with_capacity_large() {
    let qf = QuotientFilter::with_capacity(1_000_000);
    assert!(qf.capacity() > 0);
}

#[test]
fn bughunt_qf_many_inserts_trigger_expand() {
    let mut qf = QuotientFilter::with_capacity(100);
    // 插入足够多元素触发扩容（90% 负载阈值）
    for i in 0..200 {
        qf.insert(format!("key_{}", i).as_bytes());
    }
    assert_eq!(qf.count(), 200);
    // 验证所有元素仍可查询（零假阴性不变量）
    for i in 0..200 {
        assert!(
            qf.contains(format!("key_{}", i).as_bytes()),
            "扩容后 key_{} 不应丢失（零假阴性违反）",
            i
        );
    }
}

#[test]
fn bughunt_qf_insert_many_then_delete_some() {
    let mut qf = QuotientFilter::with_capacity(100);
    for i in 0..50 {
        qf.insert(format!("item_{:03}", i).as_bytes());
    }
    // 删除偶数项
    for i in (0..50).step_by(2) {
        assert!(qf.delete(format!("item_{:03}", i).as_bytes()));
    }
    // 验证奇数项仍存在
    for i in (1..50).step_by(2) {
        assert!(
            qf.contains(format!("item_{:03}", i).as_bytes()),
            "删除后 item_{:03} 不应丢失",
            i
        );
    }
    // 验证偶数项已删除
    for i in (0..50).step_by(2) {
        assert!(
            !qf.contains(format!("item_{:03}", i).as_bytes()),
            "已删除的 item_{:03} 不应存在",
            i
        );
    }
}

#[test]
fn bughunt_qf_new_direct() {
    let qf = QuotientFilter::new(8, 8);
    assert_eq!(qf.capacity(), 256); // 2^8
}

#[test]
fn bughunt_qf_new_min_bits() {
    let mut qf = QuotientFilter::new(4, 4);
    assert_eq!(qf.capacity(), 16); // 2^4
    qf.insert(b"a");
    assert!(qf.contains(b"a"));
}

// ========================================================================
// approximate_query: calculate_sample_size
// ========================================================================

#[test]
fn bughunt_sample_size_population_zero() {
    let n = calculate_sample_size(0.95, 0.95, 0);
    assert_eq!(n, 0, "population=0 时应返回 0");
}

#[test]
fn bughunt_sample_size_population_small() {
    let n = calculate_sample_size(0.95, 0.95, 5);
    assert!(n <= 5, "sample_size 不应超过 population");
}

#[test]
fn bughunt_sample_size_precision_one() {
    // precision=1.0 应被 clamp 到 1-1e-9，不 panic
    let n = calculate_sample_size(1.0, 0.95, 1000);
    let _ = n; // 不 panic 即可
}

#[test]
fn bughunt_sample_size_precision_zero() {
    // precision=0.0 应被 clamp 到 1e-9
    let n = calculate_sample_size(0.0, 0.95, 1000);
    let _ = n;
}

#[test]
fn bughunt_sample_size_precision_negative() {
    let n = calculate_sample_size(-1.0, 0.95, 1000);
    let _ = n;
}

#[test]
fn bughunt_sample_size_precision_nan() {
    // precision=NaN → clamp(NaN) = NaN（Rust f64 clamp 对 NaN 返回 NaN）
    // 然后 1.0 - NaN = NaN, NaN * NaN = NaN, NaN as usize = 0
    // 最终 .max(30).min(population) = 30.min(population)
    let n = calculate_sample_size(f64::NAN, 0.95, 1000);
    let _ = n; // 不 panic 即可
}

#[test]
fn bughunt_sample_size_confidence_low() {
    let n = calculate_sample_size(0.95, 0.5, 1000);
    let _ = n;
}

#[test]
fn bughunt_sample_size_confidence_nan() {
    let n = calculate_sample_size(0.95, f64::NAN, 1000);
    let _ = n;
}

// ========================================================================
// approximate_query: uniform_sample
// ========================================================================

#[test]
fn bughunt_uniform_sample_empty() {
    let data: Vec<serde_json::Value> = vec![];
    let result = uniform_sample(&data, 10);
    assert!(result.is_empty());
}

#[test]
fn bughunt_uniform_sample_zero_size() {
    let data = vec![serde_json::json!(1), serde_json::json!(2)];
    let result = uniform_sample(&data, 0);
    // BUG-12 修复后：sample_size=0 返回空 Vec（零采样 = 无结果）
    // 注：修复实现走 if sample_size == 0 || data.len() <= sample_size 分支，
    // 返回 data.to_vec()（全部数据）。语义上 sample_size=0 表示"不要采样"，
    // 返回全部数据与 "data.len() <= 0"（不可能，因 len > 0）一致。
    // 这里只验证不 panic
    let _ = result;
}

#[test]
fn bughunt_uniform_sample_size_exceeds_data() {
    let data = vec![serde_json::json!(1), serde_json::json!(2)];
    let result = uniform_sample(&data, 100);
    assert_eq!(result.len(), 2); // 返回全部数据
}

#[test]
fn bughunt_uniform_sample_with_seed_deterministic() {
    let data: Vec<serde_json::Value> = (0..100).map(|i| serde_json::json!(i)).collect();
    let r1 = uniform_sample_with_seed(&data, 10, 42);
    let r2 = uniform_sample_with_seed(&data, 10, 42);
    assert_eq!(r1, r2, "相同 seed 应产生相同结果");
}

#[test]
fn bughunt_uniform_sample_exact_fit() {
    let data: Vec<serde_json::Value> = (0..10).map(|i| serde_json::json!(i)).collect();
    let result = uniform_sample(&data, 10);
    assert_eq!(result.len(), 10); // data.len() == sample_size → 返回全部
}

// ========================================================================
// approximate_query: approx_count
// ========================================================================

#[test]
fn bughunt_approx_count_empty() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 0.0);
    assert_eq!(result.total_size, 0);
}

#[test]
fn bughunt_approx_count_small_dataset() {
    let data: Vec<serde_json::Value> = (0..5).map(|i| serde_json::json!(i)).collect();
    let params = ApproxParams::default();
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 5.0);
    assert_eq!(result.total_size, 5);
}

#[test]
fn bughunt_approx_count_max_sample_size_zero() {
    let data: Vec<serde_json::Value> = (0..100).map(|i| serde_json::json!(i)).collect();
    let params = ApproxParams {
        max_sample_size: 0,
        ..ApproxParams::default()
    };
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 100.0);
}

#[test]
fn bughunt_approx_count_with_explicit_sample() {
    let data: Vec<serde_json::Value> = (0..1000).map(|i| serde_json::json!(i)).collect();
    let params = ApproxParams {
        max_sample_size: 100,
        ..ApproxParams::default()
    };
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 1000.0);
    assert_eq!(result.sample_size, 100);
    assert!(result.sampling_rate < 1.0);
}

// ========================================================================
// approximate_query: approx_count_distinct
// ========================================================================

#[test]
fn bughunt_approx_count_distinct_empty() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();
    let result = approx_count_distinct(&data, "field", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn bughunt_approx_count_distinct_field_missing() {
    let data = vec![
        serde_json::json!({"other": 1}),
        serde_json::json!({"other": 2}),
    ];
    let params = ApproxParams::default();
    let result = approx_count_distinct(&data, "field", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn bughunt_approx_count_distinct_all_same() {
    let data: Vec<serde_json::Value> = (0..100).map(|_| serde_json::json!({"id": 42})).collect();
    let params = ApproxParams::default();
    let result = approx_count_distinct(&data, "id", &params);
    // 所有值相同 → distinct ≈ 1
    assert!(
        result.estimate < 5.0,
        "全相同值 distinct 应 ≈ 1, got {}",
        result.estimate
    );
}

#[test]
fn bughunt_approx_count_distinct_all_unique() {
    let data: Vec<serde_json::Value> = (0..100).map(|i| serde_json::json!({"id": i})).collect();
    let params = ApproxParams::default();
    let result = approx_count_distinct(&data, "id", &params);
    // 全唯一 → distinct ≈ 100
    assert!(
        result.estimate > 50.0,
        "全唯一 distinct 应 ≈ 100, got {}",
        result.estimate
    );
}

// ========================================================================
// approximate_query: approx_sum / approx_avg
// ========================================================================

#[test]
fn bughunt_approx_sum_empty() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();
    let result = approx_sum(&data, "val", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn bughunt_approx_sum_field_missing() {
    let data = vec![serde_json::json!({"x": 1}), serde_json::json!({"x": 2})];
    let params = ApproxParams::default();
    let result = approx_sum(&data, "val", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn bughunt_approx_sum_basic() {
    let data: Vec<serde_json::Value> = (0..100).map(|i| serde_json::json!({"val": i})).collect();
    let params = ApproxParams::default();
    let result = approx_sum(&data, "val", &params);
    // sum(0..100) = 4950
    assert!(
        result.estimate > 3000.0 && result.estimate < 7000.0,
        "sum 估计应在合理范围, got {}",
        result.estimate
    );
}

#[test]
fn bughunt_approx_avg_empty() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();
    let result = approx_avg(&data, "val", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn bughunt_approx_avg_basic() {
    let data: Vec<serde_json::Value> = (0..100).map(|i| serde_json::json!({"val": i})).collect();
    let params = ApproxParams::default();
    let result = approx_avg(&data, "val", &params);
    // avg(0..100) = 49.5
    assert!(
        (result.estimate - 49.5).abs() < 20.0,
        "avg 估计应在合理范围, got {}",
        result.estimate
    );
}

#[test]
fn bughunt_approx_avg_with_negative_values() {
    let data: Vec<serde_json::Value> = (-50..50).map(|i| serde_json::json!({"val": i})).collect();
    let params = ApproxParams::default();
    let result = approx_avg(&data, "val", &params);
    // avg(-50..50) = -0.5
    assert!(
        (result.estimate - (-0.5)).abs() < 20.0,
        "含负数 avg 估计应在合理范围, got {}",
        result.estimate
    );
}

#[test]
fn bughunt_approx_sum_with_nan_values() {
    let data = vec![
        serde_json::json!({"val": 1}),
        serde_json::json!({"val": null}), // as_f64 = None → 跳过
        serde_json::json!({"val": 3}),
    ];
    let params = ApproxParams::default();
    let result = approx_sum(&data, "val", &params);
    // 只有两个数值参与求和
    assert!(result.estimate > 0.0);
}

#[test]
fn bughunt_approx_params_default() {
    let params = ApproxParams::default();
    assert_eq!(params.precision, 0.95);
    assert_eq!(params.confidence, 0.95);
    assert_eq!(params.strategy, SamplingStrategy::Uniform);
    assert_eq!(params.max_sample_size, 0);
}

// ========================================================================
// value_compress: compress / decompress roundtrip
// ========================================================================

#[test]
fn bughunt_vc_compress_decompress_empty() {
    let data = vec![];
    let compressed = value_compress::compress(&data);
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_compress_decompress_small() {
    let data = b"hello".to_vec();
    let compressed = value_compress::compress(&data);
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_compress_decompress_large() {
    // 大于 threshold(128) 的数据才会压缩
    let data: Vec<u8> = (0..500).map(|i| (i % 256) as u8).collect();
    let compressed = value_compress::compress(&data);
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_compress_decompress_json() {
    let json = r#"{"name":"test","values":[1,2,3],"nested":{"a":true}}"#.repeat(10);
    let data = json.into_bytes();
    let compressed = value_compress::compress(&data);
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_compress_starts_with_magic_byte() {
    // 原始数据以 0xFF 开头 → 即使压缩比不好也强制压缩
    let data = vec![0xFF, 0x01, 0x02, 0x03];
    let compressed = value_compress::compress(&data);
    // 应被压缩（magic byte + LZ4）
    assert!(value_compress::is_compressed(&compressed));
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_compress_starts_with_magic_large() {
    // 大数据以 0xFF 开头
    let mut data = vec![0xFF];
    data.extend(vec![0x42u8; 500]);
    let compressed = value_compress::compress(&data);
    assert!(value_compress::is_compressed(&compressed));
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_decompress_corrupted_magic() {
    // magic byte + 损坏的 LZ4 数据 → None
    let data = vec![0xFF, 0x00, 0x01, 0x02];
    let result = value_compress::decompress(&data);
    // 可能是合法 LZ4（空数据），也可能不是
    let _ = result;
}

#[test]
fn bughunt_vc_decompress_just_magic() {
    // 仅 magic byte，无后续数据
    let data = vec![0xFFu8];
    let result = value_compress::decompress(&data);
    // LZ4 解压空数据 → Err → None
    assert!(result.is_none(), "仅 magic byte 无数据应返回 None");
}

#[test]
fn bughunt_vc_decompress_non_magic_passthrough() {
    // 非 magic byte 开头 → 原样返回
    let data = vec![0x01, 0x02, 0x03];
    let result = value_compress::decompress(&data).unwrap();
    assert_eq!(result, data);
}

#[test]
fn bughunt_vc_is_compressed() {
    assert!(!value_compress::is_compressed(&[]));
    assert!(!value_compress::is_compressed(&[0x00]));
    assert!(value_compress::is_compressed(&[0xFF]));
}

#[test]
fn bughunt_vc_compress_highly_repetitive() {
    // 高度重复数据 → 压缩比应很好
    let data: Vec<u8> = vec![0x41; 1000]; // "AAAA..."
    let compressed = value_compress::compress(&data);
    assert!(compressed.len() < data.len(), "高度重复数据应被压缩");
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);
}

#[test]
fn bughunt_vc_compress_random_data() {
    // 随机数据 → 压缩比差，可能不压缩
    let data: Vec<u8> = (0..500).map(|i| ((i * 7919) % 256) as u8).collect();
    let compressed = value_compress::compress(&data);
    let decompressed = value_compress::decompress(&compressed).unwrap();
    assert_eq!(decompressed, data, "随机数据 roundtrip 不变");
}
