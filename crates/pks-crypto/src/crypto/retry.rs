//! 统一密码学重试逻辑
//!
//! 所有需要随机数重试的密码学操作（SM2/SM9 签名、加密、密钥生成）
//! 应使用 `crypto_retry` 函数，确保：
//! 1. 有限重试次数（防止 CSPRNG 故障无限循环）
//! 2. 指数退避（避免忙等）
//! 3. 统一错误消息

use crate::error::PksError;

/// 默认最大重试次数
pub const MAX_RETRIES: usize = 100;

/// 统一密码学重试函数
///
/// 对闭包 `f` 最多重试 `max_retries` 次，每次失败后指数退避。
/// 适用于 SM2/SM9 中随机数生成需满足条件（非零、在范围内）的场景。
///
/// # 参数
/// - `max_retries`: 最大重试次数
/// - `ctx`: 操作上下文描述（用于错误消息，如 "SM2 签名"）
/// - `f`: 返回 `Ok(T)` 表示成功，`Err(None)` 表示需重试，`Err(Some(e))` 表示致命错误
///
/// # 示例
/// ```ignore
/// let sig = crypto_retry(MAX_RETRIES, "SM2 签名", || {
///     let k = generate_random_scalar()?;
///     if k.is_zero() { return Err(None); }
///     compute_signature(&k).map_err(Some)
/// })?;
/// ```
pub fn crypto_retry<T, F>(max_retries: usize, ctx: &str, mut f: F) -> Result<T, PksError>
where
    F: FnMut() -> Result<T, Option<PksError>>,
{
    for attempt in 0..max_retries {
        super::constant_time::crypto_retry_backoff(attempt);
        match f() {
            Ok(val) => return Ok(val),
            Err(None) => continue,
            Err(Some(e)) => return Err(e),
        }
    }
    Err(PksError::CryptoError(pks_common::i18n::msg(
        "{0} random generation failed (exceeded max retries {1})",
        &[&ctx, &max_retries.to_string()],
    )))
}
