//! SM9 pairing/jacobian.rs 专项覆盖率测试
//!
//! 覆盖 G1Jacobian 和 G2Jacobian 的全部 public API：
//! - identity / from_affine / is_infinity / to_affine / double / add_affine
//! - G2Jacobian::double_with_line / add_with_line（线函数系数）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。
//! 密码学测试使用已知曲线参数验证运算正确性。

use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::sm9::{
    G1Jacobian, G2Jacobian, ec2_add, ec2_double, ec2_is_on_curve, g1_generator, g2_generator,
};

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

// ============================================================
// G1Jacobian — identity / from_affine / is_infinity / to_affine
// ============================================================

/// identity 创建的无穷远点 is_infinity == true
#[test]
fn g1_jacobian_identity_is_infinity() {
    let c = curve();
    let id = G1Jacobian::identity(c.p);
    assert!(id.is_infinity(), "identity 点应 is_infinity");
}

/// identity 转 affine 得到 EcPoint::infinity
#[test]
fn g1_jacobian_identity_to_affine_is_infinity() {
    let c = curve();
    let id = G1Jacobian::identity(c.p);
    let aff = id.to_affine();
    assert!(aff.is_infinity(), "identity 转 affine 应为无穷远点");
}

/// from_affine → to_affine 往返一致性
#[test]
fn g1_jacobian_from_affine_to_affine_roundtrip() {
    let c = curve();
    let g1 = g1_generator(&c);
    let jac = G1Jacobian::from_affine(&g1);
    assert!(!jac.is_infinity(), "生成元非无穷远点");
    let aff = jac.to_affine();
    assert!(aff.x == g1.x && aff.y == g1.y, "往返后坐标应一致");
}

/// from_affine(infinity) → identity
#[test]
fn g1_jacobian_from_affine_infinity_returns_identity() {
    let c = curve();
    let inf = pks_db::crypto::ec::EcPoint::infinity(c.p);
    let jac = G1Jacobian::from_affine(&inf);
    assert!(jac.is_infinity(), "无穷远点 from_affine 应得到 identity");
}

// ============================================================
// G1Jacobian — double
// ============================================================

/// Jacobian double 结果应等价于仿射 double
#[test]
fn g1_jacobian_double_matches_affine_double() {
    let c = curve();
    let g1 = g1_generator(&c);

    let jac = G1Jacobian::from_affine(&g1);
    let doubled_jac = jac.double();
    let doubled_aff = doubled_jac.to_affine();

    // 仿射路径：ec_add(g1, g1)
    let expected = pks_db::crypto::sm9::ec_add(&g1, &g1, &c);

    assert!(
        doubled_aff.x == expected.x && doubled_aff.y == expected.y,
        "Jacobian double 应等价于仿射 add(g1,g1)"
    );
}

/// identity.double() == identity
#[test]
fn g1_jacobian_double_of_identity_is_identity() {
    let c = curve();
    let id = G1Jacobian::identity(c.p);
    let result = id.double();
    assert!(result.is_infinity(), "identity double 应仍为 identity");
}

// ============================================================
// G1Jacobian — add_affine
// ============================================================

/// add_affine(g1) of g1_jac 应等价于 double
#[test]
fn g1_jacobian_add_affine_self_matches_double() {
    let c = curve();
    let g1 = g1_generator(&c);
    let jac = G1Jacobian::from_affine(&g1);

    let added = jac.add_affine(&g1);
    let doubled = jac.double();

    let added_aff = added.to_affine();
    let doubled_aff = doubled.to_affine();

    assert!(
        added_aff.x == doubled_aff.x && added_aff.y == doubled_aff.y,
        "add_affine(self) 应等价于 double"
    );
}

/// add_affine(infinity) 返回自身
#[test]
fn g1_jacobian_add_affine_infinity_returns_self() {
    let c = curve();
    let g1 = g1_generator(&c);
    let inf = pks_db::crypto::ec::EcPoint::infinity(c.p);

    let jac = G1Jacobian::from_affine(&g1);
    let result = jac.add_affine(&inf);
    let result_aff = result.to_affine();

    assert!(
        result_aff.x == g1.x && result_aff.y == g1.y,
        "add_affine(infinity) 应返回自身"
    );
}

/// identity.add_affine(g1) 等价于 from_affine(g1)
#[test]
fn g1_jacobian_identity_add_affine_gives_from_affine() {
    let c = curve();
    let g1 = g1_generator(&c);
    let id = G1Jacobian::identity(c.p);

    let result = id.add_affine(&g1);
    let result_aff = result.to_affine();

    assert!(
        result_aff.x == g1.x && result_aff.y == g1.y,
        "identity + g1 应等于 g1"
    );
}

/// add_affine(P + Q) 等价于仿射 ec_add(P, Q)
#[test]
fn g1_jacobian_add_affine_two_distinct_points() {
    let c = curve();
    let g1 = g1_generator(&c);
    let g1_jac = G1Jacobian::from_affine(&g1);

    // 2*G1 via Jacobian
    let g1_doubled = g1_jac.double();
    let _g1_doubled_aff = g1_doubled.to_affine();

    // (2*G1) + G1 = 3*G1 via Jacobian add_affine
    let g1_tripled_jac = g1_doubled.add_affine(&g1);
    let g1_tripled = g1_tripled_jac.to_affine();

    // 仿射路径：ec_add(ec_add(g1, g1), g1)
    let two_g1 = pks_db::crypto::sm9::ec_add(&g1, &g1, &c);
    let three_g1 = pks_db::crypto::sm9::ec_add(&two_g1, &g1, &c);

    assert!(
        g1_tripled.x == three_g1.x && g1_tripled.y == three_g1.y,
        "Jacobian (2G+G) 应等价于仿射 (G+G)+G"
    );
}

// ============================================================
// G2Jacobian — from_affine / is_infinity / to_affine
// ============================================================

/// from_affine → to_affine 往返一致性
#[test]
fn g2_jacobian_from_affine_to_affine_roundtrip() {
    let c = curve();
    let g2 = g2_generator(&c);
    assert!(ec2_is_on_curve(&g2, &c), "G2 生成元应在曲线上");

    let jac = G2Jacobian::from_affine(&g2);
    assert!(!jac.is_infinity(), "生成元非无穷远点");

    let aff = jac.to_affine();
    assert!(aff.x == g2.x && aff.y == g2.y, "G2 往返后坐标应一致");
}

/// from_affine(infinity) → is_infinity == true
#[test]
fn g2_jacobian_from_affine_infinity_is_infinity() {
    let c = curve();
    let inf = pks_db::crypto::sm9::EcPoint2::infinity(c.p);
    let jac = G2Jacobian::from_affine(&inf);
    assert!(jac.is_infinity(), "无穷远点 from_affine 应得到无穷远");
}

// ============================================================
// G2Jacobian — double / add_affine
// ============================================================

/// Jacobian double 等价于仿射 ec2_double
#[test]
fn g2_jacobian_double_matches_affine() {
    let c = curve();
    let g2 = g2_generator(&c);

    let jac = G2Jacobian::from_affine(&g2);
    let doubled_jac = jac.double();
    let doubled_aff = doubled_jac.to_affine();

    let expected = ec2_double(&g2, &c);

    assert!(
        doubled_aff.x == expected.x && doubled_aff.y == expected.y,
        "G2 Jacobian double 应等价于仿射 ec2_double"
    );
}

/// add_affine(g2) 等价于 double
#[test]
fn g2_jacobian_add_affine_self_matches_double() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    let added = jac.add_affine(&g2);
    let doubled = jac.double();

    let added_aff = added.to_affine();
    let doubled_aff = doubled.to_affine();

    assert!(
        added_aff.x == doubled_aff.x && added_aff.y == doubled_aff.y,
        "G2 add_affine(self) 应等价于 double"
    );
}

/// add_affine(infinity) 返回自身
#[test]
fn g2_jacobian_add_affine_infinity_returns_self() {
    let c = curve();
    let g2 = g2_generator(&c);
    let inf = pks_db::crypto::sm9::EcPoint2::infinity(c.p);

    let jac = G2Jacobian::from_affine(&g2);
    let result = jac.add_affine(&inf);
    let result_aff = result.to_affine();

    assert!(
        result_aff.x == g2.x && result_aff.y == g2.y,
        "G2 add_affine(infinity) 应返回自身"
    );
}

/// identity.add_affine(g2) = from_affine(g2)
#[test]
fn g2_jacobian_identity_add_affine_gives_from_affine() {
    let c = curve();
    let g2 = g2_generator(&c);
    let inf = pks_db::crypto::sm9::EcPoint2::infinity(c.p);
    let id = G2Jacobian::from_affine(&inf);

    let result = id.add_affine(&g2);
    let result_aff = result.to_affine();

    assert!(
        result_aff.x == g2.x && result_aff.y == g2.y,
        "G2 identity + g2 应等于 g2"
    );
}

/// add_affine(P + Q) 等价于仿射 ec2_add(P, Q)
#[test]
fn g2_jacobian_add_affine_distinct_points() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    let doubled = jac.double();
    let _doubled_aff = doubled.to_affine();

    let tripled_jac = doubled.add_affine(&g2);
    let tripled_aff = tripled_jac.to_affine();

    let two_g2 = ec2_double(&g2, &c);
    let three_g2 = ec2_add(&two_g2, &g2, &c);

    assert!(
        tripled_aff.x == three_g2.x && tripled_aff.y == three_g2.y,
        "G2 Jacobian (2Q+Q) 应等价于仿射 ec2_add(ec2_double(Q), Q)"
    );
}

// ============================================================
// G2Jacobian — double_with_line / add_with_line
// ============================================================

/// double_with_line 返回的点部分等价于 double
#[test]
fn g2_jacobian_double_with_line_point_matches_double() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    let (dbl_wl_point, _line) = jac.double_with_line();
    let dbl_point = jac.double();

    let p1 = dbl_wl_point.to_affine();
    let p2 = dbl_point.to_affine();

    assert!(
        p1.x == p2.x && p1.y == p2.y,
        "double_with_line 的点部分应等价于 double"
    );
}

/// add_with_line 返回的点部分等价于 add_affine
#[test]
fn g2_jacobian_add_with_line_point_matches_add_affine() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    // 先 double 得到 2Q
    let doubled = jac.double();
    let _doubled_aff = doubled.to_affine();

    // add_with_line(2Q_aff)
    let (added_wl_point, _line) = doubled.add_with_line(&g2);

    // add_affine(2Q_aff)
    let added_point = doubled.add_affine(&g2);

    let p1 = added_wl_point.to_affine();
    let p2 = added_point.to_affine();

    assert!(
        p1.x == p2.x && p1.y == p2.y,
        "add_with_line 的点部分应等价于 add_affine"
    );
}

/// double_with_line 连续调用两次，点结果等价于 4*Q
#[test]
fn g2_jacobian_double_with_line_twice_gives_4q() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    let (jac2, _) = jac.double_with_line();
    let (jac4, _) = jac2.double_with_line();
    let aff4 = jac4.to_affine();

    // 仿射路径：double(double(g2))
    let g2_2 = ec2_double(&g2, &c);
    let g2_4 = ec2_double(&g2_2, &c);

    assert!(
        aff4.x == g2_4.x && aff4.y == g2_4.y,
        "两次 double_with_line 应等价于 4*Q"
    );
}

/// 2P + P via add_with_line 等价于 3P
#[test]
fn g2_jacobian_add_with_line_accumulates_correctly() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    // 2Q via double_with_line
    let (jac2, _) = jac.double_with_line();
    let aff2 = jac2.to_affine();

    // 2Q + Q via add_with_line
    let (jac3, _) = jac2.add_with_line(&g2);
    let aff3 = jac3.to_affine();

    // 仿射 3Q
    let g2_3 = ec2_add(&ec2_double(&g2, &c), &g2, &c);

    assert!(
        aff3.x == g2_3.x && aff3.y == g2_3.y,
        "add_with_line(2Q, Q) 应等价于 3Q"
    );
    // 确认 aff2 用于防止编译器优化
    assert!(!aff2.is_infinity(), "2Q 不应为无穷远");
}

// ============================================================
// 补充分支覆盖：无穷远转换 + 点取负 + 线函数系数验证
// ============================================================

/// G2Jacobian 无穷远点 → to_affine 应返回 EcPoint2::infinity（覆盖 L159-161）
#[test]
fn g2_jacobian_infinity_to_affine_returns_infinity() {
    let c = curve();
    let inf = pks_db::crypto::sm9::EcPoint2::infinity(c.p);
    let jac = G2Jacobian::from_affine(&inf);

    // Act — 无穷远 Jacobian 转仿射
    let aff = jac.to_affine();

    // Assert — 应为无穷远点（走 is_infinity 早退路径，不做 Z 求逆）
    assert!(aff.is_infinity(), "G2 无穷远 Jacobian 转 affine 应为无穷远");
}

/// G1Jacobian: P + (-P) 应得到无穷远点（覆盖 add_affine L103-104 的 h=0/r≠0 分支）
#[test]
fn g1_jacobian_add_affine_point_negation_yields_infinity() {
    let c = curve();
    let g1 = g1_generator(&c);
    // 手动取负：-P = (x, -y)
    let neg_g1 = pks_db::crypto::ec::EcPoint::new(g1.x, g1.y.neg());

    let jac = G1Jacobian::from_affine(&g1);
    let result = jac.add_affine(&neg_g1);

    // h = X₂·Z₁² - X₁ = 0（x 相同），r = Y₂·Z₁³ - Y₁ = -2y ≠ 0（y 互反）
    assert!(result.is_infinity(), "P + (-P) 应得到无穷远点");
}

/// G2Jacobian: P + (-P) 应得到无穷远点（覆盖 add_affine L196-200 的 h=0/r≠0 分支）
#[test]
fn g2_jacobian_add_affine_point_negation_yields_infinity() {
    let c = curve();
    let g2 = g2_generator(&c);

    // G2 无 ec2_neg API，手动构造 (x, -y)
    let neg_g2 = pks_db::crypto::sm9::EcPoint2::new(g2.x, g2.y.neg());

    let jac = G2Jacobian::from_affine(&g2);
    let result = jac.add_affine(&neg_g2);

    assert!(result.is_infinity(), "G2 P + (-P) 应得到无穷远点");
}

/// double_with_line 的线函数三槽位均应为非零值（验证 LineEval 被正确计算）
#[test]
fn g2_jacobian_double_with_line_coefficients_nonzero() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    let (_, line) = jac.double_with_line();

    // 切线方程 ℓ: a·yP + b + c·xP，生成元非平凡时三槽均非零
    assert!(
        !line.a.is_zero(),
        "double_with_line a 槽（2Y₁Z₁³·u）不应为零"
    );
    assert!(
        !line.b.is_zero(),
        "double_with_line b 槽（3X₁³-2Y₁²）不应为零"
    );
    assert!(
        !line.c.is_zero(),
        "double_with_line c 槽（-3X₁²Z₁²）不应为零"
    );
}

/// add_with_line 的线函数三槽位均应为非零值（验证 LineEval 被正确计算）
#[test]
fn g2_jacobian_add_with_line_coefficients_nonzero() {
    let c = curve();
    let g2 = g2_generator(&c);
    let jac = G2Jacobian::from_affine(&g2);

    // 先 double 得到 2Q（Jacobian），再用 add_with_line(2Q, Q)
    let jac2 = jac.double();
    let (_, line) = jac2.add_with_line(&g2);

    // 割线方程 ℓ: a·yP + b + c·xP，两点不重合时三槽均非零
    assert!(!line.a.is_zero(), "add_with_line a 槽（H·Z₁·u）不应为零");
    assert!(
        !line.b.is_zero(),
        "add_with_line b 槽（X₁Y₂Z₁-X₂Y₁）不应为零"
    );
    assert!(!line.c.is_zero(), "add_with_line c 槽（-R）不应为零");
}
