//! Crypto 模块边界异常值测试
//!
//! 测试目标：发现 Crypto 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - SM3 哈希边界
//!   - SM4 加密边界
//!   - 大数运算边界
//!   - 错误处理
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

#[cfg(test)]
mod sm3_hash_tests {
    use pks_db::crypto::sm3::Sm3Hash;

    /// 测试：空消息哈希
    #[test]
    fn test_sm3_empty_message() {
        let result = Sm3Hash::hash(b"");
        assert_eq!(result.len(), 32, "SM3 哈希应为 32 字节");
    }

    /// 测试：单字节消息哈希
    #[test]
    fn test_sm3_single_byte() {
        let result = Sm3Hash::hash(b"a");
        assert_eq!(result.len(), 32, "SM3 哈希应为 32 字节");
    }

    /// 测试：标准消息哈希
    #[test]
    fn test_sm3_standard_message() {
        let result = Sm3Hash::hash(b"abc");
        assert_eq!(result.len(), 32, "SM3 哈希应为 32 字节");
    }

    /// 测试：64 字节消息（一个块）
    #[test]
    fn test_sm3_64_bytes() {
        let msg = vec![0x61u8; 64]; // 'a' * 64
        let result = Sm3Hash::hash(&msg);
        assert_eq!(result.len(), 32, "SM3 哈希应为 32 字节");
    }

    /// 测试：128 字节消息（两个块）
    #[test]
    fn test_sm3_128_bytes() {
        let msg = vec![0x61u8; 128];
        let result = Sm3Hash::hash(&msg);
        assert_eq!(result.len(), 32, "SM3 哈希应为 32 字节");
    }

    /// 测试：确定性
    #[test]
    fn test_sm3_deterministic() {
        let msg = b"test message";
        let hash1 = Sm3Hash::hash(msg);
        let hash2 = Sm3Hash::hash(msg);
        assert_eq!(hash1, hash2, "相同输入应产生相同哈希");
    }

    /// 测试：不同输入产生不同哈希
    #[test]
    fn test_sm3_different_inputs() {
        let hash1 = Sm3Hash::hash(b"message1");
        let hash2 = Sm3Hash::hash(b"message2");
        assert_ne!(hash1, hash2, "不同输入应产生不同哈希");
    }

    /// 测试：包含 null 字节的消息
    #[test]
    fn test_sm3_message_with_null_bytes() {
        let msg = b"hello\x00world";
        let result = Sm3Hash::hash(msg);
        assert_eq!(result.len(), 32, "包含 null 字节的消息应正常处理");
    }

    /// 测试：Unicode 消息
    #[test]
    fn test_sm3_unicode_message() {
        let msg = "你好世界".as_bytes();
        let result = Sm3Hash::hash(msg);
        assert_eq!(result.len(), 32, "Unicode 消息应正常处理");
    }

    /// 测试：流式哈希
    #[test]
    fn test_sm3_streaming() {
        let mut hasher = Sm3Hash::new();
        hasher.update(b"hello");
        hasher.update(b" ");
        hasher.update(b"world");
        let result = hasher.finalize();

        let expected = Sm3Hash::hash(b"hello world");
        assert_eq!(result, expected, "流式哈希应与一次性哈希一致");
    }

    /// 测试：批量哈希
    #[test]
    fn test_sm3_batch_hash() {
        let messages = vec![b"msg1".as_slice(), b"msg2".as_slice(), b"msg3".as_slice()];
        let results = Sm3Hash::batch_hash(&messages);

        assert_eq!(results.len(), 3, "批量哈希应返回 3 个结果");
        for (i, result) in results.iter().enumerate() {
            let expected = Sm3Hash::hash(messages[i]);
            assert_eq!(*result, expected, "批量哈希结果应正确");
        }
    }
}

#[cfg(test)]
mod sm4_cipher_tests {
    use pks_db::crypto::sm4::Sm4Cipher;

    /// 测试：SM4 密钥创建
    #[test]
    fn test_sm4_key_creation() {
        let key = [0x01u8; 16];
        let _cipher = Sm4Cipher::new(&key);
    }

    /// 测试：SM4 加密解密往返
    #[test]
    fn test_sm4_encrypt_decrypt_roundtrip() {
        let key = [0x01u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let plaintext = [0x02u8; 16];
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);

        assert_eq!(plaintext, decrypted, "加密解密往返应恢复原文");
    }

    /// 测试：SM4 全零密钥
    #[test]
    fn test_sm4_zero_key() {
        let key = [0x00u8; 16];
        let _cipher = Sm4Cipher::new(&key);
    }

    /// 测试：SM4 全一密钥
    #[test]
    fn test_sm4_all_ones_key() {
        let key = [0xFFu8; 16];
        let _cipher = Sm4Cipher::new(&key);
    }

    /// 测试：SM4 全零明文
    #[test]
    fn test_sm4_zero_plaintext() {
        let key = [0x01u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let plaintext = [0x00u8; 16];
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);

        assert_eq!(plaintext, decrypted, "全零明文应正确处理");
    }

    /// 测试：SM4 全一明文
    #[test]
    fn test_sm4_all_ones_plaintext() {
        let key = [0x01u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let plaintext = [0xFFu8; 16];
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);

        assert_eq!(plaintext, decrypted, "全一明文应正确处理");
    }

    /// 测试：SM4 不同密钥产生不同密文
    #[test]
    fn test_sm4_different_keys() {
        let key1 = [0x01u8; 16];
        let key2 = [0x02u8; 16];
        let cipher1 = Sm4Cipher::new(&key1);
        let cipher2 = Sm4Cipher::new(&key2);

        let plaintext = [0x03u8; 16];
        let ct1 = cipher1.encrypt_block(&plaintext);
        let ct2 = cipher2.encrypt_block(&plaintext);

        assert_ne!(ct1, ct2, "不同密钥应产生不同密文");
    }
}

#[cfg(test)]
mod big_int_tests {
    use pks_db::crypto::big_int::U256;

    /// 测试：U256 零值
    #[test]
    fn test_u256_zero() {
        let zero = U256::ZERO;
        assert!(zero.is_zero(), "U256::ZERO 应为零");
    }

    /// 测试：U256 一值
    #[test]
    fn test_u256_one() {
        let one = U256::ONE;
        assert!(!one.is_zero(), "U256::ONE 不应为零");
    }

    /// 测试：U256 构造
    #[test]
    fn test_u256_construction() {
        let a = U256::new(100, 0, 0, 0);
        assert!(!a.is_zero(), "U256::new(100, 0, 0, 0) 不应为零");
    }

    /// 测试：U256 加法
    #[test]
    fn test_u256_addition() {
        let a = U256::new(100, 0, 0, 0);
        let b = U256::new(200, 0, 0, 0);
        let c = a.add_mod256(&b);
        assert_eq!(c, U256::new(300, 0, 0, 0), "100 + 200 应等于 300");
    }

    /// 测试：U256 减法
    #[test]
    fn test_u256_subtraction() {
        let a = U256::new(300, 0, 0, 0);
        let b = U256::new(100, 0, 0, 0);
        let c = a.sub_mod256(&b);
        assert_eq!(c, U256::new(200, 0, 0, 0), "300 - 100 应等于 200");
    }

    /// 测试：U256 奇偶判断
    #[test]
    fn test_u256_odd_even() {
        let even = U256::new(2, 0, 0, 0);
        let odd = U256::new(3, 0, 0, 0);

        assert!(!even.is_odd(), "2 应为偶数");
        assert!(odd.is_odd(), "3 应为奇数");
    }

    /// 测试：U256 位运算
    #[test]
    fn test_u256_bitwise() {
        let a = U256::new(0xFF, 0, 0, 0);
        let b = U256::new(0x0F, 0, 0, 0);

        let and = a.and(&b);
        let xor = a.xor(&b);

        assert_eq!(and, U256::new(0x0F, 0, 0, 0), "AND 应正确");
        assert_eq!(xor, U256::new(0xF0, 0, 0, 0), "XOR 应正确");
    }

    /// 测试：U256 序列化
    #[test]
    fn test_u256_serialization() {
        let value = U256::new(123456789, 0, 0, 0);
        let bytes = value.to_bytes_be();
        assert_eq!(bytes.len(), 32, "序列化应为 32 字节");
    }

    /// 测试：U256 Debug 格式
    #[test]
    fn test_u256_debug() {
        let value = U256::new(100, 0, 0, 0);
        let debug_str = format!("{:?}", value);
        assert!(!debug_str.is_empty(), "Debug 格式不应为空");
    }
}
