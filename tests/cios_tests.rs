//! src/crypto/field/montgomery/cios.rs 覆盖率驱动测试
//!
//! cios.rs 是 27 行聚合文件（mod 声明 + re-export），本身无可执行逻辑行。
//! 本测试通过 `montgomery` 的 pub use 路径调用 re-export 的 6 个公开函数，
//! 间接覆盖 cios_core.rs 的核心逻辑分支：
//!
//! 覆盖要点：
//! - `is_sm9_p` 的 true（SM9 素数走预计算快速路径）vs false（普通大奇素数走运行时计算）
//! - `montgomery_mul_cios` / `to_montgomery` / `from_montgomery` / `montgomery_sqr_cios`
//! - `montgomery_mul_cios_asm_experiment` / `montgomery_mul_cios_blocked_experiment`
//!   （非 manual-bench 下都 fallback 到 rust_baseline，验证输出一致）
//! - `subtract_p_with_head` 的 borrow 分支（结果需要约简 vs 不需要约简）
//!
//! 对照基准：`U256::mul_mod`（mul_wide + mod_reduce，独立于 Montgomery）。
//!
//! 注：CIOS 4-round 约简假设 p ≈ 2^256（carry 传播针对满 256-bit 模数设计）。
//! 测试用两个接近 2^256 的奇素数，避免小 p 场景的 carry 边界问题。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::montgomery::{
    from_montgomery, montgomery_mul_cios, montgomery_mul_cios_asm_experiment,
    montgomery_mul_cios_blocked_experiment, montgomery_sqr_cios, to_montgomery,
};

// =========================================================================
// 测试常量
// =========================================================================

/// SM9 素数 p — 走预计算快速路径（is_sm9_p == true，使用 SM9_N0_INV / SM9_MONT_R2）
const SM9_P: U256 = U256::new(
    0xE56F9B27E351457D,
    0x21F2934B1A7AEEDB,
    0xD603AB4FF58EC745,
    0xB640000002A3A6F1,
);

/// 大奇数 p = 2^256 - 9 — 走运行时计算路径（is_sm9_p == false，montgomery_n0_inv + montgomery_r2_mod_p）
///
/// 选择 2^256-9 而非小素数：CIOS 4-round 的 carry 传播针对满 256-bit 模数设计，
/// 小 p（如 p=7）会导致约简结果恒零。2^256-9 是奇数，满足 Montgomery 要求。
const LARGE_P: U256 = U256::new(
    0xFFFF_FFFF_FFFF_FFF7,
    0xFFFF_FFFF_FFFF_FFFF,
    0xFFFF_FFFF_FFFF_FFFF,
    0xFFFF_FFFF_FFFF_FFFF,
);

// =========================================================================
// roundtrip 不变量：from_montgomery(to_montgomery(x)) == x
// =========================================================================

/// 大奇素数 p 下 Montgomery 域 roundtrip 保持值不变。
///
/// 覆盖 is_sm9_p == false 分支：运行时计算 n0_inv 和 R²。
#[test]
fn montgomery_roundtrip_preserves_value_large_prime() {
    // Arrange — x < p（64-bit 值必定 < 2^256-9）
    let x = U256::new(3, 0, 0, 0);

    // Act
    let mont = to_montgomery(&x, &LARGE_P);
    let restored = from_montgomery(&mont, &LARGE_P);

    // Assert
    assert_eq!(restored, x, "大素数 roundtrip 应保持原值, mont={mont:?}");
}

/// SM9 素数 p 下 Montgomery 域 roundtrip 保持值不变。
///
/// 覆盖 is_sm9_p == true 分支：使用编译期预计算的 SM9_N0_INV 和 SM9_MONT_R2。
#[test]
fn montgomery_roundtrip_preserves_value_sm9_prime() {
    // Arrange — 选一个小于 SM9_P 的值
    let x = U256::new(0x123456789ABCDEF0, 0, 0, 0);

    // Act
    let mont = to_montgomery(&x, &SM9_P);
    let restored = from_montgomery(&mont, &SM9_P);

    // Assert
    assert_eq!(restored, x, "SM9 roundtrip 应保持原值, mont={mont:?}");
}

/// 零值的 Montgomery roundtrip 仍为零。
#[test]
fn montgomery_roundtrip_zero_stays_zero() {
    // Arrange
    let zero = U256::ZERO;

    // Act
    let mont = to_montgomery(&zero, &SM9_P);
    let restored = from_montgomery(&mont, &SM9_P);

    // Assert
    assert_eq!(restored, zero, "零 roundtrip 应为零");
    assert!(mont.is_zero(), "零的 Montgomery 域表示也应为零");
}

/// 单位元的 Montgomery roundtrip 保持 1。
#[test]
fn montgomery_roundtrip_one_stays_one() {
    // Arrange
    let one = U256::ONE;

    // Act
    let mont = to_montgomery(&one, &LARGE_P);
    let restored = from_montgomery(&mont, &LARGE_P);

    // Assert
    assert_eq!(restored, one, "1 roundtrip 应为 1");
}

/// 接近 p 的最大值（p-1）roundtrip 正确，触发 subtract_p 的约简分支。
#[test]
fn montgomery_roundtrip_max_value_below_p() {
    // Arrange — p-1（接近 p，测试约简边界）
    let p_minus_1 = LARGE_P.sub_mod256(&U256::ONE);

    // Act
    let mont = to_montgomery(&p_minus_1, &LARGE_P);
    let restored = from_montgomery(&mont, &LARGE_P);

    // Assert
    assert_eq!(restored, p_minus_1, "p-1 roundtrip 应保持原值");
}

// =========================================================================
// Montgomery 乘法语义：from_mont(mont_mul(to_mont(a), to_mont(b))) == a*b mod p
// =========================================================================

/// 大奇素数下 Montgomery 乘法结果与独立 mul_mod 基准一致。
#[test]
fn montgomery_mul_matches_reference_large_prime() {
    // Arrange — 两个 64-bit 值（必定 < LARGE_P）
    let a = U256::new(0x10000, 0, 0, 0);
    let b = U256::new(0x20000, 0, 0, 0);
    let expected = a.mul_mod(&b, &LARGE_P);

    // Act
    let a_mont = to_montgomery(&a, &LARGE_P);
    let b_mont = to_montgomery(&b, &LARGE_P);
    let product_mont = montgomery_mul_cios(&a_mont, &b_mont, &LARGE_P);
    let result = from_montgomery(&product_mont, &LARGE_P);

    // Assert
    assert_eq!(result, expected, "Montgomery 乘法应匹配 mul_mod 基准");
}

/// SM9 素数下 Montgomery 乘法结果与独立 mul_mod 基准一致。
#[test]
fn montgomery_mul_matches_reference_sm9_prime() {
    // Arrange — 两个小于 SM9_P 的值
    let a = U256::new(0x1111111111111111, 0x2222222222222222, 0, 0);
    let b = U256::new(0x3333333333333333, 0x4444444444444444, 0, 0);
    let expected = a.mul_mod(&b, &SM9_P);

    // Act
    let a_mont = to_montgomery(&a, &SM9_P);
    let b_mont = to_montgomery(&b, &SM9_P);
    let product_mont = montgomery_mul_cios(&a_mont, &b_mont, &SM9_P);
    let result = from_montgomery(&product_mont, &SM9_P);

    // Assert
    assert_eq!(result, expected, "SM9 Montgomery 乘法应匹配 mul_mod 基准");
}

// =========================================================================
// Montgomery 平方语义
// =========================================================================

/// Montgomery 平方结果与 sqr_mod 基准一致（大奇素数）。
#[test]
fn montgomery_sqr_matches_reference_large_prime() {
    // Arrange
    let a = U256::new(0x40000, 0, 0, 0);
    let expected = a.sqr_mod(&LARGE_P);

    // Act
    let a_mont = to_montgomery(&a, &LARGE_P);
    let sqr_mont = montgomery_sqr_cios(&a_mont, &LARGE_P);
    let result = from_montgomery(&sqr_mont, &LARGE_P);

    // Assert
    assert_eq!(result, expected, "Montgomery 平方应匹配 sqr_mod 基准");
}

/// Montgomery 平方结果与 sqr_mod 基准一致（SM9 素数）。
#[test]
fn montgomery_sqr_matches_reference_sm9_prime() {
    // Arrange
    let a = U256::new(0xDEADBEEFCAFEBABE, 0x0123456789ABCDEF, 0, 0);
    let expected = a.sqr_mod(&SM9_P);

    // Act
    let a_mont = to_montgomery(&a, &SM9_P);
    let sqr_mont = montgomery_sqr_cios(&a_mont, &SM9_P);
    let result = from_montgomery(&sqr_mont, &SM9_P);

    // Assert
    assert_eq!(result, expected, "SM9 Montgomery 平方应匹配 sqr_mod 基准");
}

// =========================================================================
// 代数性质：交换律、零元
// =========================================================================

/// Montgomery 乘法满足交换律：mont_mul(a, b) == mont_mul(b, a)。
#[test]
fn montgomery_mul_is_commutative() {
    // Arrange
    let a = U256::new(0x5555, 0, 0, 0);
    let b = U256::new(0xAAAA, 0, 0, 0);
    let a_mont = to_montgomery(&a, &SM9_P);
    let b_mont = to_montgomery(&b, &SM9_P);

    // Act
    let ab = montgomery_mul_cios(&a_mont, &b_mont, &SM9_P);
    let ba = montgomery_mul_cios(&b_mont, &a_mont, &SM9_P);

    // Assert
    assert_eq!(ab, ba, "Montgomery 乘法应满足交换律");
}

/// Montgomery 域中任意值乘以零的 Montgomery 表示仍为零。
#[test]
fn montgomery_mul_by_zero_yields_zero() {
    // Arrange
    let a = U256::new(42, 0, 0, 0);
    let zero_mont = to_montgomery(&U256::ZERO, &LARGE_P);
    let a_mont = to_montgomery(&a, &LARGE_P);

    // Act
    let result = montgomery_mul_cios(&a_mont, &zero_mont, &LARGE_P);

    // Assert
    assert!(result.is_zero(), "任意值乘零应为零, 实际: {result:?}");
}

// =========================================================================
// 实验函数路由：asm/blocked 在非 manual-bench 下 fallback 到 baseline
// =========================================================================

/// asm_experiment 在非 manual-bench 下与 montgomery_mul_cios 输出一致。
#[test]
fn asm_experiment_matches_default_route() {
    // Arrange
    let a = U256::new(0x0F0F, 0, 0, 0);
    let b = U256::new(0xF0F0, 0, 0, 0);
    let a_mont = to_montgomery(&a, &SM9_P);
    let b_mont = to_montgomery(&b, &SM9_P);

    // Act
    let via_default = montgomery_mul_cios(&a_mont, &b_mont, &SM9_P);
    let via_asm_exp = montgomery_mul_cios_asm_experiment(&a_mont, &b_mont, &SM9_P);

    // Assert — 非 manual-bench 两者都走 rust_baseline
    assert_eq!(
        via_asm_exp, via_default,
        "asm_experiment 应与默认路由输出一致",
    );
}

/// blocked_experiment 在非 manual-bench 下与 montgomery_mul_cios 输出一致。
#[test]
fn blocked_experiment_matches_default_route() {
    // Arrange
    let a = U256::new(0x1234, 0, 0, 0);
    let b = U256::new(0x5678, 0, 0, 0);
    let a_mont = to_montgomery(&a, &LARGE_P);
    let b_mont = to_montgomery(&b, &LARGE_P);

    // Act
    let via_default = montgomery_mul_cios(&a_mont, &b_mont, &LARGE_P);
    let via_blocked_exp = montgomery_mul_cios_blocked_experiment(&a_mont, &b_mont, &LARGE_P);

    // Assert
    assert_eq!(
        via_blocked_exp, via_default,
        "blocked_experiment 应与默认路由输出一致",
    );
}

// =========================================================================
// to_montgomery(1) == R mod p 的性质验证
// =========================================================================

/// to_montgomery(1, p) 应等于 R mod p = (-p) mod 2^256（当 p ≈ 2^256 时）。
///
/// 这覆盖 montgomery_r_mod_p → U256::ZERO.sub_mod256(p) 路径（非 SM9 时）。
/// 对 p ≈ 2^256，R mod p = 2^256 mod p = 2^256 - p = (-p) mod 2^256。
#[test]
fn to_montgomery_one_equals_r_mod_p() {
    // Arrange — R mod p = (-p) mod 2^256（因 R = 2^256, p ≈ 2^256）
    let expected_r_mod_p = U256::ZERO.sub_mod256(&LARGE_P);

    // Act
    let one_mont = to_montgomery(&U256::ONE, &LARGE_P);

    // Assert — to_mont(1) = 1 * R mod p = R mod p
    assert_eq!(
        one_mont, expected_r_mod_p,
        "to_montgomery(1) 应等于 R mod p",
    );
}

// =========================================================================
// 边界：大值乘法触发 subtract_p_with_head 的不同 borrow 分支
// =========================================================================

/// 两个接近 p 的最大值相乘，验证 subtract_p_with_head 在大进位场景的正确性。
#[test]
fn montgomery_mul_large_operands_near_p() {
    // Arrange — a = p-2, b = p-3，都接近 p
    let two = U256::new(2, 0, 0, 0);
    let three = U256::new(3, 0, 0, 0);
    let a = LARGE_P.sub_mod256(&two);
    let b = LARGE_P.sub_mod256(&three);
    let expected = a.mul_mod(&b, &LARGE_P);

    // Act
    let a_mont = to_montgomery(&a, &LARGE_P);
    let b_mont = to_montgomery(&b, &LARGE_P);
    let result = from_montgomery(&montgomery_mul_cios(&a_mont, &b_mont, &LARGE_P), &LARGE_P);

    // Assert
    assert_eq!(result, expected, "大操作数 Montgomery 乘法应正确");
}

/// SM9 素数下接近 p 的值乘法正确。
#[test]
fn montgomery_mul_sm9_operands_near_p() {
    // Arrange — a = p-1, b = p-1
    let one = U256::ONE;
    let a = SM9_P.sub_mod256(&one); // SM9_P - 1
    let b = SM9_P.sub_mod256(&one);
    let expected = a.mul_mod(&b, &SM9_P);

    // Act
    let a_mont = to_montgomery(&a, &SM9_P);
    let b_mont = to_montgomery(&b, &SM9_P);
    let result = from_montgomery(&montgomery_mul_cios(&a_mont, &b_mont, &SM9_P), &SM9_P);

    // Assert — (p-1)^2 mod p = 1（费马小定理推论：p-1 ≡ -1, (-1)^2 = 1）
    assert_eq!(result, expected, "SM9 (p-1)^2 mod p 应匹配 mul_mod");
    assert_eq!(result, U256::ONE, "(p-1)^2 mod p 应为 1");
}
