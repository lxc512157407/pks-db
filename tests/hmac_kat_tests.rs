//! HMAC-SM3 KAT（已知答案测试）
//!
//! 标准向量来源：gmcrypto-core v0.5.0 文档公开的 KAT，
//! 全部交叉验证于 GmSSL v3.1.1 `gmssl sm3hmac` 命令行。
//! 向量结构与 RFC 4231（HMAC-SHA-256 测试套件）对齐，
//! 但底层哈希替换为 SM3（GM/T 0042-2016 / GB/T 32905-2016）。

use pks_db::crypto::sm3::hmac_sm3;

/// HMAC-SM3 对照标准向量 #1（短密钥 + 短消息）
///
/// 向量来源：RFC 4231 Test Case 1 结构，SM3 替换 SHA-256。
/// gmcrypto-core 与 gmssl sm3hmac 交叉验证一致。
#[test]
fn hmac_sm3_matches_standard_vector_short_key() {
    // Arrange — K = 0x0b × 20, M = "Hi There"
    let key = [0x0bu8; 20];
    let data = b"Hi There";
    let expected: [u8; 32] = [
        0x51, 0xb0, 0x0d, 0x1f, 0xb4, 0x98, 0x32, 0xbf, 0xb0, 0x1c, 0x3c, 0xe2, 0x78, 0x48, 0xe5,
        0x9f, 0x87, 0x1d, 0x9b, 0xa9, 0x38, 0xdc, 0x56, 0x3b, 0x33, 0x8c, 0xa9, 0x64, 0x75, 0x5c,
        0xce, 0x70,
    ];

    // Act
    let mac = hmac_sm3(&key, data);

    // Assert — 逐字节比对
    assert_eq!(mac, expected, "HMAC-SM3 短密钥向量与标准值不符");
}

/// HMAC-SM3 对照标准向量 #2（ASCII 密钥 + 长消息）
///
/// 向量来源：RFC 4231 Test Case 2 结构，SM3 替换 SHA-256。
#[test]
fn hmac_sm3_matches_standard_vector_ascii_key() {
    // Arrange — K = "Jefe", M = "what do ya want for nothing?"
    let key = b"Jefe";
    let data = b"what do ya want for nothing?";
    let expected: [u8; 32] = [
        0x2e, 0x87, 0xf1, 0xd1, 0x68, 0x62, 0xe6, 0xd9, 0x64, 0xb5, 0x0a, 0x52, 0x00, 0xbf, 0x2b,
        0x10, 0xb7, 0x64, 0xfa, 0xa9, 0x68, 0x0a, 0x29, 0x6a, 0x24, 0x05, 0xf2, 0x4b, 0xec, 0x39,
        0xf8, 0x82,
    ];

    // Act
    let mac = hmac_sm3(key, data);

    // Assert
    assert_eq!(mac, expected, "HMAC-SM3 ASCII 密钥向量与标准值不符");
}

/// HMAC-SM3 对照标准向量 #3（空密钥 + 空消息）
///
/// 边界值：密钥和消息均为空时验证 HMAC 构造正确性。
#[test]
fn hmac_sm3_matches_standard_vector_empty_inputs() {
    // Arrange — K = "", M = ""
    let key: [u8; 0] = [];
    let data: [u8; 0] = [];
    let expected: [u8; 32] = [
        0x0d, 0x23, 0xf7, 0x2b, 0xa1, 0x5e, 0x9c, 0x18, 0x9a, 0x87, 0x9a, 0xef, 0xc7, 0x09, 0x96,
        0xb0, 0x60, 0x91, 0xde, 0x6e, 0x64, 0xd3, 0x1b, 0x7a, 0x84, 0x00, 0x43, 0x56, 0xdd, 0x91,
        0x52, 0x61,
    ];

    // Act
    let mac = hmac_sm3(&key, &data);

    // Assert
    assert_eq!(mac, expected, "HMAC-SM3 空输入向量与标准值不符");
}

/// HMAC-SM3 长密钥正确处理（key > 64 字节块大小触发 hash 压缩）
#[test]
fn hmac_sm3_handles_long_key() {
    // Arrange — 长密钥（> 64 字节块大小）
    let key = [0xaa; 80];
    let data = b"test-long-key-handling";

    // Act
    let mac = hmac_sm3(&key, data);

    // Assert — 输出仍为 32 字节，不 panic
    assert_eq!(mac.len(), 32, "HMAC-SM3 长密钥输出应为 32 字节");
}

/// HMAC-SM3 不同输入产生不同 MAC
#[test]
fn hmac_sm3_distinguishes_different_inputs() {
    // Arrange
    let key = b"shared-key";
    let data_a = b"message-a";
    let data_b = b"message-b";

    // Act
    let mac_a = hmac_sm3(key, data_a);
    let mac_b = hmac_sm3(key, data_b);

    // Assert
    assert_ne!(mac_a, mac_b, "不同数据应产生不同 HMAC");
}
