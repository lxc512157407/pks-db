//! DSQP v1.6 测试断言辅助 — 错误信封契约统一适配
//!
//! DSQP v1.6（spec §标准错误码体系）起，`call_dsqp` 的执行失败不再是
//! Rust 层 `Result::Err`（纯文本），而是包装为结构化 DsqpResponse 信封
//! （`"status": "error"` + `error`/`error_code`/`retryable`）经
//! `Ok(json)` 返回，供 AI 消费方程序化处理。
//! Rust 层 `Err` 仅保留给信封序列化失败等传输级错误。
//!
//! 旧测试的 `assert!(result.is_err())` 断言模式对应 v1.5 前纯文本错误
//! 契约，已过时。本模块提供 v1.6 契约的断言辅助：
//! - [`dsqp_error_text`]：断言响应为 error 信封并返回 error 文本
//! - [`is_dsqp_error`]：判断是否 error 信封（返回 bool）

use serde_json::Value;

/// 解析 call_dsqp 返回并断言其为 v1.6 error 信封，返回 error 文本。
/// 兼容双形态：Ok(json 信封 status=error) 与 Rust Err（传输级）。
#[track_caller]
pub fn dsqp_error_text(result: &Result<String, String>) -> String {
    match result {
        Err(e) => e.clone(),
        Ok(body) => {
            let parsed: Value = serde_json::from_str(body).unwrap_or_else(|e| {
                panic!(
                    "{}",
                    pks_common::i18n::msg(
                        "response is not valid JSON: {0}; body={1}",
                        &[&e.to_string(), body],
                    )
                )
            });
            let status = parsed
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            assert_eq!(
                status, "error",
                "DSQP v1.6 契约：预期 error 信封，实际 status={status:?}\nbody={body}"
            );
            parsed
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        }
    }
}

/// 断言响应为 error 信封（bool 版，用于 assert! 内联形态）。
#[track_caller]
pub fn is_dsqp_error(result: &Result<String, String>) -> bool {
    let _ = dsqp_error_text(result);
    true
}
