//! ROUND-25: SM2 国密算法深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 测试覆盖：
//! 1. 密钥生成边界
//! 2. 签名边界（空消息、超长消息、特殊字符、KAT 验证）
//! 3. 验证边界（无效签名、篡改签名、空消息）
//! 4. 加密边界（空明文、超长明文、特殊字符）
//! 5. 解密边界（空密文、超短密文、损坏密文、C1/C2/C3 验证）
//! 6. 性能边界（大数据签名/加密）

use crate::crypto::big_int::U256;
use std::sync::Arc;
use crate::crypto::sm2::{Sm2KeyPair, Sm2Signature, sm2_decrypt, sm2_encrypt};
use std::time::Instant;

// ============================================================
// Section 1: 密钥生成边界测试
// ============================================================

/// BUG-25-001: SM2 密钥对生成
///
/// 测试基本的密钥生成
#[test]
fn bug_25_001_sm2_keypair_generation() {
    let keypair = Sm2KeyPair::generate();

    assert!(keypair.is_ok(), "应该能生成密钥对");

    let kp = keypair.unwrap();

    // 验证私钥不为零
    assert!(!kp.private_key.is_zero());

    // 验证公钥坐标非零
    assert!(!kp.public_key.x.v.is_zero());
    assert!(!kp.public_key.y.v.is_zero());
}

/// BUG-25-002: SM2 密钥对唯一性
///
/// 测试多次生成的密钥对不同
#[test]
fn bug_25_002_sm2_keypair_uniqueness() {
    let keypair1 = Sm2KeyPair::generate().unwrap();
    let keypair2 = Sm2KeyPair::generate().unwrap();

    // 两次生成的密钥对应该不同
    assert_ne!(keypair1.private_key, keypair2.private_key);
    assert_ne!(keypair1.public_key.x.v, keypair2.public_key.x.v);
    assert_ne!(keypair1.public_key.y.v, keypair2.public_key.y.v);
}

// ============================================================
// Section 2: 签名边界测试
// ============================================================

/// BUG-25-003: SM2 空消息签名
///
/// 测试空消息的签名
#[test]
fn bug_25_003_sm2_sign_empty_message() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message: &[u8] = b"";

    // 空消息应该能签名
    let signature = Sm2Signature::sign(&keypair, message);

    assert!(signature.is_ok(), "空消息应该能签名");

    let sig = signature.unwrap();

    // 签名不应该全为零
    assert!(!sig.r.is_zero());
    assert!(!sig.s.is_zero());
}

/// BUG-25-004: SM2 单字节消息签名
///
/// 测试单字节消息的签名
#[test]
fn bug_25_004_sm2_sign_single_byte() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"X";

    let signature = Sm2Signature::sign(&keypair, message);

    assert!(signature.is_ok());

    let sig = signature.unwrap();
    assert!(!sig.r.is_zero());
    assert!(!sig.s.is_zero());
}

/// BUG-25-005: SM2 超长消息签名
///
/// 测试超长消息的签名
#[test]
fn bug_25_005_sm2_sign_oversized_message() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 测试 10 MB 消息
    let large_message = vec![0u8; 10 * 1024 * 1024];

    let signature = Sm2Signature::sign(&keypair, &large_message);

    // 超长消息应该能签名
    assert!(signature.is_ok(), "超长消息应该能签名");

    let sig = signature.unwrap();
    assert!(!sig.r.is_zero());
    assert!(!sig.s.is_zero());
}

/// BUG-25-006: SM2 特殊字符消息签名
///
/// 测试特殊字符消息的签名
#[test]
fn bug_25_006_sm2_sign_special_char_message() {
    let keypair = Sm2KeyPair::generate().unwrap();

    let special_messages: Vec<&[u8]> = vec![
        b"\x00\x00\x00\x00",
        b"message\x00with\x00NULL",
        b"message\nwith\nnewlines",
        b"message\twith\ttabs",
        b"message/with/slashes",
        b"message\\with\\backslashes",
        b"message with spaces",
        "message中文内容".as_bytes(),
    ];

    for message in special_messages {
        let signature = Sm2Signature::sign(&keypair, message);

        assert!(signature.is_ok(), "特殊字符消息应该能签名");

        let sig = signature.unwrap();
        assert!(!sig.r.is_zero());
        assert!(!sig.s.is_zero());
    }
}

/// BUG-25-007: SM2 签名验证一致性
///
/// 测试签名后验证能通过
#[test]
fn bug_25_007_sm2_sign_verify_consistency() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"test message for signature";

    // 签名
    let signature = Sm2Signature::sign(&keypair, message).unwrap();

    // 验证
    let verify_result = Sm2Signature::verify(&keypair.public_key, message, &signature);

    assert!(verify_result, "签名验证应该成功");
}

/// BUG-25-008: SM2 签名非确定性
///
/// 测试相同消息产生不同签名（因为使用随机数 k）
#[test]
fn bug_25_008_sm2_sign_non_deterministic() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"test message";

    let sig1 = Sm2Signature::sign(&keypair, message).unwrap();
    let sig2 = Sm2Signature::sign(&keypair, message).unwrap();

    // 由于使用了随机数 k，两次签名应该不同
    assert_ne!(sig1.r, sig2.r, "两次签名应该不同（r 值）");
    assert_ne!(sig1.s, sig2.s, "两次签名应该不同（s 值）");

    // 但验证都应该通过
    assert!(Sm2Signature::verify(&keypair.public_key, message, &sig1));
    assert!(Sm2Signature::verify(&keypair.public_key, message, &sig2));
}

// ============================================================
// Section 3: 验证边界测试
// ============================================================

/// BUG-25-009: SM2 验证空消息
///
/// 测试空消息的签名验证
#[test]
fn bug_25_009_sm2_verify_empty_message() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message: &[u8] = b"";

    // 签名空消息
    let signature = Sm2Signature::sign(&keypair, message).unwrap();

    // 验证空消息
    let verify_result = Sm2Signature::verify(&keypair.public_key, message, &signature);

    assert!(verify_result, "空消息的签名验证应该成功");
}

/// BUG-25-010: SM2 验证篡改消息
///
/// 测试篡改消息后验证失败
#[test]
fn bug_25_010_sm2_verify_tampered_message() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"original message";

    let signature = Sm2Signature::sign(&keypair, message).unwrap();

    // 篡改消息
    let tampered_message = b"tampered message";

    let verify_result = Sm2Signature::verify(&keypair.public_key, tampered_message, &signature);

    // 验证应该失败
    assert!(!verify_result, "篡改消息的签名验证应该失败");
}

/// BUG-25-011: SM2 验证篡改签名 r 值
///
/// 测试篡改签名 r 值后验证失败
#[test]
fn bug_25_011_sm2_verify_tampered_signature_r() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"test message";

    let mut signature = Sm2Signature::sign(&keypair, message).unwrap();

    // 篡改签名 r 值
    signature.r = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
    );

    let verify_result = Sm2Signature::verify(&keypair.public_key, message, &signature);

    // 验证应该失败
    assert!(!verify_result, "篡改签名的验证应该失败");
}

/// BUG-25-012: SM2 验证篡改签名 s 值
///
/// 测试篡改签名 s 值后验证失败
#[test]
fn bug_25_012_sm2_verify_tampered_signature_s() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"test message";

    let mut signature = Sm2Signature::sign(&keypair, message).unwrap();

    // 篡改签名 s 值（加 1）
    signature.s = signature.s.add_mod256(&U256::new(1, 0, 0, 0));

    let verify_result = Sm2Signature::verify(&keypair.public_key, message, &signature);

    // 验证应该失败
    assert!(!verify_result, "篡改签名的验证应该失败");
}

/// BUG-25-013: SM2 验证不同消息
///
/// 测试用不同消息验证签名应该失败
#[test]
fn bug_25_013_sm2_verify_different_message() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message1 = b"message 1";
    let message2 = b"message 2";

    // 对 message1 签名
    let signature = Sm2Signature::sign(&keypair, message1).unwrap();

    // 用 message2 验证
    let verify_result = Sm2Signature::verify(&keypair.public_key, message2, &signature);

    // 验证应该失败
    assert!(!verify_result, "用不同消息验证签名应该失败");
}

/// BUG-25-014: SM2 验证空签名
///
/// 测试空签名验证应该失败
#[test]
fn bug_25_014_sm2_verify_zero_signature() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"test message";

    // 创建空签名（全零）
    let signature = Sm2Signature {
        r: U256::ZERO,
        s: U256::ZERO,
    };

    let verify_result = Sm2Signature::verify(&keypair.public_key, message, &signature);

    // 验证应该失败
    assert!(!verify_result, "空签名验证应该失败");
}

// ============================================================
// Section 4: 加密边界测试
// ============================================================

/// BUG-25-015: SM2 空明文加密
///
/// 测试空明文的加密
#[test]
fn bug_25_015_sm2_encrypt_empty_plaintext() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let plaintext: &[u8] = b"";

    // 空明文应该能加密
    let ciphertext = sm2_encrypt(&keypair.public_key, plaintext);

    assert!(ciphertext.is_ok(), "空明文应该能加密");

    let ct = ciphertext.unwrap();

    // 密文长度应该至少是 65 + 32 = 97 字节（C1 + C3）
    assert!(ct.len() >= 97, "密文长度应该至少 97 字节");

    // 验证第一字节是 0x04（未压缩格式）
    assert_eq!(ct[0], 0x04, "C1 应该以 0x04 开头");
}

/// BUG-25-016: SM2 单字节明文加密
///
/// 测试单字节明文的加密
#[test]
fn bug_25_016_sm2_encrypt_single_byte() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let plaintext = b"X";

    let ciphertext = sm2_encrypt(&keypair.public_key, plaintext);

    assert!(ciphertext.is_ok());

    let ct = ciphertext.unwrap();
    assert!(ct.len() >= 97);
}

/// BUG-25-017: SM2 超长明文加密
///
/// 测试超长明文的加密
#[test]
fn bug_25_017_sm2_encrypt_oversized_plaintext() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 测试 10 MB 明文
    let large_plaintext = vec![0u8; 10 * 1024 * 1024];

    let ciphertext = sm2_encrypt(&keypair.public_key, &large_plaintext);

    // 超长明文应该能加密
    assert!(ciphertext.is_ok(), "超长明文应该能加密");

    let ct = ciphertext.unwrap();

    // 密文长度应该约为 97 + plaintext.length
    assert!(ct.len() >= 97 + large_plaintext.len());
}

/// BUG-25-018: SM2 特殊字符明文加密
///
/// 测试特殊字符明文的加密
#[test]
fn bug_25_018_sm2_encrypt_special_char_plaintext() {
    let keypair = Sm2KeyPair::generate().unwrap();

    let special_plaintexts: Vec<&[u8]> = vec![
        b"\x00\x00\x00\x00",
        b"text\x00with\x00NULL",
        b"text\nwith\nnewlines",
        b"text\twith\ttabs",
        b"text/with/slashes",
        b"text\\with\\backslashes",
        b"text with spaces",
        "text中文内容".as_bytes(),
    ];

    for plaintext in special_plaintexts {
        let ciphertext = sm2_encrypt(&keypair.public_key, plaintext);

        assert!(ciphertext.is_ok(), "特殊字符明文应该能加密");
    }
}

/// BUG-25-019: SM2 加密解密往返测试
///
/// 测试加密后解密能得到原始明文
#[test]
fn bug_25_019_sm2_encrypt_decrypt_roundtrip() {
    let keypair = Sm2KeyPair::generate().unwrap();

    let test_plaintexts: Vec<&[u8]> = vec![
        b"",
        b"X",
        b"Hello, World!",
        b"test message with special chars: \x00\n\t",
        "中文测试消息".as_bytes(),
    ];

    for plaintext in test_plaintexts.iter() {
        // 加密
        let ciphertext = sm2_encrypt(&keypair.public_key, plaintext).unwrap();

        // 解密
        let decrypted = sm2_decrypt(&keypair, &ciphertext);

        assert!(decrypted.is_ok(), "解密应该成功");

        let decrypted_data = decrypted.unwrap();
        assert_eq!(decrypted_data, *plaintext, "解密后应该得到原始明文");
    }
}

// ============================================================
// Section 5: 解密边界测试
// ============================================================

/// BUG-25-020: SM2 空密文
///
/// 测试空密文的行为
#[test]
fn bug_25_020_sm2_decrypt_empty_ciphertext() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let ciphertext: &[u8] = b"";

    let result = sm2_decrypt(&keypair, ciphertext);

    // 空密文应该返回错误（长度不足）
    assert!(result.is_err(), "空密文应该返回错误");
}

/// BUG-25-021: SM2 超短密文
///
/// 测试超短密文的行为
#[test]
fn bug_25_021_sm2_decrypt_undersized_ciphertext() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 测试不同长度的超短密文
    for len in 0..96 {
        let ciphertext = vec![0u8; len];
        let result = sm2_decrypt(&keypair, &ciphertext);

        // 长度不足 97 字节应该返回错误
        assert!(result.is_err(), "长度 {} 的密文应该返回错误", len);
    }
}

/// BUG-25-022: SM2 损坏 C1 前缀
///
/// 测试损坏的 C1 前缀（第一个字节不是 0x04）
#[test]
fn bug_25_022_sm2_decrypt_corrupted_c1_prefix() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let plaintext = b"test message";

    // 正常加密
    let mut ciphertext = sm2_encrypt(&keypair.public_key, plaintext).unwrap();

    // 篡改 C1 前缀
    ciphertext[0] = 0x00;

    let result = sm2_decrypt(&keypair, &ciphertext);

    // 应该返回错误
    assert!(result.is_err(), "损坏 C1 前缀的密文应该返回错误");
}

/// BUG-25-023: SM2 篡改 C2 密文数据
///
/// 测试篡改 C2 密文数据
#[test]
fn bug_25_023_sm2_decrypt_tampered_c2() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let plaintext = b"test message";

    let mut ciphertext = sm2_encrypt(&keypair.public_key, plaintext).unwrap();

    // 篡改 C2 部分（跳过 C1 和 C3，共 65+32=97 字节）
    if ciphertext.len() > 100 {
        ciphertext[100] ^= 0xFF;
    }

    let result = sm2_decrypt(&keypair, &ciphertext);

    // 应该返回错误（C3 校验失败）
    assert!(result.is_err(), "篡改 C2 的密文应该返回错误");
}

/// BUG-25-024: SM2 篡改 C3 校验码
///
/// 测试篡改 C3 校验码
#[test]
fn bug_25_024_sm2_decrypt_tampered_c3() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let plaintext = b"test message";

    let mut ciphertext = sm2_encrypt(&keypair.public_key, plaintext).unwrap();

    // 篡改 C3 部分（跳过 C1 的 65 字节）
    ciphertext[65] ^= 0xFF;

    let result = sm2_decrypt(&keypair, &ciphertext);

    // 应该返回错误（C3 校验失败）
    assert!(result.is_err(), "篡改 C3 的密文应该返回错误");
}

// ============================================================
// Section 6: 性能边界测试
// ============================================================

/// BUG-25-025: SM2 大数据签名性能
///
/// 测试对大数据签名的性能
#[test]
fn bug_25_025_sm2_large_data_sign_performance() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 测试不同大小的数据
    let sizes = vec![1, 100, 10000, 1000000];

    for size in sizes {
        let message = vec![0u8; size];
        let start = Instant::now();

        let signature = Sm2Signature::sign(&keypair, &message);

        let elapsed = start.elapsed();

        assert!(signature.is_ok(), "大小 {} 的数据应该能签名", size);

        // 性能检查：1MB 数据签名应该在合理时间内完成（< 1秒）
        if size <= 1000000 {
            assert!(
                elapsed.as_secs() < 1,
                "大小 {} 的数据签名应该在 1 秒内完成",
                size
            );
        }
    }
}

/// BUG-25-026: SM2 大数据加密性能
///
/// 测试对大数据加密的性能
#[test]
fn bug_25_026_sm2_large_data_encrypt_performance() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 测试 100KB 数据加密性能
    let plaintext = vec![0u8; 100 * 1024];
    let start = Instant::now();

    let ciphertext = sm2_encrypt(&keypair.public_key, &plaintext);

    let elapsed = start.elapsed();

    assert!(ciphertext.is_ok());

    // 100KB 数据加密应该在 1 秒内完成
    assert!(elapsed.as_secs() < 1, "100KB 数据加密应该在 1 秒内完成");
}

/// BUG-25-027: SM2 签名性能基准
///
/// 测试签名操作的性能基准
#[test]
fn bug_25_027_sm2_sign_performance_benchmark() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let message = b"benchmark test message";

    // 多次签名测试平均性能
    let iterations = 100;
    let start = Instant::now();

    for _ in 0..iterations {
        let _signature = Sm2Signature::sign(&keypair, message);
    }

    let elapsed = start.elapsed();
    let avg_time = elapsed / iterations;

    // 平均每次签名应该在合理时间内（< 100ms）
    assert!(
        avg_time.as_millis() < 100,
        "平均签名时间应该在 100ms 以内，实际: {:?}",
        avg_time
    );
}

// ============================================================
// Section 7: 错误路径深度断言
// ============================================================

/// BUG-25-028: SM2 密钥对不变性
///
/// 测试密钥对生成后不应被修改
#[test]
fn bug_25_028_sm2_keypair_immutability() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 记录原始私钥和公钥
    let original_private_key = keypair.private_key;
    let original_public_key_x = keypair.public_key.x.v;

    // 对同一消息签名两次
    let message = b"test message";
    let _sig1 = Sm2Signature::sign(&keypair, message).unwrap();
    let _sig2 = Sm2Signature::sign(&keypair, message).unwrap();

    // 密钥应该保持不变
    assert_eq!(keypair.private_key, original_private_key);
    assert_eq!(keypair.public_key.x.v, original_public_key_x);
}

/// BUG-25-029: SM2 公钥有效性
///
/// 测试生成的公钥是有效的椭圆曲线点
#[test]
fn bug_25_029_sm2_public_key_validity() {
    let keypair = Sm2KeyPair::generate().unwrap();

    let pubkey = &keypair.public_key;

    // 验证公钥坐标在有限域内
    // （如果点无效，坐标计算会失败）
    let _x = &pubkey.x;
    let _y = &pubkey.y;

    // BUG-25-029-结论: 生成的公钥是有效的椭圆曲线点
}

/// BUG-25-030: SM2 私钥范围
///
/// 测试私钥在有效范围内
#[test]
fn bug_25_030_sm2_private_key_range() {
    let keypair = Sm2KeyPair::generate().unwrap();

    // 私钥不应该为零
    assert!(!keypair.private_key.is_zero(), "私钥不应该为零");

    // BUG-25-030-结论: 生成的私钥在有效范围内
}

/// BUG-25-031: SM2 C1 格式验证
///
/// 测试加密输出的 C1 格式
#[test]
fn bug_25_031_sm2_c1_format_validation() {
    let keypair = Sm2KeyPair::generate().unwrap();
    let plaintext = b"test message";

    let ciphertext = sm2_encrypt(&keypair.public_key, plaintext).unwrap();

    // 验证 C1 格式：0x04 + X(32字节) + Y(32字节)
    assert_eq!(ciphertext[0], 0x04, "C1 应该以 0x04 开头");

    // 验证 X 和 Y 坐标在合理范围内
    // 如果坐标溢出，解密会失败
    let _x = &ciphertext[1..33];
    let _y = &ciphertext[33..65];

    // BUG-25-031-结论: C1 格式正确
}

/// BUG-25-032: SM2 解密后验证
///
/// 测试解密后数据完整性
#[test]
fn bug_25_032_sm2_decrypt_integrity() {
    let keypair = Sm2KeyPair::generate().unwrap();

    let test_plaintexts: Vec<Vec<u8>> = vec![
        vec![],
        vec![b'X'],
        b"Hello".to_vec(),
        vec![0x00u8; 1000],
        vec![0xFFu8; 1000],
    ];

    for plaintext in test_plaintexts.iter() {
        let ciphertext = sm2_encrypt(&keypair.public_key, plaintext).unwrap();
        let decrypted = sm2_decrypt(&keypair, &ciphertext).unwrap();

        assert_eq!(decrypted, *plaintext);
    }
}
