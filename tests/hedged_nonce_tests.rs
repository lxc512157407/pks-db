//! Hedged nonce 集成测试（S14.3）。
//!
//! 测试策略（铁律 17）：
//! - 正常路径：nonce 非零 + 签名-验签往返
//! - 安全属性：非确定性（同输入不同输出）
//! - 可靠性：100 次连续调用

use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::hedged_nonce::generate_hedged_nonce;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};

fn hex_decode(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex 解码失败"))
        .collect()
}

/// 构造测试用密钥对（GB/T 32918.5-2012 A.2 示例私钥）
fn test_keypair() -> Sm2KeyPair {
    let d_bytes = hex_decode("128B2FA8BD433C6C068C8D803DFF79792A519A55ED71D84FC9A1C6F4A21C5B14");
    Sm2KeyPair::from_private_key(&d_bytes).expect("密钥对生成失败")
}

/// hedged nonce 应返回非零值且 < 曲线阶 n
#[test]
fn hedged_nonce_returns_valid_value() {
    // Arrange
    let keypair = test_keypair();
    let curve = Sm2Curve::params();
    let message = b"test message for hedged nonce";

    // Act
    let k = generate_hedged_nonce(&keypair.private_key, message).expect("hedged nonce 生成失败");

    // Assert
    assert!(!k.is_zero(), "nonce 不应为零");
    assert!(k.lt(&curve.n), "nonce 应 < n");
}

/// hedged nonce 应具有非确定性：相同输入两次调用产生不同 k
#[test]
fn hedged_nonce_is_non_deterministic() {
    // Arrange
    let keypair = test_keypair();
    let message = b"same message";

    // Act
    let k1 = generate_hedged_nonce(&keypair.private_key, message).expect("第一次生成失败");
    let k2 = generate_hedged_nonce(&keypair.private_key, message).expect("第二次生成失败");

    // Assert — aux_random 使得两次输出几乎必然不同（碰撞概率 2^-256）
    assert_ne!(k1, k2, "hedged nonce 应非确定（aux_random 提供熵）");
}

/// hedged 签名 + 验签往返：签名通过 hedged nonce 生成，验签必须通过
#[test]
fn hedged_sign_verify_roundtrip() {
    // Arrange
    let keypair = test_keypair();
    let message = b"hedged roundtrip test";

    // Act
    let sig = Sm2Signature::sign(&keypair, message).expect("签名失败");

    // Assert
    let valid = Sm2Signature::verify(&keypair.public_key, message, &sig);
    assert!(valid, "hedged 签名验签应通过");
}

/// 连续多次 hedged 签名都应产生不同的 (r, s) 且都验签通过
#[test]
fn hedged_sign_produces_unique_signatures() {
    // Arrange
    let keypair = test_keypair();
    let message = b"repeated signing test";

    // Act
    let sig1 = Sm2Signature::sign(&keypair, message).expect("第一次签名失败");
    let sig2 = Sm2Signature::sign(&keypair, message).expect("第二次签名失败");

    // Assert — 两次签名 r 应不同（hedged nonce 的随机性）
    assert_ne!(sig1.r, sig2.r, "hedged 签名 r 应不同（nonce 非确定）");
    assert!(
        Sm2Signature::verify(&keypair.public_key, message, &sig1),
        "第一次签名验签失败"
    );
    assert!(
        Sm2Signature::verify(&keypair.public_key, message, &sig2),
        "第二次签名验签失败"
    );
}

/// hedged nonce 100 次连续调用均成功（验证可靠性）
#[test]
fn hedged_nonce_reliable_across_100_calls() {
    // Arrange
    let keypair = test_keypair();
    let curve = Sm2Curve::params();

    // Act + Assert
    for i in 0..100u32 {
        let msg = format!("reliability test {i}");
        let k =
            generate_hedged_nonce(&keypair.private_key, msg.as_bytes()).unwrap_or_else(|e| {
                panic!("第 {i} 次 hedged nonce 生成失败: {e:?}")
            });
        assert!(!k.is_zero(), "第 {i} 次 nonce 为零");
        assert!(k.lt(&curve.n), "第 {i} 次 nonce >= n");
    }
}
