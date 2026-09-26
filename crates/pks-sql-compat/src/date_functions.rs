//! SQL 日期时间函数实现
//!
//! 提供完整的日期时间SQL函数支持：
//! - DATE_ADD、DATE_SUB、DATE_FORMAT
//! - NOW()、CURRENT_DATE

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
#[cfg(feature = "datafusion-integration")]
fn to_scalar_value(col_val: &ColumnarValue) -> Result<ScalarValue, DataFusionError> {
    match col_val {
        ColumnarValue::Scalar(scalar) => Ok(scalar.clone()),
        ColumnarValue::Array(array) => {
            if array.len() == 1 {
                Ok(ScalarValue::try_from_array(array, 0).map_err(|e| {
                    DataFusionError::Execution(format!("Cannot convert array to scalar: {}", e))
                })?)
            } else {
                Err(DataFusionError::Execution(
                    "Cannot convert array with more than one element to scalar".to_string(),
                ))
            }
        }
    }
}

// Helper function to convert ScalarValue to ColumnarValue
#[cfg(feature = "datafusion-integration")]
fn to_columnar_value(scalar: ScalarValue) -> ColumnarValue {
    ColumnarValue::Scalar(scalar)
}

/// 🎯 辅助函数：创建执行错误
#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// 判断闰年（格雷戈里历：400 年周期，97 个闰年）。
fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// 年内月份天数前缀和（到月底的总天数）。
///
/// 索引 0 = 1 月前（0 天），索引 1 = 1 月底（31 天），索引 2 = 2 月底，以此类推。
const MONTH_DAYS: [[i32; 13]; 2] = [
    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365], // 平年
    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366], // 闰年
];

/// 获取指定年月的最后一天（考虑闰年）。
fn month_last_day(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 31,
    }
}

/// 把 (year, month, day) 转成从 1970-01-01 起算的天数。
///
/// 算法：以 1600-01-01 为锚点（400 年周期 = 146097 天），
/// 先算到 1600-01-01 的总天数，再减去锚定偏移（1600-01-01 到 1970-01-01 = 135140 天）。
/// 支持范围：1600-01-01 ~ 9999-12-31（超出返回 0）。
#[allow(clippy::indexing_slicing)] // month ∈ [1,12] → month-1 ∈ [0,11]，恒在 MONTH_DAYS[leap] 界内
fn days_since_epoch(year: i32, month: u32, day: u32) -> i32 {
    if !(1600..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0;
    }
    let anchor_year = 1600;
    let anchor_days_1970 = 135140;
    let cycles = (year - anchor_year) / 400;
    let mut total = cycles * 146097;
    let y = anchor_year + cycles * 400;
    let remaining_years = year - y;
    for i in 0..remaining_years {
        total += if is_leap_year(y + i) { 366 } else { 365 };
    }
    let leap = is_leap_year(year) as usize;
    total += MONTH_DAYS[leap][month as usize - 1] + (day as i32 - 1);
    total - anchor_days_1970
}

/// 把从 1970-01-01 起算的天数反转回 (year, month, day)。
///
/// 支持负天数（1970 年之前）。范围下限由 days_since_epoch 决定（1600-01-01）。
fn target_days_to_ymd(days: i32) -> Result<(i32, u32, u32), String> {
    let anchor_year = 1600;
    let anchor_days_1970 = 135140;
    let remaining = days + anchor_days_1970;
    if remaining < 0 {
        return Err(format!("days too negative: {}", days));
    }
    let cycles = remaining / 146097;
    let mut y = anchor_year + cycles * 400;
    let mut remaining = remaining - cycles * 146097;
    for i in 0..400 {
        let days_in_year = if is_leap_year(y + i) { 366 } else { 365 };
        if remaining < days_in_year {
            y += i;
            break;
        }
        remaining -= days_in_year;
    }
    let leap = is_leap_year(y) as usize;
    let mut month = 1;
    #[allow(clippy::indexing_slicing)] // m ∈ [1,12] → m-1 ∈ [0,11]，m 可取 12（索引 12 = 年底累计），恒在界内
    for m in 1..=12 {
        let days_in_month = MONTH_DAYS[leap][m] - MONTH_DAYS[leap][m - 1];
        if remaining < days_in_month {
            month = m;
            break;
        }
        remaining -= days_in_month;
    }
    let day = remaining + 1;
    Ok((y, month as u32, day as u32))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_basic() {
        let args = vec![
            ScalarValue::Utf8(Some("2024-07-11".to_string())),
            ScalarValue::Utf8(Some("7 DAY".to_string())),
        ];
        let result = date_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2024-07-18".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_sub_basic() {
        let args = vec![
            ScalarValue::Utf8(Some("2024-07-18".to_string())),
            ScalarValue::Utf8(Some("7 DAY".to_string())),
        ];
        let result = date_sub_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2024-07-11".to_string())));
    }

    // ── AUDIT-14 🔴-1 回归测试：原算法用 (year-1970)*365+(month-1)*30+(day-1)，
    // 导致跨年/跨月结果完全错误。以下覆盖 YEAR/MONTH/DAY 边界及钳位。 ──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_year_cross_epoch() {
        // 2023 非闰年：365 DAY 精确跨越一年 → 2024-01-01
        // 原算法会算出 1971-01-06 之类的完全错误结果。
        let args = vec![
            ScalarValue::Utf8(Some("2023-01-01".to_string())),
            ScalarValue::Utf8(Some("365 DAY".to_string())),
        ];
        let result = date_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2024-01-01".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_leap_year_366() {
        // 2024 闰年：366 DAY 精确跨越一年 → 2025-01-01
        let args = vec![
            ScalarValue::Utf8(Some("2024-01-01".to_string())),
            ScalarValue::Utf8(Some("366 DAY".to_string())),
        ];
        let result = date_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2025-01-01".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_month_overflow() {
        // 1-31 + 1 MONTH → 钳位到 2-28（平年）
        let args = vec![
            ScalarValue::Utf8(Some("2025-01-31".to_string())),
            ScalarValue::Utf8(Some("1 MONTH".to_string())),
        ];
        let result = date_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2025-02-28".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_leap_year_feb29() {
        // 2-29（闰年）+ 1 YEAR → 2-28（次年平年）
        let args = vec![
            ScalarValue::Utf8(Some("2024-02-29".to_string())),
            ScalarValue::Utf8(Some("1 YEAR".to_string())),
        ];
        let result = date_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2025-02-28".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_sub_cross_month() {
        // 3-01 - 1 MONTH → 2-01
        let args = vec![
            ScalarValue::Utf8(Some("2025-03-01".to_string())),
            ScalarValue::Utf8(Some("1 MONTH".to_string())),
        ];
        let result = date_sub_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2025-02-01".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_sub_cross_year() {
        // 2025-01-01 - 1 YEAR → 2024-01-01
        let args = vec![
            ScalarValue::Utf8(Some("2025-01-01".to_string())),
            ScalarValue::Utf8(Some("1 YEAR".to_string())),
        ];
        let result = date_sub_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2024-01-01".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_format() {
        let args = vec![
            ScalarValue::Utf8(Some("2024-07-11".to_string())),
            ScalarValue::Utf8(Some("%Y-%m-%d".to_string())),
        ];
        let result = date_format_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2024-07-11".to_string())));
    }

    // ── AUDIT-14 🟠-3 回归测试：DATE_FORMAT 原实现把 %H/%i/%s 一律替换为 "00"，
    // 输入含时间部分时静默丢失时分秒。 ──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_format_with_time() {
        let args = vec![
            ScalarValue::Utf8(Some("2024-07-11 14:30:45".to_string())),
            ScalarValue::Utf8(Some("%Y-%m-%d %H:%i:%s".to_string())),
        ];
        let result = date_format_impl(&args).unwrap();
        assert_eq!(
            result,
            ScalarValue::Utf8(Some("2024-07-11 14:30:45".to_string()))
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_format_date_only_time_defaults_zero() {
        // 纯日期无时间部分时，%H/%i/%s 应保底 00（不丢失也不抛错）
        let args = vec![
            ScalarValue::Utf8(Some("2024-07-11".to_string())),
            ScalarValue::Utf8(Some("%Y-%m-%d %H:%i:%s".to_string())),
        ];
        let result = date_format_impl(&args).unwrap();
        assert_eq!(
            result,
            ScalarValue::Utf8(Some("2024-07-11 00:00:00".to_string()))
        );
    }

    // ══ plan41 #19 第 12 轮 mutants 热区补测（date_functions 95 missed）══
    // 断言口径：全部走精确值断言（日期算术确定性输出），杀 ±/min/max/进借位/钳位变异。

    #[cfg(feature = "datafusion-integration")]
    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    #[cfg(feature = "datafusion-integration")]
    fn date_add_of(date: &str, interval: &str) -> Result<ScalarValue, DataFusionError> {
        date_add_impl(&[utf8(date), utf8(interval)])
    }

    #[cfg(feature = "datafusion-integration")]
    fn date_sub_of(date: &str, interval: &str) -> Result<ScalarValue, DataFusionError> {
        date_sub_impl(&[utf8(date), utf8(interval)])
    }

    #[test]
    fn test_is_leap_year_matrix() {
        assert!(is_leap_year(2000)); // 400 年世纪闰
        assert!(is_leap_year(2024));
        assert!(is_leap_year(1600));
        assert!(!is_leap_year(1900)); // 100 年世纪平
        assert!(!is_leap_year(2100));
        assert!(!is_leap_year(2023));
    }

    #[test]
    fn test_month_last_day_matrix() {
        assert_eq!(month_last_day(2023, 1), 31);
        assert_eq!(month_last_day(2023, 4), 30);
        assert_eq!(month_last_day(2023, 2), 28);
        assert_eq!(month_last_day(2024, 2), 29); // 闰
        assert_eq!(month_last_day(2000, 2), 29); // 400 规则
        assert_eq!(month_last_day(1900, 2), 28); // 100 规则
        assert_eq!(month_last_day(2023, 12), 31);
    }

    #[test]
    fn test_days_since_epoch_anchors() {
        assert_eq!(days_since_epoch(1970, 1, 1), 0);
        assert_eq!(days_since_epoch(1969, 12, 31), -1);
        assert_eq!(days_since_epoch(2024, 1, 1), 19723); // 54*365+13 闰
        // 守卫分支：非法输入一律 0（杀 5 个 ||→&& 与 > →>= 变异）
        assert_eq!(days_since_epoch(1599, 1, 1), 0); // year < 1600
        assert_eq!(days_since_epoch(10000, 1, 1), 0); // year > 9999
        assert_eq!(days_since_epoch(2024, 0, 1), 0); // month < 1
        assert_eq!(days_since_epoch(2024, 13, 1), 0); // month > 12
        assert_eq!(days_since_epoch(2024, 1, 0), 0); // day < 1
        assert_eq!(days_since_epoch(2024, 1, 32), 0); // day > 31
        // 闰日逐日推进
        let feb28 = days_since_epoch(2024, 2, 28);
        assert_eq!(days_since_epoch(2024, 2, 29), feb28 + 1);
        assert_eq!(days_since_epoch(2024, 3, 1), feb28 + 2);
        // 1600 下限往返闭环
        assert_eq!(
            target_days_to_ymd(days_since_epoch(1600, 1, 1)).unwrap(),
            (1600, 1, 1)
        );
        assert_eq!(
            target_days_to_ymd(days_since_epoch(1970, 1, 1)).unwrap(),
            (1970, 1, 1)
        );
        assert!(target_days_to_ymd(-135141).is_err()); // 下界外一天
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_units_aliases_case() {
        assert_eq!(date_add_of("2024-07-11", "7 DAY").unwrap(), utf8("2024-07-18"));
        assert_eq!(date_add_of("2024-07-11", "7 DAYS").unwrap(), utf8("2024-07-18"));
        assert_eq!(date_add_of("2024-07-11", "7 day").unwrap(), utf8("2024-07-18")); // to_uppercase
        assert_eq!(date_add_of("2024-07-11", "2 WEEK").unwrap(), utf8("2024-07-25")); // *7
        assert_eq!(date_add_of("2024-07-11", "2 WEEKS").unwrap(), utf8("2024-07-25"));
        assert_eq!(date_add_of("2024-07-11", "1 MONTH").unwrap(), utf8("2024-08-11"));
        assert_eq!(date_add_of("2024-07-11", "1 MONTHS").unwrap(), utf8("2024-08-11"));
        assert_eq!(date_add_of("2024-07-11", "1 YEAR").unwrap(), utf8("2025-07-11"));
        assert_eq!(date_add_of("2024-07-11", "1 YEARS").unwrap(), utf8("2025-07-11"));
        // {:02} 零填充
        assert_eq!(date_add_of("2024-01-01", "1 DAY").unwrap(), utf8("2024-01-02"));
        assert_eq!(date_add_of("2024-08-31", "1 DAY").unwrap(), utf8("2024-09-01"));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_day_negative_epoch_edges() {
        assert_eq!(date_add_of("2024-03-01", "-1 DAY").unwrap(), utf8("2024-02-29"));
        assert_eq!(date_add_of("1970-01-01", "-1 DAY").unwrap(), utf8("1969-12-31"));
        assert_eq!(date_add_of("2024-01-01", "0 DAY").unwrap(), utf8("2024-01-01"));
        assert_eq!(date_add_of("2024-01-01", "365 DAY").unwrap(), utf8("2024-12-31"));
        // 1600 下界外 → unwrap_or fallback 原日期
        assert_eq!(date_add_of("1600-01-01", "-1 DAY").unwrap(), utf8("1600-01-01"));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_month_carry_borrow_clamp() {
        // 进位 m > 12：adj=(m-1)/12
        assert_eq!(date_add_of("2024-11-30", "2 MONTH").unwrap(), utf8("2025-01-30"));
        assert_eq!(date_add_of("2024-12-31", "1 MONTH").unwrap(), utf8("2025-01-31"));
        // 大进位：25 MONTH → m=26 → adj=2 → 2026-02 钳位 28
        assert_eq!(date_add_of("2024-01-31", "25 MONTH").unwrap(), utf8("2026-02-28"));
        // 借位 m <= 0：adj=(12-m)/12
        assert_eq!(date_add_of("2024-01-31", "-1 MONTH").unwrap(), utf8("2023-12-31"));
        assert_eq!(date_add_of("2024-02-29", "-14 MONTH").unwrap(), utf8("2022-12-29"));
        // 钳位到月末
        assert_eq!(date_add_of("2023-01-31", "1 MONTH").unwrap(), utf8("2023-02-28"));
        assert_eq!(date_add_of("2024-01-31", "1 MONTH").unwrap(), utf8("2024-02-29"));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_year_leap_edges() {
        assert_eq!(date_add_of("2024-02-29", "-4 YEAR").unwrap(), utf8("2020-02-29")); // 闰→闰
        assert_eq!(date_add_of("2024-02-29", "-1 YEAR").unwrap(), utf8("2023-02-28")); // 钳位
        assert_eq!(date_add_of("2024-07-11", "-24 YEAR").unwrap(), utf8("2000-07-11"));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_add_guards_and_malformed() {
        // 参数数
        assert!(date_add_impl(&[utf8("2024-01-01")]).is_err());
        assert!(date_add_impl(&[utf8("2024-01-01"), utf8("1 DAY"), utf8("x")]).is_err());
        // NULL
        assert!(date_add_impl(&[ScalarValue::Utf8(None), utf8("1 DAY")]).is_err());
        assert!(date_add_impl(&[utf8("2024-01-01"), ScalarValue::Utf8(None)]).is_err());
        // day/month 域校验
        assert!(date_add_of("2024-00-10", "1 DAY").is_err());
        assert!(date_add_of("2024-13-10", "1 DAY").is_err());
        assert!(date_add_of("2024-01-00", "1 DAY").is_err());
        assert!(date_add_of("2024-01-32", "1 DAY").is_err());
        // 非数字段
        assert!(date_add_of("abcd-01-01", "1 DAY").is_err());
        assert!(date_add_of("2024-xx-01", "1 DAY").is_err());
        assert!(date_add_of("2024-01-xx", "1 DAY").is_err());
        // 非 3 段日期 → 原样
        assert_eq!(date_add_of("2024/01/01", "1 DAY").unwrap(), utf8("2024/01/01"));
        // interval 非 2 段 → 原日期
        assert_eq!(date_add_of("2024-01-01", "7").unwrap(), utf8("2024-01-01"));
        assert_eq!(date_add_of("2024-01-01", "7 DAY EXTRA").unwrap(), utf8("2024-01-01"));
        // 未知单位 → 原日期
        assert_eq!(date_add_of("2024-01-01", "7 FORTNIGHT").unwrap(), utf8("2024-01-01"));
        // value 非数字 → unwrap_or(0) → 原日期
        assert_eq!(date_add_of("2024-01-01", "abc DAY").unwrap(), utf8("2024-01-01"));
        // 首参非 Utf8 → 1970-01-01 兜底
        assert_eq!(
            date_add_impl(&[ScalarValue::Int64(Some(0)), utf8("1 DAY")]).unwrap(),
            utf8("1970-01-01")
        );
        // 次参非 Utf8 → 原日期
        assert_eq!(
            date_add_impl(&[utf8("2024-01-01"), ScalarValue::Int64(Some(1))]).unwrap(),
            utf8("2024-01-01")
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_sub_units_and_fallbacks() {
        assert_eq!(date_sub_of("2024-07-25", "2 WEEK").unwrap(), utf8("2024-07-11"));
        assert_eq!(date_sub_of("2024-03-31", "1 MONTH").unwrap(), utf8("2024-02-29")); // 闰月
        assert_eq!(date_sub_of("2024-02-29", "1 YEAR").unwrap(), utf8("2023-02-28"));
        // 守卫
        assert!(date_sub_impl(&[utf8("2024-01-01")]).is_err());
        assert!(date_sub_impl(&[utf8("2024-01-01"), ScalarValue::Utf8(None)]).is_err());
        // 次参非 Utf8 → fallback date_add → 原日期
        assert_eq!(
            date_sub_impl(&[utf8("2024-01-01"), ScalarValue::Int64(Some(1))]).unwrap(),
            utf8("2024-01-01")
        );
        // interval 单段 → fallback 原日期
        assert_eq!(date_sub_of("2024-01-01", "7").unwrap(), utf8("2024-01-01"));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_format_partial_time_and_guards() {
        let f = |d: &str, fmt: &str| date_format_impl(&[utf8(d), utf8(fmt)]).unwrap();
        assert_eq!(f("2024-07-11 14:30", "%H:%i:%s"), utf8("14:30:00")); // [h,m]
        assert_eq!(f("2024-07-11 14", "%H:%i:%s"), utf8("14:00:00")); // [h]
        assert_eq!(f("2024-07-11 14:30:45:99", "%H:%i:%s"), utf8("00:00:00")); // 4 段
        assert_eq!(f("2024-07-11", "%Y"), utf8("2024"));
        assert_eq!(f("2024-07-11", "%m"), utf8("07"));
        assert_eq!(f("2024-07-11", "%d"), utf8("11"));
        assert_eq!(f("20240711", "%Y"), utf8("20240711")); // 非 3 段原样
        // 守卫
        assert!(date_format_impl(&[utf8("2024-01-01")]).is_err());
        assert!(date_format_impl(&[utf8("2024-01-01"), utf8("%Y"), utf8("x")]).is_err());
        assert!(date_format_impl(&[ScalarValue::Utf8(None), utf8("%Y")]).is_err());
        assert!(date_format_impl(&[utf8("2024-01-01"), ScalarValue::Utf8(None)]).is_err());
        assert!(date_format_impl(&[ScalarValue::Int64(Some(0)), utf8("%Y")]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_now_and_current_date_guards() {
        assert!(now_impl(&[utf8("x")]).is_err());
        assert!(current_date_impl(&[utf8("x")]).is_err());
        // now → TimestampSecond 秒级（±60s 容差）
        let ScalarValue::TimestampSecond(Some(ts), _) = now_impl(&[]).unwrap() else {
            panic!("expected TimestampSecond");
        };
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!((ts - now_secs).abs() < 60, "ts={ts} now={now_secs}");
        // current_date → YYYY-MM-DD
        let ScalarValue::Utf8(Some(d)) = current_date_impl(&[]).unwrap() else {
            panic!("expected Utf8");
        };
        assert!(
            d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-' && d.starts_with("20"),
            "bad date: {d}"
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_date_udf_names_and_return_types() {
        use datafusion::arrow::datatypes::{DataType, TimeUnit};
        assert_eq!(now_udf().name(), "now");
        assert_eq!(
            now_udf().return_type(&[]).unwrap(),
            DataType::Timestamp(TimeUnit::Second, None)
        );
        assert_eq!(current_date_udf().name(), "current_date");
        assert_eq!(current_date_udf().return_type(&[]).unwrap(), DataType::Utf8);
        assert_eq!(date_add_udf().name(), "date_add");
        assert_eq!(date_sub_udf().name(), "date_sub");
        assert_eq!(date_format_udf().name(), "date_format");
        assert_eq!(date_add_udf().return_type(&[]).unwrap(), DataType::Utf8);
        assert_eq!(date_sub_udf().return_type(&[]).unwrap(), DataType::Utf8);
        assert_eq!(date_format_udf().return_type(&[]).unwrap(), DataType::Utf8);
    }
}

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn now_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(now_udf_impl::NowUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod now_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct NowUdf {
        signature: Signature,
    }

    impl NowUdf {
        pub fn new() -> Self {
            NowUdf {
                signature: Signature::exact(vec![], Volatility::Volatile),
            }
        }
    }

    impl ScalarUDFImpl for NowUdf {
        fn name(&self) -> &str {
            "now"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Timestamp(TimeUnit::Second, None))
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match now_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn current_date_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(current_date_udf_impl::CurrentDateUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod current_date_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct CurrentDateUdf {
        signature: Signature,
    }

    impl CurrentDateUdf {
        pub fn new() -> Self {
            CurrentDateUdf {
                signature: Signature::exact(vec![], Volatility::Volatile),
            }
        }
    }

    impl ScalarUDFImpl for CurrentDateUdf {
        fn name(&self) -> &str {
            "current_date"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match current_date_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_add_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(date_add_udf_impl::DateAddUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod date_add_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DateAddUdf {
        signature: Signature,
    }

    impl DateAddUdf {
        pub fn new() -> Self {
            DateAddUdf {
                signature: Signature::exact(
                    vec![DataType::Utf8, DataType::Utf8],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for DateAddUdf {
        fn name(&self) -> &str {
            "date_add"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match date_add_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_sub_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(date_sub_udf_impl::DateSubUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod date_sub_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DateSubUdf {
        signature: Signature,
    }

    impl DateSubUdf {
        pub fn new() -> Self {
            DateSubUdf {
                signature: Signature::exact(
                    vec![DataType::Utf8, DataType::Utf8],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for DateSubUdf {
        fn name(&self) -> &str {
            "date_sub"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match date_sub_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_format_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(date_format_udf_impl::DateFormatUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod date_format_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DateFormatUdf {
        signature: Signature,
    }

    impl DateFormatUdf {
        pub fn new() -> Self {
            DateFormatUdf {
                signature: Signature::exact(
                    vec![DataType::Utf8, DataType::Utf8],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for DateFormatUdf {
        fn name(&self) -> &str {
            "date_format"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match date_format_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

// ===== typeof UDF（2026-09-13，DuckDB 语料 `Invalid function 'typeof'` 116 条）=====

/// DuckDB `typeof(x)`：返回参数的 SQL 类型名。
///
/// DF 55 内置只有 `arrow_typeof`（输出 Arrow 类型名 `Int64`），DuckDB 口径是
/// SQL 名（`BIGINT`）且 `typeof` 这个函数名不存在。本 UDF 复用同款逻辑
/// （取输入 DataType），按 DuckDB 类型名映射输出（Int8→TINYINT、Utf8→VARCHAR、
/// List→`T[]` 等；未映射类型退回 Arrow 名——宽容口径，宁可给 Arrow 名不报错）。
#[cfg(feature = "datafusion-integration")]
pub fn typeof_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(typeof_udf_impl::TypeofUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod typeof_udf_impl {
    use super::*;
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct TypeofUdf {
        signature: Signature,
    }

    impl TypeofUdf {
        pub fn new() -> Self {
            TypeofUdf {
                signature: Signature::any(1, Volatility::Immutable),
            }
        }
    }

    /// Arrow DataType → DuckDB SQL 类型名（语料 pinned 口径）。
    /// Decimal(10,2) → DECIMAL(10,2)；List(Int64) → BIGINT[]；Struct → STRUCT(a BIGINT, ...)。
    fn duckdb_type_name(dt: &DataType) -> String {
        match dt {
            DataType::Boolean => "BOOLEAN".into(),
            DataType::Int8 => "TINYINT".into(),
            DataType::Int16 => "SMALLINT".into(),
            DataType::Int32 => "INTEGER".into(),
            DataType::Int64 => "BIGINT".into(),
            DataType::UInt8 => "UTINYINT".into(),
            DataType::UInt16 => "USMALLINT".into(),
            DataType::UInt32 => "UINTEGER".into(),
            DataType::UInt64 => "UBIGINT".into(),
            DataType::Float32 => "FLOAT".into(),
            DataType::Float64 => "DOUBLE".into(),
            DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "VARCHAR".into(),
            DataType::Binary | DataType::LargeBinary | DataType::BinaryView => "BLOB".into(),
            DataType::Date32 | DataType::Date64 => "DATE".into(),
            // MemTable 直查（read_csv UDTF 提升）路径：TIME 列 Time64(us)
            //（CTAS 链 FieldType 无 Time 变体，落 String——引擎类型系统差距挂账）
            DataType::Time64(TimeUnit::Microsecond) | DataType::Time32(TimeUnit::Second | TimeUnit::Millisecond) => {
                "TIME".into()
            }
            // DuckDB 推断型 timestamp 统一渲染无精度后缀（CSV 嗅探对拍实锤
            // test_type_detection：Second 精度 DuckDB 输出 TIMESTAMP 非
            // TIMESTAMP_S——后缀仅在显式 TIMESTAMP_S 类型声明时出现）
            DataType::Timestamp(_, _) => "TIMESTAMP".into(),
            DataType::Decimal128(p, s) => format!("DECIMAL({p},{s})"),
            DataType::List(f) => format!("{}[]", duckdb_type_name(f.data_type())),
            DataType::LargeList(f) => format!("{}[]", duckdb_type_name(f.data_type())),
            DataType::Struct(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{} {}", f.name(), duckdb_type_name(f.data_type())))
                    .collect();
                format!("STRUCT({})", inner.join(", "))
            }
            // 未映射类型退回 Arrow 名（宽容：给信息总比报错好）
            other => format!("{other}"),
        }
    }

    impl ScalarUDFImpl for TypeofUdf {
        fn name(&self) -> &str {
            "typeof"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let Some(arg) = args.args.first() else {
                return Err(DataFusionError::Execution("typeof requires 1 argument".into()));
            };
            let name = duckdb_type_name(&arg.data_type());
            Ok(ColumnarValue::Scalar(ScalarValue::from(name)))
        }
    }
}

// ===== MySQL 日期族 UDF（BATCH-13 第三批，2026-09-21，语料 `Invalid function 'datediff'/'timediff'/'makedate'/'maketime'/'addtime'/'subtime'`）=====
//
// 语料形态（func_sapdb.slt 等 statement ok 块）以字面量调用为主，但含列引用形态
// （`timediff(t1, t4) from test`），故按行求值（与 math_functions.rs UDF 同款），
// 不走本文件 to_scalar_value 单元素路径。

#[cfg(feature = "datafusion-integration")]
mod mysql_date_family {
    use super::{days_since_epoch, is_leap_year, month_last_day, target_days_to_ymd};
    use datafusion::arrow::array::{Int64Array, StringArray};
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs};
    use std::sync::Arc;

    /// 参数物化成行矩阵（标量广播到全行长）。
    pub(super) fn materialize_rows(
        args: &ScalarFunctionArgs,
    ) -> Result<Vec<Vec<ScalarValue>>> {
        let len = args
            .args
            .iter()
            .map(|a| match a {
                ColumnarValue::Array(arr) => arr.len(),
                ColumnarValue::Scalar(_) => 1,
            })
            .max()
            .unwrap_or(1);
        args.args
            .iter()
            .map(|a| match a {
                ColumnarValue::Scalar(s) => {
                    Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>())
                }
                ColumnarValue::Array(arr) => (0..arr.len())
                    .map(|i| ScalarValue::try_from_array(arr, i))
                    .collect::<Result<Vec<_>, _>>(),
            })
            .collect()
    }

    pub(super) fn sv_to_string(sv: &ScalarValue) -> Option<String> {
        match sv {
            ScalarValue::Utf8(v) | ScalarValue::LargeUtf8(v) => v.clone(),
            _ => None,
        }
    }

    pub(super) fn sv_to_i64(sv: &ScalarValue) -> Option<i64> {
        match sv {
            ScalarValue::Int64(v) => *v,
            ScalarValue::Int32(v) => v.map(i64::from),
            ScalarValue::Int16(v) => v.map(i64::from),
            ScalarValue::Int8(v) => v.map(i64::from),
            ScalarValue::UInt64(v) => v.map(|x| x as i64),
            ScalarValue::UInt32(v) => v.map(i64::from),
            ScalarValue::Utf8(v) => v.as_ref().and_then(|s| s.parse().ok()),
            ScalarValue::LargeUtf8(v) => v.as_ref().and_then(|s| s.parse().ok()),
            _ => None,
        }
    }

    /// 解析日期部分 "YYYY-MM-DD" → 天序号（1970-01-01 起）。
    /// 无效日期（如 11-31）/ 超范围年（<1600 或 >9999）→ None。
    fn parse_date_days(d: &str) -> Option<i64> {
        let mut it = d.split('-');
        let y: i32 = it.next()?.parse().ok()?;
        let m: u32 = it.next()?.parse().ok()?;
        let dd: u32 = it.next()?.parse().ok()?;
        if it.next().is_some() {
            return None;
        }
        if !(1600..=9999).contains(&y) {
            return None;
        }
        if m == 0 || m > 12 || dd == 0 || dd > month_last_day(y, m) {
            return None;
        }
        Some(days_since_epoch(y, m, dd) as i64)
    }

    /// 解析 "HH:MM:SS[.ffffff]" → 微秒；分/秒必须 <60，时可 ≥24（时间差形态）。
    fn parse_hms_micros(t: &str) -> Option<i64> {
        let (hms, frac_micros) = match t.find('.') {
            Some(pos) => {
                let frac = &t[pos + 1..];
                if frac.is_empty()
                    || frac.len() > 6
                    || !frac.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let mut f = frac.to_string();
                while f.len() < 6 {
                    f.push('0');
                }
                (&t[..pos], f.parse::<i64>().ok()?)
            }
            None => (t, 0),
        };
        let mut it = hms.split(':');
        let h: i64 = it.next()?.parse().ok()?;
        let m: i64 = it.next()?.parse().ok()?;
        let s: i64 = it.next()?.parse().ok()?;
        if it.next().is_some() {
            return None;
        }
        if h < 0 || !(0..60).contains(&m) || !(0..60).contains(&s) {
            return None;
        }
        Some(((h * 60 + m) * 60 + s) * 1_000_000 + frac_micros)
    }

    /// 解析 MySQL 日期时间串 → (天序号, 日内微秒, 是否含日期部分)。
    /// 支持三形态："YYYY-MM-DD[ HH:MM:SS[.f]]"、"HH:MM:SS[.f]"、"YYYY-MM-DD"。
    pub(super) fn parse_dt(s: &str) -> Option<(i64, i64, bool)> {
        let s = s.trim();
        if let Some(pos) = s.find(' ') {
            let days = parse_date_days(&s[..pos])?;
            let micros = parse_hms_micros(&s[pos + 1..])?;
            Some((days, micros, true))
        } else if s.contains(':') {
            Some((0, parse_hms_micros(s)?, false))
        } else {
            Some((parse_date_days(s)?, 0, true))
        }
    }

    /// 解析时间跨度 "[D ]HH:MM:SS[.ffffff]"（addtime/subtime 第二参数）→ 总微秒。
    fn parse_time_span(s: &str) -> Option<i64> {
        let s = s.trim();
        match s.find(' ') {
            Some(pos) => {
                let d: i64 = s[..pos].parse().ok()?;
                Some(d * 86_400_000_000 + parse_hms_micros(&s[pos + 1..])?)
            }
            None => parse_hms_micros(s),
        }
    }

    /// 微秒时间差 → "[-]HH:MM:SS.ffffff"（小时可超 24，不封顶）。
    fn format_time_span_micros(micros: i64) -> String {
        let neg = micros < 0;
        let m = micros.unsigned_abs();
        let total_secs = m / 1_000_000;
        let frac = m % 1_000_000;
        let h = total_secs / 3600;
        let mi = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        format!(
            "{}{:02}:{:02}:{:02}.{:06}",
            if neg { "-" } else { "" },
            h,
            mi,
            s,
            frac
        )
    }

    /// (天, 日内微秒) → "YYYY-MM-DD HH:MM:SS.ffffff"。
    fn format_datetime(days: i64, micros: i64) -> Option<String> {
        let (y, mo, d) = target_days_to_ymd(days as i32).ok()?;
        let total_secs = micros / 1_000_000;
        let frac = micros % 1_000_000;
        let h = total_secs / 3600;
        let mi = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
            y, mo, d, h, mi, s, frac
        ))
    }

    /// MySQL `time(x)`（BATCH-21）：取时间部分。
    /// - datetime 形态 `'1997-12-31 23:59:59.000001'` → `'23:59:59.000001'`；
    ///   小时 >23 → NULL（MySQL warning 语义，`25:59:59` 非法）
    /// - 纯时间字面量（可负、±838h 宽时分秒）→ 校验分/秒 <60、|h| ≤838 后原样
    /// - date-only → `'00:00:00'`
    /// - NULL/无效 → NULL
    pub(super) fn time_of(x: Option<&str>) -> Option<String> {
        let s = x?.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(pos) = s.find(' ') {
            let t = &s[pos + 1..];
            let micros = parse_hms_micros(t)?;
            if micros / 3_600_000_000 > 23 {
                return None;
            }
            Some(t.to_string())
        } else if s.contains(':') {
            // 纯时间字面量：可负号前缀（parse_hms_micros 不认负，另走宽校验）
            let (body, neg) = match s.strip_prefix('-') {
                Some(rest) => (rest, true),
                None => (s, false),
            };
            let micros = parse_hms_micros(body)?;
            if micros / 3_600_000_000 > 838 {
                return None;
            }
            let _ = neg;
            Some(s.to_string())
        } else {
            parse_date_days(s)?;
            Some("00:00:00".to_string())
        }
    }

    /// MySQL `date(x)`（BATCH-21）：取日期部分。time-only → NULL；
    /// 非法日期（月份 13 等）→ NULL。
    pub(super) fn date_of(x: Option<&str>) -> Option<String> {
        let s = x?.trim();
        let (days, _, has_date) = parse_dt(s)?;
        if !has_date {
            return None;
        }
        let (y, m, d) = target_days_to_ymd(days as i32).ok()?;
        Some(format!("{y:04}-{m:02}-{d:02}"))
    }

    /// MySQL `timestamp(d[, t])`（BATCH-21）：date(+time) 拼合 → datetime 文本。
    /// - 双参：日期与时间分别校验（`'2001-13-01'`/`'25:01:01'` → NULL）
    /// - 单参 datetime → 校验后归一化；date-only → 补 `' 00:00:00'`
    pub(super) fn timestamp_of(d: Option<&str>, t: Option<&str>) -> Option<String> {
        match t {
            Some(ts) => {
                let days = parse_date_days(d?.trim())?;
                let (y, m, day) = target_days_to_ymd(days as i32).ok()?;
                let tstr = ts.trim();
                let micros = parse_hms_micros(tstr)?;
                if micros / 3_600_000_000 > 23 {
                    return None;
                }
                Some(format!("{y:04}-{m:02}-{day:02} {tstr}"))
            }
            None => {
                let s = d?.trim();
                let (days, micros, has_date) = parse_dt(s)?;
                if !has_date {
                    return None;
                }
                let (y, m, day) = target_days_to_ymd(days as i32).ok()?;
                if let Some(pos) = s.find(' ') {
                    if micros / 3_600_000_000 > 23 {
                        return None;
                    }
                    Some(format!("{y:04}-{m:02}-{day:02} {}", &s[pos + 1..]))
                } else {
                    Some(format!("{y:04}-{m:02}-{day:02} 00:00:00"))
                }
            }
        }
    }

    /// datediff(a, b)：a - b 的天数差（只看日期部分）。NULL/无效/纯时间 → NULL。
    pub(super) fn datediff_of(a: Option<&str>, b: Option<&str>) -> Option<i64> {
        let (da, _, ha) = parse_dt(a?)?;
        let (db, _, hb) = parse_dt(b?)?;
        if !ha || !hb {
            return None;
        }
        Some(da - db)
    }

    /// timediff(a, b)：时间差（微秒精度）。双 datetime / 双 time 合法，混合 → NULL。
    pub(super) fn timediff_of(a: Option<&str>, b: Option<&str>) -> Option<String> {
        let (da, ma, ha) = parse_dt(a?)?;
        let (db, mb, hb) = parse_dt(b?)?;
        if ha != hb {
            return None;
        }
        Some(format_time_span_micros(
            (da - db) * 86_400_000_000 + (ma - mb),
        ))
    }

    /// makedate(year, dayofyear)：两位年按 MySQL 规则折算（<70 → 20xx，70-99 → 19xx）。
    /// doy 超出当年天数 → NULL（如平年 366）。
    /// from_days(n)（BATCH-43）：MySQL 天数序（0000-01-01 起算）→ 日期文本。
    /// 目标内部纪元是 1970-01-01 起算——偏移 719528 天（1970-01-01 的
    /// MySQL 序号）。越界（早于 1600 支持下限/超 9999）→ NULL。
    pub(super) fn from_days_of(n: Option<i64>) -> Option<String> {
        let n = n?;
        let epoch_days = n.checked_sub(719_528)?;
        // i64→i32 域守卫（BATCH-49 评审）：极端 n 的 `as i32` 静默截断会产出
        // 错日期而非 NULL——与"越界→NULL"声明一致，先显式拒域外值
        let ed = i32::try_from(epoch_days).ok()?;
        let (y, m, d) = target_days_to_ymd(ed).ok()?;
        Some(format!("{y:04}-{m:02}-{d:02}"))
    }

    pub(super) fn makedate_of(year: Option<i64>, doy: Option<i64>) -> Option<String> {
        let mut y = year?;
        if y < 0 || y > 9999 {
            return None;
        }
        if y < 100 {
            y += if y < 70 { 2000 } else { 1900 };
        }
        let doy = doy?;
        if doy < 1 || !(1600..=9999).contains(&y) {
            return None;
        }
        let days_in_year: i64 = if is_leap_year(y as i32) { 366 } else { 365 };
        if doy > days_in_year {
            return None;
        }
        let jan1 = days_since_epoch(y as i32, 1, 1) as i64;
        let (yy, mm, dd) = target_days_to_ymd((jan1 + doy - 1) as i32).ok()?;
        Some(format!("{:04}-{:02}-{:02}", yy, mm, dd))
    }

    /// maketime(h, m, s)：超 MySQL TIME 上限（838:59:59）或分/秒越界 → NULL。
    pub(super) fn maketime_of(
        h: Option<i64>,
        m: Option<i64>,
        s: Option<i64>,
    ) -> Option<String> {
        let (h, m, s) = (h?, m?, s?);
        if !(0..60).contains(&m) || !(0..60).contains(&s) || h > 838 {
            return None;
        }
        let neg = h < 0;
        let h = h.abs();
        Some(format!(
            "{}{:02}:{:02}:{:02}",
            if neg { "-" } else { "" },
            h,
            m,
            s
        ))
    }

    /// addtime/subtime 核心：datetime ± 跨度 → datetime；time ± 跨度 → 时间差形态。
    pub(super) fn addsubtime_of(
        a: Option<&str>,
        b: Option<&str>,
        sign: i64,
    ) -> Option<String> {
        let (da, ma, ha) = parse_dt(a?)?;
        let delta = sign * parse_time_span(b?)?;
        if ha {
            let total = da * 86_400_000_000 + ma + delta;
            let days = total.div_euclid(86_400_000_000);
            let micros = total.rem_euclid(86_400_000_000);
            format_datetime(days, micros)
        } else {
            Some(format_time_span_micros(ma + delta))
        }
    }
}

/// 日期族 UDF 出参类型。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateFamilyRet {
    Int64,
    Utf8,
}

/// 日期族统一 UDF 主体（variadic_any 签名；函数名分发到 mysql_date_family 的实现）。
#[cfg(feature = "datafusion-integration")]
struct MysqlDateFamilyUdf {
    name: &'static str,
    ret: DateFamilyRet,
    signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl MysqlDateFamilyUdf {
    fn new(name: &'static str, ret: DateFamilyRet) -> Self {
        MysqlDateFamilyUdf {
            name,
            ret,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }

    fn expected_arity(&self) -> &'static [usize] {
        match self.name {
            "maketime" => &[3],
            "timestamp" => &[1, 2],
            "time" | "date" => &[1],
            // BATCH-43：三新员（sysdate/curdate 无参；from_days 单参）
            "sysdate" | "curdate" => &[0],
            "from_days" => &[1],
            "datediff" | "timediff" | "makedate" | "addtime" | "subtime" => &[2],
            _ => &[2],
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl std::fmt::Debug for MysqlDateFamilyUdf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MysqlDateFamilyUdf")
            .field("name", &self.name)
            .finish()
    }
}

#[cfg(feature = "datafusion-integration")]
impl PartialEq for MysqlDateFamilyUdf {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.ret == other.ret
    }
}

#[cfg(feature = "datafusion-integration")]
impl Eq for MysqlDateFamilyUdf {}

#[cfg(feature = "datafusion-integration")]
impl std::hash::Hash for MysqlDateFamilyUdf {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for MysqlDateFamilyUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(match self.ret {
            DateFamilyRet::Int64 => DataType::Int64,
            DateFamilyRet::Utf8 => DataType::Utf8,
        })
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let arity = self.expected_arity();
        if !arity.contains(&args.args.len()) {
            return Err(DataFusionError::Execution(format!(
                "{}() requires {:?} arguments, got {}",
                self.name,
                arity,
                args.args.len()
            )));
        }
        use datafusion::arrow::array::{Int64Array, StringArray};
        use mysql_date_family::{
            addsubtime_of, date_of, datediff_of, from_days_of, makedate_of, maketime_of,
            materialize_rows, sv_to_i64, sv_to_string, time_of, timediff_of, timestamp_of,
        };
        let rows = materialize_rows(&args)?;
        let len = if rows.is_empty() { 1 } else { rows[0].len() };
        match self.ret {
            DateFamilyRet::Int64 => {
                // 仅 datediff 走 Int64 出参
                let mut outs: Vec<Option<i64>> = Vec::with_capacity(len);
                for i in 0..len {
                    let a = sv_to_string(&rows[0][i]);
                    let b = if rows.len() > 1 {
                        sv_to_string(&rows[1][i])
                    } else {
                        None
                    };
                    outs.push(datediff_of(a.as_deref(), b.as_deref()));
                }
                Ok(ColumnarValue::Array(Arc::new(Int64Array::from(outs))))
            }
            DateFamilyRet::Utf8 => {
                let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
                for i in 0..len {
                    let out = match self.name {
                        "timediff" => {
                            let a = sv_to_string(&rows[0][i]);
                            let b = if rows.len() > 1 {
                                sv_to_string(&rows[1][i])
                            } else {
                                None
                            };
                            timediff_of(a.as_deref(), b.as_deref())
                        }
                        "makedate" => {
                            let y = sv_to_i64(&rows[0][i]);
                            let d = if rows.len() > 1 {
                                sv_to_i64(&rows[1][i])
                            } else {
                                None
                            };
                            makedate_of(y, d)
                        }
                        // BATCH-43：from_days(n)（MySQL 天数序 → 日期）
                        "from_days" => {
                            let n = sv_to_i64(&rows[0][i]);
                            from_days_of(n)
                        }
                        // BATCH-43：sysdate()——本进程墙钟（MySQL 语义=语句
                        // 执行时刻；与 NOW() 的固定语句开始时刻在 SLT 断言
                        // 面无差，NOW()-SYSDATE() 恒 0 级断言即 sleep(1) 场景
                        // 专属，语料该面本就 error 标签）。输出对齐 family 的
                        // Utf8 文本通道：'YYYY-MM-DD hh:mm:ss'。
                        "sysdate" => {
                            use std::time::{SystemTime, UNIX_EPOCH};
                            let secs = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            let days = (secs.div_euclid(86_400)) as i32;
                            let rem = secs.rem_euclid(86_400);
                            match target_days_to_ymd(days) {
                                Ok((y, m, d)) => Some(format!(
                                    "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
                                    rem / 3600,
                                    (rem % 3600) / 60,
                                    rem % 60
                                )),
                                Err(_) => None,
                            }
                        }
                        // BATCH-43：curdate()——当日日期文本（'YYYY-MM-DD'）
                        "curdate" => {
                            use std::time::{SystemTime, UNIX_EPOCH};
                            let secs = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            let days = (secs.div_euclid(86_400)) as i32;
                            match target_days_to_ymd(days) {
                                Ok((y, m, d)) => {
                                    Some(format!("{y:04}-{m:02}-{d:02}"))
                                }
                                Err(_) => None,
                            }
                        }
                        "maketime" => {
                            let h = sv_to_i64(&rows[0][i]);
                            let m = if rows.len() > 1 {
                                sv_to_i64(&rows[1][i])
                            } else {
                                None
                            };
                            let s = if rows.len() > 2 {
                                sv_to_i64(&rows[2][i])
                            } else {
                                None
                            };
                            maketime_of(h, m, s)
                        }
                        "addtime" | "subtime" => {
                            let sign = if self.name == "addtime" { 1 } else { -1 };
                            let a = sv_to_string(&rows[0][i]);
                            let b = if rows.len() > 1 {
                                sv_to_string(&rows[1][i])
                            } else {
                                None
                            };
                            addsubtime_of(a.as_deref(), b.as_deref(), sign)
                        }
                        "time" => time_of(sv_to_string(&rows[0][i]).as_deref()),
                        "date" => date_of(sv_to_string(&rows[0][i]).as_deref()),
                        "timestamp" => {
                            let d = sv_to_string(&rows[0][i]);
                            let t = if rows.len() > 1 {
                                sv_to_string(&rows[1][i])
                            } else {
                                None
                            };
                            timestamp_of(d.as_deref(), t.as_deref())
                        }
                        _ => {
                            return Err(DataFusionError::Execution(format!(
                                "mysql_date_family: unknown function {}",
                                self.name
                            )))
                        }
                    };
                    outs.push(out);
                }
                Ok(ColumnarValue::Array(Arc::new(StringArray::from(outs))))
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn datediff_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "datediff",
        DateFamilyRet::Int64,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn timediff_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "timediff",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn makedate_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "makedate",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn maketime_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "maketime",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn addtime_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "addtime",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn subtime_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "subtime",
        DateFamilyRet::Utf8,
    ))
}

// BATCH-43：MySQL 日期三新员（语料战役 B41v2 三分法定矿）
#[cfg(feature = "datafusion-integration")]
pub fn from_days_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "from_days",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn sysdate_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "sysdate",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn curdate_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "curdate",
        DateFamilyRet::Utf8,
    ))
}

/// MySQL `time(x)`（BATCH-21）：取时间部分（±838h 宽时分秒、微秒精度）
#[cfg(feature = "datafusion-integration")]
pub fn time_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("time", DateFamilyRet::Utf8))
}

/// MySQL `date(x)`（BATCH-21）：取日期部分
#[cfg(feature = "datafusion-integration")]
pub fn date_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("date", DateFamilyRet::Utf8))
}

/// MySQL `timestamp(d[, t])`（BATCH-21）：date(+time) 拼 datetime
#[cfg(feature = "datafusion-integration")]
pub fn timestamp_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "timestamp",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod mysql_date_family_tests {
    use super::mysql_date_family::{
        addsubtime_of, datediff_of, makedate_of, maketime_of, timediff_of,
    };

    #[test]
    fn datediff_basic() {
        assert_eq!(
            datediff_of(Some("1997-12-31 23:59:59"), Some("1997-12-30")),
            Some(1)
        );
        assert_eq!(
            datediff_of(Some("1997-11-30 23:59:59"), Some("1997-12-31")),
            Some(-31)
        );
        // 无效日期 11-31 → NULL（MySQL 无 ALLOW_INVALID_DATES 时报错，此处取 NULL 宽容口径）
        assert_eq!(
            datediff_of(Some("1997-11-31 23:59:59"), Some("1997-12-31")),
            None
        );
        // NULL 参数 → NULL
        assert_eq!(datediff_of(Some("1997-11-30 23:59:59"), None), None);
    }

    #[test]
    fn timediff_basic() {
        // 1995-12-31 → 1997-01-01 跨 367 天（1996 闰年 366 + 1）= 8808h − 1μs
        assert_eq!(
            timediff_of(
                Some("1997-01-01 23:59:59.000001"),
                Some("1995-12-31 23:59:59.000002")
            )
            .as_deref(),
            Some("8807:59:59.999999")
        );
        assert_eq!(
            timediff_of(
                Some("1997-12-31 23:59:59.000001"),
                Some("1997-12-30 01:01:01.000002")
            )
            .as_deref(),
            Some("46:58:57.999999")
        );
        assert_eq!(
            timediff_of(
                Some("1997-12-30 23:59:59.000001"),
                Some("1997-12-31 23:59:59.000002")
            )
            .as_deref(),
            Some("-24:00:00.000001")
        );
        // datetime × 纯 time 混合 → NULL
        assert_eq!(
            timediff_of(Some("1997-12-31 23:59:59"), Some("23:59:59")),
            None
        );
    }

    #[test]
    fn makedate_basic() {
        assert_eq!(
            makedate_of(Some(1997), Some(1)).as_deref(),
            Some("1997-01-01")
        );
        // 两位年折算：03 → 2003（<70 → 20xx）
        assert_eq!(
            makedate_of(Some(3), Some(1)).as_deref(),
            Some("2003-01-01")
        );
        assert_eq!(
            makedate_of(Some(9999), Some(365)).as_deref(),
            Some("9999-12-31")
        );
        // 平年无 366 天 → NULL
        assert_eq!(makedate_of(Some(9999), Some(366)), None);
        assert_eq!(makedate_of(Some(1997), Some(0)), None);
    }

    #[test]
    fn maketime_basic() {
        assert_eq!(
            maketime_of(Some(10), Some(11), Some(12)).as_deref(),
            Some("10:11:12")
        );
        // 分/秒越界 → NULL
        assert_eq!(maketime_of(Some(10), Some(60), Some(12)), None);
        assert_eq!(maketime_of(Some(10), Some(11), Some(60)), None);
        // 超 838 上限 → NULL
        assert_eq!(maketime_of(Some(839), Some(0), Some(0)), None);
        // 负时合法（TIME 上限按绝对值口径）
        assert_eq!(
            maketime_of(Some(-10), Some(11), Some(12)).as_deref(),
            Some("-10:11:12")
        );
    }

    #[test]
    fn addsubtime_basic() {
        // datetime + 跨度（含天数前缀 "1 1:1:1.000002"）
        assert_eq!(
            addsubtime_of(
                Some("1997-12-31 23:59:59.999999"),
                Some("1 1:1:1.000002"),
                1
            )
            .as_deref(),
            Some("1998-01-02 01:01:01.000001")
        );
        // datetime 第二参数非合法时间跨度（datetime 形态）→ NULL（MySQL 语义，带 warning）
        assert_eq!(
            addsubtime_of(
                Some("1997-12-31 23:59:59.999999"),
                Some("1998-01-01 01:01:01.999999"),
                1
            ),
            None
        );
        // time − time → 时间差形态（可为负）：1:00:00.999999 − 2:00:00.999998 = −0:59:59.999999
        assert_eq!(
            addsubtime_of(Some("01:00:00.999999"), Some("02:00:00.999998"), -1)
                .as_deref(),
            Some("-00:59:59.999999")
        );
        assert_eq!(
            addsubtime_of(Some("02:01:01.999999"), Some("01:01:01.999999"), -1)
                .as_deref(),
            Some("01:00:00.000000")
        );
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod time_extract_family_tests {
    use super::mysql_date_family::{date_of, time_of, timestamp_of};

    #[test]
    fn time_of_datetime_form() {
        // datetime 抽时间部分
        assert_eq!(
            time_of(Some("1997-12-31 23:59:59.000001")),
            Some("23:59:59.000001".into())
        );
        // 小时 >23 → NULL（MySQL warning 语义）
        assert_eq!(time_of(Some("1997-12-31 25:59:59.000001")), None);
        // date-only → 00:00:00
        assert_eq!(time_of(Some("2001-12-01")), Some("00:00:00".into()));
    }

    #[test]
    fn time_of_pure_time_literal() {
        // 负宽时分秒原样（MySQL TIME 域 ±838h）
        assert_eq!(time_of(Some("-73:42:12")), Some("-73:42:12".into()));
        assert_eq!(time_of(Some("00:00:00")), Some("00:00:00".into()));
        assert_eq!(time_of(Some("-838:59:59")), Some("-838:59:59".into()));
        // 超 838h → NULL
        assert_eq!(time_of(Some("839:00:00")), None);
    }

    #[test]
    fn date_of_forms() {
        assert_eq!(
            date_of(Some("1997-12-31 23:59:59.000001")),
            Some("1997-12-31".into())
        );
        // 非法月 → NULL
        assert_eq!(date_of(Some("1997-13-31 23:59:59.000001")), None);
        // time-only → NULL
        assert_eq!(date_of(Some("23:59:59")), None);
    }

    #[test]
    fn timestamp_of_forms() {
        // 双参拼合（func_sapdb 主力形态）
        assert_eq!(
            timestamp_of(Some("2001-12-01"), Some("01:01:01.999999")),
            Some("2001-12-01 01:01:01.999999".into())
        );
        // 非法日期/时间 → NULL
        assert_eq!(timestamp_of(Some("2001-13-01"), Some("01:01:01.000001")), None);
        assert_eq!(timestamp_of(Some("2001-12-01"), Some("25:01:01")), None);
        // 单参：datetime 原样归一 / date-only 补 00:00:00
        assert_eq!(
            timestamp_of(Some("2001-12-01 01:01:01.000100"), None),
            Some("2001-12-01 01:01:01.000100".into())
        );
        assert_eq!(
            timestamp_of(Some("2001-12-01"), None),
            Some("2001-12-01 00:00:00".into())
        );
    }

    #[test]
    fn null_input_propagates() {
        assert_eq!(time_of(None), None);
        assert_eq!(date_of(None), None);
        assert_eq!(timestamp_of(None, None), None);
    }

    /// BATCH-49 评审回归钉：from_days 的 MySQL 天数序语义 + i32 域守卫
    /// （原 `epoch_days as i32` 对极端 n 静默截断产错值，修后域外→NULL）。
    #[test]
    fn from_days_of_forms() {
        use super::mysql_date_family::from_days_of;
        // MySQL 基准：TO_DAYS('1970-01-01')=719528；FROM_DAYS(730669)='2000-07-03'
        //（MySQL 官方文档示例值）
        assert_eq!(from_days_of(Some(719_528)), Some("1970-01-01".into()));
        assert_eq!(from_days_of(Some(730_669)), Some("2000-07-03".into()));
        assert_eq!(from_days_of(Some(0)), None); // 0000-01-01 前，低于 1600 支持下限
        // i32 域外（BATCH-49）：n 超域不再静默截断产错日期
        assert_eq!(from_days_of(Some(i64::from(i32::MAX) + 719_528 + 1)), None);
        assert_eq!(from_days_of(Some(i64::MIN)), None);
        assert_eq!(from_days_of(None), None);
    }
}
