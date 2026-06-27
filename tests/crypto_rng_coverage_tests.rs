//! crypto/rng.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/rng.rs（fill_random / random_bytes）。
//! 覆盖目标：100%（Windows BCryptGenRandom 成功路径 + 都失败 Err 路径 + 封装函数）。
//!
//! 设计：
//! - fill_random 在 Windows 上调用 BCryptGenRandom，测试不能强制失败路径
//!   （系统 RNG 不可用极其罕见），所以失败分支通过源码审查确认不可达
//! - 验证可观测行为：非全零、长度正确、两次调用不同、空切片合法

use pks_db::crypto::rng::{fill_random, random_bytes};
use proptest::prelude::*;

// ====================================================================
// fill_random — 可观测行为
// ====================================================================

/// fill_random 填充后，32 字节缓冲区不应全为零（系统 RNG 质量）。
///
/// 概率分析：32 字节全零概率 = 2^-256，可安全断言非全零。
#[test]
fn fill_random_32_bytes_not_all_zero() {
    // Arrange
    let mut buf = [0u8; 32];

    // Act
    fill_random(&mut buf).expect("系统 RNG 应可用");

    // Assert — 非全零
    assert!(
        buf.iter().any(|&b| b != 0),
        "32 字节随机缓冲区不应全为零（概率 2^-256）"
    );
}

/// fill_random 空切片合法（零长度填充，Ok）。
#[test]
fn fill_random_empty_slice_is_ok() {
    // Arrange
    let mut buf: [u8; 0] = [];

    // Act
    let result = fill_random(&mut buf);

    // Assert
    assert!(result.is_ok(), "空切片 fill_random 应返回 Ok");
}

/// fill_random 1 字节合法，填充后非零（概率 255/256 ≈ 99.6%）。
#[test]
fn fill_random_single_byte_succeeds() {
    // Arrange
    let mut buf = [0u8; 1];

    // Act
    fill_random(&mut buf).expect("1 字节填充应成功");

    // Assert — 不强断言非零（1/256 概率为零），但断言不 panic
    // 多次取值确保至少一次非零
    let mut any_nonzero = false;
    for _ in 0..10 {
        fill_random(&mut buf).expect("填充应成功");
        if buf[0] != 0 {
            any_nonzero = true;
            break;
        }
    }
    assert!(any_nonzero, "10 次 1 字节随机应至少一次非零");
}

/// fill_random 大缓冲区（4096 字节）合法。
#[test]
fn fill_random_large_buffer_succeeds() {
    // Arrange
    let mut buf = vec![0u8; 4096];

    // Act
    fill_random(&mut buf).expect("大缓冲区填充应成功");

    // Assert — 非全零 + 有足够的熵（统计上应有 >4000 个非零字节）
    let nonzero = buf.iter().filter(|&&b| b != 0).count();
    assert!(
        nonzero > 3500,
        "4096 字节随机应有大量非零字节，实际 {}",
        nonzero
    );
}

// ====================================================================
// random_bytes — 封装函数
// ====================================================================

/// random_bytes(32) 返回 32 字节非全零向量。
#[test]
fn random_bytes_32_returns_correct_length() {
    // Act
    let bytes = random_bytes(32).expect("32 字节生成应成功");

    // Assert
    assert_eq!(bytes.len(), 32);
    assert!(bytes.iter().any(|&b| b != 0), "32 随机字节不应全为零");
}

/// random_bytes(0) 返回空 Vec。
#[test]
fn random_bytes_zero_returns_empty_vec() {
    // Act
    let bytes = random_bytes(0).expect("0 字节生成应成功");

    // Assert
    assert!(bytes.is_empty());
}

/// random_bytes(1) 返回 1 字节。
#[test]
fn random_bytes_one_returns_single_byte() {
    // Act
    let bytes = random_bytes(1).expect("1 字节生成应成功");

    // Assert
    assert_eq!(bytes.len(), 1);
}

/// random_bytes(1024) 返回正确长度。
#[test]
fn random_bytes_1024_correct_length() {
    // Act
    let bytes = random_bytes(1024).expect("1024 字节生成应成功");

    // Assert
    assert_eq!(bytes.len(), 1024);
}

// ====================================================================
// 随机性质量 — 两次调用产出不同结果
// ====================================================================

/// 两次 random_bytes(32) 产出不同的字节序列（概率 2^-256 相等）。
#[test]
fn random_bytes_two_calls_differ() {
    // Act
    let a = random_bytes(32).expect("第一次生成应成功");
    let b = random_bytes(32).expect("第二次生成应成功");

    // Assert
    assert_ne!(a, b, "两次 32 字节随机生成应不同（概率 2^-256 相等）");
}

/// 两次 fill_random 同一缓冲区产出不同结果。
#[test]
fn fill_random_two_calls_differ() {
    // Arrange
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];

    // Act
    fill_random(&mut a).expect("第一次填充应成功");
    fill_random(&mut b).expect("第二次填充应成功");

    // Assert
    assert_ne!(a, b, "两次填充应产出不同结果");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 任意 len，random_bytes 返回长度恒等于 len。
    #[test]
    fn random_bytes_length_always_matches(len in 0usize..1024) {
        let bytes = random_bytes(len).expect("CSPRNG 应可用");

        prop_assert_eq!(bytes.len(), len);
    }

    /// 任意 len > 16，random_bytes 返回值非全零（概率上不可能全零）。
    #[test]
    fn random_bytes_not_all_zero_for_large_len(len in 17usize..256) {
        let bytes = random_bytes(len).expect("CSPRNG 应可用");

        let nonzero = bytes.iter().filter(|&&b| b != 0).count();
        prop_assert!(
            nonzero > 0,
            "{} 字节随机缓冲区不应全为零",
            len
        );
    }
}
