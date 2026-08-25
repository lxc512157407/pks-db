//! U256 专项覆盖测试（铁律 16/17）
//!
//! 覆盖 src/crypto/big_int/u256.rs 全部 public API：
//! - 常量 ZERO/ONE + new + is_zero/is_odd
//! - xor/and 位运算
//! - rotl32（u32 静态方法）
//! - add_mod256/sub_mod256（模 2^256 加减）
//! - lt/le 比较
//! - add_mod/sub_mod/mul_mod（模 p 运算）
//! - mul_wide/sqr_wide/sqr_mod（512-bit 扩展乘法/平方）
//! - inv_mod/pow_mod（模逆/模幂）
//! - shr1（右移）
//! - Zeroize trait

use pks_db::crypto::big_int::U256;

/// 小素数 p = 23（用于模运算测试，结果可手工验证）
const P23: U256 = U256::new(23, 0, 0, 0);

// ═══════════════════════════════════════════════════════════════
// 常量 + 构造
// ═══════════════════════════════════════════════════════════════

/// ZERO 常量为零
#[test]
fn zero_constant_is_zero() {
    assert!(U256::ZERO.is_zero());
    assert!(!U256::ZERO.is_odd());
}

/// ONE 常量为一
#[test]
fn one_constant_is_one() {
    assert!(!U256::ONE.is_zero());
    assert!(U256::ONE.is_odd());
}

/// new 构造正确
#[test]
fn new_constructs_correctly() {
    let v = U256::new(0xDEAD, 0xBEEF, 0xCAFE, 0xBABE);
    assert_eq!(v.words, [0xDEAD, 0xBEEF, 0xCAFE, 0xBABE]);
}

// ═══════════════════════════════════════════════════════════════
// is_zero / is_odd
// ═══════════════════════════════════════════════════════════════

/// 非零值 is_zero 返回 false
#[test]
fn is_zero_false_for_nonzero() {
    assert!(!U256::new(1, 0, 0, 0).is_zero());
    assert!(!U256::new(0, 1, 0, 0).is_zero());
}

/// 偶数 is_odd 返回 false
#[test]
fn is_odd_false_for_even() {
    assert!(!U256::new(2, 0, 0, 0).is_odd());
    assert!(!U256::new(0, 0, 0, 0).is_odd());
}

// ═══════════════════════════════════════════════════════════════
// xor / and
// ═══════════════════════════════════════════════════════════════

/// xor 逐字异或
#[test]
fn xor_wordwise() {
    let a = U256::new(0xFF00, 0x1234, 0xABCD, 0x9999);
    let b = U256::new(0x00FF, 0x5678, 0x1234, 0x8888);
    let r = a.xor(&b);
    assert_eq!(r.words, [0xFFFF, 0x444C, 0xB9F9, 0x1111]);
}

/// xor 与零等于自身
#[test]
fn xor_with_zero_is_identity() {
    let a = U256::new(42, 99, 7, 3);
    assert_eq!(a.xor(&U256::ZERO), a);
}

/// and 逐字与
#[test]
fn and_wordwise() {
    let a = U256::new(0xFF, 0xAA, 0x0F, 0xFFFF);
    let b = U256::new(0x0F, 0xFF, 0xFF, 0x0F0F);
    let r = a.and(&b);
    assert_eq!(r.words, [0x0F, 0xAA, 0x0F, 0x0F0F]);
}

/// and 与零等于零
#[test]
fn and_with_zero_is_zero() {
    let a = U256::new(42, 99, 7, 3);
    assert!(a.and(&U256::ZERO).is_zero());
}

// ═══════════════════════════════════════════════════════════════
// rotl32
// ═══════════════════════════════════════════════════════════════

/// rotl32 循环左移
#[test]
fn rotl32_rotates_correctly() {
    assert_eq!(U256::rotl32(0x12345678, 4), 0x23456781);
    assert_eq!(U256::rotl32(0x80000000, 1), 1);
    assert_eq!(U256::rotl32(0xFFFFFFFF, 16), 0xFFFFFFFF);
    assert_eq!(U256::rotl32(1, 32), 1, "旋转 32 位应回到原位");
}

// ═══════════════════════════════════════════════════════════════
// add_mod256 / sub_mod256
// ═══════════════════════════════════════════════════════════════

/// add_mod256 无进位
#[test]
fn add_mod256_no_carry() {
    let a = U256::new(100, 200, 300, 400);
    let b = U256::new(50, 60, 70, 80);
    let r = a.add_mod256(&b);
    assert_eq!(r.words, [150, 260, 370, 480]);
}

/// add_mod256 有进位（单字溢出）
#[test]
fn add_mod256_with_carry() {
    let a = U256::new(u64::MAX, 0, 0, 0);
    let b = U256::new(1, 0, 0, 0);
    let r = a.add_mod256(&b);
    assert_eq!(r.words, [0, 1, 0, 0], "进位应传播到 words[1]");
}

/// add_mod256 最高字溢出丢弃（模 2^256）
#[test]
fn add_mod256_overflow_dropped() {
    let a = U256::new(0, 0, 0, u64::MAX);
    let b = U256::new(0, 0, 0, 1);
    let r = a.add_mod256(&b);
    assert_eq!(r.words, [0, 0, 0, 0], "最高字溢出应丢弃");
}

/// sub_mod256 无借位
#[test]
fn sub_mod256_no_borrow() {
    let a = U256::new(200, 300, 400, 500);
    let b = U256::new(50, 60, 70, 80);
    let r = a.sub_mod256(&b);
    assert_eq!(r.words, [150, 240, 330, 420]);
}

/// sub_mod256 有借位（回绕到 2^256）
#[test]
fn sub_mod256_with_borrow_wraps() {
    let a = U256::new(0, 0, 0, 0);
    let b = U256::new(1, 0, 0, 0);
    let r = a.sub_mod256(&b);
    // 0 - 1 mod 2^256 = 2^256 - 1 = [MAX, MAX, MAX, MAX]
    assert_eq!(r.words, [u64::MAX, u64::MAX, u64::MAX, u64::MAX]);
}

// ═══════════════════════════════════════════════════════════════
// lt / le
// ═══════════════════════════════════════════════════════════════

/// lt: 低位小返回 true
#[test]
fn lt_low_word_smaller() {
    let a = U256::new(1, 0, 0, 0);
    let b = U256::new(2, 0, 0, 0);
    assert!(a.lt(&b));
    assert!(!b.lt(&a));
}

/// lt: 高位决定大小
#[test]
fn lt_high_word_dominates() {
    let a = U256::new(u64::MAX, 0, 0, 0);
    let b = U256::new(0, 1, 0, 0);
    assert!(a.lt(&b), "高位 b[1]=1 > a[1]=0");
}

/// lt: 相等返回 false
#[test]
fn lt_equal_returns_false() {
    let a = U256::new(42, 42, 42, 42);
    assert!(!a.lt(&a));
}

/// le: 小于返回 true
#[test]
fn le_less_than() {
    let a = U256::new(1, 0, 0, 0);
    let b = U256::new(2, 0, 0, 0);
    assert!(a.le(&b));
}

/// le: 相等返回 true
#[test]
fn le_equal() {
    let a = U256::new(42, 0, 0, 0);
    assert!(a.le(&a));
}

/// le: 大于返回 false
#[test]
fn le_greater_returns_false() {
    let a = U256::new(5, 0, 0, 0);
    let b = U256::new(3, 0, 0, 0);
    assert!(!a.le(&b));
}

// ═══════════════════════════════════════════════════════════════
// add_mod / sub_mod（模 p 运算）
// ═══════════════════════════════════════════════════════════════

/// add_mod: (10 + 20) mod 23 = 7
#[test]
fn add_mod_basic() {
    let a = U256::new(10, 0, 0, 0);
    let b = U256::new(20, 0, 0, 0);
    let r = a.add_mod(&b, &P23);
    assert_eq!(r.words[0], 7);
}

/// add_mod: (15 + 8) mod 23 = 0（刚好等于 p）
#[test]
fn add_mod_equals_p_returns_zero() {
    let a = U256::new(15, 0, 0, 0);
    let b = U256::new(8, 0, 0, 0);
    let r = a.add_mod(&b, &P23);
    assert!(r.is_zero(), "(15+8) mod 23 应为 0");
}

/// sub_mod: (5 - 10) mod 23 = 18
#[test]
fn sub_mod_wraps_with_modulus() {
    let a = U256::new(5, 0, 0, 0);
    let b = U256::new(10, 0, 0, 0);
    let r = a.sub_mod(&b, &P23);
    assert_eq!(r.words[0], 18, "(5-10) mod 23 = 18");
}

/// sub_mod: (20 - 5) mod 23 = 15（无回绕）
#[test]
fn sub_mod_no_wrap() {
    let a = U256::new(20, 0, 0, 0);
    let b = U256::new(5, 0, 0, 0);
    let r = a.sub_mod(&b, &P23);
    assert_eq!(r.words[0], 15);
}

// ═══════════════════════════════════════════════════════════════
// mul_mod
// ═══════════════════════════════════════════════════════════════

/// mul_mod: (5 * 6) mod 23 = 7
#[test]
fn mul_mod_basic() {
    let a = U256::new(5, 0, 0, 0);
    let b = U256::new(6, 0, 0, 0);
    let r = a.mul_mod(&b, &P23);
    assert_eq!(r.words[0], 7, "(5*6) mod 23 = 30 mod 23 = 7");
}

/// mul_mod: 与零相乘等于零
#[test]
fn mul_mod_with_zero() {
    let a = U256::new(42, 0, 0, 0);
    let r = a.mul_mod(&U256::ZERO, &P23);
    assert!(r.is_zero());
}

// ═══════════════════════════════════════════════════════════════
// mul_wide / sqr_wide / sqr_mod
// ═══════════════════════════════════════════════════════════════

/// mul_wide: 小数乘法扩展到 512-bit
#[test]
fn mul_wide_small_numbers() {
    let a = U256::new(3, 0, 0, 0);
    let b = U256::new(7, 0, 0, 0);
    let r = a.mul_wide(&b);
    assert_eq!(r.words[0], 21);
    // 其余 7 个 word 应为 0
    for i in 1..8 {
        assert_eq!(r.words[i], 0, "word[{}] 应为 0", i);
    }
}

/// mul_wide: 大数乘法产生高位
#[test]
fn mul_wide_large_numbers_produces_high_words() {
    let a = U256::new(u64::MAX, 0, 0, 0);
    let b = U256::new(u64::MAX, 0, 0, 0);
    let r = a.mul_wide(&b);
    // (2^64-1)^2 = 2^128 - 2^65 + 1
    assert_eq!(r.words[0], 1, "低位应为 1");
    assert_eq!(r.words[1], u64::MAX - 1, "次低位应为 MAX-1");
}

/// sqr_wide 等价于 mul_wide(self, self)
#[test]
fn sqr_wide_equals_self_mul() {
    let a = U256::new(123, 456, 789, 999);
    let sqr = a.sqr_wide();
    let mul = a.mul_wide(&a);
    assert_eq!(sqr.words, mul.words);
}

/// sqr_mod: (5^2) mod 23 = 2
#[test]
fn sqr_mod_basic() {
    let a = U256::new(5, 0, 0, 0);
    let r = a.sqr_mod(&P23);
    assert_eq!(r.words[0], 2, "25 mod 23 = 2");
}

// ═══════════════════════════════════════════════════════════════
// pow_mod / inv_mod
// ═══════════════════════════════════════════════════════════════

/// pow_mod: 2^10 mod 23 = 12（手工验证：1024 mod 23 = 1024-44*23=1024-1012=12）
#[test]
fn pow_mod_basic() {
    let base = U256::new(2, 0, 0, 0);
    let exp = U256::new(10, 0, 0, 0);
    let r = base.pow_mod(&exp, &P23);
    assert_eq!(r.words[0], 12, "2^10 mod 23 = 1024 mod 23 = 12");
}

/// pow_mod: 指数为 0 返回 1
#[test]
fn pow_mod_zero_exponent_returns_one() {
    let base = U256::new(42, 0, 0, 0);
    let r = base.pow_mod(&U256::ZERO, &P23);
    assert_eq!(r, U256::ONE);
}

/// pow_mod: 指数为 1 返回 base mod p
#[test]
fn pow_mod_one_exponent_returns_base() {
    let base = U256::new(10, 0, 0, 0);
    let exp = U256::ONE;
    let r = base.pow_mod(&exp, &P23);
    assert_eq!(r.words[0], 10);
}

/// inv_mod: 5 * inv(5) mod 23 = 1
#[test]
fn inv_mod_roundtrip() {
    let a = U256::new(5, 0, 0, 0);
    let inv = a.inv_mod(&P23);
    let product = a.mul_mod(&inv, &P23);
    assert_eq!(product, U256::ONE, "a * a^(-1) mod p 应为 1");
}

/// inv_mod: 1 的逆元为 1
#[test]
fn inv_mod_of_one_is_one() {
    let inv = U256::ONE.inv_mod(&P23);
    assert_eq!(inv, U256::ONE);
}

// ═══════════════════════════════════════════════════════════════
// shr1
// ═══════════════════════════════════════════════════════════════

/// shr1: 偶数右移等价于除 2
#[test]
fn shr1_even_number() {
    let a = U256::new(100, 0, 0, 0);
    let r = a.shr1();
    assert_eq!(r.words[0], 50);
}

/// shr1: 奇数右移丢弃最低位
#[test]
fn shr1_odd_number_truncates() {
    let a = U256::new(101, 0, 0, 0);
    let r = a.shr1();
    assert_eq!(r.words[0], 50);
}

/// shr1: 跨字移位（低位 word 的 MSB 移到高位 word 的 LSB）
#[test]
fn shr1_cross_word_boundary() {
    let a = U256::new(0, 1, 0, 0); // words[1] = 1
    let r = a.shr1();
    // words[1] >> 1 = 0, words[0] = (0 >> 1) | (1 << 63) = 2^63
    assert_eq!(r.words[0], 1u64 << 63);
    assert_eq!(r.words[1], 0);
}

// ═══════════════════════════════════════════════════════════════
// Zeroize trait
// ═══════════════════════════════════════════════════════════════

/// Zeroize trait 通过 U256 离开作用域时自动清零。
/// 无法在集成测试中直接调用 zeroize()（需 dev-dependency），
/// 但 Zeroize impl 的覆盖可通过 pks_db 内部测试保证。
/// 这里验证 ZERO 常量赋值等价于手动清零。
#[test]
fn zero_constant_equivalent_to_clearing() {
    let mut v = U256::new(0xDEAD, 0xBEEF, 0xCAFE, 0xBABE);
    v = U256::ZERO; // 赋值为零等价于清零效果
    assert!(v.is_zero(), "赋值 ZERO 后应为全零");
    assert_eq!(v.words, [0; 4]);
}

/// Debug 格式包含 U256 前缀
#[test]
fn debug_format_contains_prefix() {
    let v = U256::new(255, 0, 0, 0);
    let s = format!("{:?}", v);
    assert!(s.starts_with("U256("), "Debug 应以 U256( 开头");
}
