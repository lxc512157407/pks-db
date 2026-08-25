#![cfg(feature = "crypto-gm")]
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
    let derived = kdf(z, 32).unwrap();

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
    let derived = kdf(z, 48).unwrap();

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
    let klen_32 = kdf(key_material, 32).unwrap();
    let klen_64 = kdf(key_material, 64).unwrap();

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
    let derived = kdf(key_material, requested_len).unwrap();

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
    let derived_a = kdf(material_a, 32).unwrap();
    let derived_b = kdf(material_b, 32).unwrap();

    // Assert
    assert_ne!(derived_a, derived_b, "不同密钥材料应产生不同 KDF 输出");
}

// ============================================================================
// KDF 边界值测试（覆盖 out_len 极限和空材料）
// ============================================================================

/// KDF out_len=0 返回空向量（div_ceil(0,32)=0，循环不执行）
#[test]
fn kdf_zero_length_returns_empty() {
    // Arrange
    let key_material = b"test-material";
    // Act
    let derived = kdf(key_material, 0).unwrap();
    // Assert
    assert!(derived.is_empty(), "KDF(Z, 0) 应返回空向量");
}

/// KDF out_len=1 单块截断至 1 字节
#[test]
fn kdf_one_byte_output() {
    // Arrange
    let key_material = b"test";
    let mut input = Vec::from(key_material);
    input.extend_from_slice(&1u32.to_be_bytes());
    let full_hash = Sm3Hash::hash(&input);
    // Act
    let derived = kdf(key_material, 1).unwrap();
    // Assert
    assert_eq!(derived.len(), 1, "out_len=1 应精确输出 1 字节");
    assert_eq!(derived[0], full_hash[0], "应为完整 SM3 输出的首字节");
}

/// KDF out_len=31 单块截断（div_ceil 边界：刚好不足 32）
#[test]
fn kdf_31_bytes_single_block_truncation() {
    // Arrange
    let key_material = b"boundary-31";
    // Act
    let derived_31 = kdf(key_material, 31).unwrap();
    let derived_32 = kdf(key_material, 32).unwrap();
    // Assert — 31 字节应等于 32 字节的前 31 字节
    assert_eq!(derived_31.len(), 31);
    assert_eq!(
        &derived_31[..],
        &derived_32[..31],
        "KDF(Z,31) 应为 KDF(Z,32) 的前 31 字节"
    );
}

/// KDF out_len=33 跨块截断（div_ceil 边界：刚好超过 32）
#[test]
fn kdf_33_bytes_two_block_truncation() {
    // Arrange
    let key_material = b"boundary-33";
    // Act
    let derived_33 = kdf(key_material, 33).unwrap();
    let derived_64 = kdf(key_material, 64).unwrap();
    // Assert — 33 字节应等于 64 字节的前 33 字节
    assert_eq!(derived_33.len(), 33);
    assert_eq!(
        &derived_33[..],
        &derived_64[..33],
        "KDF(Z,33) 应为 KDF(Z,64) 的前 33 字节"
    );
}

/// KDF out_len=65 三块截断（div_ceil 边界：刚好超过 64）
#[test]
fn kdf_65_bytes_three_block_truncation() {
    // Arrange
    let key_material = b"boundary-65";
    // Act
    let derived_65 = kdf(key_material, 65).unwrap();
    let derived_96 = kdf(key_material, 96).unwrap();
    // Assert
    assert_eq!(derived_65.len(), 65);
    assert_eq!(
        &derived_65[..],
        &derived_96[..65],
        "KDF(Z,65) 应为 KDF(Z,96) 的前 65 字节"
    );
}

/// KDF 空密钥材料仍可正常派生
#[test]
fn kdf_empty_key_material_works() {
    // Arrange
    let key_material: &[u8] = &[];
    // Act
    let derived = kdf(key_material, 32).unwrap();
    // Assert
    assert_eq!(derived.len(), 32, "空材料也应产生 32 字节输出");
}

/// KDF 大输出（1024 字节 = 32 轮）验证不 panic
#[test]
fn kdf_large_output_no_panic() {
    // Arrange
    let key_material = b"stress-test";
    // Act
    let derived = kdf(key_material, 1024).unwrap();
    // Assert
    assert_eq!(derived.len(), 1024, "大输出长度应精确匹配");
}

/// KDF 相同输入确定性
#[test]
fn kdf_deterministic_same_input_same_output() {
    // Arrange
    let key_material = b"deterministic-test";
    // Act
    let a = kdf(key_material, 64).unwrap();
    let b = kdf(key_material, 64).unwrap();
    // Assert
    assert_eq!(a, b, "相同输入应产生相同输出");
}

/// KDF 计数器从 1 开始（非 0）：验证 ct=1 对应首 32 字节
#[test]
fn kdf_counter_starts_at_one() {
    // Arrange
    let key_material = b"counter-start-test";
    let mut input_ct1 = Vec::from(key_material);
    input_ct1.extend_from_slice(&1u32.to_be_bytes());
    let hash_ct1 = Sm3Hash::hash(&input_ct1);
    // 验证 ct=0 对应的输出不会出现
    let mut input_ct0 = Vec::from(key_material);
    input_ct0.extend_from_slice(&0u32.to_be_bytes());
    let hash_ct0 = Sm3Hash::hash(&input_ct0);
    // Act
    let derived = kdf(key_material, 32).unwrap();
    // Assert
    assert_eq!(derived, hash_ct1, "KDF 计数器应从 1 开始");
    assert_ne!(derived, hash_ct0, "KDF 不应从 ct=0 开始");
}

// ============================================================================
// KDF proptest 不变量测试
// ============================================================================

#[cfg(test)]
mod proptest_invariants {
    use pks_db::crypto::kdf::kdf;
    use pks_db::crypto::sm3::Sm3Hash;
    use proptest::prelude::*;

    proptest! {
        /// 不变量 1: 输出长度始终等于请求长度
        #[test]
        fn kdf_output_length_always_matches(
            material in prop::collection::vec(any::<u8>(), 0..128),
            out_len in 0usize..512,
        ) {
            let derived = kdf(&material, out_len).unwrap();
            assert_eq!(derived.len(), out_len,
                "KDF 输出长度应等于请求长度 (material_len={}, out_len={})",
                material.len(), out_len);
        }

        /// 不变量 2: 前缀一致性 — KDF(Z, N) 等于 KDF(Z, M) 的前 N 字节 (N <= M)
        #[test]
        fn kdf_prefix_consistency(
            material in prop::collection::vec(any::<u8>(), 0..64),
            n in 0usize..64,
            m in 0usize..64,
        ) {
            prop_assume!(n <= m);
            let short = kdf(&material, n).unwrap();
            let long = kdf(&material, m).unwrap();
            assert_eq!(&short[..], &long[..n],
                "KDF(Z,{}) 应为 KDF(Z,{}) 的前 {} 字节", n, m, n);
        }

        /// 不变量 3: 确定性 — 相同输入多次调用结果一致
        #[test]
        fn kdf_deterministic(
            material in prop::collection::vec(any::<u8>(), 0..64),
            out_len in 0usize..128,
        ) {
            let a = kdf(&material, out_len).unwrap();
            let b = kdf(&material, out_len).unwrap();
            assert_eq!(a, b, "KDF 必须是确定性的");
        }

        /// 不变量 4: 不同材料产生不同输出（高概率）
        #[test]
        fn kdf_different_material_different_output(
            a in prop::collection::vec(any::<u8>(), 1..32),
            b in prop::collection::vec(any::<u8>(), 1..32),
        ) {
            prop_assume!(a != b);
            let out_a = kdf(&a, 32).unwrap();
            let out_b = kdf(&b, 32).unwrap();
            assert_ne!(out_a, out_b,
                "不同密钥材料应产生不同 KDF 输出 (len_a={}, len_b={})",
                a.len(), b.len());
        }

        /// 不变量 5: 计数器模式 — 第二块对应的独立 SM3 验证
        #[test]
        fn kdf_counter_mode_block_verification(
            material in prop::collection::vec(any::<u8>(), 0..32),
            extra_blocks in 1usize..4,
        ) {
            // 请求 extra_blocks*32 + 10 字节，验证每个块的 SM3
            let out_len = extra_blocks * 32 + 10;
            let derived = kdf(&material, out_len).unwrap();
            for block_idx in 0..extra_blocks {
                let mut expected_input = material.clone();
                expected_input.extend_from_slice(&((block_idx + 1) as u32).to_be_bytes());
                let expected_block = Sm3Hash::hash(&expected_input);
                let start = block_idx * 32;
                assert_eq!(&derived[start..start + 32], &expected_block[..],
                    "KDF 第 {} 块应等于 SM3(Z || ct={})", block_idx + 1, block_idx + 1);
            }
        }
    }
}
