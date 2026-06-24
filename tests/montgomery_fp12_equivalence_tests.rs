//! Montgomery 域 Fp12 与普通域 Fp12 等价性验证
//!
//! 验证策略：用相同输入 U256 构造普通域 Fp12 和 Montgomery 域 Fp12Mont，
//! 跑相同运算后比较结果。正确性标准：Montgomery to_u256 输出 == 普通域直接值。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::montgomery::{Fp12Mont, Fp2Mont, LineEvalMont};
use pks_db::crypto::field::{Fp, Fp12, Fp2, Fp6, LineEval};
use pks_db::crypto::sm9::{g2_generator, sm9_pairing};

// SM9 素域 p（与 src/crypto/field/fp.rs SM9_P 一致）
const SM9_P: U256 = U256::new(
    0xE56F9B27E351457D,
    0x21F2934B1A7AEEDB,
    0xD603AB4FF58EC745,
    0xB640000002A3A6F1,
);

// ── 构造辅助 ──────────────────────────────────────────────────────────

/// 构造普通域 Fp12：12 个 U256 → a(6) + b(6)
fn make_fp12(vals: [u64; 12]) -> Fp12 {
    let u = |lo: u64| U256::new(lo, 0, 0, 0);
    Fp12 {
        a: Fp6 {
            a: Fp2 {
                a: Fp::new(u(vals[0]), SM9_P),
                b: Fp::new(u(vals[1]), SM9_P),
            },
            b: Fp2 {
                a: Fp::new(u(vals[2]), SM9_P),
                b: Fp::new(u(vals[3]), SM9_P),
            },
            c: Fp2 {
                a: Fp::new(u(vals[4]), SM9_P),
                b: Fp::new(u(vals[5]), SM9_P),
            },
        },
        b: Fp6 {
            a: Fp2 {
                a: Fp::new(u(vals[6]), SM9_P),
                b: Fp::new(u(vals[7]), SM9_P),
            },
            b: Fp2 {
                a: Fp::new(u(vals[8]), SM9_P),
                b: Fp::new(u(vals[9]), SM9_P),
            },
            c: Fp2 {
                a: Fp::new(u(vals[10]), SM9_P),
                b: Fp::new(u(vals[11]), SM9_P),
            },
        },
    }
}

/// 构造 Montgomery 域 Fp12Mont：与 make_fp12 相同的输入值
fn make_fp12_mont(vals: [u64; 12]) -> Fp12Mont {
    Fp12Mont::new(
        (
            (U256::new(vals[0], 0, 0, 0), U256::new(vals[1], 0, 0, 0)),
            (U256::new(vals[2], 0, 0, 0), U256::new(vals[3], 0, 0, 0)),
            (U256::new(vals[4], 0, 0, 0), U256::new(vals[5], 0, 0, 0)),
        ),
        (
            (U256::new(vals[6], 0, 0, 0), U256::new(vals[7], 0, 0, 0)),
            (U256::new(vals[8], 0, 0, 0), U256::new(vals[9], 0, 0, 0)),
            (U256::new(vals[10], 0, 0, 0), U256::new(vals[11], 0, 0, 0)),
        ),
        SM9_P,
    )
}

/// 构造普通域 LineEval
fn make_line(vals: [u64; 3]) -> LineEval {
    let u = |lo: u64| U256::new(lo, 0, 0, 0);
    LineEval {
        a: Fp2 {
            a: Fp::new(u(vals[0]), SM9_P),
            b: Fp::zero(SM9_P),
        },
        b: Fp2 {
            a: Fp::new(u(vals[1]), SM9_P),
            b: Fp::zero(SM9_P),
        },
        c: Fp2 {
            a: Fp::new(u(vals[2]), SM9_P),
            b: Fp::zero(SM9_P),
        },
    }
}

/// 构造 Montgomery 域 LineEvalMont（与 make_line 相同输入）
fn make_line_mont(vals: [u64; 3]) -> LineEvalMont {
    LineEvalMont {
        a: Fp2Mont::new(U256::new(vals[0], 0, 0, 0), U256::ZERO, SM9_P),
        b: Fp2Mont::new(U256::new(vals[1], 0, 0, 0), U256::ZERO, SM9_P),
        c: Fp2Mont::new(U256::new(vals[2], 0, 0, 0), U256::ZERO, SM9_P),
    }
}

fn fp12_to_mont(x: &Fp12) -> Fp12Mont {
    Fp12Mont::new(
        (
            (x.a.a.a.v, x.a.a.b.v),
            (x.a.b.a.v, x.a.b.b.v),
            (x.a.c.a.v, x.a.c.b.v),
        ),
        (
            (x.b.a.a.v, x.b.a.b.v),
            (x.b.b.a.v, x.b.b.b.v),
            (x.b.c.a.v, x.b.c.b.v),
        ),
        x.a.a.a.p,
    )
}

/// 提取普通域 Fp12 的 12 个 U256 分量
fn fp12_to_u256s(x: &Fp12) -> [U256; 12] {
    [
        x.a.a.a.v, x.a.a.b.v, x.a.b.a.v, x.a.b.b.v, x.a.c.a.v, x.a.c.b.v, x.b.a.a.v, x.b.a.b.v,
        x.b.b.a.v, x.b.b.b.v, x.b.c.a.v, x.b.c.b.v,
    ]
}

/// 提取 Montgomery 域 Fp12Mont 的 12 个 U256 分量（经 to_u256 退出 Mont 域）
fn fp12_mont_to_u256s(x: &Fp12Mont) -> [U256; 12] {
    let (a, b) = x.to_u256_pair();
    [
        a.0 .0, a.0 .1, a.1 .0, a.1 .1, a.2 .0, a.2 .1, b.0 .0, b.0 .1, b.1 .0, b.1 .1, b.2 .0,
        b.2 .1,
    ]
}

/// 断言普通域与 Montgomery 域结果一致
fn assert_fp12_eq(label: &str, plain: &Fp12, mont: &Fp12Mont) {
    let p = fp12_to_u256s(plain);
    let m = fp12_mont_to_u256s(mont);
    for i in 0..12 {
        assert_eq!(
            p[i], m[i],
            "{}: 第 {} 个分量不一致\n  plain={:?}\n  mont ={:?}",
            label, i, p[i], m[i]
        );
    }
}

// ── 等价性测试 ────────────────────────────────────────────────────────

const INPUT_A: [u64; 12] = [3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41];
const INPUT_B: [u64; 12] = [2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24];

/// Fp12 乘法：Montgomery 域 vs 普通域结果一致
#[test]
fn fp12_mul_equivalence() {
    // Arrange
    let a_plain = make_fp12(INPUT_A);
    let b_plain = make_fp12(INPUT_B);
    let a_mont = make_fp12_mont(INPUT_A);
    let b_mont = make_fp12_mont(INPUT_B);

    // Act
    let result_plain = a_plain.mul(&b_plain);
    let result_mont = a_mont.mul(&b_mont);

    // Assert
    assert_fp12_eq("mul", &result_plain, &result_mont);
}

/// Fp12 平方：Montgomery 域 vs 普通域结果一致
#[test]
fn fp12_sqr_equivalence() {
    let a_plain = make_fp12(INPUT_A);
    let a_mont = make_fp12_mont(INPUT_A);

    let result_plain = a_plain.sqr();
    let result_mont = a_mont.sqr();

    assert_fp12_eq("sqr", &result_plain, &result_mont);
}

/// Fp12 逆元：Montgomery 域 vs 普通域结果一致
#[test]
fn fp12_inv_equivalence() {
    let a_plain = make_fp12(INPUT_A);
    let a_mont = make_fp12_mont(INPUT_A);

    let result_plain = a_plain.inv();
    let result_mont = a_mont.inv();

    assert_fp12_eq("inv", &result_plain, &result_mont);
}

/// Fp12 幂运算（小指数）：Montgomery 域 vs 普通域结果一致
#[test]
fn fp12_pow_equivalence() {
    let a_plain = make_fp12(INPUT_A);
    let a_mont = make_fp12_mont(INPUT_A);
    let exp = U256::new(7, 0, 0, 0);

    let result_plain = a_plain.pow(&exp);
    let result_mont = a_mont.pow(&exp);

    assert_fp12_eq("pow", &result_plain, &result_mont);
}

/// Fp12 Frobenius：Montgomery 域 vs 普通域结果一致
#[test]
fn fp12_frobenius_equivalence() {
    let a_plain = make_fp12(INPUT_A);
    let a_mont = make_fp12_mont(INPUT_A);

    let result_plain = a_plain.frobenius();
    let result_mont = a_mont.frobenius();

    assert_fp12_eq("frobenius", &result_plain, &result_mont);
}

/// Fp12 mul_by_line（Miller loop 核心）：Montgomery 域 vs 普通域结果一致
#[test]
fn fp12_mul_by_line_equivalence() {
    let a_plain = make_fp12(INPUT_A);
    let a_mont = make_fp12_mont(INPUT_A);
    let line_plain = make_line([9, 15, 21]);
    let line_mont = make_line_mont([9, 15, 21]);

    let result_plain = a_plain.mul_by_line(&line_plain);
    let result_mont = a_mont.mul_by_line(&line_mont);

    assert_fp12_eq("mul_by_line", &result_plain, &result_mont);
}

/// Cyclotomic square 只对 GT/cyclotomic 元素等价于普通 square。
/// 这里用完整配对结果作为 GT 元素，避免拿普通随机 Fp12 元素误测。
#[test]
fn fp12_cyclotomic_sqr_matches_sqr_on_gt_element() {
    let curve = Sm9Curve::params();
    let p1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let p2 = g2_generator(&curve);
    let gt = sm9_pairing(&p1, &p2, &curve);
    let gt_mont = fp12_to_mont(&gt);

    let normal = gt_mont.sqr();
    let cyclo = gt_mont.cyclotomic_sqr();

    assert_eq!(
        fp12_mont_to_u256s(&normal),
        fp12_mont_to_u256s(&cyclo),
        "cyclotomic_sqr must match ordinary sqr on GT elements"
    );
}
