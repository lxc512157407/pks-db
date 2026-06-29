//! SM2 Solinas 快速模约简 + 融合模乘覆盖测试
//!
//! 测试 src/crypto/field/sm2_solinas.rs 的两个公开函数：
//! - sm2_fast_reduce：512-bit → 256-bit Solinas 约简
//! - sm2_modmul_fused：256×256→256 融合模乘（schoolbook + Solinas 单函数内联）
//!
//! 交叉验证基准：sm2_modmul_fused(a,b) ≡ sm2_fast_reduce(a.mul_wide(b))，
//! 二者数学等价（融合版只是把两步合并内联），任何不一致即 bug。
//!
//! 原内联测试因测 public API + 占比超 30%（铁律 16）迁出至此。

use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::field::{sm2_fast_reduce, sm2_modmul_fused};

/// SM2 素数 p（小端 64-bit 字）
const SM2_P: U256 = U256::new(
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
);

/// p-1（用于边界 KAT：(p-1)^2 mod p = 1）
const SM2_P_MINUS_1: U256 = U256::new(
    0xFFFFFFFFFFFFFFFE,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
);

// ═══════════════════════════════════════════════════════════════════════
//  辅助：两个独立的验证基准（mod_reduce 适用于商<2^256；div_rem 全域可靠）
// ═══════════════════════════════════════════════════════════════════════

/// 用 mod_reduce 验证 sm2_fast_reduce（商 < 2^256 时可靠）
fn assert_fast_reduce_matches_mod_reduce(lo: u64, hi_words: [u64; 4]) {
    let c = U512 {
        words: [
            lo,
            0,
            0,
            0,
            hi_words[0],
            hi_words[1],
            hi_words[2],
            hi_words[3],
        ],
    };
    let expected = c.mod_reduce(&SM2_P);
    let actual = sm2_fast_reduce(&c);
    assert_eq!(
        actual, expected,
        "fast_reduce vs mod_reduce 不一致: lo={:#x}, hi={:?}",
        lo, hi_words
    );
}

/// 用标准长除法 div_rem 验证 sm2_fast_reduce（全域可靠，含极大值）
fn assert_fast_reduce_matches_div_rem(c: &U512) {
    let (_, expected) = c.div_rem(&SM2_P);
    let actual = sm2_fast_reduce(c);
    assert_eq!(actual, expected, "fast_reduce vs div_rem 不一致");
}

/// 融合模乘的黄金基准：sm2_fast_reduce(a.mul_wide(b))。
/// 融合版内联了这两步，数学上必须等价。
fn fused_reference(a: &U256, b: &U256) -> U256 {
    sm2_fast_reduce(&a.mul_wide(b))
}

// ═══════════════════════════════════════════════════════════════════════
//  sm2_fast_reduce 测试（从 src/ 迁出）
// ═══════════════════════════════════════════════════════════════════════

/// 零输入约简为 0
#[test]
fn fast_reduce_zero() {
    assert_fast_reduce_matches_mod_reduce(0, [0, 0, 0, 0]);
}

/// 小值约简（1, 0xFFFF）应保持不变
#[test]
fn fast_reduce_small() {
    assert_fast_reduce_matches_mod_reduce(1, [0, 0, 0, 0]);
    assert_fast_reduce_matches_mod_reduce(0xFFFF, [0, 0, 0, 0]);
}

/// 刚超过 p（hi=1）触发条件减 p 分支
#[test]
fn fast_reduce_just_above_p() {
    assert_fast_reduce_matches_mod_reduce(0, [1, 0, 0, 0]);
}

/// 极大值（512-bit 全 1，≈2^512）：mod_reduce 不可靠，用 div_rem
#[test]
fn fast_reduce_max_512bit() {
    let c = U512 {
        words: [0xFFFFFFFFFFFFFFFF; 8],
    };
    assert_fast_reduce_matches_div_rem(&c);
}

/// 接近 p^2 边界：(p-1)^2 mod p = 1（KAT，验证条件减 p 正确性）
#[test]
fn fast_reduce_near_p_squared() {
    let wide = SM2_P_MINUS_1.mul_wide(&SM2_P_MINUS_1);
    assert_fast_reduce_matches_div_rem(&wide);
    // 数学断言：(p-1)^2 mod p 应恰好为 1
    let actual = sm2_fast_reduce(&wide);
    assert_eq!(actual, U256::new(1, 0, 0, 0), "(p-1)^2 mod p 应为 1");
}

/// 交叉验证多组随机值
#[test]
fn fast_reduce_cross_validate() {
    let cases: [(u64, [u64; 4]); 5] = [
        (0xDEADBEEF, [0x12345678, 0xAABBCCDD, 0, 0]),
        (0x1, [0x1, 0, 0, 0]),
        (0xFFFFFFFFFFFFFFFF, [0x1, 0, 0, 0]),
        (0, [0xFFFFFFFF, 0xFFFFFFFF, 0, 0]),
        (0xCAFEBABE, [0xFEEDFACE, 0xBEEFBEEF, 0xDEADC0DE, 0]),
    ];
    for (lo, hi) in cases {
        assert_fast_reduce_matches_mod_reduce(lo, hi);
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  sm2_modmul_fused 测试（新增，原 0% 覆盖）
// ═══════════════════════════════════════════════════════════════════════

// --- 基础代数性质 ---

/// 0 × x = 0（零元）
#[test]
fn fused_mul_zero_identity() {
    let zero = U256::new(0, 0, 0, 0);
    let x = U256::new(0x1234, 0, 0, 0);
    assert_eq!(sm2_modmul_fused(&zero, &x), zero, "0 × x 应为 0");
    assert_eq!(sm2_modmul_fused(&x, &zero), zero, "x × 0 应为 0");
    // 0 × 0（两端都触发 Phase 1 全零）
    assert_eq!(sm2_modmul_fused(&zero, &zero), zero, "0 × 0 应为 0");
}

/// 1 × x = x mod p（单位元）
#[test]
fn fused_mul_one_identity() {
    let one = U256::new(1, 0, 0, 0);
    let x = U256::new(0xDEADBEEF, 0xCAFEBABE, 0, 0);
    assert_eq!(sm2_modmul_fused(&one, &x), x, "1 × x 应为 x");
    assert_eq!(sm2_modmul_fused(&x, &one), x, "x × 1 应为 x");
}

/// 小值乘法不溢出：2 × 3 = 6
#[test]
fn fused_mul_small_values() {
    let two = U256::new(2, 0, 0, 0);
    let three = U256::new(3, 0, 0, 0);
    assert_eq!(
        sm2_modmul_fused(&two, &three),
        U256::new(6, 0, 0, 0),
        "2 × 3 应为 6"
    );
}

/// 交换律：a × b = b × a（验证 Phase 1 schoolbook 对称性）
#[test]
fn fused_mul_commutative() {
    let a = U256::new(
        0x1111111111111111,
        0x2222222222222222,
        0x3333333333333333,
        0x4444444444444444,
    );
    let b = U256::new(
        0x5555555555555555,
        0x6666666666666666,
        0x7777777777777777,
        0x8888888888888888,
    );
    assert_eq!(
        sm2_modmul_fused(&a, &b),
        sm2_modmul_fused(&b, &a),
        "乘法交换律应成立"
    );
}

// --- 黄金交叉验证：融合版 vs fast_reduce(mul_wide) ---

/// 小值交叉验证：融合版与 mul_wide+fast_reduce 一致
#[test]
fn fused_cross_validate_small() {
    let cases = [
        (U256::new(2, 0, 0, 0), U256::new(3, 0, 0, 0)),
        (U256::new(0xFFFF, 0, 0, 0), U256::new(0xFFFF, 0, 0, 0)),
        (
            U256::new(0xDEADBEEF, 0, 0, 0),
            U256::new(0xCAFEBABE, 0, 0, 0),
        ),
    ];
    for (a, b) in cases {
        let fused = sm2_modmul_fused(&a, &b);
        let reference = fused_reference(&a, &b);
        assert_eq!(
            fused, reference,
            "融合模乘与 mul_wide+fast_reduce 不一致: a={:?}, b={:?}",
            a.words, b.words
        );
    }
}

/// 大值交叉验证：触发 Phase 1 carry 传播 + Phase 2 全系数矩阵
#[test]
fn fused_cross_validate_large() {
    let a = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
    );
    let b = U256::new(
        0xFEDCBA9876543210,
        0x0123456789ABCDEF,
        0xAABBCCDDEEFF0011,
        0x2233445566778899,
    );
    assert_eq!(
        sm2_modmul_fused(&a, &b),
        fused_reference(&a, &b),
        "极大值融合模乘应与基准一致"
    );
}

/// p-1 自乘：(p-1)^2 mod p = 1（KAT，边界条件触发条件减 p）
#[test]
fn fused_mul_p_minus_1_squared_kat() {
    let result = sm2_modmul_fused(&SM2_P_MINUS_1, &SM2_P_MINUS_1);
    assert_eq!(
        result,
        U256::new(1, 0, 0, 0),
        "(p-1)^2 mod p 应为 1，实际={:?}",
        result.words
    );
    // 同时交叉验证
    assert_eq!(result, fused_reference(&SM2_P_MINUS_1, &SM2_P_MINUS_1));
}

/// p × 0：p 本身作为输入（Phase 1 结果 = p^2，约简后应 = 0）
#[test]
fn fused_mul_p_times_zero() {
    let zero = U256::new(0, 0, 0, 0);
    // p × 0 = 0
    assert_eq!(sm2_modmul_fused(&SM2_P, &zero), zero);
}

/// p × 1：p mod p = 0（验证条件减 p 把 p 约成 0）
#[test]
fn fused_mul_p_times_one_is_zero() {
    let one = U256::new(1, 0, 0, 0);
    let result = sm2_modmul_fused(&SM2_P, &one);
    assert_eq!(
        result,
        U256::new(0, 0, 0, 0),
        "p × 1 mod p 应为 0，实际={:?}",
        result.words
    );
}

/// 多组伪随机大值批量交叉验证（覆盖 Phase 1 进位链 + Phase 2 各 r[i] 系数分支）
#[test]
fn fused_cross_validate_batch() {
    // 构造覆盖各 32-bit 块非零的输入，确保系数矩阵每行都被执行
    let cases = [
        (
            U256::new(
                0x0000000100000002,
                0x0000000300000004,
                0x0000000500000006,
                0x0000000700000008,
            ),
            U256::new(
                0x000000090000000A,
                0x0000000B0000000C,
                0x0000000D0000000E,
                0x0000000F00000010,
            ),
        ),
        (
            U256::new(
                0xFFFFFFFF00000001,
                0xFFFFFFFF00000001,
                0xFFFFFFFF00000001,
                0xFFFFFFFF00000001,
            ),
            U256::new(
                0x00000001FFFFFFFF,
                0x00000001FFFFFFFF,
                0x00000001FFFFFFFF,
                0x00000001FFFFFFFF,
            ),
        ),
        (
            U256::new(
                0xAAAAAAAA55555555,
                0xAAAAAAAA55555555,
                0xAAAAAAAA55555555,
                0xAAAAAAAA55555555,
            ),
            U256::new(
                0x55555555AAAAAAAA,
                0x55555555AAAAAAAA,
                0x55555555AAAAAAAA,
                0x55555555AAAAAAAA,
            ),
        ),
        // 接近 p 的值（触发条件减 p）
        (
            U256::new(
                0xFFFFFFFFFFFFFFFE,
                0xFFFFFFFF00000000,
                0xFFFFFFFFFFFFFFFF,
                0xFFFFFFFEFFFFFFFF,
            ),
            U256::new(
                0xFFFFFFFFFFFFFFFD,
                0xFFFFFFFF00000000,
                0xFFFFFFFFFFFFFFFF,
                0xFFFFFFFEFFFFFFFF,
            ),
        ),
    ];
    for (a, b) in cases {
        let fused = sm2_modmul_fused(&a, &b);
        let reference = fused_reference(&a, &b);
        assert_eq!(
            fused, reference,
            "批量交叉验证失败: a={:?}, b={:?}",
            a.words, b.words
        );
    }
}

/// 自乘一致性：a × a 融合版 vs fast_reduce(a.mul_wide(a))
#[test]
fn fused_mul_self_square() {
    let a = U256::new(
        0x123456789ABCDEF0,
        0xFEDCBA9876543210,
        0x1111111111111111,
        0x2222222222222222,
    );
    assert_eq!(
        sm2_modmul_fused(&a, &a),
        fused_reference(&a, &a),
        "自乘应与基准一致"
    );
}
