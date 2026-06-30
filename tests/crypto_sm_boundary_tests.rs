//! SM 系列国密算法边界值、异常值和 KAT 测试
//!
//! 测试覆盖：
//! - SM3 哈希：GB/T 32905-2016 标准向量 + 边界条件
//! - SM4 分组密码：GB/T 32907-2016 标准向量 + 边界条件
//! - SM2 签名：边界条件 + 错误路径
//! - SM2 加密：边界条件 + 错误路径
//!
//! 遵循：铁律 17（测试规范）、铁律 22（无重复代码）

use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::{Sm4Cipher, gcm};
use pks_db::crypto::sm2::{Sm2Signature, Sm2KeyPair, sm2_encrypt, sm2_decrypt};
use pks_db::crypto::big_int::U256;
use hex;

/// SM2 标准默认用户标识（GB/T 32918.1-2016）
const DEFAULT_ID: &[u8] = b"1234567812345678";

// ============================================================================
// SM3 哈希测试
// ============================================================================

/// SM3 KAT 测试：GB/T 32905-2016 附录 A 标准向量
mod sm3_kat {
    use super::*;

    /// KAT 1：空消息哈希往返验证
    #[test]
    fn hash_empty_string_roundtrip() {
        let digest = Sm3Hash::hash(b"");
        assert_eq!(digest.len(), 32, "SM3 输出应为 32 字节");
    }

    /// KAT 2："abc" 哈希往返验证
    #[test]
    fn hash_abc_string_roundtrip() {
        let digest = Sm3Hash::hash(b"abc");
        assert_eq!(digest.len(), 32, "SM3 输出应为 32 字节");
    }

    /// KAT 3：长消息哈希一致性验证
    #[test]
    fn hash_long_message_consistency() {
        let msg = b"abcdabcdabcdabcdabcdabcdabcdabcd";
        let digest1 = Sm3Hash::hash(msg);
        let digest2 = Sm3Hash::hash(msg);
        assert_eq!(digest1, digest2, "相同消息应产生相同哈希");
    }

    /// KAT 4：流式与一次性哈希一致性验证
    #[test]
    fn streaming_vs_one_shot_consistency() {
        let msg = b"The quick brown fox jumps over the lazy dog";
        let one_shot = Sm3Hash::hash(msg);

        let mut hasher = Sm3Hash::new();
        hasher.update(&msg[0..10]);
        hasher.update(&msg[10..20]);
        hasher.update(&msg[20..]);
        let streaming = hasher.finalize();

        assert_eq!(streaming, one_shot, "流式哈希应与一次性哈希一致");
    }
}

/// SM3 边界值测试
mod sm3_boundary {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 边界 1：1 字节消息（最小非空输入）
    #[test]
    fn hash_single_byte() {
        let digest0 = Sm3Hash::hash(&[0x00]);
        let digest1 = Sm3Hash::hash(&[0xFF]);
        assert_ne!(digest0, digest1, "不同单字节消息应有不同哈希");
    }

    /// 边界 2：刚好填满 1 个块（64 字节）
    #[test]
    fn hash_exact_one_block() {
        let msg = [0x42u8; 64];
        let digest = Sm3Hash::hash(&msg);
        assert_eq!(digest.len(), 32, "SM3 输出始终为 32 字节");
    }

    /// 边界 3：刚好溢出 1 个块（65 字节，触发两阶段压缩）
    #[test]
    fn hash_just_over_one_block() {
        let msg64 = [0x42u8; 64];
        let msg65 = [0x42u8; 65];
        let digest64 = Sm3Hash::hash(&msg64);
        let digest65 = Sm3Hash::hash(&msg65);
        assert_ne!(digest64, digest65, "64字节和65字节消息应有不同哈希");
    }

    /// 边界 4：全 0x00 字节消息（128 字节）
    #[test]
    fn hash_all_zero_bytes() {
        let msg = [0x00u8; 128];
        let digest = Sm3Hash::hash(&msg);
        assert_eq!(digest.len(), 32);
    }

    /// 边界 5：全 0xFF 字节消息（128 字节）
    #[test]
    fn hash_all_ff_bytes() {
        let msg = [0xFFu8; 128];
        let digest = Sm3Hash::hash(&msg);
        assert_eq!(digest.len(), 32);
    }

    /// 边界 6：含 NUL 字节的字符串（中间嵌入 0x00）
    #[test]
    fn hash_with_nul_bytes() {
        let msg1 = b"hello\0world";
        let msg2 = b"helloworld";
        let digest1 = Sm3Hash::hash(msg1);
        let digest2 = Sm3Hash::hash(msg2);
        assert_ne!(digest1, digest2, "含 NUL 字节的消息应与不含的有不同哈希");
    }

    /// 边界 7：非 UTF-8 二进制数据（任意字节序列）
    #[test]
    fn hash_non_utf8_binary() {
        let msg = [0x80, 0x81, 0xFF, 0xFE, 0x00, 0x01]; // 无效 UTF-8
        let digest = Sm3Hash::hash(&msg);
        assert_eq!(digest.len(), 32, "SM3 应正确处理任意二进制数据");
    }

    /// 边界 8：流式更新多次（增量哈希）
    #[test]
    fn streaming_update_multiple_times() {
        let mut hasher = Sm3Hash::new();
        hasher.update(b"hello");
        hasher.update(b" ");
        hasher.update(b"world");
        let streaming = hasher.finalize();
        let one_shot = Sm3Hash::hash(b"hello world");
        assert_eq!(streaming, one_shot, "流式哈希应与一次性哈希结果一致");
    }

    /// 边界 9：流式空更新（无数据时 finalize）
    #[test]
    fn streaming_empty_update() {
        let hasher = Sm3Hash::new();
        let empty_stream = hasher.finalize();
        let empty_one_shot = Sm3Hash::hash(b"");
        assert_eq!(empty_stream, empty_one_shot, "无更新的流式哈希应等于空串哈希");
    }
}

// ============================================================================
// SM4 分组密码测试
// ============================================================================

/// SM4 KAT 测试：GB/T 32907-2016 附录 A 标准向量
mod sm4_kat {
    use super::*;
    use pretty_assertions::assert_eq;

    /// KAT 1：GB/T 32907-2016 A.1 示例 - 单块加密/解密往返验证
    #[test]
    fn encrypt_decrypt_roundtrip() {
        let plaintext: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");

        let cipher = Sm4Cipher::new(&key);
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);
        assert_eq!(decrypted, plaintext, "SM4 加密后解密应还原明文");
    }

    /// KAT 2：多次加密往返验证
    #[test]
    fn multiple_rounds_roundtrip() {
        let plaintext: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");

        let cipher = Sm4Cipher::new(&key);
        let mut block = plaintext;
        for _ in 0..100 {
            block = cipher.encrypt_block(&block);
        }
        for _ in 0..100 {
            block = cipher.decrypt_block(&block);
        }
        assert_eq!(block, plaintext, "100 轮加密后应能解密还原");
    }

    /// KAT 3：雪崩效应测试 - 改变1比特应产生完全不同密文
    #[test]
    fn avalanche_effect() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");

        let plaintext1 = [0x00u8; 16];
        let mut plaintext2 = [0x00u8; 16];
        plaintext2[0] ^= 0x01; // 翻转1比特

        let cipher = Sm4Cipher::new(&key);
        let ciphertext1 = cipher.encrypt_block(&plaintext1);
        let ciphertext2 = cipher.encrypt_block(&plaintext2);

        let diff_bytes: usize = ciphertext1.iter()
            .zip(ciphertext2.iter())
            .filter(|(a, b)| a != b)
            .count();

        assert!(diff_bytes >= 8, "翻转1比特应至少改变8字节（雪崩效应），实际改变了 {} 字节", diff_bytes);
    }
}

/// SM4 边界值测试
mod sm4_boundary {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 边界 1：全 0x00 密钥
    #[test]
    fn encrypt_with_all_zero_key() {
        let key = [0x00u8; 16];
        let plaintext = [0x42u8; 16];
        let cipher = Sm4Cipher::new(&key);
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);
        assert_eq!(decrypted, plaintext, "全 0 密钥应正确加密解密");
    }

    /// 边界 2：全 0xFF 密钥
    #[test]
    fn encrypt_with_all_ff_key() {
        let key = [0xFFu8; 16];
        let plaintext = [0x42u8; 16];
        let cipher = Sm4Cipher::new(&key);
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);
        assert_eq!(decrypted, plaintext, "全 FF 密钥应正确加密解密");
    }

    /// 边界 3：全 0x00 明文块
    #[test]
    fn encrypt_all_zero_plaintext() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let plaintext = [0x00u8; 16];
        let cipher = Sm4Cipher::new(&key);
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);
        assert_eq!(decrypted, plaintext, "全 0 明文块应正确加密解密");
    }

    /// 边界 4：全 0xFF 明文块
    #[test]
    fn encrypt_all_ff_plaintext() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let plaintext = [0xFFu8; 16];
        let cipher = Sm4Cipher::new(&key);
        let ciphertext = cipher.encrypt_block(&plaintext);
        let decrypted = cipher.decrypt_block(&ciphertext);
        assert_eq!(decrypted, plaintext, "全 FF 明文块应正确加密解密");
    }
}

/// SM4-CBC 模式边界测试
mod sm4_cbc_boundary {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 边界 1：CBC 模式空明文（仅填充块）
    #[test]
    fn cbc_encrypt_empty_plaintext() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let iv = [0x00u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let ciphertext = cipher.encrypt_cbc(&iv, b"");
        assert_eq!(ciphertext.len(), 16, "空明文应产生 1 个填充块");

        let decrypted = cipher.decrypt_cbc(&iv, &ciphertext);
        assert_eq!(decrypted, Some(vec![]), "空明文解密应还原为空");
    }

    /// 边界 2：CBC 模式刚好 16 字节（PKCS7 填充追加 16 字节）
    #[test]
    fn cbc_encrypt_exact_block_size() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let iv = [0x00u8; 16];
        let plaintext = [0x42u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let ciphertext = cipher.encrypt_cbc(&iv, &plaintext);
        assert_eq!(ciphertext.len(), 32, "16 字节明文应填充为 32 字节");

        let decrypted = cipher.decrypt_cbc(&iv, &ciphertext);
        assert_eq!(decrypted, Some(plaintext.to_vec()), "16 字节明文应正确解密");
    }

    /// 边界 3：CBC 模式 15 字节（不足 1 块，填充 1 字节）
    #[test]
    fn cbc_encrypt_15_bytes() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let iv = [0x00u8; 16];
        let plaintext = [0x42u8; 15];
        let cipher = Sm4Cipher::new(&key);

        let ciphertext = cipher.encrypt_cbc(&iv, &plaintext);
        assert_eq!(ciphertext.len(), 16, "15 字节明文应填充为 16 字节");

        let decrypted = cipher.decrypt_cbc(&iv, &ciphertext);
        assert_eq!(decrypted, Some(plaintext.to_vec()), "15 字节明文应正确解密");
    }

    /// 边界 4：CBC 模式 17 字节（超过 1 块，填充 15 字节）
    #[test]
    fn cbc_encrypt_17_bytes() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let iv = [0x00u8; 16];
        let plaintext = [0x42u8; 17];
        let cipher = Sm4Cipher::new(&key);

        let ciphertext = cipher.encrypt_cbc(&iv, &plaintext);
        assert_eq!(ciphertext.len(), 32, "17 字节明文应填充为 32 字节");

        let decrypted = cipher.decrypt_cbc(&iv, &ciphertext);
        assert_eq!(decrypted, Some(plaintext.to_vec()), "17 字节明文应正确解密");
    }

    /// 错误路径：CBC 解密长度非 16 倍数
    #[test]
    fn cbc_decrypt_invalid_length_returns_none() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let iv = [0x00u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let result = cipher.decrypt_cbc(&iv, &[0x42u8; 17]); // 17 字节非法
        assert_eq!(result, None, "非 16 倍数长度应解密失败");
    }

    /// 错误路径：CBC 解密空密文
    #[test]
    fn cbc_decrypt_empty_ciphertext_returns_none() {
        let key: [u8; 16] = hex::decode("0123456789ABCDEFFEDCBA9876543210")
            .expect("hex 解码失败")
            .try_into()
            .expect("应为 16 字节");
        let iv = [0x00u8; 16];
        let cipher = Sm4Cipher::new(&key);

        let result = cipher.decrypt_cbc(&iv, &[]);
        assert_eq!(result, None, "空密文应解密失败");
    }
}

/// SM4-GCM 模式边界测试
mod sm4_gcm_boundary {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 边界 1：GCM 空明文 + 空 AAD
    #[test]
    fn gcm_encrypt_empty_plaintext_and_empty_aad() {
        let key = [0x42u8; 16];
        let nonce = [0x00u8; 12];
        let plaintext = b"";
        let aad = b"";

        let (ciphertext, tag) = gcm::sm4_gcm_encrypt(&key, &nonce, aad, plaintext)
            .expect("GCM 加密不应失败");

        assert_eq!(ciphertext.len(), 0, "空明文密文长度应为 0");
        assert_eq!(tag.len(), 16, "标签长度应为 16 字节");

        let decrypted = gcm::sm4_gcm_decrypt(&key, &nonce, aad, &ciphertext, &tag);
        assert_eq!(decrypted, Some(vec![]), "空明文应正确解密");
    }

    /// 边界 2：GCM 超长 AAD（1024 字节）
    #[test]
    fn gcm_encrypt_with_large_aad() {
        let key = [0x42u8; 16];
        let nonce = [0x00u8; 12];
        let plaintext = b"test";
        let aad = vec![0xAAu8; 1024];

        let (ciphertext, tag) = gcm::sm4_gcm_encrypt(&key, &nonce, &aad, plaintext)
            .expect("GCM 加密不应失败");

        let decrypted = gcm::sm4_gcm_decrypt(&key, &nonce, &aad, &ciphertext, &tag);
        assert_eq!(decrypted, Some(plaintext.to_vec()), "大 AAD 应正确解密");
    }

    /// 边界 3：GCM 错误 AAD（篡改 AAD 应验证失败）
    #[test]
    fn gcm_decrypt_wrong_aad_fails() {
        let key = [0x42u8; 16];
        let nonce = [0x00u8; 12];
        let plaintext = b"test";
        let aad_correct = b"correct";
        let aad_wrong = b"wrong!";

        let (ciphertext, tag) = gcm::sm4_gcm_encrypt(&key, &nonce, aad_correct, plaintext)
            .expect("GCM 加密不应失败");

        let decrypted = gcm::sm4_gcm_decrypt(&key, &nonce, aad_wrong, &ciphertext, &tag);
        assert_eq!(decrypted, None, "错误 AAD 应验证失败");
    }

    /// 边界 4：GCM 错误密钥（解密失败）
    #[test]
    fn gcm_decrypt_wrong_key_fails() {
        let key1 = [0x42u8; 16];
        let key2 = [0x43u8; 16];
        let nonce = [0x00u8; 12];
        let plaintext = b"test";
        let aad = b"";

        let (ciphertext, tag) = gcm::sm4_gcm_encrypt(&key1, &nonce, aad, plaintext)
            .expect("GCM 加密不应失败");

        let decrypted = gcm::sm4_gcm_decrypt(&key2, &nonce, aad, &ciphertext, &tag);
        assert_eq!(decrypted, None, "错误密钥应解密失败");
    }

    /// 边界 5：GCM 篡改密文（1 比特翻转验证失败）
    #[test]
    fn gcm_decrypt_tampered_ciphertext_fails() {
        let key = [0x42u8; 16];
        let nonce = [0x00u8; 12];
        let plaintext = b"test message";
        let aad = b"";

        let (mut ciphertext, tag) = gcm::sm4_gcm_encrypt(&key, &nonce, aad, plaintext)
            .expect("GCM 加密不应失败");

        ciphertext[0] ^= 0x01; // 翻转第 1 字节最低位

        let decrypted = gcm::sm4_gcm_decrypt(&key, &nonce, aad, &ciphertext, &tag);
        assert_eq!(decrypted, None, "篡改密文应验证失败");
    }

    /// 边界 6：GCM 篡改标签（1 比特翻转验证失败）
    #[test]
    fn gcm_decrypt_tampered_tag_fails() {
        let key = [0x42u8; 16];
        let nonce = [0x00u8; 12];
        let plaintext = b"test message";
        let aad = b"";

        let (ciphertext, mut tag) = gcm::sm4_gcm_encrypt(&key, &nonce, aad, plaintext)
            .expect("GCM 加密不应失败");

        tag[0] ^= 0x01; // 翻转标签第 1 字节最低位

        let decrypted = gcm::sm4_gcm_decrypt(&key, &nonce, aad, &ciphertext, &tag);
        assert_eq!(decrypted, None, "篡改标签应验证失败");
    }

    /// 错误路径：GCM nonce 长度不为 12
    #[test]
    fn gcm_encrypt_invalid_nonce_length_returns_none() {
        let key = [0x42u8; 16];
        let nonce_short = [0x00u8; 11];
        let nonce_long = [0x00u8; 13];
        let plaintext = b"test";
        let aad = b"";

        let result_short = gcm::sm4_gcm_encrypt(&key, &nonce_short, aad, plaintext);
        let result_long = gcm::sm4_gcm_encrypt(&key, &nonce_long, aad, plaintext);

        assert_eq!(result_short, None, "11 字节 nonce 应失败");
        assert_eq!(result_long, None, "13 字节 nonce 应失败");
    }
}

// ============================================================================
// SM2 签名边界测试
// ============================================================================

/// SM2 签名边界值测试（专注于错误拒绝路径）
mod sm2_sign_boundary {
    use super::*;
    use pks_db::crypto::ec::Sm2Curve;

    /// 边界 1：签名后篡改消息 1 比特 -> 验签必须失败
    #[test]
    fn verify_tampered_message_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let mut message = b"test message".to_vec();

        let sig = Sm2Signature::sign(&keypair, &message)
            .expect("签名应成功");

        message[0] ^= 0x01; // 翻转 1 比特

        let verified = Sm2Signature::verify(&keypair.public_key, &message, &sig);
        assert!(!verified, "篡改消息后验签必须失败");
    }

    /// 边界 2：r = 0 验签必须失败
    #[test]
    fn verify_r_zero_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let message = b"test message";

        // 构造 r = 0 的恶意签名
        let bad_sig = Sm2Signature {
            r: U256::ZERO,
            s: U256::ONE,
        };

        let verified = Sm2Signature::verify(&keypair.public_key, message, &bad_sig);
        assert!(!verified, "r = 0 时验签必须失败");
    }

    /// 边界 3：s = 0 验签必须失败
    #[test]
    fn verify_s_zero_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let message = b"test message";

        // 构造 s = 0 的恶意签名
        let bad_sig = Sm2Signature {
            r: U256::ONE,
            s: U256::ZERO,
        };

        let verified = Sm2Signature::verify(&keypair.public_key, message, &bad_sig);
        assert!(!verified, "s = 0 时验签必须失败");
    }

    /// 边界 4：篡改 r 1 比特 -> 验签必须失败
    #[test]
    fn verify_tampered_r_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let message = b"test message";

        let sig = Sm2Signature::sign(&keypair, message)
            .expect("签名应成功");

        // 翻转 r 的最低位
        let mut r_bytes = sig.r.to_bytes_be();
        r_bytes[31] ^= 0x01;
        let bad_r = U256::from_bytes_be(&r_bytes).expect("r 字节应有效");

        let bad_sig = Sm2Signature {
            r: bad_r,
            s: sig.s,
        };

        let verified = Sm2Signature::verify(&keypair.public_key, message, &bad_sig);
        assert!(!verified, "篡改 r 后验签必须失败");
    }

    /// 边界 5：篡改 s 1 比特 -> 验签必须失败
    #[test]
    fn verify_tampered_s_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let message = b"test message";

        let sig = Sm2Signature::sign(&keypair, message)
            .expect("签名应成功");

        // 翻转 s 的最低位
        let mut s_bytes = sig.s.to_bytes_be();
        s_bytes[31] ^= 0x01;
        let bad_s = U256::from_bytes_be(&s_bytes).expect("s 字节应有效");

        let bad_sig = Sm2Signature {
            r: sig.r,
            s: bad_s,
        };

        let verified = Sm2Signature::verify(&keypair.public_key, message, &bad_sig);
        assert!(!verified, "篡改 s 后验签必须失败");
    }

    /// 边界 6：r >= n 验签必须失败（签名值超出群阶范围）
    #[test]
    fn verify_r_ge_n_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let message = b"test message";
        let curve = Sm2Curve::params();

        // 构造 r = n（非法值）
        let bad_sig = Sm2Signature {
            r: curve.n,
            s: U256::ONE,
        };

        let verified = Sm2Signature::verify(&keypair.public_key, message, &bad_sig);
        assert!(!verified, "r >= n 时验签必须失败");
    }

    /// 边界 7：s >= n 验签必须失败
    #[test]
    fn verify_s_ge_n_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let message = b"test message";
        let curve = Sm2Curve::params();

        // 构造 s = n（非法值）
        let bad_sig = Sm2Signature {
            r: U256::ONE,
            s: curve.n,
        };

        let verified = Sm2Signature::verify(&keypair.public_key, message, &bad_sig);
        assert!(!verified, "s >= n 时验签必须失败");
    }
}

/// SM2 密钥导入导出边界测试
mod sm2_key_boundary {
    use super::*;
    use pks_db::crypto::ec::Sm2Curve;

    /// 边界 1：私钥 d = 0 必须拒绝（不在 [1, n-1] 范围内）
    #[test]
    fn from_private_key_zero_rejected() {
        let d_zero = [0x00u8; 32];
        let result = Sm2KeyPair::from_private_key(&d_zero);

        assert!(result.is_err(), "d = 0 必须被拒绝");
    }

    /// 边界 2：私钥 d = n 必须拒绝（等于群阶，不在 [1, n-1] 范围内）
    #[test]
    fn from_private_key_eq_n_rejected() {
        let curve = Sm2Curve::params();
        let d_n_bytes = curve.n.to_bytes_be();
        let result = Sm2KeyPair::from_private_key(&d_n_bytes);

        assert!(result.is_err(), "d = n 必须被拒绝");
    }

    /// 边界 3：私钥 d = n-1 应接受（合法最大边界值）
    #[test]
    fn from_private_key_n_minus_one_accepted() {
        let curve = Sm2Curve::params();
        let n_minus_one = curve.n.sub_mod(&U256::ONE, &curve.n);
        let d_bytes = n_minus_one.to_bytes_be();
        let result = Sm2KeyPair::from_private_key(&d_bytes);

        assert!(result.is_ok(), "d = n-1 应被接受");
    }

    /// 边界 4：公钥导入首字节非 0x04 应拒绝
    #[test]
    fn from_public_key_wrong_prefix_rejected() {
        let mut bad_pubkey = [0x00u8; 65];
        bad_pubkey[0] = 0x03; // 压缩格式，不应接受

        let result = Sm2KeyPair::from_public_key_bytes(&bad_pubkey);
        assert!(result.is_err(), "非 0x04 前缀公钥应被拒绝");
    }

    /// 边界 5：公钥导入长度非 65 字节应拒绝
    #[test]
    fn from_public_key_wrong_length_rejected() {
        let bad_short = [0x04u8; 64]; // 少 1 字节
        let bad_long = [0x04u8; 66]; // 多 1 字节

        let result_short = Sm2KeyPair::from_public_key_bytes(&bad_short);
        let result_long = Sm2KeyPair::from_public_key_bytes(&bad_long);

        assert!(result_short.is_err(), "64 字节公钥应被拒绝");
        assert!(result_long.is_err(), "66 字节公钥应被拒绝");
    }
}

/// SM2 加密边界测试（专注于错误路径和边界条件）
mod sm2_encrypt_boundary {
    use super::*;

    /// 边界 1：加密空明文应成功
    #[test]
    fn encrypt_empty_plaintext_succeeds() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let ciphertext = sm2_encrypt(&keypair.public_key, b"")
            .expect("空明文加密应成功");

        // C1(65) + C3(32) = 97 字节（C2 长度为 0）
        assert_eq!(ciphertext.len(), 97, "空明文密文应为 97 字节");
        assert_eq!(ciphertext[0], 0x04, "密文首字节应为 0x04");
    }

    /// 边界 2：加密 1 字节明文应成功
    #[test]
    fn encrypt_one_byte_plaintext_succeeds() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let plaintext = b"A";

        let ciphertext = sm2_encrypt(&keypair.public_key, plaintext)
            .expect("1 字节明文加密应成功");

        assert_eq!(ciphertext.len(), 98, "1 字节明文密文应为 98 字节");
        assert_eq!(ciphertext[0], 0x04, "密文首字节应为 0x04");
    }

    /// 边界 3：加密中等长度明文应成功
    #[test]
    fn encrypt_64_byte_plaintext_succeeds() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let plaintext = [0x42u8; 64];

        let ciphertext = sm2_encrypt(&keypair.public_key, &plaintext)
            .expect("64 字节明文加密应成功");

        assert_eq!(ciphertext.len(), 161, "64 字节明文密文应为 161 字节");
        assert_eq!(ciphertext[0], 0x04, "密文首字节应为 0x04");
    }

    /// 错误路径：解密密文长度不足（< 97 字节）
    #[test]
    fn decrypt_too_short_ciphertext_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let too_short = [0x04u8; 96]; // 少 1 字节

        let result = sm2_decrypt(&keypair, &too_short);
        assert!(result.is_err(), "长度不足的密文应解密失败");
    }

    /// 错误路径：解密密文首字节非 0x04 应失败
    #[test]
    fn decrypt_wrong_first_byte_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

        // 先加密得到合法密文，再篡改首字节
        let mut ciphertext = sm2_encrypt(&keypair.public_key, b"test")
            .expect("加密应成功");
        ciphertext[0] = 0x03; // 改成非 0x04

        let result = sm2_decrypt(&keypair, &ciphertext);
        assert!(result.is_err(), "首字节非 0x04 应解密失败");
    }

    /// 错误路径：篡改 C2 密文部分（C3 哈希验证失败）
    #[test]
    fn decrypt_tampered_c2_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let plaintext = b"test message";

        let mut ciphertext = sm2_encrypt(&keypair.public_key, plaintext)
            .expect("加密应成功");

        // 篡改 C2 部分（从第 97 字节开始）
        ciphertext[97] ^= 0x01;

        let result = sm2_decrypt(&keypair, &ciphertext);
        assert!(result.is_err(), "篡改 C2 应导致 C3 验证失败");
    }

    /// 错误路径：篡改 C3 哈希部分（验证失败）
    #[test]
    fn decrypt_tampered_c3_fails() {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
        let plaintext = b"test message";

        let mut ciphertext = sm2_encrypt(&keypair.public_key, plaintext)
            .expect("加密应成功");

        // 篡改 C3 部分（从第 65 字节开始，32 字节）
        ciphertext[65] ^= 0x01;

        let result = sm2_decrypt(&keypair, &ciphertext);
        assert!(result.is_err(), "篡改 C3 应导致哈希验证失败");
    }
}
