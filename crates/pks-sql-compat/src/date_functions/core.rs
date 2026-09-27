//! 核心日期运算实现（自 date_functions.rs 1:1 下沉）。

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::{DataType, TimeUnit};
#[cfg(feature = "datafusion-integration")]
use datafusion::common::{DataFusionError, Result};
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;
#[cfg(feature = "datafusion-integration")]
use std::sync::Arc;

// Helper function to convert ColumnarValue to ScalarValue

use super::{to_scalar_value, to_columnar_value, exec_error, is_leap_year, MONTH_DAYS, month_last_day, days_since_epoch, target_days_to_ymd};

/// DATE_ADD 函数：DATE_ADD(date, INTERVAL expr unit)
///
/// 示例：DATE_ADD('2024-07-11', '7 DAY') -> '2024-07-18'
#[cfg(feature = "datafusion-integration")]
pub fn date_add_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DATE_ADD requires exactly 2 arguments".to_string(),
        ));
    }

    

    match &args[0] {
        ScalarValue::Utf8(date_str) => {
            let date_str = date_str
                .as_ref()
                .ok_or_else(|| exec_error("DATE_ADD first argument cannot be NULL".to_string()))?;

            // 解析日期字符串 (YYYY-MM-DD 格式)
            let date_parts: Vec<&str> = date_str.split('-').collect();
            if date_parts.len() != 3 {
                return Ok(ScalarValue::Utf8(Some(date_str.clone())));
            }

            let year: i32 = date_parts[0]
                .parse()
                .map_err(|_| exec_error(format!("Invalid year: {}", date_parts[0])))?;
            let month: u32 = date_parts[1]
                .parse()
                .map_err(|_| exec_error(format!("Invalid month: {}", date_parts[1])))?;
            let day: u32 = date_parts[2]
                .parse()
                .map_err(|_| exec_error(format!("Invalid day: {}", date_parts[2])))?;

            // AUDIT-14 🔴-2: parse 仅保证合法 u32,不保证 day>=1/month>=1。day=0 时
            // (day-1) 为 u32 下溢:debug panic / release 静默 wrap 成巨大值→垃圾日期。
            if day == 0 || day > 31 {
                return Err(exec_error(format!("Invalid day: {}", day)));
            }
            if month == 0 || month > 12 {
                return Err(exec_error(format!("Invalid month: {}", month)));
            }

            // 计算从 1970-01-01 起算的天数（精确格雷戈里历，400 年周期算法）
            // AUDIT-14 🔴-1 修复：原实现用 (year-1970)*365+(month-1)*30+(day-1) 近似，
            // 导致跨年/跨月结果完全错误（如 2024-01-01 + 365 DAY = 1971-01-06）。
            let base_days = days_since_epoch(year, month, day);

            // 处理第二个参数 (INTERVAL expr unit)
            match &args[1] {
                ScalarValue::Utf8(interval_str) => {
                    let interval_str = interval_str.as_ref().ok_or_else(|| {
                        exec_error("DATE_ADD second argument cannot be NULL".to_string())
                    })?;

                    // 解析间隔字符串 (例如 "7 DAY", "1 MONTH")
                    let interval_parts: Vec<&str> = interval_str.split_whitespace().collect();
                    if interval_parts.len() != 2 {
                        return Ok(ScalarValue::Utf8(Some(date_str.clone())));
                    }

                    let value: i64 = interval_parts[0].parse().unwrap_or(0);
                    let unit = interval_parts[1].to_uppercase();

                    // 根据单位计算目标日期；MONTH/YEAR 走逐月进位并钳位到月末
                    let (new_year, new_month, new_day) = match unit.as_str() {
                        "DAY" | "DAYS" => {
                            let nd = base_days + value as i32;
                            target_days_to_ymd(nd).unwrap_or((year, month, day))
                        }
                        "WEEK" | "WEEKS" => {
                            let nd = base_days + (value as i32 * 7);
                            target_days_to_ymd(nd).unwrap_or((year, month, day))
                        }
                        "MONTH" | "MONTHS" => {
                            // 月份加减需处理进位/借位，并按目标月最后一天钳位（如 1-31 + 1 MONTH → 2-28/29）
                            let mut m = month as i32 + value as i32;
                            let mut y = year;
                            if m > 12 {
                                let adj = (m - 1) / 12;
                                y += adj;
                                m -= adj * 12;
                            } else if m <= 0 {
                                let adj = (12 - m) / 12;
                                y -= adj;
                                m += adj * 12;
                            }
                            let max_day = month_last_day(y, m as u32);
                            let d = day.min(max_day);
                            (y, m as u32, d)
                        }
                        "YEAR" | "YEARS" => {
                            // 年份加减后同样钳位到月末（如 2-29 + 1 YEAR → 2-28）
                            let y = year + value as i32;
                            let max_day = month_last_day(y, month);
                            let d = day.min(max_day);
                            (y, month, d)
                        }
                        _ => (year, month, day),
                    };

                    Ok(ScalarValue::Utf8(Some(format!(
                        "{}-{:02}-{:02}",
                        new_year, new_month, new_day
                    ))))
                }
                _ => Ok(ScalarValue::Utf8(Some(date_str.clone()))),
            }
        }
        _ => Ok(ScalarValue::Utf8(Some("1970-01-01".to_string()))),
    }
}

/// DATE_SUB 函数：DATE_SUB(date, INTERVAL expr unit)
#[cfg(feature = "datafusion-integration")]
pub fn date_sub_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DATE_SUB requires exactly 2 arguments".to_string(),
        ));
    }

    

    match &args[1] {
        ScalarValue::Utf8(interval_str) => {
            let interval_str = interval_str
                .as_ref()
                .ok_or_else(|| exec_error("DATE_SUB second argument cannot be NULL".to_string()))?;

            let interval_parts: Vec<&str> = interval_str.split_whitespace().collect();
            if interval_parts.len() != 2 {
                return date_add_impl(args);
            }

            let value: i64 = interval_parts[0].parse().unwrap_or(0);
            let neg_value = -value;

            let modified_args = vec![
                args[0].clone(),
                ScalarValue::Utf8(Some(format!("{} {}", neg_value, interval_parts[1]))),
            ];

            date_add_impl(&modified_args)
        }
        _ => date_add_impl(args),
    }
}

/// DATE_FORMAT 函数：DATE_FORMAT(date, format_string)
#[cfg(feature = "datafusion-integration")]
pub fn date_format_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DATE_FORMAT requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(date_str), ScalarValue::Utf8(format_str)) => {
            let date_str = date_str.as_ref().ok_or_else(|| {
                exec_error("DATE_FORMAT first argument cannot be NULL".to_string())
            })?;
            let format_str = format_str.as_ref().ok_or_else(|| {
                exec_error("DATE_FORMAT second argument cannot be NULL".to_string())
            })?;

            let date_parts: Vec<&str> = date_str.split('-').collect();
            if date_parts.len() != 3 {
                return Ok(ScalarValue::Utf8(Some(date_str.clone())));
            }

            let year = date_parts[0];
            let month = date_parts[1];
            // 日期部分可能含时间（YYYY-MM-DD 或 YYYY-MM-DD HH:MM:SS）
            let day_part = date_parts[2];
            let (day, time_part) = match day_part.split_once(' ') {
                Some((d, t)) => (d, Some(t)),
                None => (day_part, None),
            };
            let (hour, minute, second) = match time_part {
                Some(t) => {
                    let tm: Vec<&str> = t.split(':').collect();
                    match tm.as_slice() {
                        [h, m, s] => (*h, *m, *s),
                        [h, m] => (*h, *m, "00"),
                        [h] => (*h, "00", "00"),
                        _ => ("00", "00", "00"),
                    }
                }
                None => ("00", "00", "00"),
            };

            // AUDIT-14 🟠-3 修复背景：原实现把 %H/%i/%s 一律替换为 "00"，
            // 若输入含时间部分（"2024-07-11 14:30:00"）会静默丢失时分秒。
            // 现按 YYYY-MM-DD [HH:MM:SS] 两段解析，无时间部分才兜底 00。
            let result = format_str
                .replace("%Y", year)
                .replace("%m", month)
                .replace("%d", day)
                .replace("%H", hour)
                .replace("%i", minute)
                .replace("%s", second);

            Ok(ScalarValue::Utf8(Some(result)))
        }
        _ => Err(exec_error(
            "DATE_FORMAT requires string arguments".to_string(),
        )),
    }
}

/// NOW() 函数：返回当前时间戳
#[cfg(feature = "datafusion-integration")]
pub fn now_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if !args.is_empty() {
        return Err(exec_error("NOW() requires no arguments".to_string()));
    }

    use std::time::{SystemTime, UNIX_EPOCH};
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    Ok(ScalarValue::TimestampSecond(
        Some(duration.as_secs() as i64),
        None,
    ))
}

/// CURRENT_DATE 函数：返回当前日期
#[cfg(feature = "datafusion-integration")]
pub fn current_date_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if !args.is_empty() {
        return Err(exec_error("CURRENT_DATE requires no arguments".to_string()));
    }

    use std::time::{SystemTime, UNIX_EPOCH};
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    let days = (duration.as_secs() / 86400) as i32;
    let date =
        chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap() + chrono::Duration::days(days as i64);

    Ok(ScalarValue::Utf8(Some(date.format("%Y-%m-%d").to_string())))
}
