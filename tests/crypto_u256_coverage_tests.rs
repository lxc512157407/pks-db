//! crypto/big_int/u256.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/big_int/u256.rs（核心算术，不含 u256_helpers.rs 的
//! 序列化函数，后者由 crypto_u256_helpers_coverage_tests.rs 覆盖）。
//!
//! 覆盖目标：100%。覆盖所有 public 函数的所有分支：
//!   new/ZERO/ONE/is_zero/is_odd/xor/and/rotl32/add_mod256/sub_mod256/
//!   lt/le/add_mod/sub_mod/mul_mod/sqr_mod/inv_mod/pow_mod/shr1/mul_wide
//! 以及 Debug、Zeroize 实现。
//!
//! 核心策略：
//!   - 用小素数 p=7 验证模运算（费马小定理路径），结果可手工核验。
//!   - 用 p=2^256-1 验证 add_mod 的进位（carry）路径。
//!   - proptest 验证代数不变量（xor 自反、模加/模减往返、模乘交换、模逆正确）。

use pks_db::crypto::big_int::{U256, U512};
use proptest::prelude::*;
// zeroize 方法来自 Zeroize trait，需显式引入作用域才能调用 u.zeroize()
use zeroize::Zeroize;

/// 小素数 p=7（费马小定理适用），所有模运算测试默认使用它。
const P7: U256 = U256::new(7, 0, 0, 0);

// ====================================================================
// 常量与构造
// ====================================================================

/// ZERO 常量四个 word 全为 0。
#[test]
fn zero_constant_is_all_zeros() {
    // Assert
    assert_eq!(U256::ZERO.words, [0u64; 4], "ZERO 四个 word 必须全为 0");
}

/// ONE 常量只有最低 word 为 1。
#[test]
fn one_constant_has_only_low_word_set() {
    // Assert
    assert_eq!(U256::ONE.words, [1u64, 0, 0, 0], "ONE = [1,0,0,0]");
}

/// new(a,b,c,d) 按 little-endian 顺序写入 words。
#[test]
fn new_builds_in_little_endian_word_order() {
    // Act
    let u = U256::new(0xA, 0xB, 0xC, 0xD);

    // Assert
    assert_eq!(u.words, [0xA, 0xB, 0xC, 0xD]);
}

// ====================================================================
// is_zero / is_odd
// ====================================================================

/// ZERO 调用 is_zero 返回 true。
#[test]
fn is_zero_true_for_zero_constant() {
    assert!(U256::ZERO.is_zero(), "ZERO.is_zero() 必须为 true");
}

/// 非零值调用 is_zero 返回 false。
#[test]
fn is_zero_false_for_nonzero_value() {
    // Assert — 仅最高 word 非零也应判为非零
    assert!(!U256::ONE.is_zero());
    assert!(!U256::new(0, 0, 0, 1).is_zero());
}

/// ONE 为奇数（最低位为 1）。
#[test]
fn is_odd_true_when_lowest_bit_is_one() {
    assert!(U256::ONE.is_odd(), "ONE 为奇数");
    assert!(U256::new(3, 0, 0, 0).is_odd(), "3 为奇数");
}

/// 偶数 is_odd 返回 false。
#[test]
fn is_odd_false_when_lowest_bit_is_zero() {
    // Assert — words[0] 偶数即偶数，无论高位
    assert!(!U256::new(2, 0, 0, 0).is_odd(), "2 为偶数");
    assert!(
        !U256::new(0, 0, 0, u64::MAX).is_odd(),
        "高位非零但 words[0]=0 为偶数"
    );
}

// ====================================================================
// xor
// ====================================================================

/// a xor a = ZERO（自反性）。
#[test]
fn xor_self_yields_zero() {
    // Arrange
    let a = U256::new(0x1234, 0x5678, 0x9ABC, 0xDEF0);

    // Act
    let r = a.xor(&a);

    // Assert
    assert_eq!(r, U256::ZERO, "a xor a 必须为 0");
}

/// a xor ZERO = a（零元）。
#[test]
fn xor_with_zero_is_identity() {
    // Arrange
    let a = U256::new(0xDEAD, 0xBEEF, 0xCAFE, 0xBABE);

    // Act
    let r = a.xor(&U256::ZERO);

    // Assert
    assert_eq!(r, a);
}

/// xor 已知值逐 word 异或。
#[test]
fn xor_known_value_matches_per_word() {
    // Arrange
    let a = U256::new(0xFF00, 0x0FF0, 0x00FF, 0x1234);
    let b = U256::new(0x00FF, 0xF00F, 0xFF00, 0x1234);

    // Act
    let r = a.xor(&b);

    // Assert
    assert_eq!(r.words, [0xFFFF, 0xFFFF, 0xFFFF, 0x0000]);
}

// ====================================================================
// and
// ====================================================================

/// a and a = a（幂等）。
#[test]
fn and_self_is_identity() {
    // Arrange
    let a = U256::new(0xABCD, 0x1234, 0x9999, 0xCAFE);

    // Act
    let r = a.and(&a);

    // Assert
    assert_eq!(r, a);
}

/// a and ZERO = ZERO（零元）。
#[test]
fn and_with_zero_yields_zero() {
    // Arrange
    let a = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let r = a.and(&U256::ZERO);

    // Assert
    assert_eq!(r, U256::ZERO);
}

/// and 已知值逐 word 与运算。
#[test]
fn and_known_value_matches_per_word() {
    // Arrange
    let a = U256::new(0xF0F0, 0x0FF0, 0xFFFF, 0x1234);
    let b = U256::new(0xFF00, 0x00FF, 0x0F0F, 0x0F0F);

    // Act
    let r = a.and(&b);

    // Assert
    assert_eq!(r.words, [0xF000, 0x00F0, 0x0F0F, 0x0204]);
}

// ====================================================================
// rotl32（SM3 用）
// ====================================================================

/// rotl32(1, 1) = 2。
#[test]
fn rotl32_shifts_low_bit_up() {
    assert_eq!(U256::rotl32(1, 1), 2, "rotl32(1,1)=2");
}

/// rotl32 最高位绕回到最低位。
#[test]
fn rotl32_wraps_high_bit_to_low() {
    // Assert — 0x80000000 循环左移 1 → 0x00000001
    assert_eq!(U256::rotl32(0x8000_0000, 1), 1);
}

/// rotl32(0, n) = 0。
#[test]
fn rotl32_zero_is_zero() {
    assert_eq!(U256::rotl32(0, 13), 0);
}

/// rotl32 全 1 旋转任意位仍为全 1。
#[test]
fn rotl32_all_ones_stays_all_ones() {
    assert_eq!(U256::rotl32(0xFFFF_FFFF, 16), 0xFFFF_FFFF);
    assert_eq!(U256::rotl32(0xFFFF_FFFF, 32), 0xFFFF_FFFF);
}

// ====================================================================
// add_mod256（mod 2^256）
// ====================================================================

/// 简单加法无进位。
#[test]
fn add_mod256_simple_no_carry() {
    // Arrange
    let a = U256::new(0x1000, 0x2000, 0x3000, 0x4000);
    let b = U256::new(0x0100, 0x0200, 0x0300, 0x0400);

    // Act
    let r = a.add_mod256(&b);

    // Assert
    assert_eq!(r.words, [0x1100, 0x2200, 0x3300, 0x4400]);
}

/// 单 word 溢出进位传播到下一个 word。
#[test]
fn add_mod256_carry_propagates_to_next_word() {
    // Arrange — words[0] 满，加 1 触发进位
    let a = U256::new(u64::MAX, 0, 0, 0);

    // Act
    let r = a.add_mod256(&U256::ONE);

    // Assert — 进位进入 words[1]
    assert_eq!(r.words, [0, 1, 0, 0]);
}

/// 多 word 连续进位传播。
#[test]
fn add_mod256_carry_propagates_across_words() {
    // Arrange — words[1] 满，加 words[1]=1 触发跨 word 进位
    let a = U256::new(0, u64::MAX, 0, 0);
    let b = U256::new(0, 1, 0, 0);

    // Act
    let r = a.add_mod256(&b);

    // Assert — 进位穿过 words[1] 进入 words[2]
    assert_eq!(r.words, [0, 0, 1, 0]);
}

/// 全满 + 1 溢出回绕到 0（mod 2^256）。
#[test]
fn add_mod256_overflow_wraps_to_zero() {
    // Arrange
    let max = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let r = max.add_mod256(&U256::ONE);

    // Assert — 2^256-1 + 1 = 0 mod 2^256
    assert_eq!(r, U256::ZERO);
}

// ====================================================================
// sub_mod256（mod 2^256）
// ====================================================================

/// 相等相减为 0。
#[test]
fn sub_mod256_equal_values_yield_zero() {
    // Arrange
    let a = U256::new(0x1234, 0x5678, 0x9ABC, 0xDEF0);

    // Act
    let r = a.sub_mod256(&a);

    // Assert
    assert_eq!(r, U256::ZERO);
}

/// 简单减法无借位。
#[test]
fn sub_mod256_simple_no_borrow() {
    // Arrange
    let a = U256::new(0x2000, 0, 0, 0);
    let b = U256::new(0x1000, 0, 0, 0);

    // Act
    let r = a.sub_mod256(&b);

    // Assert
    assert_eq!(r.words, [0x1000, 0, 0, 0]);
}

/// 0 - 1 借位回绕到全 1。
#[test]
fn sub_mod256_underflow_wraps_to_all_ones() {
    // Act
    let r = U256::ZERO.sub_mod256(&U256::ONE);

    // Assert — 0 - 1 = 2^256 - 1
    assert_eq!(r.words, [u64::MAX; 4]);
}

/// 跨 word 借位传播。
#[test]
fn sub_mod256_borrow_propagates_across_words() {
    // Arrange — words[1] 为 0，需从更高 word 借位
    let a = U256::new(0, 0, 1, 0);
    let b = U256::new(1, 0, 0, 0);

    // Act
    let r = a.sub_mod256(&b);

    // Assert — 借位后 words[2] 减 1，低位全 1
    assert_eq!(r.words, [u64::MAX, u64::MAX, 0, 0]);
}

// ====================================================================
// lt / le 比较
// ====================================================================

/// lt 当 self 更小返回 true。
#[test]
fn lt_true_when_strictly_smaller() {
    assert!(U256::ZERO.lt(&U256::ONE), "0 < 1");
    assert!(U256::new(1, 0, 0, 0).lt(&U256::new(2, 0, 0, 0)), "1 < 2");
}

/// lt 相等时返回 false。
#[test]
fn lt_false_when_equal() {
    assert!(!U256::ONE.lt(&U256::ONE), "1 不小于 1");
}

/// lt 当 self 更大返回 false。
#[test]
fn lt_false_when_strictly_larger() {
    assert!(
        !U256::new(2, 0, 0, 0).lt(&U256::new(1, 0, 0, 0)),
        "2 不小于 1"
    );
}

/// lt 从最高 word 开始比较。
#[test]
fn lt_compares_high_word_first() {
    // Arrange — 低 word 更小但高 word 更大
    let a = U256::new(0, 0, 0, 2);
    let b = U256::new(u64::MAX, 0, 0, 3);

    // Assert — 高 word 决定：a(2) < b(3) → true
    assert!(a.lt(&b));
}

/// le 相等返回 true。
#[test]
fn le_true_when_equal() {
    assert!(U256::ONE.le(&U256::ONE), "1 <= 1");
}

/// le 更小返回 true。
#[test]
fn le_true_when_strictly_smaller() {
    assert!(U256::ZERO.le(&U256::ONE), "0 <= 1");
}

/// le 更大返回 false。
#[test]
fn le_false_when_strictly_larger() {
    assert!(
        !U256::new(2, 0, 0, 0).le(&U256::new(1, 0, 0, 0)),
        "2 不 <= 1"
    );
}

// ====================================================================
// add_mod（mod p）
// ====================================================================

/// 和 >= p 时约减：(3+5) mod 7 = 1。
#[test]
fn add_mod_reduces_when_sum_at_least_p() {
    // Arrange
    let a = U256::new(3, 0, 0, 0);
    let b = U256::new(5, 0, 0, 0);

    // Act
    let r = a.add_mod(&b, &P7);

    // Assert — 8 mod 7 = 1
    assert_eq!(r, U256::ONE, "(3+5) mod 7 应为 1");
}

/// 和 < p 时不约减：(1+2) mod 7 = 3。
#[test]
fn add_mod_no_reduction_when_sum_below_p() {
    // Arrange
    let a = U256::new(1, 0, 0, 0);
    let b = U256::new(2, 0, 0, 0);

    // Act
    let r = a.add_mod(&b, &P7);

    // Assert — 无约减
    assert_eq!(r.words, [3, 0, 0, 0]);
}

/// 和恰等于 p 结果为 0：(6+1) mod 7 = 0。
#[test]
fn add_mod_sum_equals_p_yields_zero() {
    // Arrange
    let a = U256::new(6, 0, 0, 0);
    let b = U256::ONE;

    // Act
    let r = a.add_mod(&b, &P7);

    // Assert
    assert_eq!(r, U256::ZERO, "(6+1) mod 7 应为 0");
}

/// 触发 carry=1 进位路径：a+b 溢出 2^256 后约减。
/// U256::new 为小端序，word[0] 是最低位。
#[test]
fn add_mod_overflow_triggers_carry_path() {
    // Arrange — p = 2^256 - 1，a = p-1 (word[0] = MAX-1)，b = 2，则 a+b = 2^256 溢出
    let p = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);
    let a = U256::new(u64::MAX - 1, u64::MAX, u64::MAX, u64::MAX);
    let b = U256::new(2, 0, 0, 0);

    // Act
    let r = a.add_mod(&b, &p);

    // Assert — (p-1+2) mod p = 1
    assert_eq!(r, U256::ONE, "进位路径约减后应为 1");
}

// ====================================================================
// sub_mod（mod p）
// ====================================================================

/// self >= other 无借位：(5-3) mod 7 = 2。
#[test]
fn sub_mod_no_borrow_when_minuend_larger() {
    // Arrange
    let a = U256::new(5, 0, 0, 0);
    let b = U256::new(3, 0, 0, 0);

    // Act
    let r = a.sub_mod(&b, &P7);

    // Assert
    assert_eq!(r.words, [2, 0, 0, 0]);
}

/// self < other 借位回绕加 p：(3-5) mod 7 = 5。
#[test]
fn sub_mod_borrow_wraps_by_adding_p() {
    // Arrange
    let a = U256::new(3, 0, 0, 0);
    let b = U256::new(5, 0, 0, 0);

    // Act
    let r = a.sub_mod(&b, &P7);

    // Assert — -2 mod 7 = 5
    assert_eq!(r.words, [5, 0, 0, 0], "(3-5) mod 7 应为 5");
}

/// 0 - 1 借位回绕：(0-1) mod 7 = 6。
#[test]
fn sub_mod_zero_minus_one_wraps_to_p_minus_one() {
    // Act
    let r = U256::ZERO.sub_mod(&U256::ONE, &P7);

    // Assert
    assert_eq!(r.words, [6, 0, 0, 0], "(0-1) mod 7 应为 6");
}

/// 相减为 0。
#[test]
fn sub_mod_equal_values_yield_zero() {
    // Arrange
    let a = U256::new(4, 0, 0, 0);

    // Act
    let r = a.sub_mod(&a, &P7);

    // Assert
    assert_eq!(r, U256::ZERO);
}

// ====================================================================
// mul_mod（mod p）
// ====================================================================

/// (3*5) mod 7 = 1。
#[test]
fn mul_mod_reduces_product() {
    // Arrange
    let a = U256::new(3, 0, 0, 0);
    let b = U256::new(5, 0, 0, 0);

    // Act
    let r = a.mul_mod(&b, &P7);

    // Assert — 15 mod 7 = 1
    assert_eq!(r, U256::ONE, "(3*5) mod 7 应为 1");
}

/// (6*6) mod 7 = 1。
#[test]
fn mul_mod_product_wraps() {
    // Arrange
    let a = U256::new(6, 0, 0, 0);

    // Act
    let r = a.mul_mod(&a, &P7);

    // Assert — 36 mod 7 = 1
    assert_eq!(r, U256::ONE, "(6*6) mod 7 应为 1");
}

/// 0 * x = 0。
#[test]
fn mul_mod_with_zero_yields_zero() {
    // Act
    let r = U256::ZERO.mul_mod(&U256::new(5, 0, 0, 0), &P7);

    // Assert
    assert_eq!(r, U256::ZERO);
}

/// 1 * 1 = 1（无约减）。
#[test]
fn mul_mod_identity_no_reduction() {
    // Act
    let r = U256::ONE.mul_mod(&U256::ONE, &P7);

    // Assert
    assert_eq!(r, U256::ONE);
}

// ====================================================================
// sqr_mod（mod p）
// ====================================================================

/// 3^2 mod 7 = 2。
#[test]
fn sqr_mod_three_squared_reduces() {
    // Arrange
    let a = U256::new(3, 0, 0, 0);

    // Act
    let r = a.sqr_mod(&P7);

    // Assert — 9 mod 7 = 2
    assert_eq!(r.words, [2, 0, 0, 0]);
}

/// 6^2 mod 7 = 1。
#[test]
fn sqr_mod_six_squared_wraps() {
    // Arrange
    let a = U256::new(6, 0, 0, 0);

    // Act
    let r = a.sqr_mod(&P7);

    // Assert — 36 mod 7 = 1
    assert_eq!(r, U256::ONE);
}

/// 0^2 = 0。
#[test]
fn sqr_mod_zero_yields_zero() {
    // Act
    let r = U256::ZERO.sqr_mod(&P7);

    // Assert
    assert_eq!(r, U256::ZERO);
}

// ====================================================================
// inv_mod（费马小定理，要求 p 为素数）
// ====================================================================

/// inv(3) mod 7 = 5（3*5=15≡1）。
#[test]
fn inv_mod_three_is_five() {
    // Arrange
    let a = U256::new(3, 0, 0, 0);

    // Act
    let r = a.inv_mod(&P7);

    // Assert
    assert_eq!(r.words, [5, 0, 0, 0], "inv(3) mod 7 应为 5");
}

/// inv(2) mod 7 = 4（2*4=8≡1）。
#[test]
fn inv_mod_two_is_four() {
    // Arrange
    let a = U256::new(2, 0, 0, 0);

    // Act
    let r = a.inv_mod(&P7);

    // Assert
    assert_eq!(r.words, [4, 0, 0, 0]);
}

/// inv(1) = 1。
#[test]
fn inv_mod_one_is_one() {
    // Act
    let r = U256::ONE.inv_mod(&P7);

    // Assert
    assert_eq!(r, U256::ONE);
}

/// inv(6) mod 7 = 6（6 是自逆，6*6≡1）。
#[test]
fn inv_mod_six_is_self_inverse() {
    // Arrange
    let a = U256::new(6, 0, 0, 0);

    // Act
    let r = a.inv_mod(&P7);

    // Assert
    assert_eq!(r.words, [6, 0, 0, 0]);
}

// ====================================================================
// pow_mod（左到右二进制平方乘法）
// ====================================================================

/// x^0 = 1（指数为 0 走 start_bit < 0 分支）。
#[test]
fn pow_mod_zero_exponent_is_one() {
    // Arrange
    let base = U256::new(5, 0, 0, 0);

    // Act
    let r = base.pow_mod(&U256::ZERO, &P7);

    // Assert
    assert_eq!(r, U256::ONE, "x^0 = 1");
}

/// x^1 = x（指数最低位 MSB 直接命中）。
#[test]
fn pow_mod_one_exponent_is_base() {
    // Arrange
    let base = U256::new(3, 0, 0, 0);

    // Act
    let r = base.pow_mod(&U256::ONE, &P7);

    // Assert
    assert_eq!(r.words, [3, 0, 0, 0]);
}

/// 2^3 mod 7 = 1。
#[test]
fn pow_mod_cubes_correctly() {
    // Arrange
    let base = U256::new(2, 0, 0, 0);
    let exp = U256::new(3, 0, 0, 0);

    // Act
    let r = base.pow_mod(&exp, &P7);

    // Assert — 8 mod 7 = 1
    assert_eq!(r, U256::ONE);
}

/// 3^2 mod 7 = 2（exp=2，bit1 为 MSB）。
#[test]
fn pow_mod_two_exponent_squares() {
    // Arrange
    let base = U256::new(3, 0, 0, 0);
    let exp = U256::new(2, 0, 0, 0);

    // Act
    let r = base.pow_mod(&exp, &P7);

    // Assert — 9 mod 7 = 2
    assert_eq!(r.words, [2, 0, 0, 0]);
}

/// 高位 word 的指数位生效：exp = 2^64（bit 64）。
#[test]
fn pow_mod_detects_exponent_bit_in_high_word() {
    // Arrange — exp = 2^64，即 words[1]=1
    let base = U256::new(2, 0, 0, 0);
    let exp = U256::new(0, 1, 0, 0);

    // Act
    let r = base.pow_mod(&exp, &P7);

    // Assert — 2^(2^64) mod 7。由费马：2^6 ≡ 1 mod 7（p-1=6），
    // 2^64 mod 6 = 2^(64) mod 6。64 mod 2=0，2^64 mod 6 = (2^64 mod 6)。
    // 计算：2^1=2,2^2=4,2^3=2(mod6)... 周期 2：2^odd=2, 2^even=4 mod 6。
    // 64 为偶数 → 2^64 mod 6 = 4。故 2^(2^64) mod 7 = 2^4 mod 7 = 16 mod 7 = 2。
    assert_eq!(r.words, [2, 0, 0, 0], "2^(2^64) mod 7 = 2");
}

// ====================================================================
// shr1（右移 1 位）
// ====================================================================

/// shr1(2) = 1。
#[test]
fn shr1_even_divides_by_two() {
    // Act
    let r = U256::new(2, 0, 0, 0).shr1();

    // Assert
    assert_eq!(r.words, [1, 0, 0, 0]);
}

/// shr1(1) = 0（最低位丢弃）。
#[test]
fn shr1_one_yields_zero() {
    // Act
    let r = U256::ONE.shr1();

    // Assert
    assert_eq!(r, U256::ZERO);
}

/// 跨 word 移位：低位 word 的最高位来自下一 word 的最低位。
#[test]
fn shr1_carries_low_bit_from_next_word() {
    // Arrange — 2^64，words[1]=1
    let a = U256::new(0, 1, 0, 0);

    // Act
    let r = a.shr1();

    // Assert — 2^64 >> 1 = 2^63 = 0x8000_0000_0000_0000
    assert_eq!(r.words, [0x8000_0000_0000_0000, 0, 0, 0]);
}

/// 最高 word 右移丢弃最高位。
#[test]
fn shr1_drops_top_bit_of_highest_word() {
    // Arrange — 最高 word 仅最高位为 1 = 2^255
    let a = U256::new(0, 0, 0, 0x8000_0000_0000_0000);

    // Act
    let r = a.shr1();

    // Assert — 2^255 >> 1 = 2^254，仍在 words[3]
    assert_eq!(r.words, [0, 0, 0, 0x4000_0000_0000_0000]);
}

// ====================================================================
// mul_wide（256x256 → 512）
// ====================================================================

/// 小值乘法落在低 word。
#[test]
fn mul_wide_small_values_in_low_word() {
    // Arrange
    let a = U256::new(2, 0, 0, 0);
    let b = U256::new(3, 0, 0, 0);

    // Act
    let r = a.mul_wide(&b);

    // Assert — 2*3 = 6，仅 words[0]
    assert_eq!(r.words, [6, 0, 0, 0, 0, 0, 0, 0]);
}

/// 单 word 满值相乘产生高 word 进位：(2^64-1)^2。
#[test]
fn mul_wide_single_word_max_produces_high_word() {
    // Arrange
    let m = u64::MAX;
    let a = U256::new(m, 0, 0, 0);
    let b = U256::new(m, 0, 0, 0);

    // Act
    let r = a.mul_wide(&b);

    // Assert — (2^64-1)^2 = 0xFFFFFFFFFFFFFFFE_0000000000000001
    assert_eq!(r.words[0], 1);
    assert_eq!(r.words[1], 0xFFFF_FFFF_FFFF_FFFE);
    for w in &r.words[2..] {
        assert_eq!(*w, 0, "高位 word 应为 0");
    }
}

/// x * ONE = x（零扩展到 512 bit）。
#[test]
fn mul_wide_by_one_is_identity() {
    // Arrange
    let a = U256::new(0x1111, 0x2222, 0x3333, 0x4444);

    // Act
    let r = a.mul_wide(&U256::ONE);

    // Assert — 低 4 word = a，高 4 word = 0
    assert_eq!(&r.words[0..4], &a.words[..]);
    assert_eq!(&r.words[4..8], &[0u64; 4]);
}

/// x * ZERO = U512::ZERO。
#[test]
fn mul_wide_by_zero_is_zero() {
    // Arrange
    let a = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let r = a.mul_wide(&U256::ZERO);

    // Assert
    assert_eq!(r.words, [0u64; 8]);
}

// ====================================================================
// Debug 实现
// ====================================================================

/// Debug 输出 "U256(<hex>)"。
#[test]
fn debug_format_wraps_hex_value() {
    // Act
    let s = format!("{:?}", U256::ZERO);

    // Assert — to_hex(ZERO) 为 64 个 0，Debug 包裹 "U256(...)"
    assert!(
        s.starts_with("U256(") && s.ends_with(')'),
        "Debug 应为 U256(<hex>) 格式，实际 '{}'",
        s
    );
    // 内部 64 个 0
    let inner = &s["U256(".len()..s.len() - 1];
    assert_eq!(inner.len(), 64, "hex 应为 64 字符");
    assert!(inner.chars().all(|c| c == '0'), "ZERO 的 hex 应全为 0");
}

// ====================================================================
// Zeroize 实现
// ====================================================================

/// zeroize 后所有 word 归零。
#[test]
fn zeroize_clears_all_words() {
    // Arrange — 先填满
    let mut u = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    u.zeroize();

    // Assert — 国密私钥擦除：必须彻底清零
    assert_eq!(u.words, [0u64; 4], "zeroize 后必须全零");
    assert!(u.is_zero());
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// xor 自反：a xor (a xor b) = b。
    #[test]
    fn xor_is_self_inverse(
        a0: u64, a1: u64, a2: u64, a3: u64,
        b0: u64, b1: u64, b2: u64, b3: u64,
    ) {
        let a = U256::new(a0, a1, a2, a3);
        let b = U256::new(b0, b1, b2, b3);

        // a ^ (a ^ b) == b
        let recovered = a.xor(&a.xor(&b));
        prop_assert_eq!(recovered, b);
    }

    /// add_mod256 与 sub_mod256 互为逆：(a+b)-b = a mod 2^256。
    #[test]
    fn add_sub_mod256_are_inverse(
        a0: u64, a1: u64, a2: u64, a3: u64,
        b0: u64, b1: u64, b2: u64, b3: u64,
    ) {
        let a = U256::new(a0, a1, a2, a3);
        let b = U256::new(b0, b1, b2, b3);

        let roundtrip = a.add_mod256(&b).sub_mod256(&b);
        prop_assert_eq!(roundtrip, a, "(a+b)-b 必须 == a mod 2^256");
    }

    /// shr1 不变量：2*floor(a/2) + (a mod 2) == a（精确，无溢出）。
    #[test]
    fn shr1_halves_correctly(a0: u64, a1: u64, a2: u64, a3: u64) {
        let a = U256::new(a0, a1, a2, a3);
        let half = a.shr1();
        let doubled = half.add_mod256(&half);
        let rem = if a.is_odd() { U256::ONE } else { U256::ZERO };
        let reconstructed = doubled.add_mod256(&rem);

        prop_assert_eq!(reconstructed, a, "2*floor(a/2) + (a mod 2) 必须 == a");
    }

    /// mul_mod 交换律：a*b ≡ b*a mod p（a,b ∈ [0,7)）。
    #[test]
    fn mul_mod_is_commutative(a in 0u64..7, b in 0u64..7) {
        let ua = U256::new(a, 0, 0, 0);
        let ub = U256::new(b, 0, 0, 0);

        prop_assert_eq!(ua.mul_mod(&ub, &P7), ub.mul_mod(&ua, &P7));
    }

    /// inv_mod 正确性：a * inv(a) ≡ 1 mod p（a ∈ [1,7)，p=7 素数）。
    #[test]
    fn inv_mod_times_original_is_one(a in 1u64..7) {
        let ua = U256::new(a, 0, 0, 0);
        let inv = ua.inv_mod(&P7);
        let prod = ua.mul_mod(&inv, &P7);

        prop_assert_eq!(prod, U256::ONE, "a * a^-1 ≡ 1 mod p");
    }

    /// mul_wide 交换律：a*b == b*a（512-bit）。
    #[test]
    fn mul_wide_is_commutative(
        a0: u64, a1: u64, a2: u64, a3: u64,
        b0: u64, b1: u64, b2: u64, b3: u64,
    ) {
        let a = U256::new(a0, a1, a2, a3);
        let b = U256::new(b0, b1, b2, b3);

        prop_assert_eq!(a.mul_wide(&b).words, b.mul_wide(&a).words);
    }

    /// mul_wide by ONE 保持低 4 word，高 4 word 为 0。
    #[test]
    fn mul_wide_by_one_preserves_value(a0: u64, a1: u64, a2: u64, a3: u64) {
        let a = U256::new(a0, a1, a2, a3);
        let r = a.mul_wide(&U256::ONE);

        prop_assert_eq!(&r.words[0..4], &a.words[..]);
        prop_assert_eq!(&r.words[4..8], &[0u64; 4]);
    }
}
