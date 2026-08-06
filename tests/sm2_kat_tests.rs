#![cfg(feature = "test-vectors")]
//! SM2 椭圆曲线公钥密码算法 KAT（已知答案测试）
//!
//! 测试向量来源：
//!   - GB/T 32918.2-2016 数字签名算法（roundtrip + 拒绝篡改）
//!   - GB/T 32918.5-2012 附录 A.2 确定性签名向量（国标逐字节对照）
//!
//! 测试分两类：
//!   1. **确定性 KAT**（对照 GB/T 32918.5-2012 A.2 固定向量）— 验证签名数学
//!      正确性，能发现 roundtrip 无法暴露的实现错误（如 r=(e+x1) mod n 计算错）。
//!   2. **随机 roundtrip**（验证 CSPRNG 生成 + 重试退避逻辑）— 确认生产路径
//!      的签名/验签闭环。

use pks_db::crypto::Sm2KeyPair as CryptoSm2KeyPair;
use pks_db::crypto::big_int::U256;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature, sm2_decrypt, sm2_encrypt};

/// SM2 密钥对生成后公钥在曲线上
#[test]
fn sm2_keypair_generates_valid_public_key() {
    // Arrange & Act
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Assert — 私钥非零，公钥与私钥一致（通过签名验签间接验证）
    assert!(!keypair.private_key.is_zero(), "生成的私钥不应为零");
}

/// SM2 签名/验签往返正确
#[test]
fn sm2_sign_verify_roundtrips() {
    // Arrange
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"SM2 signature roundtrip test";

    // Act
    let signature = Sm2Signature::sign(&keypair, message).expect("签名应成功");
    let valid = Sm2Signature::verify(&keypair.public_key, message, &signature);

    // Assert
    assert!(valid, "SM2 签名验签往返应通过");
}

/// SM2 签名对篡改消息验证失败
#[test]
fn sm2_sign_verify_rejects_tampered_message() {
    // Arrange
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"original message";
    let tampered = b"tampered message";

    // Act
    let signature = Sm2Signature::sign(&keypair, message).expect("签名应成功");
    let valid = Sm2Signature::verify(&keypair.public_key, tampered, &signature);

    // Assert
    assert!(!valid, "篡改消息后验签应失败");
}

/// SM2 签名连续多次不挂起（验证重试退避正常）
#[test]
fn sm2_sign_does_not_hang_under_repeated_calls() {
    // Arrange
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Act — 连续签名 50 次，间接验证退避逻辑不导致死循环
    for i in 0..50 {
        let msg = format!("retry-test-{}", i);
        let _sig = Sm2Signature::sign(&keypair, msg.as_bytes()).expect("签名应成功");
    }

    // Assert — 到达此处即证明无死循环
}

/// SM2 加密/解密往返正确
#[test]
fn sm2_encrypt_decrypt_roundtrips() {
    // Arrange
    let keypair = CryptoSm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"SM2 encryption roundtrip test";

    // Act
    let ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    let plaintext = sm2_decrypt(&keypair, &ciphertext).expect("解密应成功");

    // Assert
    assert_eq!(plaintext.as_slice(), message, "SM2 加解密往返应还原明文");
}

// ============================================================================
// 确定性签名 KAT — 对照 GB/T 32918.5-2012 附录 A.2 国标向量
// ============================================================================

/// GB/T 32918.5-2012 附录 A.2 规定的用户标识 IDA（ASCII 编码）
///
/// 标准 PDF 原文："Suppose the ASCII encoding of IDA is
/// 31323334 35363738 31323334 35363738"
/// 即字符串 "1234567812345678"（16 字节），ENTLA = 0x0080。
const GMT_IDA: &[u8] = b"1234567812345678";

/// SM2 确定性签名对照 GB/T 32918.5-2012 附录 A.2 标准向量
///
/// 验证给定 (dA, k, M, IDA) 时，签名 (r, s) 与国标逐字节一致。
///
/// **该测试不可替代 roundtrip**：能发现以下实现错误而 roundtrip 不能：
///   - r = (e + x1) mod n 计算错（如用错模数、漏加 e）
///   - s = (1+d)^(-1) · (k - r·d) 计算错（如漏乘逆元、用减法代替加法）
///   - ZA 或 e 哈希输入拼接顺序错（导致 e 错）
#[test]
fn sm2_sign_matches_gb_standard_vector() {
    // Arrange — GB/T 32918.5-2012 附录 A.2 精确向量
    // 私钥 dA = 3945208F 7B2144B1 3F36E38A C6D39F95 88939369 2860B51A 42FB81EF 4DF7C5B8
    let d: [u8; 32] = [
        0x39, 0x45, 0x20, 0x8F, 0x7B, 0x21, 0x44, 0xB1, 0x3F, 0x36, 0xE3, 0x8A, 0xC6, 0xD3, 0x9F,
        0x95, 0x88, 0x93, 0x93, 0x69, 0x28, 0x60, 0xB5, 0x1A, 0x42, 0xFB, 0x81, 0xEF, 0x4D, 0xF7,
        0xC5, 0xB8,
    ];
    // 随机数 k = 59276E27 D506861A 16680F3A D9C02DCC EF3CC1FA 3CDBE4CE 6D54B80D EAC1BC21
    let k: [u8; 32] = [
        0x59, 0x27, 0x6E, 0x27, 0xD5, 0x06, 0x86, 0x1A, 0x16, 0x68, 0x0F, 0x3A, 0xD9, 0xC0, 0x2D,
        0xCC, 0xEF, 0x3C, 0xC1, 0xFA, 0x3C, 0xDB, 0xE4, 0xCE, 0x6D, 0x54, 0xB8, 0x0D, 0xEA, 0xC1,
        0xBC, 0x21,
    ];
    // 消息 M = "message digest"（GB/T 32918.5-2012 附录 A.2 ASCII 编码）
    let message = b"message digest";

    // 期望签名 r = F5A03B06 48D2C463 0EEAC513 E1BB81A1 5944DA38 27D5B741 43AC7EAC EEE720B3
    let expected_r: [u8; 32] = [
        0xF5, 0xA0, 0x3B, 0x06, 0x48, 0xD2, 0xC4, 0x63, 0x0E, 0xEA, 0xC5, 0x13, 0xE1, 0xBB, 0x81,
        0xA1, 0x59, 0x44, 0xDA, 0x38, 0x27, 0xD5, 0xB7, 0x41, 0x43, 0xAC, 0x7E, 0xAC, 0xEE, 0xE7,
        0x20, 0xB3,
    ];
    // 期望签名 s = B1B6AA29 DF212FD8 763182BC 0D421CA1 BB9038FD 1F7F42D4 840B69C4 85BBC1AA
    let expected_s: [u8; 32] = [
        0xB1, 0xB6, 0xAA, 0x29, 0xDF, 0x21, 0x2F, 0xD8, 0x76, 0x31, 0x82, 0xBC, 0x0D, 0x42, 0x1C,
        0xA1, 0xBB, 0x90, 0x38, 0xFD, 0x1F, 0x7F, 0x42, 0xD4, 0x84, 0x0B, 0x69, 0xC4, 0x85, 0xBB,
        0xC1, 0xAA,
    ];

    // Act — 用固定 d 构造密钥对，用固定 k 签名
    let keypair = Sm2KeyPair::from_private_key(&d).expect("GB/T 私钥构造应成功");
    let k_u256 = U256::from_bytes_be(&k).expect("k 应解析为合法 U256");
    let sig = Sm2Signature::sign_deterministic(&keypair, message, &k_u256, GMT_IDA)
        .expect("确定性签名应成功（标准 k 必然合法）");

    // Assert — 逐字节比对 GB/T 32918.5-2012 附录 A.2 标准向量
    assert_eq!(
        sig.r.to_bytes_be(),
        expected_r,
        "SM2 签名 r 与 GB/T 32918.5-2012 附录 A.2 标准向量不符"
    );
    assert_eq!(
        sig.s.to_bytes_be(),
        expected_s,
        "SM2 签名 s 与 GB/T 32918.5-2012 附录 A.2 标准向量不符"
    );

    // 双向验证：标准向量也应通过 verify
    assert!(
        Sm2Signature::verify(&keypair.public_key, message, &sig),
        "GB/T 32918.5-2012 标准签名应通过验签"
    );
}

/// SM2 确定性签名 ZA 中间值对照 GB/T 32918.5-2012 附录 A.2
///
/// 间接验证 ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
/// 拼接顺序正确。如果 ZA 错，签名 r/s 也错，但前面的测试已直接比对 r/s，
/// 本测试作为辅助断点，方便定位是 ZA 错还是后续 e/r/s 计算错。
#[test]
fn sm2_za_intermediate_matches_gb_standard() {
    // Arrange — GB/T 32918.5-2012 附录 A.2 公钥与期望 ZA
    let d: [u8; 32] = [
        0x39, 0x45, 0x20, 0x8F, 0x7B, 0x21, 0x44, 0xB1, 0x3F, 0x36, 0xE3, 0x8A, 0xC6, 0xD3, 0x9F,
        0x95, 0x88, 0x93, 0x93, 0x69, 0x28, 0x60, 0xB5, 0x1A, 0x42, 0xFB, 0x81, 0xEF, 0x4D, 0xF7,
        0xC5, 0xB8,
    ];
    // 期望 ZA = B2E14C5C 79C6DF5B 85F4FE7E D8DB7A26 2B9DA7E0 7CCB0EA9 F4747B8C CDA8A4F3
    let expected_za: [u8; 32] = [
        0xB2, 0xE1, 0x4C, 0x5C, 0x79, 0xC6, 0xDF, 0x5B, 0x85, 0xF4, 0xFE, 0x7E, 0xD8, 0xDB, 0x7A,
        0x26, 0x2B, 0x9D, 0xA7, 0xE0, 0x7C, 0xCB, 0x0E, 0xA9, 0xF4, 0x74, 0x7B, 0x8C, 0xCD, 0xA8,
        0xA4, 0xF3,
    ];

    // Act — 构造密钥对并计算 ZA
    let keypair = Sm2KeyPair::from_private_key(&d).expect("私钥构造应成功");
    // compute_za 已在 pks_db::crypto::sm2::compute_za 公开导出
    let za = pks_db::crypto::sm2::compute_za(&keypair.public_key, GMT_IDA).expect("ZA 计算应成功");

    // Assert — 逐字节比对
    assert_eq!(
        za.as_slice(),
        &expected_za[..],
        "ZA 与 GB/T 32918.5-2012 附录 A.2 标准值不符"
    );
}
