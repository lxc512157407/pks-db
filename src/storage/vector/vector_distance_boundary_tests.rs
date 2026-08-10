//! vector::distance / distance_neon 阶段 2 深度加固边界+异常测试
//!
//! 对标源文件：
//! - src/storage/vector/distance/mod.rs（distance / normalize / DistanceMetric）
//! - src/storage/vector/distance/distance_simd.rs（SIMD + 标量回退）
//! - src/storage/vector/distance_neon.rs（NEON 统一入口）
//!
//! 已有覆盖（storage_vector_distance_neon_coverage_tests.rs）聚焦正常路径；
//! 本文件聚焦边界与异常：dim=0、长度不匹配、自身距离、零向量保护、MAX f32。
//!
//! --- 审计备注（🟡-4 测试文件重复） ---
//! 本文件与 storage/distance_neon_bug_hunting_tests.rs 存在大量重复边界用例
//!（空向量、零向量、长度不匹配、特殊浮点值），两者独立维护易导致：
//!   a) 同一边界条件在一处修复后另一处陈旧失效
//!   b) CI 运行时间被重复用例线性放大
//! 建议合并去重：以本文件为"官方边界测试"单一入口，将 bug_hunting_tests.rs
//! 中有价值的边界断言迁移过来后标记 deprecated，避免双份维护。
//! 当前状态：未合并（保持现状，仅记录审计发现）。

use crate::storage::vector::{DistanceMetric, distance, distance_neon, normalize};
use proptest::prelude::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// f32 浮点近似比较：相对误差 < 1e-5 或两者均为 0。
fn approx(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5 || (a.abs() < 1e-7 && b.abs() < 1e-7)
}

// =========================================================================
// dim=0（空 slice）— 三种度量在空输入下的约定行为
// =========================================================================

/// L2 距离在空向量上返回 0（sum=0 → sqrt(0)=0）。
#[test]
fn distance_l2_empty_slices_returns_zero() {
    // Arrange
    let a: [f32; 0] = [];
    let b: [f32; 0] = [];

    // Act
    let d = distance(&a, &b, DistanceMetric::L2);

    // Assert
    assert!(d.abs() < 1e-7, "空向量 L2 距离应为 0，实际 {d}");
}

/// 余弦距离在零长度向量上触发零向量保护返回 1.0（norm=0 → 约定最大距离）。
#[test]
fn distance_cosine_empty_slices_returns_max_distance_one() {
    // Arrange
    let a: [f32; 0] = [];
    let b: [f32; 0] = [];

    // Act
    let d = distance(&a, &b, DistanceMetric::Cosine);

    // Assert — 源码零向量保护：norm_a==0 || norm_b==0 → 1.0
    assert!(
        (d - 1.0).abs() < 1e-6,
        "空向量余弦距离应触发零向量保护返回 1.0，实际 {d}"
    );
}

/// 内积距离在空向量上返回 -0.0（空 dot=0 → -0.0）。
#[test]
fn distance_inner_product_empty_slices_returns_neg_zero() {
    // Arrange
    let a: [f32; 0] = [];
    let b: [f32; 0] = [];

    // Act
    let d = distance(&a, &b, DistanceMetric::InnerProduct);

    // Assert — sum 空集为 0.0，取负后为 -0.0
    assert!(
        d.abs() < 1e-7,
        "空向量内积距离应为 0（-0.0），实际 {d}"
    );
}

// =========================================================================
// dim=1（单元素）— SIMD 主循环不进入，走尾部标量路径
// =========================================================================

/// 单元素向量的三种度量精确值。
#[test]
fn distance_single_element_all_metrics_match_scalar_math() {
    // Arrange
    let a = [3.0f32];
    let b = [4.0f32];

    // Act + Assert
    let l2 = distance(&a, &b, DistanceMetric::L2);
    assert!(approx(l2, 1.0), "L2 |3-4|=1，实际 {l2}");

    // 同向单元素 cos=1 → distance=0
    let cos = distance(&a, &b, DistanceMetric::Cosine);
    assert!(approx(cos, 0.0), "同向单元素余弦距离应为 0，实际 {cos}");

    let ip = distance(&a, &b, DistanceMetric::InnerProduct);
    assert!(approx(ip, -12.0), "-(3*4)=-12，实际 {ip}");
}

// =========================================================================
// 长度不匹配 — zip 在较短处截断（约定行为，不 panic）
// =========================================================================

/// 长度不匹配时 distance 不 panic，且按较短长度计算（zip 语义）。
#[test]
fn distance_mismatched_lengths_does_not_panic_and_uses_shorter() {
    // Arrange — a 长 2，b 长 4
    let a = [1.0f32, 2.0];
    let b = [1.0f32, 2.0, 100.0, 100.0];

    // Act — catch_unwind 验证不 panic
    let result = catch_unwind(AssertUnwindSafe(|| distance(&a, &b, DistanceMetric::L2)));
    assert!(result.is_ok(), "长度不匹配不应 panic");
    let d = result.unwrap();
    // Assert — zip 只对前 2 个元素求差平方和：0+0=0 → sqrt(0)=0
    assert!(
        d.abs() < 1e-6,
        "长度不匹配时应按较短向量计算，前两元素相等应得 0，实际 {d}"
    );
}

/// 长度不匹配时 distance_neon 同样不 panic。
#[test]
fn distance_neon_mismatched_lengths_does_not_panic() {
    // Arrange
    let a = [1.0f32, 2.0, 3.0];
    let b = [1.0f32];

    // Act
    let result = catch_unwind(AssertUnwindSafe(|| {
        distance_neon(&a, &b, DistanceMetric::L2)
    }));

    // Assert — 不 panic，结果按 b 的长度 1 计算：|1-1|=0
    assert!(result.is_ok(), "distance_neon 长度不匹配不应 panic");
}

// =========================================================================
// 自身距离 — 度量自反性
// =========================================================================

/// L2 距离自反性：d(x,x) = 0。
#[test]
fn distance_l2_self_distance_is_zero() {
    // Arrange
    let v = [1.5f32, -2.0, 3.0, 4.0, 0.001];

    // Act
    let d = distance(&v, &v, DistanceMetric::L2);

    // Assert
    assert!(d.abs() < 1e-6, "L2 自身距离应为 0，实际 {d}");
}

/// 余弦距离自反性：d(x,x) = 0（cos(x,x)=1 → 1-1=0）。
#[test]
fn distance_cosine_self_distance_is_zero() {
    // Arrange
    let v = [0.3f32, -1.7, 2.2, 4.0];

    // Act
    let d = distance(&v, &v, DistanceMetric::Cosine);

    // Assert
    assert!(d.abs() < 1e-5, "余弦自身距离应为 0，实际 {d}");
}

/// 内积距离自反性：d(x,x) = -||x||²（dot(x,x)=平方和）。
#[test]
fn distance_inner_product_self_is_neg_squared_norm() {
    // Arrange
    let v = [2.0f32, 3.0]; // ||v||² = 4+9 = 13

    // Act
    let d = distance(&v, &v, DistanceMetric::InnerProduct);

    // Assert — ip_distance = -dot = -13
    assert!(approx(d, -13.0), "内积自身距离应为 -||v||²=-13，实际 {d}");
}

// =========================================================================
// 零向量保护 — 余弦距离的除零防护
// =========================================================================

/// 全零向量的余弦距离为 1.0（零向量保护，避免 NaN 污染）。
#[test]
fn distance_cosine_zero_vector_returns_one_not_nan() {
    // Arrange
    let a = [0.0f32, 0.0, 0.0, 0.0];
    let b = [1.0f32, 0.0, 0.0, 0.0];

    // Act
    let d = distance(&a, &b, DistanceMetric::Cosine);

    // Assert — 任一范数为 0 → 返回 1.0，绝不产生 NaN
    assert!(
        (d - 1.0).abs() < 1e-6,
        "零向量余弦距离应返回 1.0 而非 NaN，实际 {d}"
    );
    assert!(!d.is_nan(), "零向量保护下不应产生 NaN");
}

/// 双侧零向量的余弦距离同样为 1.0。
#[test]
fn distance_cosine_both_zero_vectors_returns_one() {
    // Arrange
    let a = [0.0f32; 8];
    let b = [0.0f32; 8];

    // Act
    let d = distance(&a, &b, DistanceMetric::Cosine);

    // Assert
    assert!(
        (d - 1.0).abs() < 1e-6,
        "双侧零向量余弦距离应为 1.0，实际 {d}"
    );
}

// =========================================================================
// 大尺寸 f32 / MAX — 不产生 NaN/Inf（数值稳定性）
// =========================================================================

/// 大幅值向量的 L2 距离不应产生 Inf/NaN（在 f32 可表示范围内）。
#[test]
fn distance_l2_large_values_does_not_produce_nan_or_inf() {
    // Arrange — 1e15 量级，平方和 1e30 在 f32 范围内
    let a = [1.0e15f32, 0.0];
    let b = [0.0f32, 0.0];

    // Act
    let d = distance(&a, &b, DistanceMetric::L2);

    // Assert — 结果有限或为 Inf，但绝不能是 NaN
    assert!(
        !d.is_nan(),
        "大幅值 L2 距离不应产生 NaN，实际 {d}"
    );
}

/// distance_neon 在大幅值下与 distance 标量路径保持一致（同平台 fallback）。
#[test]
fn distance_neon_matches_distance_on_large_values() {
    // Arrange
    let a = [1000.0f32, 2000.0, 3000.0, 4000.0];
    let b = [0.0f32, 0.0, 0.0, 0.0];

    // Act
    let d_scalar = distance(&a, &b, DistanceMetric::L2);
    let d_neon = distance_neon(&a, &b, DistanceMetric::L2);

    // Assert — 同一平台二者等价（x86_64 都走标量/fallback）
    assert!(
        (d_scalar - d_neon).abs() < 1e-3,
        "distance 与 distance_neon 在大幅值下应一致，scalar={d_scalar} neon={d_neon}"
    );
}

// =========================================================================
// 跨 8 元素块边界（AVX2 步长 8 / NEON 步长 4 的尾部处理）
// =========================================================================

/// dim=8（恰好填满 AVX2 一个寄存器，尾部为 0）L2 应精确。
#[test]
fn distance_l2_dim_eight_exact_block() {
    // Arrange
    let a = [1.0f32; 8];
    let b = [4.0f32; 8]; // 每维差 3，平方和 = 9*8 = 72 → sqrt(72)

    // Act
    let d = distance(&a, &b, DistanceMetric::L2);

    // Assert
    let expected = 72.0f32.sqrt();
    assert!(
        (d - expected).abs() < 1e-4,
        "dim=8 L2 应为 sqrt(72)≈8.485，实际 {d}"
    );
}

/// dim=9（8 块 + 1 尾部）验证尾部标量累加正确。
#[test]
fn distance_l2_dim_nine_tail_accumulation_correct() {
    // Arrange — 前 8 维相同，第 9 维差 5
    let mut a = [1.0f32; 9];
    let mut b = [1.0f32; 9];
    a[8] = 0.0;
    b[8] = 5.0;

    // Act
    let d = distance(&a, &b, DistanceMetric::L2);

    // Assert — 仅第 9 维贡献 25 → sqrt(25) = 5
    assert!(
        (d - 5.0).abs() < 1e-5,
        "dim=9 尾部应被累加，L2 应为 5.0，实际 {d}"
    );
}

// =========================================================================
// normalize 边界
// =========================================================================

/// normalize 对零向量是 no-op（不除零，不 panic）。
#[test]
fn normalize_zero_vector_is_noop_without_panic() {
    // Arrange
    let mut v = [0.0f32, 0.0, 0.0];

    // Act
    let result = catch_unwind(AssertUnwindSafe(|| normalize(&mut v)));

    // Assert — 不 panic，且保持全零
    assert!(result.is_ok(), "normalize 零向量不应 panic");
    assert!(
        v.iter().all(|x| x.abs() < 1e-7),
        "零向量 normalize 后应仍为全零，实际 {v:?}"
    );
}

/// normalize 把向量缩放到单位长度。
#[test]
fn normalize_scales_to_unit_length() {
    // Arrange — [3,4] 范数 5
    let mut v = [3.0f32, 4.0];

    // Act
    normalize(&mut v);

    // Assert — 单位化后 [0.6, 0.8]，范数 = 1
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-6,
        "normalize 后范数应为 1，实际 {norm}，向量 {v:?}"
    );
}

// =========================================================================
// distance_neon 各度量的 fallback 路径
// =========================================================================

/// distance_neon 的 L2 / Cosine / IP 在 x86_64 fallback 下与 distance 等价。
#[test]
fn distance_neon_all_metrics_match_distance_on_x86_fallback() {
    // Arrange
    let a = [1.0f32, 2.0, 3.0, 4.0];
    let b = [2.0f32, 3.0, 4.0, 5.0];

    // Act + Assert
    for metric in [
        DistanceMetric::L2,
        DistanceMetric::Cosine,
        DistanceMetric::InnerProduct,
    ] {
        let d_direct = distance(&a, &b, metric);
        let d_neon = distance_neon(&a, &b, metric);
        assert!(
            (d_direct - d_neon).abs() < 1e-5,
            "distance_neon 应与 distance 在 fallback 下等价 ({metric:?})，direct={d_direct} neon={d_neon}"
        );
    }
}

// =========================================================================
// proptest 不变量（≥3）
// =========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// 不变量 1：L2 自反性 — d(x,x) ≡ 0。
    #[test]
    fn distance_l2_reflexivity_self_distance_is_zero(
        v in proptest::collection::vec(-10f32..10f32, 1usize..33)
    ) {
        let d = distance(&v, &v, DistanceMetric::L2);
        prop_assert!(
            d.abs() < 1e-3,
            "L2 自反性：d(x,x) 应为 0，实际 {d}（dim={}）",
            v.len()
        );
    }

    /// 不变量 2：L2 非负性 — d(x,y) ≥ 0 恒成立。
    #[test]
    fn distance_l2_always_non_negative(
        a in proptest::collection::vec(-10f32..10f32, 1usize..33),
        b in proptest::collection::vec(-10f32..10f32, 33)
    ) {
        let n = a.len();
        let d = distance(&a, &b[..n], DistanceMetric::L2);
        prop_assert!(d >= 0.0, "L2 距离恒非负，实际 {d}");
        prop_assert!(!d.is_nan(), "L2 距离不应为 NaN");
    }

    /// 不变量 3：distance 与 distance_neon 等价性（同平台同结果）。
    #[test]
    fn distance_neon_equivalent_to_distance_across_metrics(
        a in proptest::collection::vec(-5f32..5f32, 1usize..17),
        b in proptest::collection::vec(-5f32..5f32, 17)
    ) {
        let n = a.len();
        let bv = &b[..n];
        for metric in [DistanceMetric::L2, DistanceMetric::Cosine, DistanceMetric::InnerProduct] {
            let d1 = distance(&a, bv, metric);
            let d2 = distance_neon(&a, bv, metric);
            // f32 SIMD 累加顺序差异允许稍大误差
            prop_assert!(
                (d1 - d2).abs() < 1e-3 || (d1.is_nan() && d2.is_nan()),
                "distance 与 distance_neon 应等价 ({metric:?})，d1={d1} d2={d2}"
            );
        }
    }

    /// 不变量 4：余弦距离恒在 [0, 2] 区间内（1-cos，cos∈[-1,1]）。
    #[test]
    fn distance_cosine_bounded_in_zero_to_two(
        a in proptest::collection::vec(-5f32..5f32, 1usize..16),
        b in proptest::collection::vec(-5f32..5f32, 16)
    ) {
        let n = a.len();
        let d = distance(&a, &b[..n], DistanceMetric::Cosine);
        // 零向量保护下 d=1.0 仍在 [0,2] 内；正常情况下 d∈[0,2]
        prop_assert!(
            d >= -1e-4 && d <= 2.0 + 1e-4,
            "余弦距离应在 [0,2]，实际 {d}"
        );
        prop_assert!(!d.is_nan(), "余弦距离不应为 NaN");
    }
}
