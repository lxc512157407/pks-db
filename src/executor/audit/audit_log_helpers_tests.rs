//! protocol/audit_log_helpers.rs 覆盖率驱动测试
//!
//! 测试 unix_to_utc（Unix 时间戳→UTC 日历组件）和 is_leap_year（闰年判定）。
//! 函数原为 pub(super)，按铁律 17 方案 2 用 #[doc(hidden)] pub 暴露以支持集成测试。

use crate::executor::audit::audit_log_helpers::{is_leap_year, unix_to_utc};

// ========================================================================
// is_leap_year 测试
// ========================================================================

/// 世纪年被 400 整除的闰年（如 2000）
#[test]
fn leap_year_divisible_by_400_is_leap() {
    // Act & Assert
    assert!(is_leap_year(2000), "2000 能被 400 整除，应为闰年");
    assert!(is_leap_year(1600), "1600 能被 400 整除，应为闰年");
    assert!(is_leap_year(2400), "2400 能被 400 整除，应为闰年");
}

/// 非世纪年能被 4 整除的闰年
#[test]
fn leap_year_divisible_by_4_not_100_is_leap() {
    // Act & Assert
    assert!(is_leap_year(2020), "2020 能被 4 整除且非世纪年，应为闰年");
    assert!(is_leap_year(2024), "2024 能被 4 整除且非世纪年，应为闰年");
    assert!(is_leap_year(2016), "2016 能被 4 整除且非世纪年，应为闰年");
}

/// 世纪年不能被 400 整除的不是闰年
#[test]
fn leap_year_divisible_by_100_not_400_is_not_leap() {
    // Act & Assert
    assert!(
        !is_leap_year(1900),
        "1900 能被 100 整除但不能被 400 整除，不是闰年"
    );
    assert!(
        !is_leap_year(2100),
        "2100 能被 100 整除但不能被 400 整除，不是闰年"
    );
    assert!(
        !is_leap_year(1800),
        "1800 能被 100 整除但不能被 400 整除，不是闰年"
    );
}

/// 平年：不能被 4 整除
#[test]
fn leap_year_not_divisible_by_4_is_not_leap() {
    // Act & Assert
    assert!(!is_leap_year(2021), "2021 不能被 4 整除，不是闰年");
    assert!(!is_leap_year(2022), "2022 不能被 4 整除，不是闰年");
    assert!(!is_leap_year(2023), "2023 不能被 4 整除，不是闰年");
}

/// 边界：year=0 是否能被整除（被 4/100/400 都是）
#[test]
fn leap_year_zero_is_leap() {
    // Arrange — 年号 0 在公历历法中同时满足整除 4、100、400
    // Act & Assert
    assert!(
        is_leap_year(0),
        "0 能被 400 整除（0 % 400 == 0），按规则是闰年"
    );
}

// ========================================================================
// unix_to_utc 测试
// ========================================================================

/// Unix 纪元：secs=0 → 1970-01-01 00:00:00
#[test]
fn unix_to_utc_epoch_is_1970_jan_1() {
    // Arrange
    let secs = 0;

    // Act
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 1970, "epoch 年份应为 1970");
    assert_eq!(month, 1, "epoch 月份应为 1");
    assert_eq!(day, 1, "epoch 日期应为 1");
    assert_eq!(hour, 0, "epoch 小时应为 0");
    assert_eq!(minute, 0, "epoch 分钟应为 0");
    assert_eq!(second, 0, "epoch 秒应为 0");
}

/// secs=1 → 1970-01-01 00:00:01
#[test]
fn unix_to_utc_one_second_after_epoch() {
    // Arrange
    let secs = 1;

    // Act
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 1970, "年份应为 1970");
    assert_eq!(month, 1, "月份应为 1");
    assert_eq!(day, 1, "日期应为 1");
    assert_eq!(hour, 0, "小时应为 0");
    assert_eq!(minute, 0, "分钟应为 0");
    assert_eq!(second, 1, "秒应为 1");
}

/// secs=86399 → 1970-01-01 23:59:59
#[test]
fn unix_to_utc_last_second_of_epoch_day() {
    // Arrange
    let secs = 86399;

    // Act
    let (_year, _month, day, hour, minute, second) = unix_to_utc(secs);

    // Assert
    assert_eq!(day, 1, "仍在 1 月 1 日");
    assert_eq!(hour, 23, "小时应为 23");
    assert_eq!(minute, 59, "分钟应为 59");
    assert_eq!(second, 59, "秒应为 59");
}

/// secs=86400 → 1970-01-02 00:00:00（跨越一天）
#[test]
fn unix_to_utc_second_day_of_epoch() {
    // Arrange
    let secs = 86400;

    // Act
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 1970, "年份应为 1970");
    assert_eq!(month, 1, "月份应为 1");
    assert_eq!(day, 2, "日期应为 2");
    assert_eq!(hour, 0, "小时应为 0");
    assert_eq!(minute, 0, "分钟应为 0");
    assert_eq!(second, 0, "秒应为 0");
}

/// 2000-01-01 00:00:00（跨越 30 年，包含 7 个闰年）
#[test]
fn unix_to_utc_year_2000_jan_1() {
    // Arrange — 946684800 = 2000-01-01T00:00:00Z
    let secs = 946684800;

    // Act
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2000, "年份应为 2000");
    assert_eq!(month, 1, "月份应为 1");
    assert_eq!(day, 1, "日期应为 1");
    assert_eq!(hour, 0, "小时应为 0");
    assert_eq!(minute, 0, "分钟应为 0");
    assert_eq!(second, 0, "秒应为 0");
}

/// 2000-02-29（闰年 2 月 29 日）
#[test]
fn unix_to_utc_leap_year_feb_29() {
    // Arrange — 951782400 = 2000-02-29T00:00:00Z 之前是 951696000 = 2000-02-28T00:00:00Z
    // 2000-02-29 是 2000-01-01 + 31(Jan) + 28(Feb) = 59 天
    // 946684800 + 59*86400 = 946684800 + 5097600 = 951782400
    let secs = 951782400;

    // Act
    let (year, month, day, _hour, _minute, _second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2000, "年份应为 2000");
    assert_eq!(month, 2, "月份应为 2（闰年二月）");
    assert_eq!(day, 29, "日期应为 29（闰年二月最后一天）");
}

/// 2000-03-01（闰年 2 月 29 日之后的第一天）
#[test]
fn unix_to_utc_leap_year_mar_1() {
    // Arrange
    let secs = 951868800; // 2000-03-01T00:00:00Z

    // Act
    let (year, month, day, _hour, _minute, _second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2000, "年份应为 2000");
    assert_eq!(month, 3, "月份应为 3");
    assert_eq!(day, 1, "日期应为 1");
}

/// 2023-01-01（非闰年）
#[test]
fn unix_to_utc_common_year_2023_jan_1() {
    // Arrange — 1672531200 = 2023-01-01T00:00:00Z
    let secs = 1672531200;

    // Act
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2023, "年份应为 2023");
    assert_eq!(month, 1, "月份应为 1");
    assert_eq!(day, 1, "日期应为 1");
    assert_eq!(hour, 0, "小时应为 0");
    assert_eq!(minute, 0, "分钟应为 0");
    assert_eq!(second, 0, "秒应为 0");
}

/// 2023-02-28（非闰年 2 月最后一天）
#[test]
fn unix_to_utc_common_year_feb_28() {
    // Arrange — 1672531200 + 31(Jan)*86400 + 27*86400 = 1672531200 + 5011200 = 1677542400
    let secs = 1677542400; // 2023-02-28T00:00:00Z

    // Act
    let (year, month, day, _hour, _minute, _second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2023, "年份应为 2023");
    assert_eq!(month, 2, "月份应为 2");
    assert_eq!(day, 28, "非闰年 2 月日期应为 28");
}

/// 2023-03-01（非闰年 2 月 28 日之后第一天）
#[test]
fn unix_to_utc_common_year_mar_1() {
    // Arrange
    let secs = 1677628800; // 2023-03-01T00:00:00Z

    // Act
    let (year, month, day, _hour, _minute, _second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2023, "年份应为 2023");
    assert_eq!(month, 3, "月份应为 3");
    assert_eq!(day, 1, "日期应为 1");
}

/// 2100-01-01（非闰世纪年，验证 100 年规则）
#[test]
fn unix_to_utc_year_2100_non_leap_century() {
    // Arrange — 4102444800 = 2100-01-01T00:00:00Z
    let secs = 4102444800;

    // Act
    let (year, month, day, _hour, _minute, _second) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2100, "年份应为 2100");
    assert_eq!(month, 1, "月份应为 1");
    assert_eq!(day, 1, "日期应为 1");
}

/// 时间精度：秒级过渡正确
#[test]
fn unix_to_utc_hour_boundary_transition() {
    // Arrange
    let secs_at_3599 = 3599; // 1970-01-01 00:59:59
    let secs_at_3600 = 3600; // 1970-01-01 01:00:00

    // Act
    let before = unix_to_utc(secs_at_3599);
    let after = unix_to_utc(secs_at_3600);

    // Assert
    assert_eq!(
        before,
        (1970, 1, 1, 0, 59, 59),
        "秒数为 3599 时应为 00:59:59"
    );
    assert_eq!(after, (1970, 1, 1, 1, 0, 0), "秒数为 3600 时应为 01:00:00");
}

/// 大时间戳：覆盖年份循环的多次迭代
#[test]
fn unix_to_utc_large_timestamp_coverage() {
    // Arrange — 多条已知正确的时间戳，来自标准参考
    let cases: Vec<(u64, (u32, u32, u32, u32, u32, u32))> = vec![
        (0, (1970, 1, 1, 0, 0, 0)),
        // 1999-12-31T23:59:59Z
        (946684799, (1999, 12, 31, 23, 59, 59)),
        // 2010-06-15T12:30:45Z
        (1276605045, (2010, 6, 15, 12, 30, 45)),
        // 2025-01-01T00:00:00Z
        (1735689600, (2025, 1, 1, 0, 0, 0)),
        // 2038-01-19T03:14:07Z（32 位 signed int 溢出时间点）
        (2147483647, (2038, 1, 19, 3, 14, 7)),
    ];

    for (secs, expected) in cases {
        // Act
        let result = unix_to_utc(secs);

        // Assert
        assert_eq!(
            result, expected,
            "secs={} 应映射到 {:?}，实际得到 {:?}",
            secs, expected, result
        );
    }
}
