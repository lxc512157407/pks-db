//! KDF（密钥派生函数）KAT（已知答案测试）
//!
//! GM/T 0003-2012 / GM/T 0009 定义的基于 SM3 的计数器模式 KDF：
//!   KDF(Z, klen) = SM3(Z || ct=1) || SM3(Z || ct=2) || ... 截断至 klen 字节
//!
//! 验证策略：SM3 已通过 GB/T 32905-2016 KAT 独立验证（空串 + "abc" 向量）。
//! 本测试用 SM3 KAT 已验证的实现独立计算各轮哈希，与 KDF 输出逐字节比对。
//! 这验证了 KDF 的计数器模式逻辑（ct 从 1 开始、大端 32 位、拼接顺序、截断），
//! 而非循环验证（SM3 和 KDF 是完全独立的代码路径）。

use pks_db::crypto::kdf::kdf;
use pks_db::crypto::sm3::Sm3Hash;

/// KDF 单轮输出 = SM3(Z || ct=1)
///
/// 验证 KDF 第一轮计数器从 1 开始（非 0），大端 32 位拼接。
#[test]
fn kdf_single_block_matches_sm3_counter_1() {
    // Arrange — 使用 SM3 KAT 已验证的输入
    let z = b"abc";

    // 独立计算 SM3(Z || ct=1)，ct = 0x00000001 大端
    let mut input = Vec::from(z);
    input.extend_from_slice(&1u32.to_be_bytes());
    let expected = Sm3Hash::hash(&input);

    // Act
    let derived = kdf(z, 32);

    // Assert — KDF 第一轮应精确等于 SM3(Z || ct=1)
    assert_eq!(derived, expected, "KDF(Z,32) 应等于 SM3(Z || ct=1)");
}

/// KDF 多轮输出 = SM3(Z||ct=1) || SM3(Z||ct=2) 截断
///
/// 验证计数器递增和多轮拼接 + 截断逻辑。
#[test]
fn kdf_multi_block_matches_sm3_counter_sequence() {
    // Arrange
    let z = b"shared-secret";

    // 独立计算两轮 SM3
    let mut input1 = Vec::from(z);
    input1.extend_from_slice(&1u32.to_be_bytes());
    let block1 = Sm3Hash::hash(&input1);

    let mut input2 = Vec::from(z);
    input2.extend_from_slice(&2u32.to_be_bytes());
    let block2 = Sm3Hash::hash(&input2);

    // 拼接后截断至 48 字节（32 + 16）
    let mut expected = Vec::with_capacity(48);
    expected.extend_from_slice(&block1);
    expected.extend_from_slice(&block2[..16]);

    // Act
    let derived = kdf(z, 48);

    // Assert
    assert_eq!(
        derived, expected,
        "KDF(Z,48) 应等于 SM3(Z||ct=1) || SM3(Z||ct=2)[:16]"
    );
}

/// KDF 计数器模式前缀一致性（klen=64 的前 32 字节 = klen=32 的输出）
#[test]
fn kdf_counter_mode_prefix_consistent() {
    // Arrange
    let key_material = b"prefix-consistency-test-material";

    // Act
    let klen_32 = kdf(key_material, 32);
    let klen_64 = kdf(key_material, 64);

    // Assert — 计数器模式：前缀可叠加
    assert_eq!(&klen_32[..], &klen_64[..32], "KDF 计数器模式前缀应一致");
}

/// KDF 输出长度精确匹配请求
#[test]
fn kdf_output_length_matches_request() {
    // Arrange
    let key_material = b"shared-secret-key-material";
    let requested_len = 48;

    // Act
    let derived = kdf(key_material, requested_len);

    // Assert
    assert_eq!(derived.len(), requested_len, "KDF 输出长度应精确匹配请求");
}

/// KDF 不同密钥材料产生不同输出
#[test]
fn kdf_distinguishes_different_material() {
    // Arrange
    let material_a = b"material-a";
    let material_b = b"material-b";

    // Act
    let derived_a = kdf(material_a, 32);
    let derived_b = kdf(material_b, 32);

    // Assert
    assert_ne!(derived_a, derived_b, "不同密钥材料应产生不同 KDF 输出");
}
