//! protocol::audit_log_helpers 审计日志时间戳辅助函数覆盖测试
//!
//! 覆盖 `src/protocol/audit_log_helpers.rs` 全部 pub API：
//!   - `unix_to_utc(secs: u64)` — Unix 时间戳转 (年,月,日,时,分,秒)
//!   - `is_leap_year(year: u32)` — 闰年判定
//!
//! 覆盖维度：
//!   1. is_leap_year 典型闰年/平年
//!   2. unix_to_utc 边界：epoch(0) → 1970-01-01 00:00:00
//!   3. unix_to_utc 普通日期验证
//!   4. unix_to_utc 闰年 2024-02-29 验证
//!   5. unix_to_utc 大时间戳（未来年份）稳定性

use pks_db::protocol::audit_log_helpers::{is_leap_year, unix_to_utc};

// =============================================================================
// 一、is_leap_year
// =============================================================================

/// 年份能被 4 整除但不能被 100 整除 → 闰年。
#[test]
fn is_leap_year_2024_is_leap() {
    assert!(is_leap_year(2024));
}

/// 能被 400 整除 → 闰年。
#[test]
fn is_leap_year_2000_is_leap() {
    assert!(is_leap_year(2000));
}

/// 能被 100 整除但不能被 400 整除 → 平年。
#[test]
fn is_leap_year_1900_is_not_leap() {
    assert!(!is_leap_year(1900));
}

/// 普通平年。
#[test]
fn is_leap_year_2023_is_not_leap() {
    assert!(!is_leap_year(2023));
}

// =============================================================================
// 二、unix_to_utc — Epoch 边界
// =============================================================================

/// timestamp=0 应对应 1970-01-01 00:00:00 UTC。
#[test]
fn unix_to_utc_epoch_zero() {
    let (y, m, d, h, min, s) = unix_to_utc(0);
    assert_eq!((y, m, d), (1970, 1, 1), "epoch 应为 1970-01-01");
    assert_eq!((h, min, s), (0, 0, 0), "epoch 时间应为 00:00:00");
}

/// timestamp=86399（最后一秒）应对应 1970-01-01 23:59:59。
#[test]
fn unix_to_utc_last_second_of_epoch_day() {
    let (y, m, d, h, min, s) = unix_to_utc(86399);
    assert_eq!((y, m, d), (1970, 1, 1));
    assert_eq!((h, min, s), (23, 59, 59));
}

/// timestamp=86400 应对应 1970-01-02 00:00:00。
#[test]
fn unix_to_utc_second_day_of_epoch() {
    let (y, m, d, h, min, s) = unix_to_utc(86400);
    assert_eq!((y, m, d), (1970, 1, 2));
    assert_eq!((h, min, s), (0, 0, 0));
}

// =============================================================================
// 三、unix_to_utc — 普通日期验证
// =============================================================================

/// 2023-06-15 12:00:00 UTC 的 Unix 时间戳。
#[test]
fn unix_to_utc_known_date_june_2023() {
    // 2023-06-15 12:00:00 UTC = 1686830400
    let (y, m, d, h, min, s) = unix_to_utc(1686830400);
    assert_eq!((y, m, d), (2023, 6, 15));
    assert_eq!((h, min, s), (12, 0, 0));
}

// =============================================================================
// 四、unix_to_utc — 闰年跨月
// =============================================================================

/// 2024-02-29（闰日）应正确判定。
#[test]
fn unix_to_utc_leap_day_2024() {
    // 2024-02-29 00:00:00 UTC ≈ 1709164800
    let (y, m, d, _h, _min, _s) = unix_to_utc(1709164800);
    assert_eq!((y, m, d), (2024, 2, 29));
}

/// 2024-03-01 应对应闰年 2 月有 29 天后。
#[test]
fn unix_to_utc_day_after_leap_day_2024() {
    let (y, m, d, _h, _min, _s) = unix_to_utc(1709251200); // 2024-03-01
    assert_eq!((y, m, d), (2024, 3, 1));
}

// =============================================================================
// 五、unix_to_utc — 大时间戳稳定性
// =============================================================================

/// 2100-01-01 不应 panic（远未来）。
#[test]
fn unix_to_utc_far_future_year_2100() {
    // 2100-01-01 00:00:00 UTC
    let result = unix_to_utc(4102444800);
    let (y, m, d) = (result.0, result.1, result.2);
    assert_eq!((y, m, d), (2100, 1, 1));
}

/// 未来日期的时间分量也应正确。
#[test]
fn unix_to_utc_far_future_preserves_time_components() {
    // 2050-07-22 02:10:45 UTC
    let (y, m, d, h, min, s) = unix_to_utc(2542068645);
    assert_eq!((y, m, d), (2050, 7, 22));
    assert_eq!((h, min, s), (2, 10, 45));
}
