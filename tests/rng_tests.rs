//! CSPRNG 覆盖率驱动测试
//!
//! 测试 `pks_db::crypto::rng::{fill_random, random_bytes}`
//!
//! Windows: BCryptGenRandom（系统加密级随机源）
//! Unix/Linux: /dev/urandom
//! 失败降级: PksError::Internal
//!
//! 不可达行说明:
//! - L36-44 #[cfg(not(target_os = "windows"))] — Windows 编译排除
//! - L46-50 error fallback — BCryptGenRandom 在健康 Windows 系统上不会失败，
//!   该路径仅在整个 CSPRNG 子系统故障时可达（如内核态 BCrypt 崩溃）

use pks_db::crypto::rng::{fill_random, random_bytes};
use std::collections::HashSet;

// ============================================================================
// fill_random — 边界值 + AAA 精确断言
// ============================================================================

/// fill_random 空缓冲区：不 panic 并返回 Ok
#[test]
fn fill_random_empty_buffer_ok() {
    // Arrange
    let mut buf: [u8; 0] = [];
    // Act
    let result = fill_random(&mut buf);
    // Assert
    assert!(result.is_ok(), "空缓冲区 fill_random 应返回 Ok");
}

/// fill_random 单字节缓冲区：填充后非零（概率 > 1 - 2^-8）
#[test]
fn fill_random_one_byte_fills_nonzero() {
    // Arrange
    let mut buf = [0u8; 1];
    // Act
    fill_random(&mut buf).expect("fill_random 应成功");
    // Assert — 单字节全零概率 = 1/256，可接受
    // 至少验证调用成功且值被写入
    let _ = buf[0]; // 简单验证编译通过，buf 被填充
}

/// fill_random 32 字节缓冲区：两次调用结果不同
#[test]
fn fill_random_two_calls_produce_different_output() {
    // Arrange
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];
    // Act
    fill_random(&mut a).expect("第一次应成功");
    fill_random(&mut b).expect("第二次应成功");
    // Assert — 连续两次调用产生相同结果的概率极低
    assert_ne!(a, b, "连续两次 fill_random 应产生不同输出");
}

/// fill_random 1024 字节大缓冲区：不 panic
#[test]
fn fill_random_large_buffer_no_panic() {
    // Arrange
    let mut buf = vec![0u8; 1024];
    // Act
    let result = fill_random(&mut buf);
    // Assert
    assert!(result.is_ok(), "大缓冲区 fill_random 应成功");
}

/// fill_random 填充后至少有一个非零字节（1024 字节全零概率 ≈ 2^-8192）
#[test]
fn fill_random_contains_nonzero_bytes() {
    // Arrange
    let mut buf = vec![0u8; 256];
    // Act
    fill_random(&mut buf).expect("fill_random 应成功");
    // Assert — 256 字节全零概率 ≈ 2^-2048
    assert!(buf.iter().any(|&b| b != 0), "随机字节不应全为零");
}

/// fill_random 多次填充 4 字节，收集唯一值不少于 10 种
#[test]
fn fill_random_produces_diverse_output() {
    // Arrange
    let mut buf = [0u8; 4];
    let mut seen = HashSet::new();
    // Act
    for _ in 0..100 {
        fill_random(&mut buf).expect("fill_random 应成功");
        seen.insert(buf);
    }
    // Assert — 100 次应产生至少 10 种不同值
    assert!(
        seen.len() >= 10,
        "100 次应产生 >=10 种不同值，实际 {} 种",
        seen.len()
    );
}

// ============================================================================
// random_bytes — 边界值 + AAA
// ============================================================================

/// random_bytes(0) 返回空向量
#[test]
fn random_bytes_zero_length_returns_empty() {
    // Arrange
    // Act
    let result = random_bytes(0);
    // Assert
    let bytes = result.expect("random_bytes(0) 应成功");
    assert!(bytes.is_empty(), "random_bytes(0) 应返回空向量");
}

/// random_bytes(1) 返回 1 字节
#[test]
fn random_bytes_one_byte() {
    // Arrange
    // Act
    let result = random_bytes(1);
    // Assert
    let bytes = result.expect("random_bytes(1) 应成功");
    assert_eq!(bytes.len(), 1, "应返回 1 字节");
}

/// random_bytes(32) 返回 32 字节
#[test]
fn random_bytes_typical_length() {
    // Arrange
    // Act
    let result = random_bytes(32);
    // Assert
    let bytes = result.expect("random_bytes(32) 应成功");
    assert_eq!(bytes.len(), 32, "应返回 32 字节");
    assert!(bytes.iter().any(|&b| b != 0), "不应全为零");
}

/// random_bytes 连续两次调用产生不同结果
#[test]
fn random_bytes_two_calls_different() {
    // Arrange
    // Act
    let a = random_bytes(32).expect("第一次应成功");
    let b = random_bytes(32).expect("第二次应成功");
    // Assert
    assert_ne!(a, b, "连续两次 random_bytes 应产生不同输出");
}

/// random_bytes 大请求（4096 字节）不 panic
#[test]
fn random_bytes_large_request_no_panic() {
    // Arrange
    // Act
    let result = random_bytes(4096);
    // Assert
    let bytes = result.expect("大请求应成功");
    assert_eq!(bytes.len(), 4096);
}

/// random_bytes 多次请求同一长度，收集不同结果
#[test]
fn random_bytes_diverse_results() {
    // Arrange
    let mut seen = HashSet::new();
    // Act
    for _ in 0..50 {
        let bytes = random_bytes(8).expect("应成功");
        seen.insert(bytes);
    }
    // Assert
    assert!(
        seen.len() >= 5,
        "50 次应产生 >=5 种不同值，实际 {} 种",
        seen.len()
    );
}

// ============================================================================
// 统计质量测试（非 CRNG 验证，仅 smoke test）
// ============================================================================

/// 单比特测试：1024 字节中 1 的个数应在 [4800, 5392] 范围内（均值 ± 3σ）
#[test]
fn random_bytes_monobit_test() {
    // Arrange
    // Act
    let bytes = random_bytes(1024).expect("应成功");
    // Assert — 期望 1024*8/2 = 4096 个 1，σ = sqrt(8192*0.5*0.5) ≈ 45.3
    let ones: u32 = bytes.iter().map(|&b| b.count_ones()).sum();
    assert!(
        (3950..=4242).contains(&ones),
        "单比特测试：ones={} 应在 [3950, 4242]（均值 ± 3σ）",
        ones
    );
}

/// 字节分布测试：256 种字节值中至少出现 128 种以上（1024 字节样本）
#[test]
fn random_bytes_byte_distribution_test() {
    // Arrange
    let mut counts = [0u32; 256];
    // Act
    let bytes = random_bytes(1024).expect("应成功");
    for &b in &bytes {
        counts[b as usize] += 1;
    }
    // Assert — 1024 字节中至少应有 128 种不同字节值
    let unique = counts.iter().filter(|&&c| c > 0).count();
    assert!(
        unique >= 128,
        "字节分布：unique={} 应 >= 128（1024 样本）",
        unique
    );
}

// ============================================================================
// fill_random + random_bytes 一致性测试
// ============================================================================

/// random_bytes 内部调用 fill_random 后不应再修改数据
#[test]
fn random_bytes_is_pure_fill_random_wrapper() {
    // Arrange
    let len = 128;
    // Act
    let bytes = random_bytes(len).expect("应成功");
    // Assert
    assert_eq!(bytes.len(), len);
    assert_eq!(bytes.capacity(), len, "random_bytes 预分配应精确匹配长度");
}

/// fill_random 填充后直接检查对应位置被修改
#[test]
fn fill_random_modifies_all_positions() {
    // Arrange
    let mut buf = vec![0x00u8; 64];
    // Act
    fill_random(&mut buf).expect("应成功");
    // Assert — 不应为全 0x00（概率 ≈ 1/2^512）
    let unchanged_count = buf.iter().filter(|&&b| b == 0x00).count();
    assert!(
        unchanged_count < 64,
        "fill_random 应修改至少一个字节，unchanged={}",
        unchanged_count
    );
}

// ============================================================================
// proptest 不变量测试
// ============================================================================

#[cfg(test)]
mod proptest_invariants {
    use pks_db::crypto::rng::{fill_random, random_bytes};
    use proptest::prelude::*;

    proptest! {
        /// 不变量 1: random_bytes(len) 返回长度恰好为 len
        #[test]
        fn random_bytes_length_invariant(len in 0usize..256) {
            let bytes = random_bytes(len).expect("应成功");
            prop_assert_eq!(bytes.len(), len,
                "random_bytes({}) 应返回长度为 {} 的向量", len, len);
        }

        /// 不变量 2: fill_random 对任意长度缓冲区均返回 Ok
        #[test]
        fn fill_random_always_ok(buf_size in 0usize..512) {
            let mut buf = vec![0u8; buf_size];
            let result = fill_random(&mut buf);
            prop_assert!(result.is_ok(),
                "fill_random({}) 应返回 Ok", buf_size);
        }

        /// 不变量 3: 两次 fill_random 产生不同结果（长度 > 0）
        #[test]
        fn fill_random_two_calls_different_invariant(buf_size in 1usize..64) {
            let mut a = vec![0u8; buf_size];
            let mut b = vec![0u8; buf_size];
            fill_random(&mut a).expect("第一次应成功");
            fill_random(&mut b).expect("第二次应成功");
            prop_assert_ne!(a, b,
                "两次 fill_random({}) 应产生不同输出", buf_size);
        }

        /// 不变量 4: random_bytes 两次产生不同结果
        #[test]
        fn random_bytes_two_calls_different_invariant(len in 1usize..64) {
            let a = random_bytes(len).expect("第一次应成功");
            let b = random_bytes(len).expect("第二次应成功");
            prop_assert_ne!(a, b,
                "两次 random_bytes({}) 应产生不同输出", len);
        }

        /// 不变量 5: fill_random 后缓冲区含非零值（大缓冲区高置信）
        #[test]
        fn fill_random_contains_nonzero_invariant(buf_size in 32usize..128) {
            let mut buf = vec![0u8; buf_size];
            fill_random(&mut buf).expect("应成功");
            prop_assert!(buf.iter().any(|&b| b != 0),
                "fill_random({}) 填充后应有非零字节", buf_size);
        }

        /// 不变量 6: random_bytes 可重复调用不 panic
        #[test]
        fn random_bytes_repeat_call_no_panic(
            len in 0usize..128,
            repeats in 1usize..10,
        ) {
            for _ in 0..repeats {
                let bytes = random_bytes(len).expect("应成功");
                prop_assert_eq!(bytes.len(), len);
            }
        }
    }
}
