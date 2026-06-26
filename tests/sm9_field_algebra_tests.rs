//! SM9 域代数恒等式验证（Fp2 / Fp6 / Fp12）
//!
//! 这些测试固化域算术的核心代数性质，防止 Fp6::inv、Fp12::mul 等关键函数回归。
//!
//! 历史背景：2026-06-21 修复 Fp6::inv 漏 `·u` 因子的 bug（v³=u 规约缺失），
//! 该 bug 导致 Fp12::inv 错误，进而使 SM9 配对双线性失败。本文件中的测试
//! 直接验证底层代数恒等式，是配对正确性的「第一道防线」。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2, Fp6, Fp12, LineEval, montgomery};

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

fn fp(p: U256, v: u64) -> Fp {
    Fp::new(U256::new(v, 0, 0, 0), p)
}

fn fp2(p: U256, a: u64, b: u64) -> Fp2 {
    Fp2::new(fp(p, a), fp(p, b))
}

fn u256_words(w0: u64, w1: u64, w2: u64, w3: u64) -> U256 {
    U256::new(w0, w1, w2, w3)
}

fn fp6(p: U256, ax: u64, ay: u64, bx: u64, by: u64, cx: u64, cy: u64) -> Fp6 {
    Fp6 {
        a: fp2(p, ax, ay),
        b: fp2(p, bx, by),
        c: fp2(p, cx, cy),
    }
}

/// 构造非平凡 Fp12 元素（避免 0/1 等平凡情形）
fn sample_fp12(p: U256) -> Fp12 {
    Fp12 {
        a: fp6(p, 1, 2, 3, 4, 5, 6),
        b: fp6(p, 7, 8, 9, 10, 11, 12),
    }
}

// ═════════════════════════════════════════════════════════════════
// 快速宽乘回归测试（MULX/Barrett 基础）
// ═════════════════════════════════════════════════════════════════

#[test]
fn montgomery_mul_mod_fast_handles_modulus_minus_one_boundary() {
    // Arrange
    let p = curve().p;
    let minus_one = p.sub_mod256(&U256::ONE);

    // Act
    let fast = montgomery::mul_mod_fast(&minus_one, &minus_one, &p);

    // Assert
    assert_eq!(
        fast,
        U256::ONE,
        "mul_mod_fast 必须正确处理 (p-1)² mod p 的估商边界"
    );
}

#[test]
fn montgomery_mul_wide_fast_matches_reference() {
    let cases = [
        (u256_words(0, 0, 0, 0), u256_words(0, 0, 0, 0)),
        (u256_words(1, 0, 0, 0), u256_words(u64::MAX, 0, 0, 0)),
        (
            u256_words(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
            u256_words(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
        ),
        (
            u256_words(
                0x0123_4567_89AB_CDEF,
                0xFEDC_BA98_7654_3210,
                0x0F0F_F0F0_AAAA_5555,
                0xDEAD_BEEF_CAFE_BABE,
            ),
            u256_words(
                0x1111_2222_3333_4444,
                0x5555_6666_7777_8888,
                0x9999_AAAA_BBBB_CCCC,
                0xDDDD_EEEE_FFFF_0001,
            ),
        ),
    ];

    for (a, b) in cases {
        let fast = montgomery::mul_wide_fast(&a, &b);
        let reference = a.mul_wide(&b).words;
        assert_eq!(
            fast, reference,
            "mul_wide_fast 必须与 U256::mul_wide 完全一致"
        );
    }
}

fn montgomery_cases(p: U256) -> [U256; 10] {
    [
        U256::ZERO,
        U256::ONE,
        u256_words(2, 0, 0, 0),
        p.sub_mod256(&U256::ONE),
        p.sub_mod256(&u256_words(2, 0, 0, 0)),
        u256_words(
            0x0123_4567_89AB_CDEF,
            0xFEDC_BA98_7654_3210,
            0x0F0F_F0F0_AAAA_5555,
            0x1234_5678_9ABC_DEF0,
        ),
        u256_words(
            0x1111_2222_3333_4444,
            0x5555_6666_7777_8888,
            0x9999_AAAA_BBBB_CCCC,
            0x0DDD_EEEE_FFFF_0001,
        ),
        u256_words(
            0xDEAD_BEEF_CAFE_BABE,
            0x0123_4567_89AB_CDEF,
            0x2222_3333_4444_5555,
            0x0888_9999_AAAA_BBBB,
        ),
        u256_words(
            0xAAAA_AAAA_5555_5555,
            0x3333_3333_CCCC_CCCC,
            0x7777_7777_8888_8888,
            0x0111_1111_2222_2222,
        ),
        u256_words(
            0x1357_9BDF_2468_ACE0,
            0x0ACE_2468_1357_9BDF,
            0x55AA_55AA_AA55_AA55,
            0x0999_8888_7777_6666,
        ),
    ]
}

#[test]
fn montgomery_cios_roundtrip_and_mul_match_reference() {
    let p = curve().p;
    let cases = montgomery_cases(p);

    for x in cases {
        let mont = montgomery::to_montgomery(&x, &p);
        let back = montgomery::from_montgomery(&mont, &p);
        assert_eq!(back, x, "Montgomery roundtrip 必须保持原值");
    }

    for a in cases {
        for b in cases {
            let am = montgomery::to_montgomery(&a, &p);
            let bm = montgomery::to_montgomery(&b, &p);
            let product_m = montgomery::montgomery_mul_cios(&am, &bm, &p);
            let product = montgomery::from_montgomery(&product_m, &p);
            let reference = a.mul_mod(&b, &p);
            assert_eq!(product, reference, "Montgomery CIOS 乘法必须等于普通模乘");

            let product_exp_m = montgomery::montgomery_mul_cios_asm_experiment(&am, &bm, &p);
            assert_eq!(
                product_exp_m, product_m,
                "Montgomery 汇编实验入口必须与 Rust 展开版保持一致"
            );

            let sqr_m = montgomery::montgomery_sqr_cios(&am, &p);
            let sqr = montgomery::from_montgomery(&sqr_m, &p);
            let sqr_reference = a.sqr_mod(&p);
            assert_eq!(sqr, sqr_reference, "Montgomery CIOS 平方必须等于普通模平方");
        }
    }
}

#[test]
fn fp_mont_operations_match_fp_reference() {
    let p = curve().p;
    let cases = montgomery_cases(p);

    assert_eq!(montgomery::FpMont::zero(p).to_u256(), U256::ZERO);
    assert_eq!(montgomery::FpMont::one(p).to_u256(), U256::ONE);

    for a in cases {
        for b in cases {
            let am = montgomery::FpMont::new(a, p);
            let bm = montgomery::FpMont::new(b, p);
            let af = Fp::new(a, p);
            let bf = Fp::new(b, p);

            assert_eq!(
                am.add(&bm).to_u256(),
                af.add(&bf).v,
                "FpMont add 必须匹配 Fp"
            );
            assert_eq!(
                am.sub(&bm).to_u256(),
                af.sub(&bf).v,
                "FpMont sub 必须匹配 Fp"
            );
            assert_eq!(
                am.mul(&bm).to_u256(),
                a.mul_mod(&b, &p),
                "FpMont mul 必须匹配数学模乘"
            );
            assert_eq!(
                am.sqr().to_u256(),
                a.sqr_mod(&p),
                "FpMont sqr 必须匹配数学模平方"
            );
            assert_eq!(am.neg().to_u256(), af.neg().v, "FpMont neg 必须匹配 Fp");
        }
    }
}

#[test]
fn fp2_mont_operations_match_fp2_reference() {
    let p = curve().p;
    let cases = montgomery_cases(p);

    assert_eq!(
        montgomery::Fp2Mont::zero(p).to_u256_pair(),
        (U256::ZERO, U256::ZERO)
    );
    assert_eq!(
        montgomery::Fp2Mont::one(p).to_u256_pair(),
        (U256::ONE, U256::ZERO)
    );

    for i in 0..cases.len() {
        let a0 = cases[i];
        let a1 = cases[(i + 1) % cases.len()];
        let b0 = cases[(i + 2) % cases.len()];
        let b1 = cases[(i + 3) % cases.len()];

        let am = montgomery::Fp2Mont::new(a0, a1, p);
        let bm = montgomery::Fp2Mont::new(b0, b1, p);
        let af = Fp2::new(Fp::new(a0, p), Fp::new(a1, p));
        let bf = Fp2::new(Fp::new(b0, p), Fp::new(b1, p));

        let assert_fp2 = |got: (U256, U256), expected: Fp2, op: &str| {
            assert_eq!(
                got,
                (expected.a.v, expected.b.v),
                "Fp2Mont {op} 必须匹配 Fp2"
            );
        };

        assert_fp2(am.add(&bm).to_u256_pair(), af.add(&bf), "add");
        assert_fp2(am.sub(&bm).to_u256_pair(), af.sub(&bf), "sub");
        assert_fp2(am.neg().to_u256_pair(), af.neg(), "neg");
        assert_fp2(am.mul(&bm).to_u256_pair(), af.mul(&bf), "mul");
        assert_fp2(am.sqr().to_u256_pair(), af.sqr(), "sqr");
        assert_fp2(am.mul_by_i().to_u256_pair(), af.mul_by_i(), "mul_by_i");
        assert_fp2(am.conj().to_u256_pair(), af.conj(), "conj");
    }
}

fn fp2_from_pair(p: U256, x: (U256, U256)) -> Fp2 {
    Fp2::new(Fp::new(x.0, p), Fp::new(x.1, p))
}

fn fp6_from_triple(p: U256, x: ((U256, U256), (U256, U256), (U256, U256))) -> Fp6 {
    Fp6 {
        a: fp2_from_pair(p, x.0),
        b: fp2_from_pair(p, x.1),
        c: fp2_from_pair(p, x.2),
    }
}

fn fp6_to_triple(x: Fp6) -> ((U256, U256), (U256, U256), (U256, U256)) {
    ((x.a.a.v, x.a.b.v), (x.b.a.v, x.b.b.v), (x.c.a.v, x.c.b.v))
}

#[test]
fn fp6_mont_operations_match_fp6_reference() {
    let p = curve().p;
    let cases = montgomery_cases(p);

    assert_eq!(
        montgomery::Fp6Mont::zero(p).to_u256_triple(),
        (
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO)
        )
    );
    assert_eq!(
        montgomery::Fp6Mont::one(p).to_u256_triple(),
        (
            (U256::ONE, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO)
        )
    );

    for i in 0..cases.len() {
        let a = (
            (cases[i], cases[(i + 1) % cases.len()]),
            (cases[(i + 2) % cases.len()], cases[(i + 3) % cases.len()]),
            (cases[(i + 4) % cases.len()], cases[(i + 5) % cases.len()]),
        );
        let b = (
            (cases[(i + 1) % cases.len()], cases[(i + 3) % cases.len()]),
            (cases[(i + 5) % cases.len()], cases[(i + 2) % cases.len()]),
            (cases[(i + 4) % cases.len()], cases[i]),
        );

        let am = montgomery::Fp6Mont::new(a.0, a.1, a.2, p);
        let bm = montgomery::Fp6Mont::new(b.0, b.1, b.2, p);
        let af = fp6_from_triple(p, a);
        let bf = fp6_from_triple(p, b);

        let assert_fp6 =
            |got: ((U256, U256), (U256, U256), (U256, U256)), expected: Fp6, op: &str| {
                assert_eq!(got, fp6_to_triple(expected), "Fp6Mont {op} 必须匹配 Fp6");
            };

        assert_fp6(am.add(&bm).to_u256_triple(), af.add(&bf), "add");
        assert_fp6(am.sub(&bm).to_u256_triple(), af.sub(&bf), "sub");
        assert_fp6(am.neg().to_u256_triple(), af.neg(), "neg");
        assert_fp6(am.mul(&bm).to_u256_triple(), af.mul(&bf), "mul");
        assert_fp6(am.sqr().to_u256_triple(), af.sqr(), "sqr");
        assert_fp6(am.inv().to_u256_triple(), af.inv(), "inv");

        let af_v = Fp6 {
            a: af.c.mul_by_i(),
            b: af.a,
            c: af.b,
        };
        assert_fp6(am.mul_by_v().to_u256_triple(), af_v, "mul_by_v");
    }
}

type Fp6Triple = ((U256, U256), (U256, U256), (U256, U256));

fn fp12_from_pair(p: U256, x: (Fp6Triple, Fp6Triple)) -> Fp12 {
    Fp12 {
        a: fp6_from_triple(p, x.0),
        b: fp6_from_triple(p, x.1),
    }
}

fn fp12_to_pair(x: Fp12) -> (Fp6Triple, Fp6Triple) {
    (fp6_to_triple(x.a), fp6_to_triple(x.b))
}

#[test]
fn montgomery_phase3c_micro_benchmark() {
    let p = curve().p;
    let a = u256_words(
        0x0123_4567_89AB_CDEF,
        0xFEDC_BA98_7654_3210,
        0x0F0F_F0F0_AAAA_5555,
        0x1234_5678_9ABC_DEF0,
    );
    let b = u256_words(
        0x1111_2222_3333_4444,
        0x5555_6666_7777_8888,
        0x9999_AAAA_BBBB_CCCC,
        0x0DDD_EEEE_FFFF_0001,
    );
    let loops = 10_000u32;

    let t0 = std::time::Instant::now();
    let mut acc = a;
    for _ in 0..loops {
        acc = montgomery::mul_mod_fast(&acc, &b, &p);
    }
    let barrett = t0.elapsed();

    let am = montgomery::to_montgomery(&a, &p);
    let bm = montgomery::to_montgomery(&b, &p);
    let t0 = std::time::Instant::now();
    let mut acc_m = am;
    for _ in 0..loops {
        #[cfg(feature = "manual-bench")]
        {
            acc_m = montgomery::montgomery_mul_cios_rust_baseline(&acc_m, &bm, &p);
        }
        #[cfg(not(feature = "manual-bench"))]
        {
            acc_m = montgomery::montgomery_mul_cios(&acc_m, &bm, &p);
        }
    }
    let mont = t0.elapsed();

    let t0 = std::time::Instant::now();
    let mut acc_roundtrip = a;
    for _ in 0..loops {
        let lhs = montgomery::to_montgomery(&acc_roundtrip, &p);
        let rhs = montgomery::to_montgomery(&b, &p);
        #[cfg(feature = "manual-bench")]
        let product = montgomery::montgomery_mul_cios_rust_baseline(&lhs, &rhs, &p);
        #[cfg(not(feature = "manual-bench"))]
        let product = montgomery::montgomery_mul_cios(&lhs, &rhs, &p);
        acc_roundtrip = montgomery::from_montgomery(&product, &p);
    }
    let mont_roundtrip = t0.elapsed();

    // Phase 3D：显式对比 Rust CIOS baseline 和 MSVC BMI2 experiment。
    // `montgomery_mul_cios()` 在 manual-bench/MSVC 下会走 experiment，不能作为 baseline。
    let t0 = std::time::Instant::now();
    let mut acc_asm = am;
    for _ in 0..loops {
        acc_asm = montgomery::montgomery_mul_cios_asm_experiment(&acc_asm, &bm, &p);
    }
    let asm = t0.elapsed();
    assert_eq!(acc_m, acc_asm, "asm 实验路径必须与 Rust baseline 一致");

    // 分段版：只汇编化 4-limb 乘加链原语，用于定位 fused asm 慢的根因
    // （寄存器压力 vs 乘加链无收益）。
    #[cfg(feature = "manual-bench")]
    {
        let t0 = std::time::Instant::now();
        let mut acc_blocked = am;
        for _ in 0..loops {
            acc_blocked = montgomery::montgomery_mul_cios_blocked_experiment(&acc_blocked, &bm, &p);
        }
        let blocked = t0.elapsed();
        assert_eq!(
            acc_m, acc_blocked,
            "分段版（乘加链 asm + Rust glue）必须与 Rust baseline 一致"
        );
        eprintln!(
            "Phase3D blocked: x{} = {:.3}ms (fused asm {:.3}ms, Rust baseline {:.3}ms)",
            loops,
            blocked.as_secs_f64() * 1000.0,
            asm.as_secs_f64() * 1000.0,
            mont.as_secs_f64() * 1000.0,
        );
    }

    assert_ne!(acc, U256::ZERO);
    assert_eq!(
        acc_roundtrip, acc,
        "普通域 roundtrip Montgomery 乘法必须匹配 mul_mod_fast"
    );
    assert_ne!(montgomery::from_montgomery(&acc_m, &p), U256::ZERO);
    eprintln!(
        "Phase3D micro: mul_mod_fast x{} = {:.3}ms, Montgomery-domain x{} = {:.3}ms, Montgomery roundtrip x{} = {:.3}ms, asm experiment x{} = {:.3}ms",
        loops,
        barrett.as_secs_f64() * 1000.0,
        loops,
        mont.as_secs_f64() * 1000.0,
        loops,
        mont_roundtrip.as_secs_f64() * 1000.0,
        loops,
        asm.as_secs_f64() * 1000.0
    );
}

#[test]
fn fp12_mont_operations_match_fp12_reference() {
    let p = curve().p;
    let cases = montgomery_cases(p);

    let zero = (
        (U256::ZERO, U256::ZERO),
        (U256::ZERO, U256::ZERO),
        (U256::ZERO, U256::ZERO),
    );
    let one = (
        (U256::ONE, U256::ZERO),
        (U256::ZERO, U256::ZERO),
        (U256::ZERO, U256::ZERO),
    );
    assert_eq!(montgomery::Fp12Mont::zero(p).to_u256_pair(), (zero, zero));
    assert_eq!(montgomery::Fp12Mont::one(p).to_u256_pair(), (one, zero));

    for i in 0..cases.len() {
        let a = (
            (
                (cases[i], cases[(i + 1) % cases.len()]),
                (cases[(i + 2) % cases.len()], cases[(i + 3) % cases.len()]),
                (cases[(i + 4) % cases.len()], cases[(i + 5) % cases.len()]),
            ),
            (
                (cases[(i + 1) % cases.len()], cases[(i + 2) % cases.len()]),
                (cases[(i + 3) % cases.len()], cases[(i + 4) % cases.len()]),
                (cases[(i + 5) % cases.len()], cases[i]),
            ),
        );
        let b = (
            (
                (cases[(i + 2) % cases.len()], cases[(i + 4) % cases.len()]),
                (cases[i], cases[(i + 5) % cases.len()]),
                (cases[(i + 1) % cases.len()], cases[(i + 3) % cases.len()]),
            ),
            (
                (cases[(i + 5) % cases.len()], cases[(i + 1) % cases.len()]),
                (cases[(i + 4) % cases.len()], cases[(i + 2) % cases.len()]),
                (cases[(i + 3) % cases.len()], cases[i]),
            ),
        );

        let am = montgomery::Fp12Mont::new(a.0, a.1, p);
        let bm = montgomery::Fp12Mont::new(b.0, b.1, p);
        let af = fp12_from_pair(p, a);
        let bf = fp12_from_pair(p, b);

        let assert_fp12 = |got: (Fp6Triple, Fp6Triple), expected: Fp12, op: &str| {
            assert_eq!(got, fp12_to_pair(expected), "Fp12Mont {op} 必须匹配 Fp12");
        };

        let ac_m = am.a.mul(&bm.a);
        let bd_m = am.b.mul(&bm.b);
        let t_m = am.a.add(&am.b);
        let t2_m = bm.a.add(&bm.b);
        let ad_bc_m = t_m.mul(&t2_m).sub(&ac_m).sub(&bd_m);

        let ac_f = af.a.mul(&bf.a);
        let bd_f = af.b.mul(&bf.b);
        let t_f = af.a.add(&af.b);
        let t2_f = bf.a.add(&bf.b);
        let ad_bc_f = t_f.mul(&t2_f).sub(&ac_f).sub(&bd_f);
        assert_eq!(
            ac_m.to_u256_triple(),
            fp6_to_triple(ac_f),
            "Fp12Mont mul/ac 中间态必须匹配"
        );
        assert_eq!(
            bd_m.to_u256_triple(),
            fp6_to_triple(bd_f),
            "Fp12Mont mul/bd 中间态必须匹配"
        );
        assert_eq!(
            bd_m.mul_by_v().to_u256_triple(),
            fp6_to_triple(Fp6 {
                a: bd_f.c.mul_by_i(),
                b: bd_f.a,
                c: bd_f.b
            }),
            "Fp12Mont mul/bd·v 中间态必须匹配"
        );
        assert_eq!(
            ad_bc_m.to_u256_triple(),
            fp6_to_triple(ad_bc_f),
            "Fp12Mont mul/ad+bc 中间态必须匹配"
        );

        assert_fp12(am.add(&bm).to_u256_pair(), af.add(&bf), "add");
        assert_fp12(am.sub(&bm).to_u256_pair(), af.sub(&bf), "sub");
        assert_fp12(am.mul(&bm).to_u256_pair(), af.mul(&bf), "mul");
        assert_fp12(am.sqr().to_u256_pair(), af.sqr(), "sqr");
        assert_fp12(am.conj().to_u256_pair(), af.conj(), "conj");
        assert_fp12(am.inv().to_u256_pair(), af.inv(), "inv");
    }
}

// ═════════════════════════════════════════════════════════════════
// Fp6::inv 回归测试（核心 bug 防御）
// ═════════════════════════════════════════════════════════════════

/// Fp6 · Fp6^(-1) 必须等于单位元 1
///
/// Reason: 这是 Fp6::inv 的根本正确性验证。
/// 2026-06-21 曾发生 bug——Fp6::inv 计算范数 N(x) 时漏了 v³=u 规约的 ·u 因子，
/// 导致 inv 结果错误。此测试直接捕获该 bug。
#[test]
fn fp6_mul_inverse_is_one() {
    let p = curve().p;
    let x = fp6(p, 1, 2, 3, 4, 5, 6);

    let x_inv = x.inv();
    let prod = x.mul(&x_inv);
    let one = Fp6::one(p);

    assert_eq!(prod, one, "Fp6: x · x^(-1) 必须等于 1（逆元正确性）");
}

/// Fp6 · Fp6^(-1) 必须等于 1（第二组非平凡数据，扩大覆盖）
#[test]
fn fp6_mul_inverse_is_one_nontrivial() {
    let p = curve().p;
    let x = fp6(p, 0x1234, 0x5678, 0x9ABC, 0xDEF0, 0x1357, 0x2468);

    let x_inv = x.inv();
    let prod = x.mul(&x_inv);
    let one = Fp6::one(p);

    assert_eq!(prod, one, "Fp6: 非平凡数据的逆元也必须满足 x · x^(-1) == 1");
}

// ═════════════════════════════════════════════════════════════════
// Fp12 代数恒等式
// ═════════════════════════════════════════════════════════════════

/// Fp12::sqr 必须等于 Fp12::mul(x, x)
///
/// Reason: sqr 是 hot path（Miller loop 每步都调用），如有 bug 会放大影响。
/// 此测试确保 sqr 实现与 mul 一致。
#[test]
fn fp12_square_equals_self_mul() {
    let p = curve().p;
    let x = sample_fp12(p);

    let sq = x.sqr();
    let mul = x.mul(&x);

    assert_eq!(sq, mul, "Fp12: sqr(x) 必须等于 mul(x, x)");
}

/// Fp12::mul_by_line 必须等价于完整 Fp12 乘法
///
/// Reason: Miller loop 热路径使用稀疏线乘优化；此测试固定其槽位语义，
/// 防止后续优化破坏 LineEval 的 a.a / b.b / b.c 三槽映射。
#[test]
fn fp12_sparse_line_mul_matches_full_mul() {
    // Arrange
    let p = curve().p;
    let x = sample_fp12(p);
    let line = LineEval {
        a: fp2(p, 13, 14),
        b: fp2(p, 15, 16),
        c: fp2(p, 17, 18),
    };
    let full_line = Fp12 {
        a: Fp6 {
            a: line.a,
            b: Fp2::zero(p),
            c: Fp2::zero(p),
        },
        b: Fp6 {
            a: Fp2::zero(p),
            b: line.b,
            c: line.c,
        },
    };

    // Act
    let sparse = x.mul_by_line(&line);
    let full = x.mul(&full_line);

    // Assert
    assert_eq!(sparse, full, "Fp12: 稀疏线乘必须等价于完整槽位乘法");
}

/// Fp12 必须满足 (a+b)² = a² + 2ab + b²
///
/// Reason: 这是环的分配律验证。Fp12 加法和乘法的相容性。
#[test]
fn fp12_square_of_sum_decomposes() {
    let p = curve().p;
    let a = sample_fp12(p);
    let b = sample_fp12(p).frobenius();

    let lhs = a.add(&b).sqr();
    let two_ab = a.mul(&b).add(&a.mul(&b));
    let rhs = a.sqr().add(&two_ab).add(&b.sqr());

    assert_eq!(lhs, rhs, "Fp12: (a+b)² 必须等于 a² + 2ab + b²");
}

/// Fp12 · Fp12^(-1) 必须等于 1
///
/// Reason: 这是 Fp12::inv 的根本正确性。依赖 Fp6::inv 和 Fp6::mul 都正确。
#[test]
fn fp12_mul_inverse_is_one() {
    let p = curve().p;
    let x = sample_fp12(p);

    let x_inv = x.inv();
    let prod = x.mul(&x_inv);
    let one = Fp12::one(p);

    assert_eq!(prod, one, "Fp12: x · x^(-1) 必须等于 1");
}

/// Fp12 Frobenius 应用 12 次必须回到原点（伽罗瓦群阶 = 12）
///
/// Reason: Fp12/Fp 是 12 次伽罗瓦扩张，Frobenius 是生成元，阶为 12。
/// 此测试验证 Frobenius 实现的整体正确性（mul/sqr/pow 链路一致）。
#[test]
fn fp12_frobenius_galois_order_is_twelve() {
    let p = curve().p;
    let x = sample_fp12(p);

    let mut acc = x;
    for _ in 0..12 {
        acc = acc.frobenius();
    }

    assert_eq!(
        acc, x,
        "Fp12: Frobenius 应用 12 次必须回到原点（伽罗瓦群阶=12）"
    );
}

/// Fp12 共轭（conj）必须等于 Fp12 的 6 次 Frobenius
///
/// Reason: Fp6 是 Fp12 的 p^6 固定子域，故 x^{p^6} 把 Fp6 系数固定，
/// 把 w 翻为 -w，即共轭。conj 是 final_exp_easy 的核心运算。
#[test]
fn fp12_conjugate_equals_sixth_frobenius() {
    let p = curve().p;
    let x = sample_fp12(p);

    let conj = x.conj();
    let mut frob6 = x;
    for _ in 0..6 {
        frob6 = frob6.frobenius();
    }

    assert_eq!(
        conj, frob6,
        "Fp12: conj(x) must equal pow(x, p^6) = 6x Frobenius"
    );
}
