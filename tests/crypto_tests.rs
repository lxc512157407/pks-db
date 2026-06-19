//! Crypto 安全机制专项测试
//!
//! 本文件专注密码学安全机制的验证（常量时间比较、私钥清零、重试退避）。
//! 算法 KAT 测试已迁移到独立文件：
//! - `tests/sm3_kat_tests.rs`
//! - `tests/sm4_kat_tests.rs`
//! - `tests/sm2_kat_tests.rs`
//! - `tests/sm9_kat_tests.rs`
//! - `tests/hmac_kat_tests.rs`
//! - `tests/kdf_kat_tests.rs`
//!
//! 遵循铁律 17：测试命名 `<机制>_<行为>`，AAA 三段式，doc 注释。

use pks_db::crypto::constant_time::constant_time_eq;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use pks_db::crypto::sm9::Sm9MasterKey;
use zeroize::Zeroize;

// ============================================================================
// 常量时间比较（防时序侧信道）
// ============================================================================

/// 常量时间比较：相同内容返回 true
#[test]
fn constant_time_eq_accepts_equal_content() {
    // Arrange
    let a = [0x55u8; 32];
    let b = [0x55u8; 32];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "相同内容应返回 true");
}

/// 常量时间比较：单字节差异返回 false
#[test]
fn constant_time_eq_rejects_single_byte_difference() {
    // Arrange
    let a = [0x55u8; 32];
    let mut b = [0x55u8; 32];
    b[31] = 0x54;

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "单字节差异应返回 false");
}

/// 常量时间比较：长度不等返回 false
#[test]
fn constant_time_eq_rejects_unequal_length() {
    // Arrange
    let a = [0x55u8; 32];
    let b = [0x55u8; 31];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "长度不等应返回 false");
}

// ============================================================================
// 私钥内存清零（防内存残留）
// ============================================================================

/// SM2 私钥 Zeroize 实现验证（不使用 drop_in_place + mem::forget 等 UB 模式）
#[test]
fn sm2_private_key_zeroize_clears_secret() {
    // Arrange
    let mut keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    assert!(!keypair.private_key.is_zero(), "生成的私钥不应为零");

    // Act
    keypair.private_key.zeroize();

    // Assert
    assert!(keypair.private_key.is_zero(), "zeroize 后私钥应为零");
}

/// SM9 主私钥 Zeroize 实现验证
#[test]
fn sm9_master_private_key_zeroize_clears_secret() {
    // Arrange
    let mut master = Sm9MasterKey::generate().expect("主密钥生成应成功");
    assert!(!master.master_private.is_zero(), "主私钥不应为零");

    // Act
    master.master_private.zeroize();

    // Assert
    assert!(master.master_private.is_zero(), "zeroize 后主私钥应为零");
}

/// SM2 KeyPair 实现 ZeroizeOnDrop（编译期 trait 约束验证）
#[test]
fn sm2_keypair_implements_zeroize_on_drop() {
    // Arrange — 编译期 trait 约束
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}

    // Act & Assert — 若 Sm2KeyPair 未派生 ZeroizeOnDrop 则编译失败
    assert_zeroize_on_drop::<Sm2KeyPair>();
}

/// SM9 MasterKey 实现 ZeroizeOnDrop（编译期 trait 约束验证）
#[test]
fn sm9_master_key_implements_zeroize_on_drop() {
    // Arrange
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}

    // Act & Assert
    assert_zeroize_on_drop::<Sm9MasterKey>();
}

// ============================================================================
// 重试退避（防死循环）
// ============================================================================

/// SM2 签名连续多次不挂起（验证退避逻辑正常）
#[test]
fn sm2_sign_retry_does_not_hang() {
    // Arrange
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Act — 连续签名 50 次
    for i in 0..50 {
        let msg = format!("retry-backoff-{}", i);
        let _sig = Sm2Signature::sign(&keypair, msg.as_bytes()).expect("签名应成功");
    }

    // Assert — 到达此处即证明退避不导致死循环
}
