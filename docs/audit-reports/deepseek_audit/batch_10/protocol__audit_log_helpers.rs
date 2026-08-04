//! 审计日志时间戳辅助函数
//!
//! 从 audit_log.rs 拆分，集中管理 Unix 时间戳到 UTC 日历组件的纯算术转换。

/// PR5: 将 Unix 时间戳（秒）转换为 UTC 日历时间组件
///
/// 纯算术实现，不依赖 chrono。基于公历历法规则。
#[doc(hidden)]
pub fn unix_to_utc(secs: u64) -> (u32, u32, u32, u32, u32, u32) {
    let total_days = secs / 86400;
    let rem_secs = secs % 86400;
    let hour = (rem_secs / 3600) as u32;
    let minute = ((rem_secs % 3600) / 60) as u32;
    let second = (rem_secs % 60) as u32;

    // 从 1970-01-01 开始计算年月日
    let mut year = 1970u32;
    let mut days_left = total_days as u32;

    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if days_left < days_in_year {
            break;
        }
        days_left -= days_in_year;
        year += 1;
    }

    let month_lens = if is_leap_year(year) {
        [31u32, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    } else {
        [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    };

    let mut month = 1u32;
    for &ml in &month_lens {
        if days_left < ml {
            break;
        }
        days_left -= ml;
        month += 1;
    }
    let day = days_left + 1;
    (year, month, day, hour, minute, second)
}

/// 判断闰年
#[doc(hidden)]
pub fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}
