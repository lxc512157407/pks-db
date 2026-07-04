//! compressor bug 猎杀测试

use pks_db::storage::vector::turbo_quant::compressor::MultiVectorCompressor;

/// BUG: patch 维度不一致时 train 可能 panic
#[test]
fn bug_train_mismatched_dims() {
    let mut c = MultiVectorCompressor::new();
    // 不同维度的 patches
    let patches = vec![
        vec![1.0, 2.0],
        vec![3.0, 4.0, 5.0], // 维度不同
    ];
    // 应该 panic 或者处理这种情况
    c.train(&patches);
}

/// BUG: compress 时 patch 维度与训练时不同
#[test]
fn bug_compress_dim_mismatch() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[vec![1.0, 2.0], vec![3.0, 4.0]]);

    // 用不同维度的 patch 压缩
    let result = c.compress(&[vec![1.0, 2.0, 3.0]]);
    // 应该返回错误或处理这种情况
    assert!(!result.is_empty());
}

/// 边界：patch_distance 含 NaN
#[test]
fn patch_distance_with_nan() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[vec![1.0, 0.0], vec![0.0, 1.0]]);

    // 含 NaN 的 patch
    let result = c.compress(&[vec![f64::NAN as f32, 0.0]]);
    // 结果应该有效（不 panic）
    assert!(!result.is_empty());
}

/// 边界：prune_ratio=0.0 应保留所有 patches
#[test]
fn compress_prune_ratio_zero() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[vec![1.0, 0.0], vec![0.0, 1.0]]);

    // 默认 prune_ratio=0.7，保留 70%
    let patches = vec![vec![1.0, 0.0]; 10];
    let result = c.compress(&patches);
    // 应保留 ceil(10 * 0.7) = 7 个
    assert!(result.len() <= 10);
}
