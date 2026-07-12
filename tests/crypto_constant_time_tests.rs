//! crypto/constant_time.rs 覆盖率驱动测试
//!
//! 测试目标：constant_time_eq + crypto_retry_backoff
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::crypto::constant_time::{constant_time_eq, crypto_retry_backoff};
use std::time::Instant;

// ========================================================================
// constant_time_eq 测试
// ========================================================================

/// 相同内容的等长切片返回 true
#[test]
fn constant_time_eq_identical_slices_returns_true() {
    // Arrange
    let a = b"hello world";
    let b = b"hello world";

    // Act
    let result = constant_time_eq(a, b);

    // Assert
    assert!(result, "相同内容应返回 true");
}

/// 不同内容的等长切片返回 false
#[test]
fn constant_time_eq_different_content_returns_false() {
    // Arrange
    let a = b"hello world";
    let b = b"HELLO WORLD";

    // Act
    let result = constant_time_eq(a, b);

    // Assert
    assert!(!result, "不同内容应返回 false");
}

/// 长度不同直接返回 false（不进入 ct_eq）
#[test]
fn constant_time_eq_different_lengths_returns_false_early() {
    // Arrange
    let a = b"short";
    let b = b"longer string";

    // Act
    let result = constant_time_eq(a, b);

    // Assert
    assert!(!result, "不同长度应返回 false");
    // 空对非空也触发该分支
    assert!(!constant_time_eq(b"", b"x"), "空对非空应返回 false");
    assert!(!constant_time_eq(b"x", b""), "非空对空应返回 false");
}

/// 两个空切片比较返回 true
#[test]
fn constant_time_eq_empty_slices_returns_true() {
    // Arrange
    let a: &[u8] = b"";
    let b: &[u8] = b"";

    // Act
    let result = constant_time_eq(a, b);

    // Assert
    assert!(result, "两个空切片应视为相等");
}

/// 单字节相等
#[test]
fn constant_time_eq_single_byte_equal() {
    // Arrange
    let a = [0x42u8];
    let b = [0x42u8];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "0x42 == 0x42");
}

/// 单字节不相等
#[test]
fn constant_time_eq_single_byte_not_equal() {
    // Arrange
    let a = [0x00u8];
    let b = [0xFFu8];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "0x00 != 0xFF");
}

/// 大切片（32 字节，对标 SM 标量长度）比较
#[test]
fn constant_time_eq_32_byte_scalar_comparison() {
    // Arrange
    let scalar = [0xAAu8; 32];
    let same = [0xAAu8; 32];
    let mut diff = [0xAAu8; 32];
    diff[31] = 0xBB;

    // Act & Assert
    assert!(constant_time_eq(&scalar, &same), "32 字节全等应返回 true");
    assert!(
        !constant_time_eq(&scalar, &diff),
        "仅末字节不同应返回 false"
    );
}

/// 仅首位不同的等长切片
#[test]
fn constant_time_eq_first_byte_differs() {
    // Arrange
    let a = [0x00u8, 0x01, 0x02, 0x03];
    let b = [0xFFu8, 0x01, 0x02, 0x03];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "首位不同应返回 false");
}

/// 仅末位不同的等长切片
#[test]
fn constant_time_eq_last_byte_differs() {
    // Arrange
    let a = [0x01u8, 0x02, 0x03, 0x04];
    let b = [0x01u8, 0x02, 0x03, 0xFF];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "末位不同应返回 false");
}

/// 全部为零的等长切片
#[test]
fn constant_time_eq_all_zeros() {
    // Arrange
    let a = [0x00u8; 16];
    let b = [0x00u8; 16];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "全零等长切片应返回 true");
}

/// 全部 0xFF 的等长切片
#[test]
fn constant_time_eq_all_ones() {
    // Arrange
    let a = [0xFFu8; 16];
    let b = [0xFFu8; 16];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "全 0xFF 等长切片应返回 true");
}

/// 相同大切片比较（1KB）不会因长度产生差异
#[test]
fn constant_time_eq_large_identical_slices() {
    // Arrange
    let a = vec![0x5Au8; 1024];
    let b = vec![0x5Au8; 1024];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "1KB 相同切片应返回 true");
}

/// 不同大切片比较（1KB）
#[test]
fn constant_time_eq_large_different_slices() {
    // Arrange
    let a = vec![0x5Au8; 1024];
    let b = vec![0xA5u8; 1024];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "1KB 不同切片应返回 false");
}

// ========================================================================
// crypto_retry_backoff 测试
// ========================================================================

/// retry=0 → 2^0 - 1 = 0，不应 sleep
#[test]
fn crypto_retry_backoff_zero_does_not_sleep() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(0);

    // Assert
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_micros() < 500,
        "retry=0 应在 500us 内返回，实际 {}us",
        elapsed.as_micros()
    );
}

/// retry=1 → 2^1 - 1 = 1us
#[test]
fn crypto_retry_backoff_one_sleeps_one_microsecond() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(1);

    // Assert
    let elapsed = start.elapsed();
    // 线程调度可能有抖动，验证调用已完成不 panic
    assert!(
        elapsed.as_micros() < 100_000,
        "retry=1 应在 100ms 内返回，实际 {}us",
        elapsed.as_micros()
    );
}

/// retry=5 → 2^5 - 1 = 31us
#[test]
fn crypto_retry_backoff_five_exponential() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(5);

    // Assert
    let elapsed = start.elapsed();
    // 31us 应在合理范围内完成
    assert!(
        elapsed.as_micros() < 100_000,
        "retry=5 应在 100ms 内返回，实际 {}us",
        elapsed.as_micros()
    );
}

/// retry=10 → 2^10=1024, saturating_sub(1)=1023, min(1000)=1000us
#[test]
fn crypto_retry_backoff_capped_at_one_millisecond() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(10);

    // Assert
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_micros() >= 500,
        "retry=10 应 sleep >=500us（受调度影响），实际 {}us",
        elapsed.as_micros()
    );
    assert!(
        elapsed.as_micros() < 50_000,
        "retry=10 上限 1000us，实际 {}us",
        elapsed.as_micros()
    );
}

/// retry=20（极大值）仍然被 cap 在 1000us
#[test]
fn crypto_retry_backoff_large_retry_still_capped() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(20);

    // Assert
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_micros() < 100_000,
        "retry=20 仍应被 cap 在 1ms，实际 {}us",
        elapsed.as_micros()
    );
}

/// retry=2 → 2^2 - 1 = 3us
#[test]
fn crypto_retry_backoff_two_exponential() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(2);

    // Assert
    let elapsed = start.elapsed();
    assert!(elapsed.as_micros() < 100_000, "retry=2 应在 100ms 内返回");
}

/// 连续多次 backoff 不 panic
#[test]
fn crypto_retry_backoff_sequential_calls_no_panic() {
    // Arrange & Act — 调用 0..=10 各一次，验证无 panic
    for retry in 0..=10 {
        crypto_retry_backoff(retry);
    }
    // 连续调用极大值也不 panic
    crypto_retry_backoff(100);
}
