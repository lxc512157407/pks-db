//! crypto/retry.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/retry.rs（crypto_retry 统一密码学重试函数）。
//! 覆盖目标：100%（4 分支：Ok 立即返回 / Err(None) 重试后 Ok / Err(Some) 致命 / 耗尽）。
//!
//! 设计：
//! - crypto_retry 闭包返回 Result<T, Option<PksError>>：
//!   Ok(T) 成功 / Err(None) 可重试 / Err(Some) 致命不可重试
//! - 用 RefCell 计数器验证重试次数与分支命中
//! - backoff 是微秒级（最大 1ms），max_retries 取小值保证测试速度

use pks_db::crypto::retry::{MAX_RETRIES, crypto_retry};
use pks_db::error::PksError;
use proptest::prelude::*;
use std::cell::RefCell;

// ====================================================================
// 分支 1：Ok 立即返回（不重试）
// ====================================================================

/// 闭包首次返回 Ok，立即返回值，不重试。
#[test]
fn crypto_retry_returns_ok_immediately() {
    // Arrange — 计数调用次数
    let calls = RefCell::new(0usize);

    // Act
    let result: Result<i32, PksError> = crypto_retry(5, "测试-成功", || {
        *calls.borrow_mut() += 1;
        Ok(42)
    });

    // Assert — 成功返回，仅调用 1 次
    assert_eq!(result.unwrap(), 42);
    assert_eq!(*calls.borrow(), 1, "Ok 应立即返回，仅调用 1 次");
}

// ====================================================================
// 分支 2：Err(None) 重试后 Ok
// ====================================================================

/// 闭包前 2 次 Err(None)（可重试），第 3 次 Ok，最终成功。
#[test]
fn crypto_retry_recovers_after_retryable_errors() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act
    let result: Result<String, PksError> = crypto_retry(10, "测试-重试", || {
        let mut c = calls.borrow_mut();
        *c += 1;
        if *c < 3 {
            Err(None) // 前 2 次可重试
        } else {
            Ok("success".to_string())
        }
    });

    // Assert — 第 3 次成功，共调用 3 次
    assert_eq!(result.unwrap(), "success");
    assert_eq!(*calls.borrow(), 3, "应在第 3 次尝试成功");
}

/// 闭包首次 Err(None) 后第 2 次 Ok（最小重试场景）。
#[test]
fn crypto_retry_single_retry_then_ok() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act
    let result: Result<i32, PksError> = crypto_retry(5, "单次重试", || {
        let mut c = calls.borrow_mut();
        *c += 1;
        if *c == 1 { Err(None) } else { Ok(100) }
    });

    // Assert
    assert_eq!(result.unwrap(), 100);
    assert_eq!(*calls.borrow(), 2);
}

// ====================================================================
// 分支 3：Err(Some) 致命错误立即返回（不重试）
// ====================================================================

/// 闭包返回 Err(Some(致命错误))，立即传播，不重试。
#[test]
fn crypto_retry_propagates_fatal_error_immediately() {
    // Arrange
    let calls = RefCell::new(0usize);
    let _fatal = PksError::CryptoError("致命错误-不可重试".to_string());

    // Act
    let result: Result<i32, PksError> = crypto_retry(10, "测试-致命", || {
        *calls.borrow_mut() += 1;
        Err(Some(PksError::CryptoError("致命错误-不可重试".to_string())))
    });

    // Assert — 立即返回错误，仅调用 1 次
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, PksError::CryptoError(ref m) if m.contains("致命错误-不可重试")),
        "应传播原始致命错误"
    );
    assert_eq!(*calls.borrow(), 1, "致命错误应立即返回，不重试");
}

/// 致命错误出现在重试后：前 1 次 Err(None)，第 2 次 Err(Some)，立即停止。
#[test]
fn crypto_retry_fatal_after_retryable_stops_immediately() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act
    let result: Result<i32, PksError> = crypto_retry(10, "混合", || {
        let mut c = calls.borrow_mut();
        *c += 1;
        if *c == 1 {
            Err(None) // 可重试
        } else {
            Err(Some(PksError::ValidationError("致命".to_string()))) // 致命
        }
    });

    // Assert — 第 2 次致命，停止
    assert!(result.is_err());
    assert_eq!(*calls.borrow(), 2, "可重试1次 + 致命1次 = 2 次");
}

// ====================================================================
// 分支 4：耗尽 max_retries 后返回 CryptoError
// ====================================================================

/// 闭包总返回 Err(None)，耗尽 max_retries 后返回 CryptoError（含上下文和次数）。
#[test]
fn crypto_retry_exhausted_returns_crypto_error_with_context() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act — max_retries=3，全部 Err(None)
    let result: Result<i32, PksError> = crypto_retry(3, "SM2 签名", || {
        *calls.borrow_mut() += 1;
        Err(None)
    });

    // Assert
    assert!(result.is_err());
    let err = result.unwrap_err();
    match err {
        PksError::CryptoError(msg) => {
            assert!(msg.contains("SM2 签名"), "错误消息应含上下文 '{}'", msg);
            assert!(
                msg.contains("3"),
                "错误消息应含最大重试次数，实际 '{}'",
                msg
            );
        }
        other => panic!("应为 CryptoError，实际 {:?}", other),
    }
    assert_eq!(*calls.borrow(), 3, "应重试满 max_retries 次");
}

/// max_retries=0：循环体不执行，直接返回耗尽错误，闭包从不调用。
#[test]
fn crypto_retry_zero_max_retries_never_calls_closure() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act — max_retries=0
    let result: Result<i32, PksError> = crypto_retry(0, "零次", || {
        *calls.borrow_mut() += 1;
        Ok(1)
    });

    // Assert — 循环 0..0 不执行，闭包 0 次调用
    assert!(result.is_err(), "max_retries=0 应直接耗尽");
    assert_eq!(*calls.borrow(), 0, "闭包不应被调用");
}

/// max_retries=1：单次重试机会。
#[test]
fn crypto_retry_one_max_retry() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act — 全部 Err(None)，max_retries=1
    let result: Result<i32, PksError> = crypto_retry(1, "单次上限", || {
        *calls.borrow_mut() += 1;
        Err(None)
    });

    // Assert
    assert!(result.is_err());
    assert_eq!(*calls.borrow(), 1, "max_retries=1 应调用 1 次后耗尽");
}

// ====================================================================
// MAX_RETRIES 常量
// ====================================================================

/// MAX_RETRIES 常量值为 100（防 CSPRNG 故障无限循环的设计契约）。
#[test]
fn max_retries_constant_is_100() {
    assert_eq!(MAX_RETRIES, 100);
}

// ====================================================================
// 类型泛化（crypto_retry<T,F> 支持 arbitrary T）
// ====================================================================

/// crypto_retry 支持任意 T 类型（这里用 Vec<u8>）。
#[test]
fn crypto_retry_supports_vector_type() {
    // Act
    let result: Result<Vec<u8>, PksError> = crypto_retry(3, "Vec 类型", || Ok(vec![1, 2, 3]));

    // Assert
    assert_eq!(result.unwrap(), vec![1, 2, 3]);
}

/// crypto_retry 支持单元类型 ()。
#[test]
fn crypto_retry_supports_unit_type() {
    // Act
    let result: Result<(), PksError> = crypto_retry(3, "unit", || Ok(()));

    // Assert
    assert!(result.is_ok());
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 任意 max_retries，当闭包总返回 Err(None) 时，调用次数恒等于 max_retries。
    #[test]
    fn exhaust_always_calls_exactly_max_retries(max_retries in 0usize..20) {
        let calls = RefCell::new(0usize);

        let result: Result<i32, PksError> = crypto_retry(max_retries, "proptest", || {
            *calls.borrow_mut() += 1;
            Err(None)
        });

        prop_assert!(result.is_err(), "总应耗尽失败");
        prop_assert_eq!(*calls.borrow(), max_retries, "调用次数应等于 max_retries");
    }

    /// 任意成功点 success_at（1..=max），闭包在 success_at 次 Err(None) 后 Ok，
    /// 总调用次数恒等于 success_at。
    #[test]
    fn recovery_calls_equal_to_success_point(max in 5usize..20, success_at in 1usize..5) {
        let calls = RefCell::new(0usize);

        let result: Result<i32, PksError> = crypto_retry(max, "恢复点", || {
            let mut c = calls.borrow_mut();
            *c += 1;
            if *c < success_at {
                Err(None)
            } else {
                Ok(7)
            }
        });

        prop_assert!(result.is_ok());
        prop_assert_eq!(result.unwrap(), 7);
        prop_assert_eq!(*calls.borrow(), success_at);
    }
}
