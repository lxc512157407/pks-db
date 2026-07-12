//! Hedged nonce 集成测试（S14.3）。
//!
//! 测试策略（铁律 17）：
//! - 正常路径：nonce 非零 + 签名-验签往返
//! - 安全属性：非确定性（同输入不同输出）
//! - 可靠性：100 次连续调用

use pks_db::crypto::big_int::U256;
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
        let k = generate_hedged_nonce(&keypair.private_key, msg.as_bytes())
            .unwrap_or_else(|e| panic!("第 {i} 次 hedged nonce 生成失败: {e:?}"));
        assert!(!k.is_zero(), "第 {i} 次 nonce 为零");
        assert!(k.lt(&curve.n), "第 {i} 次 nonce >= n");
    }
}

// ==================== 从 hedged_nonce_coverage_tests.rs 合并的测试 ====================

/// 空消息应正常生成 nonce（边界值：message = b""）
#[test]
fn hedged_nonce_with_empty_message_succeeds() {
    // Arrange
    let key = U256::ONE;  // 使用ONE替代new(0x12345, 0, 0, 0)

    // Act
    let k = generate_hedged_nonce(&key, b"").expect("空消息应成功生成 nonce");

    // Assert
    assert!(!k.is_zero(), "空消息的 nonce 不应为零");
}

/// 全 0 私钥应正常生成 nonce（边界值：private_key = 0）
#[test]
fn hedged_nonce_with_zero_private_key_succeeds() {
    // Arrange
    let zero_key = U256::ZERO;

    // Act
    let k = generate_hedged_nonce(&zero_key, b"test message").expect("全 0 私钥应成功生成 nonce");

    // Assert
    assert!(!k.is_zero(), "全 0 私钥的 nonce 不应为零");
}

/// 最大 U256 私钥应正常生成 nonce（边界值）
#[test]
fn hedged_nonce_with_max_private_key_succeeds() {
    // Arrange — U256 最大值（全 1）
    let max_bytes = [0xFFu8; 32];
    let max_key = U256::from_bytes_be(&max_bytes).expect("构造最大 U256 失败");

    // Act
    let k = generate_hedged_nonce(&max_key, b"max key test").expect("最大私钥应成功生成 nonce");

    // Assert
    assert!(!k.is_zero(), "最大私钥的 nonce 不应为零");
}

/// 不同私钥 + 相同消息应产生不同 nonce（私钥隔离）
#[test]
fn hedged_nonce_differs_across_different_private_keys() {
    // Arrange
    let key_a = U256::new(0xAAA, 0, 0, 0);
    let key_b = U256::new(0xBBB, 0, 0, 0);
    let msg = b"same message";

    // Act
    let k_a = generate_hedged_nonce(&key_a, msg).expect("key_a nonce 失败");
    let k_b = generate_hedged_nonce(&key_b, msg).expect("key_b nonce 失败");

    // Assert — 即使 aux_random 随机，prefix 不同（私钥不同），
    // 两次 k 几乎必然不同
    assert_ne!(k_a, k_b, "不同私钥应产生不同的 nonce");
}

/// 不同消息 + 相同私钥应产生不同 nonce（消息隔离）
#[test]
fn hedged_nonce_differs_across_different_messages() {
    // Arrange
    let key = U256::new(0x1234, 0, 0, 0);

    // Act
    let k_a = generate_hedged_nonce(&key, b"message A").expect("msg A nonce 失败");
    let k_b = generate_hedged_nonce(&key, b"message B").expect("msg B nonce 失败");

    // Assert
    assert_ne!(k_a, k_b, "不同消息应产生不同的 nonce");
}

