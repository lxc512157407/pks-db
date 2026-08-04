//! crypto/kdf.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/kdf.rs（基于 SM3 的计数器模式 KDF）。
//! 覆盖目标：100%（kdf 函数全分支：rounds=0/1/2+、truncate、counter 大端拼接）。
//!
//! 注：tests/kdf_kat_tests.rs 已覆盖单轮 KAT（counter=1 精确匹配）。
//! 本文件补边界：out_len=0、多轮拼接、非 32 倍数截断、独立 SM3 逐轮比对。
//!
//! 验证策略（与 KAT 一致）：独立用 Sm3Hash::hash 计算各轮期望值，
//! 与 kdf 输出逐字节比对，验证计数器模式逻辑而非循环验证。

use crate::crypto::kdf::kdf;
use crate::crypto::sm3::Sm3Hash;
use proptest::prelude::*;

/// 独立计算第 n 轮（counter=n，大端 32 位）的 SM3(Z || ct=n)。
fn expected_round(key_material: &[u8], counter: u32) -> [u8; 32] {
    let mut input = Vec::with_capacity(key_material.len() + 4);
    input.extend_from_slice(key_material);
    input.extend_from_slice(&counter.to_be_bytes());
    Sm3Hash::hash(&input)
}

// ====================================================================
// 边界：out_len = 0
// ====================================================================

/// out_len=0 → rounds=div_ceil(0,32)=0 → 循环不执行 → 返回空 Vec。
#[test]
fn kdf_zero_out_len_returns_empty() {
    // Act
    let result = kdf(b"material", 0).unwrap();

    // Assert
    assert!(result.is_empty(), "out_len=0 应返回空 Vec");
}

// ====================================================================
// 单轮（out_len ≤ 32）
// ====================================================================

/// out_len=32 → 单轮，等于 SM3(Z || ct=1)。
#[test]
fn kdf_single_round_matches_sm3_counter_1() {
    // Arrange
    let z = b"shared-secret";

    // Act
    let derived = kdf(z, 32).unwrap();

    // Assert
    assert_eq!(derived.len(), 32);
    assert_eq!(derived, expected_round(z, 1));
}

/// out_len=10 → 单轮后截断到 10 字节（counter 仍只跑 1 轮）。
#[test]
fn kdf_truncates_within_single_block() {
    // Arrange
    let z = b"key";
    let full = expected_round(z, 1);

    // Act
    let derived = kdf(z, 10).unwrap();

    // Assert — 前 10 字节等于单轮哈希的前 10 字节
    assert_eq!(derived.len(), 10);
    assert_eq!(&derived[..], &full[..10]);
}

/// out_len=1 → 单轮后截断到 1 字节（最小非零）。
#[test]
fn kdf_out_len_one_yields_single_byte() {
    // Act
    let derived = kdf(b"z", 1).unwrap();

    // Assert
    assert_eq!(derived.len(), 1);
    let full = expected_round(b"z", 1);
    assert_eq!(derived[0], full[0]);
}

// ====================================================================
// 多轮（out_len > 32）
// ====================================================================

/// out_len=64 → 两轮拼接，等于 SM3(Z||ct=1) || SM3(Z||ct=2)。
#[test]
fn kdf_two_rounds_concatenates() {
    // Arrange
    let z = b"derivation-input";

    // Act
    let derived = kdf(z, 64).unwrap();

    // Assert
    assert_eq!(derived.len(), 64);
    let mut expected = Vec::new();
    expected.extend_from_slice(&expected_round(z, 1));
    expected.extend_from_slice(&expected_round(z, 2));
    assert_eq!(derived, expected);
}

/// out_len=33 → 两轮，第二轮只用 1 字节（跨块边界截断）。
#[test]
fn kdf_cross_block_boundary_uses_one_byte_of_second_round() {
    // Arrange
    let z = b"x";

    // Act
    let derived = kdf(z, 33).unwrap();

    // Assert — 第 33 字节等于第二轮哈希的第 1 字节
    assert_eq!(derived.len(), 33);
    assert_eq!(derived[..32], expected_round(z, 1)[..]);
    assert_eq!(derived[32], expected_round(z, 2)[0]);
}

/// out_len=96 → 三轮，验证 counter 从 1 递增到 3。
#[test]
fn kdf_three_rounds_counter_increments() {
    // Arrange
    let z = b"three-round-material";

    // Act
    let derived = kdf(z, 96).unwrap();

    // Assert
    assert_eq!(derived.len(), 96);
    let mut expected = Vec::new();
    for ct in 1..=3u32 {
        expected.extend_from_slice(&expected_round(z, ct));
    }
    assert_eq!(derived, expected);
}

// ====================================================================
// 确定性 + 一致性
// ====================================================================

/// 相同输入两次调用结果一致（确定性）。
#[test]
fn kdf_is_deterministic_same_input() {
    // Act
    let a = kdf(b"seed", 50).unwrap();
    let b = kdf(b"seed", 50).unwrap();

    // Assert
    assert_eq!(a, b, "相同输入应产出相同密钥");
}

/// 不同 key_material 产出不同密钥（抗碰撞性，非相等）。
#[test]
fn kdf_different_material_yields_different_keys() {
    // Act
    let a = kdf(b"material-A", 32).unwrap();
    let b = kdf(b"material-B", 32).unwrap();

    // Assert — 不同输入不应产出相同 32 字节哈希
    assert_ne!(a, b);
}

/// 空 key_material 也能正常派生（不 panic）。
#[test]
fn kdf_empty_material_does_not_panic() {
    // Act
    let derived = kdf(b"", 32).unwrap();

    // Assert — 等于 SM3(ct=1 大端) 单轮
    assert_eq!(derived.len(), 32);
    let mut input = Vec::new();
    input.extend_from_slice(&1u32.to_be_bytes());
    assert_eq!(derived, Sm3Hash::hash(&input));
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 任意 out_len，kdf 输出长度恒等于 out_len。
    #[test]
    fn kdf_output_length_always_matches(out_len in 0usize..256) {
        let derived = kdf(b"proptest-material", out_len).unwrap();

        prop_assert_eq!(derived.len(), out_len);
    }

    /// 任意 out_len，输出前 min(out_len,32) 字节恒等于第一轮哈希前缀。
    #[test]
    fn kdf_first_block_prefix_always_matches(out_len in 0usize..32) {
        let z = b"prefix-check";
        let derived = kdf(z, out_len).unwrap();
        let first_round = expected_round(z, 1);

        if out_len > 0 {
            prop_assert_eq!(&derived[..], &first_round[..out_len]);
        } else {
            prop_assert!(derived.is_empty());
        }
    }

    /// 任意 key_material，相同输入两次派生恒相等（确定性）。
    #[test]
    fn kdf_deterministic_arbitrary_material(key in "[a-z]{1,20}") {
        let a = kdf(key.as_bytes(), 64).unwrap();
        let b = kdf(key.as_bytes(), 64).unwrap();

        prop_assert_eq!(a, b);
    }
}
