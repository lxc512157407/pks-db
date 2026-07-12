//! Crypto 边界值和异常值测试
//!
//! 覆盖 crypto/ec 模块中边缘情况：
//! - EcPoint::select 的 mask 参数边界（0、全1、中间值）
//! - Generator 和 infinity 的特殊情况处理
//! - 椭圆曲线点选择算法的正确性

use pks_db::crypto::ec::{EcPoint, Sm2Curve};

#[test]
fn ec_point_select_with_zero_mask() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let p = curve.p;
    let inf = EcPoint::infinity(p);

    // mask=0 (全0) 应选择 b
    let pick_b = EcPoint::select(&g, &inf, 0);
    assert_eq!(pick_b, inf, "mask=0 should return b (infinity)");
}

#[test]
fn ec_point_select_with_full_mask() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let p = curve.p;
    let inf = EcPoint::infinity(p);

    // 反向参数：a=infinity, b=generator, mask=全1
    let pick_b_rev = EcPoint::select(&inf, &g, u64::MAX);
    assert_eq!(pick_b_rev, inf, "mask=full should return a (infinity)");
}
