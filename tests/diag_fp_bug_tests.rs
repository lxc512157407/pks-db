//! Fp 算术诊断测试：隔离 SM2 is_on_curve(G) 失败的根因
//!
//! 对比 sm2_modmul_fused / sm2_modsqr_fused（Solinas 快速路径）
//! 与通用 mul_mod / sqr_mod（标量路径）的结果一致性。

use pks_db::crypto::big_int::U256;

/// SM2 素数 p
fn sm2_p() -> U256 {
    U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ])
    .expect("p")
}

/// SM2 生成元 x 坐标
fn sm2_gx() -> U256 {
    U256::from_bytes_be(&[
        0x32, 0xC4, 0xAE, 0x2C, 0x1F, 0x19, 0x81, 0x19,
        0x5F, 0x99, 0x04, 0x46, 0x6A, 0x39, 0xC9, 0x94,
        0x8F, 0xE3, 0x0B, 0xBF, 0xF2, 0x66, 0x0B, 0xE1,
        0x71, 0x5A, 0x45, 0x89, 0x33, 0x4C, 0x74, 0xC7,
    ])
    .expect("gx")
}

/// SM2 生成元 y 坐标
fn sm2_gy() -> U256 {
    U256::from_bytes_be(&[
        0xBC, 0x37, 0x36, 0xA2, 0xF4, 0xF6, 0x77, 0x9C,
        0x59, 0xBD, 0xCE, 0xE3, 0x6B, 0x69, 0x21, 0x53,
        0xD0, 0xA9, 0x87, 0x7C, 0xC6, 0x2A, 0x47, 0x40,
        0x02, 0xDF, 0x32, 0xE5, 0x21, 0x39, 0xF0, 0xA0,
    ])
    .expect("gy")
}

/// SM2 参数 a = p - 3
fn sm2_a() -> U256 {
    let p = sm2_p();
    // a = p - 3
    p.sub_mod256(&U256::from_bytes_be(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3]).unwrap())
}

/// SM2 参数 b
fn sm2_b() -> U256 {
    U256::from_bytes_be(&[
        0x28, 0xE9, 0xFA, 0x9E, 0x9D, 0x9F, 0x5E, 0x34,
        0x4D, 0x5A, 0x9E, 0x4B, 0xCF, 0x65, 0x09, 0xA7,
        0xF3, 0x97, 0x89, 0xF5, 0x15, 0xAB, 0x8F, 0x92,
        0xDD, 0xBC, 0xBD, 0x41, 0x4D, 0x94, 0x0E, 0x93,
    ])
    .expect("b")
}

/// 测试 1：标量 mul_mod 与 Solinas modmul 一致性（小值）
#[test]
fn diag_mul_mod_consistency_small() {
    let p = sm2_p();
    let a = U256::new(42, 0, 0, 0);
    let b = U256::new(17, 0, 0, 0);

    let generic = a.mul_mod(&b, &p);
    let solinas = pks_db::crypto::field::sm2_modmul_scalar_bench(&a, &b);

    assert_eq!(
        generic, solinas,
        "小值模乘不一致: generic={:?} solinas={:?}",
        generic, solinas
    );
}

/// 测试 2：标量 mul_mod 与 Solinas modmul 一致性（Gx * Gy）
#[test]
fn diag_mul_mod_consistency_gx_gy() {
    let p = sm2_p();
    let gx = sm2_gx();
    let gy = sm2_gy();

    let generic = gx.mul_mod(&gy, &p);
    let solinas = pks_db::crypto::field::sm2_modmul_scalar_bench(&gx, &gy);

    assert_eq!(
        generic, solinas,
        "Gx*Gy 模乘不一致: generic={:?} solinas={:?}",
        generic, solinas
    );
}

/// 测试 3：Gx^2 — 标量 sqr_mod vs Solinas modsqr
#[test]
fn diag_sqr_mod_consistency_gx() {
    let p = sm2_p();
    let gx = sm2_gx();

    let generic = gx.sqr_mod(&p);
    // Solinas 平方通过 field 模块的公开入口测试
    let solinas = pks_db::crypto::field::sm2_modsqr_fused(&gx);

    assert_eq!(
        generic, solinas,
        "Gx^2 平方不一致: generic={:?} solinas={:?}",
        generic, solinas
    );
}

/// 测试 4：Gy^2 — 标量 sqr_mod vs Solinas modsqr
#[test]
fn diag_sqr_mod_consistency_gy() {
    let p = sm2_p();
    let gy = sm2_gy();

    let generic = gy.sqr_mod(&p);
    let solinas = pks_db::crypto::field::sm2_modsqr_fused(&gy);

    assert_eq!(
        generic, solinas,
        "Gy^2 平方不一致: generic={:?} solinas={:?}",
        generic, solinas
    );
}

/// 测试 5：完整 is_on_curve 分解 — 用标量路径验证 G 确实在曲线上
#[test]
fn diag_on_curve_generic_path() {
    let p = sm2_p();
    let a = sm2_a();
    let b = sm2_b();
    let gx = sm2_gx();
    let gy = sm2_gy();

    // y² mod p
    let lhs = gy.sqr_mod(&p);

    // x³ mod p
    let x2 = gx.sqr_mod(&p);
    let x3 = x2.mul_mod(&gx, &p);
    // ax mod p
    let ax = a.mul_mod(&gx, &p);
    // x³ + ax mod p
    let x3_ax = x3.add_mod(&ax, &p);
    // x³ + ax + b mod p
    let rhs = x3_ax.add_mod(&b, &p);

    assert_eq!(
        lhs, rhs,
        "标量路径: G 不在曲线上! lhs(y²)={:?} rhs(x³+ax+b)={:?}",
        lhs, rhs
    );
}

/// 测试 6：完整 is_on_curve — 用 Solinas 路径验证
#[test]
fn diag_on_curve_solinas_path() {
    let gx = sm2_gx();
    let gy = sm2_gy();

    // Solinas 平方路径
    let lhs = pks_db::crypto::field::sm2_modsqr_fused(&gy);

    // x² (Solinas)
    let x2 = pks_db::crypto::field::sm2_modsqr_fused(&gx);
    // x³ = x² * x (Solinas 乘法)
    let x3 = pks_db::crypto::field::sm2_modmul_fused(&x2, &gx);

    // 用标量 add_mod 拼接（验证 Solinas mul/sqr 是否是 bug 源头）
    let p = sm2_p();
    let a = sm2_a();
    let b = sm2_b();
    let ax = a.mul_mod(&gx, &p);
    let x3_ax = x3.add_mod(&ax, &p);
    let rhs = x3_ax.add_mod(&b, &p);

    assert_eq!(
        lhs, rhs,
        "Solinas 路径: G 不在曲线上! lhs(y²)={:?} rhs(x³+ax+b)={:?}",
        lhs, rhs
    );
}

/// 测试 7：Gx^3 — 标量 vs Solinas（三次乘法一致性）
#[test]
fn diag_cube_consistency_gx() {
    let p = sm2_p();
    let gx = sm2_gx();

    // 标量路径
    let x2_gen = gx.sqr_mod(&p);
    let x3_gen = x2_gen.mul_mod(&gx, &p);

    // Solinas 路径
    let x2_sol = pks_db::crypto::field::sm2_modsqr_fused(&gx);
    let x3_sol = pks_db::crypto::field::sm2_modmul_fused(&x2_sol, &gx);

    assert_eq!(x2_gen, x2_sol, "Gx² 不一致");
    assert_eq!(x3_gen, x3_sol, "Gx³ 不一致: generic={:?} solinas={:?}", x3_gen, x3_sol);
}

/// 测试 8：a 参数验证 — 确认 a = p - 3
#[test]
fn diag_sm2_a_param() {
    let p = sm2_p();
    // SM2 标准定义 a = FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFC
    let a_expected = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFC,
    ])
    .expect("a");

    let a_computed = sm2_a();
    assert_eq!(a_expected, a_computed, "a 参数应为 p-3");
}
