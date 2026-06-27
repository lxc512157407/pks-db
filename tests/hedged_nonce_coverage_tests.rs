//! src/crypto/hedged_nonce.rs 覆盖率驱动测试
//!
//! 补充 hedged_nonce_tests.rs 未覆盖的边界场景：
//! - 空消息
//! - 全 0 私钥（边界值）
//! - 最大私钥值
//! - 不同私钥产生不同 nonce（隔离性）
//! - k=0 分支不可达说明（SM3 输出全 0 概率 2^-256）
use pks_db::crypto::big_int::U256;
use pks_db::crypto::hedged_nonce::generate_hedged_nonce;

// =========================================================================
// 边界值测试
// =========================================================================

/// 空消息应正常生成 nonce（边界值：message = b""）
#[test]
fn hedged_nonce_with_empty_message_succeeds() {
    // Arrange
    let key = U256::new(0x12345, 0, 0, 0);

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

// =========================================================================
// 隔离性测试
// =========================================================================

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

// =========================================================================
// 不可达分支说明
// =========================================================================
// L49 `rng::fill_random(&mut aux_random)?`：CSPRNG 失败分支不可达。
//   Windows CryptoGenRandom / getrandom 几乎不会失败，且无法通过公开 API 注入故障。
// L57 `U256::from_bytes_be(&k_bytes)?`：from_bytes_be 失败分支不可达。
//   SM3 输出恒为 32 字节，from_bytes_be 对 32 字节输入总是成功。
// L59 `if k.is_zero() { U256::ONE } else { k }`：k=0 分支不可达。
//   SM3 输出全 0 的概率 2^-256，无法通过测试确定性地触发。
