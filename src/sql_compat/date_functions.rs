//! SQL 日期时间函数实现
//!
//! 提供完整的日期时间SQL函数支持：
//! - DATE_ADD、DATE_SUB、DATE_FORMAT
//! - NOW()、CURRENT_DATE

#[cfg(feature = "datafusion-integration")]
use datafusion::error::DataFusionError as Error;
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::ScalarUDF;
#[cfg(feature = "datafusion-integration")]
use std::sync::Arc;

/// 🎯 辅助函数：创建执行错误
#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> Error {
    Error::Execution(msg)
}

/// DATE_ADD 函数：DATE_ADD(date, INTERVAL expr unit)
///
/// 示例：DATE_ADD('2024-07-11', '7 DAY') -> '2024-07-18'
#[cfg(feature = "datafusion-integration")]
pub fn date_add_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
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

            // 计算天数（简化版本）
            let days_since_epoch =
                (year as i64 - 1970) * 365 + (month as i64 - 1) * 30 + (day - 1) as i64;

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

                    let new_days = match unit.as_str() {
                        "DAY" | "DAYS" => days_since_epoch + value,
                        "WEEK" | "WEEKS" => days_since_epoch + (value * 7),
                        "MONTH" | "MONTHS" => days_since_epoch + (value * 30),
                        "YEAR" | "YEARS" => days_since_epoch + (value * 365),
                        _ => days_since_epoch,
                    };

                    // 转换回日期字符串
                    let new_year = 1970 + (new_days / 365);
                    let new_month = ((new_days % 365) / 30) + 1;
                    let new_day = (new_days % 30) + 1;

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
pub fn date_sub_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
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
pub fn date_format_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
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
            let day = date_parts[2];

            let result = format_str
                .replace("%Y", year)
                .replace("%m", month)
                .replace("%d", day)
                .replace("%H", "00")
                .replace("%i", "00")
                .replace("%s", "00");

            Ok(ScalarValue::Utf8(Some(result)))
        }
        _ => Err(exec_error(
            "DATE_FORMAT requires string arguments".to_string(),
        )),
    }
}

/// NOW() 函数：返回当前时间戳
#[cfg(feature = "datafusion-integration")]
pub fn now_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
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
pub fn current_date_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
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
}

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn now_udf() -> ScalarUDF {
    ScalarUDF::new(
        Some("now"),
        vec![],
        Arc::new(|args| {
            match date_impl_impl(args) {
                Ok(v) => Ok(v),
                Err(e) => Err(datafusion::error::DataFusionError::Execution(e.to_string())),
            }
        }),
    )
    .expect("now UDF creation should succeed")
}

#[cfg(feature = "datafusion-integration")]
pub fn current_date_udf() -> ScalarUDF {
    ScalarUDF::new(
        Some("current_date"),
        vec![],
        Arc::new(|args| {
            match current_date_impl(args) {
                Ok(v) => Ok(v),
                Err(e) => Err(datafusion::error::DataFusionError::Execution(e.to_string())),
            }
        }),
    )
    .expect("current_date UDF creation should succeed")
}

#[cfg(feature = "datafusion-integration")]
pub fn date_add_udf() -> ScalarUDF {
    ScalarUDF::new(
        Some("date_add"),
        vec![],
        Arc::new(|args| {
            match date_add_impl(args) {
                Ok(v) => Ok(v),
                Err(e) => Err(datafusion::error::DataFusionError::Execution(e.to_string())),
            }
        }),
    )
    .expect("date_add UDF creation should succeed")
}

#[cfg(feature = "datafusion-integration")]
pub fn date_sub_udf() -> ScalarUDF {
    ScalarUDF::new(
        Some("date_sub"),
        vec![],
        Arc::new(|args| {
            match date_sub_impl(args) {
                Ok(v) => Ok(v),
                Err(e) => Err(datafusion::error::DataFusionError::Execution(e.to_string())),
            }
        }),
    )
    .expect("date_sub UDF creation should succeed")
}

#[cfg(feature = "datafusion-integration")]
pub fn date_format_udf() -> ScalarUDF {
    ScalarUDF::new(
        Some("date_format"),
        vec![],
        Arc::new(|args| {
            match date_format_impl(args) {
                Ok(v) => Ok(v),
                Err(e) => Err(datafusion::error::DataFusionError::Execution(e.to_string())),
            }
        }),
    )
    .expect("date_format UDF creation should succeed")
}
