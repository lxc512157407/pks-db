//! crypto/big_int/u256_helpers.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/big_int/u256_helpers.rs。
//! 覆盖目标：100%（from_bytes_be / to_bytes_be / to_hex / from_u32_slice / to_u32_slice + 错误分支）。
//!
//! 核心策略：roundtrip（from_bytes_be → to_bytes_be → 比对原始字节），
//! 以及字节序正确性（大端 vs 小端 words 映射）。

use pks_db::crypto::big_int::U256;
use proptest::prelude::*;

// ====================================================================
// from_bytes_be / to_bytes_be — roundtrip + 字节序
// ====================================================================

/// 全 32 字节 roundtrip 保持一致。
#[test]
fn from_to_bytes_be_roundtrip_32_bytes() {
    // Arrange — 非平凡 32 字节（含 0x00 和 0xFF）
    let original = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, //
        0x00, 0xff, 0x11, 0xee, 0x22, 0xdd, 0x33, 0xcc, //
        0x44, 0xbb, 0x55, 0xaa, 0x66, 0x99, 0x77, 0x88, //
        0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10, //
    ];

    // Act
    let u = U256::from_bytes_be(&original).expect("32 字节应合法");
    let back = u.to_bytes_be();

    // Assert — roundtrip 一致
    assert_eq!(back, original);
}

/// 空字节切片 → 零值（from_bytes_be 用零填充）。
#[test]
fn from_bytes_be_empty_yields_zero() {
    // Act
    let u = U256::from_bytes_be(&[]).expect("空切片应合法");

    // Assert
    assert!(u.is_zero());
    // to_bytes_be 全零
    assert_eq!(u.to_bytes_be(), [0u8; 32]);
}

/// 单字节 0x01 → words[0]=1（大端最低位映射到 words[0]）。
#[test]
fn from_bytes_be_single_byte_one() {
    // Act
    let u = U256::from_bytes_be(&[0x01]).expect("单字节应合法");

    // Assert — 大端：0x01 在最低位 → words[0] = 1
    assert_eq!(u.words[0], 1);
    assert_eq!(u.words[1], 0);
    assert_eq!(u.words[2], 0);
    assert_eq!(u.words[3], 0);
}

/// 单字节 0xFF → words[0]=0xFF。
#[test]
fn from_bytes_be_single_byte_ff() {
    let u = U256::from_bytes_be(&[0xFF]).expect("单字节应合法");
    assert_eq!(u.words[0], 0xFF);
}

/// 8 字节（1 个 u64）→ words[0] 精确映射。
#[test]
fn from_bytes_be_8_bytes_maps_to_words0() {
    // Arrange — 大端 0x0102030405060708
    let bytes = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];

    // Act
    let u = U256::from_bytes_be(&bytes).expect("8 字节应合法");

    // Assert — 大端 → words[0] = 0x0102030405060708
    assert_eq!(u.words[0], 0x0102_0304_0506_0708);
    assert_eq!(u.words[1], 0);
    assert_eq!(u.words[2], 0);
    assert_eq!(u.words[3], 0);
}

/// 32 字节精确填充 words[0..3]，验证大端→小端 words 映射。
#[test]
fn from_bytes_be_32_bytes_full_mapping() {
    // Arrange — 每 8 字节不同模式
    let bytes = [
        0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, // words[3] (高位)
        0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, 0xBB, // words[2]
        0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, // words[1]
        0xDD, 0xDD, 0xDD, 0xDD, 0xDD, 0xDD, 0xDD, 0xDD, // words[0] (低位)
    ];

    // Act
    let u = U256::from_bytes_be(&bytes).expect("32 字节应合法");

    // Assert — 大端：前 8 字节是最高位 words[3]，后 8 字节是最低位 words[0]
    assert_eq!(u.words[3], 0xAAAAAAAAAAAAAAAA);
    assert_eq!(u.words[2], 0xBBBBBBBBBBBBBBBB);
    assert_eq!(u.words[1], 0xCCCCCCCCCCCCCCCC);
    assert_eq!(u.words[0], 0xDDDDDDDDDDDDDDDD);
}

/// 33 字节 → ValidationError（超过 32 字节限制）。
#[test]
fn from_bytes_be_33_bytes_returns_error() {
    // Arrange
    let bytes = [0u8; 33];

    // Act
    let result = U256::from_bytes_be(&bytes);

    // Assert
    assert!(result.is_err());
    let err = result.unwrap_err();
    match err {
        pks_db::error::PksError::ValidationError(msg) => {
            assert!(
                msg.contains("32"),
                "错误消息应含 32 字节限制，实际 '{}'",
                msg
            );
            assert!(msg.contains("33"), "错误消息应含实际长度 33");
        }
        other => panic!("应为 ValidationError，实际 {:?}", other),
    }
}

// ====================================================================
// to_hex
// ====================================================================

/// to_hex 输出 64 字符十六进制（32 字节 → 64 hex chars）。
#[test]
fn to_hex_zero_is_64_zeros() {
    // Act
    let hex = U256::ZERO.to_hex();

    // Assert
    assert_eq!(hex.len(), 64);
    assert_eq!(hex, "0".repeat(64));
}

/// to_hex 输出大端序十六进制。
#[test]
fn to_hex_known_value_matches_be_bytes() {
    // Arrange — words[0]=0x0102 (大端最低位)
    let u = U256::new(0x0102, 0, 0, 0);

    // Act
    let hex = u.to_hex();

    // Assert — 大端：0x0102 在最后 4 字符，前面全是 0
    assert_eq!(hex.len(), 64);
    assert!(hex.ends_with("0102"));
    assert!(hex[..60].chars().all(|c| c == '0'));
}

/// to_hex 与 to_bytes_be 一致。
#[test]
fn to_hex_matches_to_bytes_be() {
    // Arrange
    let u = U256::new(0xDEAD_BEEF_CAFE_BABE, 0x1234, 0x5678, 0x9ABC);

    // Act
    let hex = u.to_hex();
    let bytes = u.to_bytes_be();
    let expected: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();

    // Assert
    assert_eq!(hex, expected);
}

// ====================================================================
// from_u32_slice / to_u32_slice — GPU shader 格式
// ====================================================================

/// 8 个 u32 → U256 roundtrip。
#[test]
fn from_to_u32_slice_roundtrip() {
    // Arrange — 非平凡 8 个 u32（小端序）
    let input: [u32; 8] = [
        0x00000001, 0x00000000, // words[0] = 0x0000000000000001
        0x00000000, 0x00000002, // words[1] = 0x0000000200000000
        0x00000003, 0x00000000, // words[2] = 0x0000000000000003
        0x00000000, 0x00000004, // words[3] = 0x0000000400000000
    ];

    // Act
    let u = U256::from_u32_slice(&input).expect("8 u32 应合法");
    let mut output = [0u32; 8];
    u.to_u32_slice(&mut output).expect("输出应合法");

    // Assert — roundtrip 一致
    assert_eq!(output, input);
}

/// from_u32_slice <8 → ValidationError。
#[test]
fn from_u32_slice_less_than_8_returns_error() {
    // Arrange
    let input = [1u32, 2, 3, 4, 5, 6, 7]; // 7 个

    // Act
    let result = U256::from_u32_slice(&input);

    // Assert
    assert!(result.is_err());
}

/// to_u32_slice 输出 <8 → ValidationError。
#[test]
fn to_u32_slice_less_than_8_returns_error() {
    // Arrange
    let u = U256::new(1, 0, 0, 0);
    let mut output = [0u32; 7]; // 太小

    // Act
    let result = u.to_u32_slice(&mut output);

    // Assert
    assert!(result.is_err());
}

/// from_u32_slice 精确映射验证：input[0] 是 words[0] 低位。
#[test]
fn from_u32_slice_mapping_words0_low_high() {
    // Arrange — input[0]=0xFFFFFFFF, input[1]=0x00000001
    let input: [u32; 8] = [0xFFFFFFFF, 0x00000001, 0, 0, 0, 0, 0, 0];

    // Act
    let u = U256::from_u32_slice(&input).expect("合法");

    // Assert — words[0] = (input[1] << 32) | input[0] = 0x00000001FFFFFFFF
    assert_eq!(u.words[0], 0x0000_0001_FFFF_FFFF);
}

/// 多于 8 个 u32 的切片也合法（只用前 8 个）。
#[test]
fn from_u32_slice_more_than_8_uses_first_8() {
    // Arrange
    let input: [u32; 10] = [1, 0, 0, 0, 0, 0, 0, 0, 99, 88];

    // Act
    let u = U256::from_u32_slice(&input).expect("≥8 应合法");

    // Assert — words[0] = 1, 忽略第 9、10 个
    assert_eq!(u.words[0], 1);
}

// ====================================================================
// 与 U256::new 的一致性
// ====================================================================

/// U256::new(a,b,c,d) 的 to_bytes_be 与手工大端字节一致。
#[test]
fn new_and_to_bytes_be_consistent() {
    // Arrange
    let u = U256::new(0x0102_0304_0506_0708, 0, 0, 0);

    // Act
    let bytes = u.to_bytes_be();

    // Assert — words[0] 是最低位，在 bytes 最后 8 字节（大端）
    // words[0]=0x0102030405060708 → bytes[24..32] = 01 02 03 04 05 06 07 08
    assert_eq!(
        &bytes[24..32],
        &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
    );
    // bytes[0..24] 全零
    assert!(bytes[..24].iter().all(|&b| b == 0));
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 任意 32 字节，from_bytes_be → to_bytes_be roundtrip 保持一致。
    #[test]
    fn bytes_be_roundtrip_arbitrary(bytes in prop::collection::vec(any::<u8>(), 0usize..=32)) {
        let u = U256::from_bytes_be(&bytes).unwrap();
        let back = u.to_bytes_be();

        // 右对齐比较：原始 bytes 右对齐到 32 字节后应等于 back
        let mut padded = [0u8; 32];
        padded[32 - bytes.len()..].copy_from_slice(&bytes);
        prop_assert_eq!(back, padded);
    }

    /// 任意 8 u32，from_u32_slice → to_u32_slice roundtrip 保持一致。
    #[test]
    fn u32_slice_roundtrip_arbitrary(v0: u32, v1: u32, v2: u32, v3: u32, v4: u32, v5: u32, v6: u32, v7: u32) {
        let input = [v0, v1, v2, v3, v4, v5, v6, v7];

        let u = U256::from_u32_slice(&input).unwrap();
        let mut output = [0u32; 8];
        u.to_u32_slice(&mut output).unwrap();

        prop_assert_eq!(output, input);
    }

    /// 任意 U256(words[0] 单 word 非零)，to_hex 末尾映射正确。
    #[test]
    fn to_hex_words0_mapping(w0: u64) {
        let u = U256::new(w0, 0, 0, 0);
        let hex = u.to_hex();

        // words[0] 在大端 hex 的最后 16 字符
        let expected_tail = format!("{:016x}", w0);
        prop_assert!(hex.ends_with(&expected_tail));
    }
}
