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
use std::any::Any;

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
fn days_since_epoch(year: i32, month: u32, day: u32) -> i32 {
    if year < 1600 || year > 9999 || month < 1 || month > 12 || day < 1 || day > 31 {
        return 0;
    }
    let anchor_year = 1600;
    let anchor_days_1970 = 135140;
    let cycles = (year - anchor_year) / 400;
    let mut total = cycles * 146097;
    let mut y = anchor_year + cycles * 400;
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

    let result = match &args[0] {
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
                            let d = (day as u32).min(max_day);
                            (y, m as u32, d)
                        }
                        "YEAR" | "YEARS" => {
                            // 年份加减后同样钳位到月末（如 2-29 + 1 YEAR → 2-28）
                            let y = year + value as i32;
                            let max_day = month_last_day(y, month);
                            let d = day.min(max_day as u32);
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
    };

    result
}

/// DATE_SUB 函数：DATE_SUB(date, INTERVAL expr unit)
#[cfg(feature = "datafusion-integration")]
pub fn date_sub_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DATE_SUB requires exactly 2 arguments".to_string(),
        ));
    }

    let result = match &args[1] {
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
    };

    result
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
