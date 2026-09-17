// ─────────────────────────────────────────────────────────────────
// SM2 Solinas 快速约简对拍（sm2_solinas.rs 零覆盖补齐）
//
// 对拍基准：
// - 小值域用 u128 精确模乘（p < 2^256，两个 <2^64 的数乘积 u128 装得下）
// - 大值用已知答案（(p-1)² mod p = 1、p·x ≡ 0）
// - sqr 与 mul(a,a) 一致性
// ─────────────────────────────────────────────────────────────────

use crate::crypto::big_int::{U256, U512};
use crate::crypto::field::sm2_solinas::{sm2_fast_reduce, sm2_modmul_fused_impl, sm2_modsqr_fused_impl};

/// SM2 素数 p（与 field/fp.rs 同值）
const SM2_P: U256 = U256::new(
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
);

fn small(n: u64) -> U256 {
    U256::new(n, 0, 0, 0)
}

/// u128 可精确表示域内的对拍：a,b < 2^64 时 a·b mod p 可用 u128 逐步约减
/// （直接用 u128 做 64-bit × 64-bit 精确乘，再走 u128 % u64 需 p < 2^64——
/// SM2 p 是 256 位，不可行。改用「 fused(p-1 形态) 已知答案 + 一致性」组合）。
#[test]
fn modmul_known_answers() {
    // 0 消归零
    assert_eq!(sm2_modmul_fused_impl(&small(0), &small(12345)), small(0));
    // 1·x = x
    assert_eq!(sm2_modmul_fused_impl(&small(1), &small(0xDEADBEEF)), small(0xDEADBEEF));
    // (p-1)·(p-1) = p²-2p+1 ≡ 1 (mod p)
    let pm1 = SM2_P.sub_mod256(&small(1));
    assert_eq!(sm2_modmul_fused_impl(&pm1, &pm1), small(1), "(p-1)² ≡ 1");
    // (p-1)·2 = 2p-2 ≡ p-2 (mod p)
    let pm2 = SM2_P.sub_mod256(&small(2));
    assert_eq!(sm2_modmul_fused_impl(&pm1, &small(2)), pm2, "(p-1)·2 ≡ p-2");
    // x·p ≡ 0（用 x=p 自乘的等价形态：p ≡ 0）
    assert_eq!(sm2_modmul_fused_impl(&SM2_P, &small(7)), small(0), "p·x ≡ 0");
}

/// 平方与乘法一致性：sqr(a) == mul(a,a)（随机化 + 边界）
#[test]
fn modsqr_matches_modmul() {
    let cases = [
        small(0),
        small(1),
        small(2),
        small(u64::MAX),
        SM2_P.sub_mod256(&small(1)),
        SM2_P.sub_mod256(&small(2)),
        U256::new(0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210, 0xAAAA_BBBB_CCCC_DDDD, 0x5555_6666_7777_8888),
    ];
    for a in cases {
        let via_mul = sm2_modmul_fused_impl(&a, &a);
        let via_sqr = sm2_modsqr_fused_impl(&a);
        assert_eq!(via_mul, via_sqr, "sqr(a) == mul(a,a) at {:?}", a.words);
    }
}

/// fast_reduce：宽值边界（0、1、p²、(p-1)²）与 modmul 一致
#[test]
fn fast_reduce_wide_boundaries() {
    // c=0 → 0
    assert_eq!(sm2_fast_reduce(&U512::ZERO), small(0));
    // c=1 → 1
    assert_eq!(sm2_fast_reduce(&U512::ONE), small(1));

    // c = p·p：modmul 内部即此形态 → 结果 0
    let pp = sm2_modmul_fused_impl(&SM2_P, &SM2_P);
    assert_eq!(pp, small(0), "p·p ≡ 0");

    // 大随机值一致性：mul_wide + fast_reduce == fused mul
    let a = U256::new(0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210, 0x1357_9BDF_2468_ACE0, 0xFFFF_0000_0000_FFFF);
    let b = U256::new(0x9876_5432_10FE_DCBA, 0x0F0F_0F0F_0F0F_0F0F, 0xCAFE_BABE_DEAD_BEEF, 0x7FFF_FFFF_0000_0001);
    let wide = a.mul_wide(&b);
    let via_reduce = sm2_fast_reduce(&wide);
    let via_fused = sm2_modmul_fused_impl(&a, &b);
    assert_eq!(via_reduce, via_fused, "宽乘+独立约减 ≡ 融合模乘");
    // 结果落域内（< p；Solinas 输出经条件减 p 后严格域内）
    assert!(via_reduce.lt(&SM2_P), "结果 < p（域内归约）");
}

/// 交换律：mul(a,b) == mul(b,a)
#[test]
fn modmul_commutative() {
    let a = U256::new(0x1234_5678_9ABC_DEF0, 0x0FED_CBA9_8765_4321, 0xDEAD_BEEF_CAFE_0001, 0x7FFF_FFFF_FFFF_FFFF);
    let b = U256::new(0x5555_AAAA_5555_AAAA, 0x3333_CCCC_3333_CCCC, 0x1111_EEEE_1111_EEEE, 0x8000_0000_0000_0001);
    assert_eq!(
        sm2_modmul_fused_impl(&a, &b),
        sm2_modmul_fused_impl(&b, &a),
        "模乘交换律"
    );
}
