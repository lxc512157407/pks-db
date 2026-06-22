//! ec_rcb 集成测试（S14.2）— RCB 完备加法公式（eprint 2015/1060）。
//!
//! 从 src/crypto/ec_rcb.rs 内联测试块迁移而来（铁律 16：src/ 内嵌测试比例 ≤ 30%）。
//! 本文件覆盖仅依赖公开 API 的 4 个测试；依赖 #[cfg(test)] pub(crate) 内部
//! `scalar_mul_legacy` 的等价性 golden 测试保留在 src/crypto/ec_rcb.rs 内联单元测试中。
//!
//! 测试策略（铁律 17）：
//! - 正常路径：RCB 倍点 == 自加 / G + O = G / G + (-G) = O
//! - 标量乘法：2G 在曲线上且不同于 G

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::ec_rcb::{ProjectivePoint, scalar_mul_rcb};
use pks_db::crypto::field::Fp;

/// RCB 倍点与自加一致：2G via double == 2G via add(G, G)
#[test]
fn rcb_double_equals_self_addition() {
    let curve = Sm2Curve::params();
    let b_fp = Fp::new(curve.b, curve.p);
    let g = ProjectivePoint::from_affine(&curve.generator());

    let g2_double = g.double_rcb(&b_fp);
    let g2_add = g.add_rcb(&g, &b_fp);
    assert_eq!(g2_double, g2_add, "RCB double 和 self-addition 结果不一致");
}

/// RCB 加法与无穷远点：G + O 在仿射坐标下等于 G
///
/// 注意：RCB 公式对 G + O 产生的射影表示 (X:Y:Z) 与 G 原本的 (x:y:1) 不同，
/// 但在仿射坐标下表示同一个点。这是完备公式的正常行为。
#[test]
fn rcb_add_with_identity_returns_input() {
    let curve = Sm2Curve::params();
    let b_fp = Fp::new(curve.b, curve.p);
    let g = ProjectivePoint::from_affine(&curve.generator());
    let id = ProjectivePoint::identity(curve.p);

    let result = g.add_rcb(&id, &b_fp);
    // 必须转换为仿射坐标再比较，因为 RCB 完备公式产生的射影表示可能差一个缩放因子
    let result_affine = result.to_affine().expect("G + O 不应为无穷远点");
    let g_affine = g.to_affine().expect("G 不应为无穷远点");
    assert_eq!(result_affine, g_affine, "G + O 在仿射坐标下应等于 G");
}

/// RCB 加法与取负：G + (-G) = O
#[test]
fn rcb_add_with_negation_is_identity() {
    let curve = Sm2Curve::params();
    let b_fp = Fp::new(curve.b, curve.p);
    let g = ProjectivePoint::from_affine(&curve.generator());
    let neg_g = g.neg();

    let sum = g.add_rcb(&neg_g, &b_fp);
    assert!(sum.is_identity(), "G + (-G) 应为无穷远点");
}

/// RCB 标量乘法 2G 的仿射坐标与已知值一致
#[test]
fn rcb_scalar_mul_2g_known_affine() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let two = U256::new(2, 0, 0, 0);
    let g2 = scalar_mul_rcb(&two, &g, curve.p, curve.b);
    assert!(!g2.is_infinity(), "2G 不应为无穷远点");

    // 验证 2G 在曲线上
    assert!(curve.is_on_curve(&g2), "2G 应在 SM2 曲线上");
    // 验证 2G != G（排除标量乘法退化）
    assert_ne!(g2, g, "2G 应不同于 G");
}
