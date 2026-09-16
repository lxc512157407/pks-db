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
    ColumnarValue, ScalarUDF, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;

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
