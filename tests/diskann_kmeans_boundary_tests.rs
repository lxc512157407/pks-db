#![cfg(feature = "vector-search")]
//! BugHunt-18: diskann/pq/kmeans.rs 边界/异常测试
//!
//! 目标：验证 K-Means 聚类在边界输入下的行为，发现 k>n 时质心数量不足的 bug。
//! 遵循铁律 17：AAA 三段式 + 精确断言。

use pks_db::storage::diskann::pq::kmeans;
use rstest::rstest;

// ═══════════════════════════════════════════════════════════════
// 基本功能测试
// ═══════════════════════════════════════════════════════════════

#[test]
fn kmeans_empty_data_returns_k_zero_centroids() {
    let data: &[&[f32]] = &[];
    let result = kmeans(data, 3, 5, 10);
    assert_eq!(result.len(), 5, "空数据应返回 k 个零向量质心");
    for c in &result {
        assert_eq!(c.len(), 3, "每个质心维度应为 dim");
        assert!(c.iter().all(|&v| v == 0.0), "空数据质心应为零向量");
    }
}

#[test]
fn kmeans_k_zero_returns_empty() {
    let data: &[&[f32]] = &[&[1.0, 2.0, 3.0]];
    let result = kmeans(data, 3, 0, 10);
    assert_eq!(result.len(), 0, "k=0 应返回空质心集合");
}

#[test]
fn kmeans_k_one_returns_single_centroid() {
    let data: &[&[f32]] = &[&[1.0, 2.0, 3.0]];
    let result = kmeans(data, 3, 1, 10);
    assert_eq!(result.len(), 1, "k=1 应返回 1 个质心");
    assert_eq!(result[0].len(), 3, "质心维度应为 3");
    // 微扰后质心应接近原点 (1,2,3)
    let dist: f32 = result[0]
        .iter()
        .zip(&[1.0, 2.0, 3.0])
        .map(|(a, b)| (a - b).abs())
        .sum();
    assert!(dist < 0.01, "单点质心应在原始点附近");
}

#[test]
fn kmeans_dim_zero_all_centroids_empty() {
    let data: &[&[f32]] = &[&[], &[], &[]];
    let result = kmeans(data, 0, 2, 10);
    assert_eq!(result.len(), 2, "应返回 2 个质心");
    assert!(result.iter().all(|c| c.is_empty()), "dim=0 质心应均为空");
}

#[test]
fn kmeans_max_iters_zero_uses_init_only() {
    let data: &[&[f32]] = &[&[10.0, 10.0], &[1.0, 1.0], &[5.0, 5.0]];
    let result = kmeans(data, 2, 2, 0);
    assert_eq!(result.len(), 2, "应返回 2 个质心");
    // max_iters=0 表示仅做初始化（未迭代）
}

// ═══════════════════════════════════════════════════════════════
// 🐛 BUG 检测: k > n 时质心数量不足
// ═══════════════════════════════════════════════════════════════

/// 此测试验证当请求的聚类数 k 大于数据点数 n 时，
/// 函数是否返回恰好 k 个质心（用零向量补齐）。
/// 源码中存在 k = k.min(n) 的变量遮蔽问题，
/// 导致 while centroids.len() < k 补齐循环成为死代码。
#[test]
fn kmeans_returns_exactly_k_centroids_when_k_exceeds_n() {
    // n=3 个数据点，请求 k=10 个质心
    let data: &[&[f32]] = &[&[1.0, 0.0], &[0.0, 1.0], &[1.0, 1.0]];
    let result = kmeans(data, 2, 10, 5);

    // BUG-18-1: k 被遮蔽为 min(k,n)=3，补齐循环死代码
    // 期望 10 个质心（与空数据行为一致），实际只返回 3 个
    assert_eq!(
        result.len(),
        10,
        "k > n 时，应返回 k 个质心（空数据亦返回 k 个），实际 {} 个",
        result.len()
    );
}

#[test]
fn kmeans_k_double_n_returns_k_centroids() {
    // n=5, k=10
    let data: &[&[f32]] = &[&[0.0], &[1.0], &[2.0], &[3.0], &[4.0]];
    let result = kmeans(data, 1, 10, 5);
    assert_eq!(result.len(), 10, "k=10 且 n=5 时，应返回 10 个质心");
}

#[test]
fn kmeans_k_equals_n_returns_k_centroids() {
    let data: &[&[f32]] = &[&[1.0], &[2.0], &[3.0]];
    let result = kmeans(data, 1, 3, 5);
    assert_eq!(result.len(), 3, "k=n 时，应返回 k 个质心");
}

// ═══════════════════════════════════════════════════════════════
// 边界值：数值计算
// ═══════════════════════════════════════════════════════════════

#[test]
fn kmeans_single_element_data() {
    // 单个数据点，请求多个质心
    let data: &[&[f32]] = &[&[1.0, 2.0, 3.0]];
    let result = kmeans(data, 3, 5, 10);
    // BUG-18-1 也会影响这里：期望 5 个质心，实际返回 1 个
    assert_eq!(result.len(), 5, "单数据点请求 5 个质心应返回 5 个");
}

#[test]
fn kmeans_large_k_small_n() {
    let data: &[&[f32]] = &[&[1.0], &[2.0]];
    let result = kmeans(data, 1, 256, 5);
    assert_eq!(result.len(), 256, "2 个数据点请求 256 个质心应返回 256 个");
}

// ═══════════════════════════════════════════════════════════════
// 异常值：NaN / Inf
// ═══════════════════════════════════════════════════════════════

#[test]
fn kmeans_with_nan_values_does_not_panic() {
    let data: &[&[f32]] = &[&[f32::NAN, 1.0], &[2.0, 3.0], &[4.0, 5.0]];
    let result = kmeans(data, 2, 2, 5);
    // NaN 值不应导致 panic
    assert_eq!(result.len(), 2, "含 NaN 数据不应 panic");
    // NaN 比较恒 false，所以含 NaN 的点可能被分配到质心 0（best_c=0 不变）
}

#[test]
fn kmeans_with_infinity_values_does_not_panic() {
    let data: &[&[f32]] = &[
        &[f32::INFINITY, 0.0],
        &[f32::NEG_INFINITY, 0.0],
        &[1.0, 0.0],
    ];
    let result = kmeans(data, 2, 2, 5);
    assert_eq!(result.len(), 2, "含 Inf 数据不应 panic");
}

// ═══════════════════════════════════════════════════════════════
// 维度不匹配
// ═══════════════════════════════════════════════════════════════

#[test]
fn kmeans_point_shorter_than_dim_uses_zip_truncation() {
    // dim=3，但数据点只有 2 维
    let data: &[&[f32]] = &[&[1.0, 2.0], &[3.0, 4.0]];
    let result = kmeans(data, 3, 2, 5);
    // zip 在最短处截断，距离计算使用前 2 维
    assert_eq!(result.len(), 2);
    // 注意：当前实现质心继承数据点长度（2），而非 dim（3）
    // dim 参数仅用于空数据/补齐时的零向量构造
    assert!(
        result.iter().all(|c| c.len() == 2),
        "质心应继承数据点长度（2）"
    );
}

#[test]
fn kmeans_point_longer_than_dim_extra_ignored() {
    // dim=2，但数据点有 3 维
    let data: &[&[f32]] = &[&[1.0, 2.0, 99.0], &[3.0, 4.0, 99.0]];
    let result = kmeans(data, 2, 2, 5);
    assert_eq!(result.len(), 2);
    // 质心继承数据点长度（3），而非 dim（2）
    assert!(
        result.iter().all(|c| c.len() == 3),
        "质心应继承数据点长度（3）"
    );
}

// ═══════════════════════════════════════════════════════════════
// 参数化：init_centroids 边界
// ═══════════════════════════════════════════════════════════════

#[rstest]
#[case(5, 3, "k < n")]
#[case(5, 5, "k == n")]
#[case(5, 10, "k > n")]
fn kmeans_various_k_n_ratios(#[case] n: usize, #[case] k: usize, #[case] _desc: &str) {
    let vecs: Vec<Vec<f32>> = (0..n).map(|i| vec![i as f32]).collect();
    let slices: Vec<&[f32]> = vecs.iter().map(|v| v.as_slice()).collect();
    let result = kmeans(&slices, 1, k, 3);
    // k > n 时 k 被遮蔽 → result.len() != k（BUG-18-1）
    assert_eq!(
        result.len(),
        k,
        "k={k} 且 n={n} 时应返回 k 个质心，实际 {} 个",
        result.len()
    );
}
