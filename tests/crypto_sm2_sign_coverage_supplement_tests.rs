//! SM2 数字签名（sign.rs）覆盖率补充测试 — 增量部分
//!
//! `crypto_sm2_sign_coverage_tests.rs`（另一 agent）已覆盖：
//! - sign_deterministic k=0/k≥n/合法k 路径
//! - verify r=0/s=0/r≥n/s≥n/t=0 拒绝
//! - sign_with_id/verify_with_id 自定义 ID 往返 + ID 不匹配失败
//! - to_bytes/from_bytes 往返
//!
//! 本文件补充：
//! - sign_with_id 超长 ID Err 路径
//! - verify_with_id 超长 ID → false
//! - sign 非确定性（hedged nonce 随机性）
//! - 空消息边界
//! - 篡改 r/s 后验签失败
//! - 错误公钥验签失败
//! - 不同消息不同签名
//! - Clone/Debug 一致性

use pks_db::crypto::big_int::U256;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};

// ---------------------------------------------------------------------------
// sign_with_id / verify_with_id 错误路径
// ---------------------------------------------------------------------------

/// 超长 ID 导致 compute_za 失败，sign_with_id 应返回 Err。
#[test]
fn sign_with_id_rejects_oversized_id() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let oversized_id = vec![0x41u8; 8192];

    // Act
    let result = Sm2Signature::sign_with_id(&kp, b"msg", &oversized_id);

    // Assert
    assert!(result.is_err(), "超长 ID 应导致签名失败");
}

/// verify_with_id 超长 ID 应返回 false（compute_za Err 分支）。
#[test]
fn verify_with_id_returns_false_for_oversized_id() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let sig = Sm2Signature::sign(&kp, b"msg").expect("签名应成功");
    let oversized_id = vec![0x41u8; 8192];

    // Act
    let valid = Sm2Signature::verify_with_id(&kp.public_key, b"msg", &sig, &oversized_id);

    // Assert
    assert!(!valid, "超长 ID 验签应返回 false");
}

/// sign_deterministic 超长 ID 也应失败。
#[test]
fn sign_deterministic_rejects_oversized_id() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let oversized_id = vec![0x41u8; 8192];
    let k = U256::from_bytes_be(&[1u8; 32]).expect("k 解析应成功");

    // Act
    let result = Sm2Signature::sign_deterministic(&kp, b"msg", &k, &oversized_id);

    // Assert
    assert!(result.is_err(), "超长 ID 应导致确定性签名失败");
}

// ---------------------------------------------------------------------------
// sign 随机性与边界
// ---------------------------------------------------------------------------

/// hedged nonce 使同一消息两次签名产生不同结果。
#[test]
fn sign_is_non_deterministic_due_to_hedged_nonce() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msg = b"same message";

    // Act
    let sig1 = Sm2Signature::sign(&kp, msg).expect("第一次签名应成功");
    let sig2 = Sm2Signature::sign(&kp, msg).expect("第二次签名应成功");

    // Assert — hedged nonce 引入随机扰动，两次签名应不同
    assert_ne!(
        sig1.to_bytes(),
        sig2.to_bytes(),
        "hedged nonce 应使签名不确定"
    );
    assert!(
        Sm2Signature::verify(&kp.public_key, msg, &sig1),
        "第一次签名应验签通过"
    );
    assert!(
        Sm2Signature::verify(&kp.public_key, msg, &sig2),
        "第二次签名应验签通过"
    );
}

/// 不同消息应产生不同签名。
#[test]
fn sign_produces_different_signatures_for_different_messages() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let sig1 = Sm2Signature::sign(&kp, b"message A").expect("签名 A 应成功");
    let sig2 = Sm2Signature::sign(&kp, b"message B").expect("签名 B 应成功");

    // Assert
    assert_ne!(sig1.to_bytes(), sig2.to_bytes(), "不同消息应产生不同签名");
}

/// 空消息签名应正确往返（边界值）。
#[test]
fn sign_verify_empty_message_roundtrip() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let sig = Sm2Signature::sign(&kp, b"").expect("空消息签名应成功");
    let valid = Sm2Signature::verify(&kp.public_key, b"", &sig);

    // Assert
    assert!(valid, "空消息签名验签应通过");
}

// ---------------------------------------------------------------------------
// verify 篡改检测
// ---------------------------------------------------------------------------

/// 篡改 r 后验签应失败。
#[test]
fn verify_rejects_tampered_r() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msg = b"tamper r test";
    let sig = Sm2Signature::sign(&kp, msg).expect("签名应成功");
    let mut r_bytes = sig.r.to_bytes_be();
    r_bytes[31] ^= 0x01; // 翻转最后一字节
    let tampered_r = U256::from_bytes_be(&r_bytes).expect("篡改 r 解析应成功");
    let bad_sig = Sm2Signature {
        r: tampered_r,
        s: sig.s,
    };

    // Act
    let valid = Sm2Signature::verify(&kp.public_key, msg, &bad_sig);

    // Assert
    assert!(!valid, "篡改 r 后验签应失败");
}

/// 篡改 s 后验签应失败。
#[test]
fn verify_rejects_tampered_s() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let msg = b"tamper s test";
    let sig = Sm2Signature::sign(&kp, msg).expect("签名应成功");
    let mut s_bytes = sig.s.to_bytes_be();
    s_bytes[31] ^= 0x01;
    let tampered_s = U256::from_bytes_be(&s_bytes).expect("篡改 s 解析应成功");
    let bad_sig = Sm2Signature {
        r: sig.r,
        s: tampered_s,
    };

    // Act
    let valid = Sm2Signature::verify(&kp.public_key, msg, &bad_sig);

    // Assert
    assert!(!valid, "篡改 s 后验签应失败");
}

/// 使用错误的公钥验签应失败。
#[test]
fn verify_rejects_wrong_public_key() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let other_kp = Sm2KeyPair::generate().expect("另一个密钥对应成功");
    let msg = b"wrong key test";
    let sig = Sm2Signature::sign(&kp, msg).expect("签名应成功");

    // Act
    let valid = Sm2Signature::verify(&other_kp.public_key, msg, &sig);

    // Assert
    assert!(!valid, "用错误公钥验签应失败");
}

// ---------------------------------------------------------------------------
// Clone / Debug
// ---------------------------------------------------------------------------

/// Sm2Signature Clone 应产生相同签名。
#[test]
fn signature_clone_is_equal() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let sig = Sm2Signature::sign(&kp, b"clone test").expect("签名应成功");

    // Act
    let cloned = sig.clone();

    // Assert
    assert_eq!(sig.to_bytes(), cloned.to_bytes(), "克隆应产生相同签名");
}
