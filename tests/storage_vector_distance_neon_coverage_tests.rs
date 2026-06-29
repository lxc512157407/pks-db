//! vector::distance_neon 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/vector/distance_neon.rs
//!
//! 覆盖分支（distance_neon 统一入口，L122-150）：
//! - Cosine → x86_64 走 fallback 委托 super::distance::distance
//! - L2 → 同上 fallback
//! - InnerProduct → 直接委托 super::distance::distance
//!
//! 注意：aarch64 NEON 内联函数（cosine_distance_neon/l2_distance_neon）
//! 被 #[cfg(target_arch = "aarch64")] 门控，在 x86_64 平台不编译，
//! 因此覆盖率只统计 distance_neon 统一入口的可达分支。

use pks_db::storage::vector::{DistanceMetric, distance_neon};

// ====================================================================
// Cosine 分支
// ====================================================================

/// 正交向量的余弦距离为 1.0（cos=0 → distance=1-0=1）。
#[test]
fn distance_neon_cosine_orthogonal_is_one() {
    // Arrange
    let a = [1.0f32, 0.0];
    let b = [0.0f32, 1.0];

    // Act
    let d = distance_neon(&a, &b, DistanceMetric::Cosine);

    // Assert
    assert!((d - 1.0).abs() < 1e-6, "正交向量余弦距离应为 1.0，实际 {d}");
}

/// 相同向量的余弦距离为 0（cos=1 → distance=1-1=0）。
#[test]
fn distance_neon_cosine_identical_is_zero() {
    // Arrange
    let a = [0.5f32, 0.5, 0.5];

    // Act
    let d = distance_neon(&a, &a, DistanceMetric::Cosine);

    // Assert
    assert!(d.abs() < 1e-6, "相同向量余弦距离应为 0，实际 {d}");
}

/// 同向平行向量（缩放）的余弦距离为 0。
#[test]
fn distance_neon_cosine_parallel_same_direction_is_zero() {
    // Arrange — b 是 a 的 2 倍，方向相同
    let a = [1.0f32, 2.0];
    let b = [2.0f32, 4.0];

    // Act
    let d = distance_neon(&a, &b, DistanceMetric::Cosine);

    // Assert
    assert!(d.abs() < 1e-6, "同向平行向量余弦距离应为 0，实际 {d}");
}

// ====================================================================
// L2 分支
// ====================================================================

/// 3-4-5 直角三角形的 L2 距离为 5.0。
#[test]
fn distance_neon_l2_345_triangle_is_five() {
    // Arrange
    let a = [0.0f32, 0.0];
    let b = [3.0f32, 4.0];

    // Act
    let d = distance_neon(&a, &b, DistanceMetric::L2);

    // Assert
    assert!(
        (d - 5.0).abs() < 1e-6,
        "3-4-5 三角形 L2 距离应为 5.0，实际 {d}"
    );
}

/// 相同向量的 L2 距离为 0。
#[test]
fn distance_neon_l2_identical_is_zero() {
    // Arrange
    let a = [1.5f32, -2.0, 3.0];

    // Act
    let d = distance_neon(&a, &a, DistanceMetric::L2);

    // Assert
    assert!(d.abs() < 1e-6, "相同向量 L2 距离应为 0，实际 {d}");
}

// ====================================================================
// InnerProduct 分支（ip_distance = -dot）
// ====================================================================

/// 已知点积的内积距离 = -dot。
#[test]
fn distance_neon_inner_product_known_dot_is_negated() {
    // Arrange — dot([1,2],[3,4]) = 3+8 = 11
    let a = [1.0f32, 2.0];
    let b = [3.0f32, 4.0];

    // Act
    let d = distance_neon(&a, &b, DistanceMetric::InnerProduct);

    // Assert — ip_distance = -dot = -11.0
    assert!((d - (-11.0)).abs() < 1e-5, "内积距离应为 -11.0，实际 {d}");
}

/// 正交向量的内积距离为 0（dot=0 → -0=0）。
#[test]
fn distance_neon_inner_product_orthogonal_is_zero() {
    // Arrange
    let a = [1.0f32, 0.0];
    let b = [0.0f32, 1.0];

    // Act
    let d = distance_neon(&a, &b, DistanceMetric::InnerProduct);

    // Assert
    assert!(d.abs() < 1e-6, "正交向量内积距离应为 0，实际 {d}");
}

// ====================================================================
// 边界：单元素向量
// ====================================================================

/// 单元素向量的三种度量均正确。
#[test]
fn distance_neon_single_element_all_metrics() {
    // Arrange
    let a = [2.0f32];
    let b = [5.0f32];

    // Act + Assert
    let cos = distance_neon(&a, &b, DistanceMetric::Cosine);
    assert!(cos.abs() < 1e-6, "同向单元素余弦距离应为 0，实际 {cos}");

    let l2 = distance_neon(&a, &b, DistanceMetric::L2);
    assert!((l2 - 3.0).abs() < 1e-6, "|2-5|=3，实际 {l2}");

    let ip = distance_neon(&a, &b, DistanceMetric::InnerProduct);
    assert!((ip - (-10.0)).abs() < 1e-6, "-(2*5)=-10，实际 {ip}");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：L2 距离恒非负。
    #[test]
    fn distance_neon_l2_always_non_negative(
        a in proptest::collection::vec(-10f32..10f32, 1usize..16),
        b in proptest::collection::vec(-10f32..10f32, 16),
    ) {
        let n = a.len();
        let d = distance_neon(&a, &b[..n], DistanceMetric::L2);
        prop_assert!(d >= 0.0, "L2 距离应非负，实际 {d}");
    }

    /// 不变量：相同向量的 Cosine 与 L2 距离均为 0。
    #[test]
    fn distance_neon_identical_vectors_zero_distance(
        v in proptest::collection::vec(-5f32..5f32, 1usize..8),
    ) {
        let cos = distance_neon(&v, &v, DistanceMetric::Cosine);
        prop_assert!(cos.abs() < 1e-4, "相同向量 Cosine 应为 0，实际 {cos}");

        let l2 = distance_neon(&v, &v, DistanceMetric::L2);
        prop_assert!(l2.abs() < 1e-4, "相同向量 L2 应为 0，实际 {l2}");
    }
}
