//! crypto/field/montgomery/wide.rs 覆盖率驱动测试
//!
//! 测试 mul_wide_fast（256×256→512 宽乘）的全部分支和边界值。
//! 通过 mul_wide_fast 间接覆盖私有函数 mul_256x256（纯 Rust fallback）。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::montgomery::mul_wide_fast;

/// 0 × 0 = [0;8]
#[test]
fn mul_wide_fast_zero_times_zero() {
    // Arrange
    let a = U256::ZERO;
    let b = U256::ZERO;

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert
    assert_eq!(result, [0u64; 8], "0 × 0 宽乘结果应全零");
}

/// 0 × x = [0;8]
#[test]
fn mul_wide_fast_zero_times_nonzero() {
    // Arrange
    let a = U256::ZERO;
    let b = U256::new(0xDEAD_BEEF, 0xCAFE, 0xBABE, 0x1234);

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert
    assert_eq!(result, [0u64; 8], "0 乘任意数宽乘结果应全零");
}

/// x × 0 = [0;8]
#[test]
fn mul_wide_fast_nonzero_times_zero() {
    // Arrange
    let a = U256::new(0xDEAD_BEEF, 0xCAFE, 0xBABE, 0x1234);
    let b = U256::ZERO;

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert
    assert_eq!(result, [0u64; 8], "任意数乘 0 宽乘结果应全零");
}

/// 1 × x = x（低 4 个 u64 = x.words，高 4 个 = 0）
#[test]
fn mul_wide_fast_one_times_x() {
    // Arrange
    let x = U256::new(0xDEAD_BEEF, 0xCAFE, 0xBABE, 0x1234);

    // Act
    let result = mul_wide_fast(&U256::ONE, &x);

    // Assert
    let expected = [x.words[0], x.words[1], x.words[2], x.words[3], 0, 0, 0, 0];
    assert_eq!(
        result, expected,
        "1 × x 宽乘结果应等于 x（低 4 个 u64），高 4 个为 0"
    );
}

/// x × 1 = x（交换律结合恒等验证）
#[test]
fn mul_wide_fast_x_times_one() {
    // Arrange
    let x = U256::new(0xDEAD_BEEF, 0xCAFE, 0xBABE, 0x1234);

    // Act
    let result = mul_wide_fast(&x, &U256::ONE);

    // Assert
    let expected = [x.words[0], x.words[1], x.words[2], x.words[3], 0, 0, 0, 0];
    assert_eq!(result, expected, "x × 1 宽乘结果应等于 x");
}

/// 交换律：a × b == b × a
#[test]
fn mul_wide_fast_commutative() {
    // Arrange
    let a = U256::new(0xCAFE, 0xBABE, 0x1234, 0x5678);
    let b = U256::new(0xDEAD, 0xBEEF, 0x9ABC, 0xDEF0);

    // Act
    let ab = mul_wide_fast(&a, &b);
    let ba = mul_wide_fast(&b, &a);

    // Assert
    assert_eq!(ab, ba, "宽乘应满足交换律");
}

/// 单 limb 乘法（b 仅最低位有值）
#[test]
fn mul_wide_fast_single_limb_b() {
    // Arrange
    let a = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);
    let b = U256::new(0xABCD, 0, 0, 0);

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert — 与 U256::mul_wide 一致
    let ref_result = a.mul_wide(&b).words;
    assert_eq!(result, ref_result, "单 limb b 宽乘应与 mul_wide 一致");
}

/// 单 limb 乘法（a 仅最低位有值）
#[test]
fn mul_wide_fast_single_limb_a() {
    // Arrange
    let a = U256::new(0xABCD, 0, 0, 0);
    let b = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert
    let ref_result = a.mul_wide(&b).words;
    assert_eq!(result, ref_result, "单 limb a 宽乘应与 mul_wide 一致");
}

/// 全 u64::MAX × 全 u64::MAX
#[test]
fn mul_wide_fast_max_times_max() {
    // Arrange
    let a = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);
    let b = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert
    let ref_result = a.mul_wide(&b).words;
    assert_eq!(result, ref_result, "全 MAX 宽乘应与 mul_wide 一致");
}

/// mul_wide_fast 与 U256::mul_wide 完全一致（通用不变量）
#[test]
fn mul_wide_fast_matches_u256_mul_wide() {
    // Arrange — 覆盖 i=0,1,2,3 四个循环层级
    let a = U256::new(
        0x0102_0304_0506_0708,
        0x090A_0B0C_0D0E_0F10,
        0x1112_1314_1516_1718,
        0x191A_1B1C_1D1E_1F20,
    );
    let b = U256::new(
        0x2122_2324_2526_2728,
        0x292A_2B2C_2D2E_2F30,
        0x3132_3334_3536_3738,
        0x393A_3B3C_3D3E_3F40,
    );

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert
    let ref_result = a.mul_wide(&b).words;
    assert_eq!(
        result, ref_result,
        "mul_wide_fast 应与 U256::mul_wide 完全一致"
    );
}

/// 覆盖 u128 carry 传播（中间 limb 进位到下一层）
#[test]
fn mul_wide_fast_carry_propagation() {
    // Arrange — a.words[0]=u64::MAX 保证第一轮就产生最大 carry
    let a = U256::new(u64::MAX, u64::MAX, 0, 0);
    let b = U256::new(u64::MAX, u64::MAX, 0, 0);

    // Act
    let result = mul_wide_fast(&a, &b);

    // Assert — (2^128-1) * (2^128-1) = 2^256 - 2^129 + 1
    // r[0] = 1, r[1] = u64::MAX - 1, r[2] = u64::MAX, r[3..7] = 0
    let ref_result = a.mul_wide(&b).words;
    assert_eq!(result, ref_result, "carry 传播结果应与 mul_wide 一致");
}
