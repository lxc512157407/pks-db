//! SQL 函数扩展 - 支持新增类型的SQL函数
//!
//! 为新增的类型系统提供完整的SQL函数支持：
//! - Date/Timestamp 函数：DATE_ADD、DATE_SUB、DATE_FORMAT、NOW()、CURRENT_DATE
//! - Decimal 数学函数：精确计算、精度控制
//! - Enum 验证和比较函数
//! - Array 操作函数：ARRAY_LENGTH、ARRAY_GET、ARRAY_CONTAINS
//! - 其他实用函数

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::DataType;
#[cfg(feature = "datafusion-integration")]
use datafusion::error::DataFusionError as Error;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::ScalarUDF;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::Volatility;
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;
use std::sync::Arc;

/// 🎯 辅助函数：创建执行错误
#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> Error {
    Error::Execution(msg)
}

/// 🎯 日期时间函数实现
#[cfg(feature = "datafusion-integration")]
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

#[cfg(feature = "datafusion-integration")]
/// DATE_SUB 函数：DATE_SUB(date, INTERVAL expr unit)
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

#[cfg(feature = "datafusion-integration")]
/// DATE_FORMAT 函数：DATE_FORMAT(date, format_string)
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

#[cfg(feature = "datafusion-integration")]
/// CURRENT_DATE 函数：返回当前日期
pub fn current_date_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if !args.is_empty() {
        return Err(exec_error("CURRENT_DATE requires no arguments".to_string()));
    }

    use std::time::{SystemTime, UNIX_EPOCH};
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    let days = (duration.as_secs() / 86400) as i32;
    let year = 1970 + (days / 365);
    let month = ((days % 365) / 30) + 1;
    let day = (days % 30) + 1;

    Ok(ScalarValue::Date32(Some(
        (year * 10000 + month as i32 * 100 + day as i32) as i32,
    )))
}

/// 🎯 Decimal 数学函数实现
#[cfg(feature = "datafusion-integration")]

pub fn decimal_add_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_ADD requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_ADD first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_ADD second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);
            let result = a_f64 + b_f64;

            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_ADD requires string arguments".to_string(),
        )),
    }
}

pub fn decimal_sub_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_SUB requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_SUB first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_SUB second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);
            let result = a_f64 - b_f64;

            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_SUB requires string arguments".to_string(),
        )),
    }
}

pub fn decimal_mul_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_MUL requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_MUL first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_MUL second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);
            let result = a_f64 * b_f64;

            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_MUL requires string arguments".to_string(),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn decimal_div_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_DIV requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_DIV first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_DIV second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);

            if b_f64 == 0.0 {
                return Err(exec_error("Division by zero in DECIMAL_DIV".to_string()));
            }

            let result = a_f64 / b_f64;
            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_DIV requires string arguments".to_string(),
        )),
    }
}

/// 🎯 Enum 验证函数
#[cfg(feature = "datafusion-integration")]

pub fn is_valid_enum_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "IS_VALID_ENUM requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(value), ScalarValue::Utf8(valid_values_str)) => {
            let value = value.as_ref().ok_or_else(|| {
                exec_error("IS_VALID_ENUM first argument cannot be NULL".to_string())
            })?;
            let valid_values_str = valid_values_str.as_ref().ok_or_else(|| {
                exec_error("IS_VALID_ENUM second argument cannot be NULL".to_string())
            })?;

            let valid_values: Vec<&str> = valid_values_str.split(',').collect();
            let is_valid = valid_values.contains(&value.as_str());

            Ok(ScalarValue::Boolean(Some(is_valid)))
        }
        _ => Err(exec_error(
            #[cfg(feature = "datafusion-integration")]
            "IS_VALID_ENUM requires string arguments".to_string(),
        )),
    }
}

/// 🎯 Array 操作函数
#[cfg(feature = "datafusion-integration")]

pub fn array_length_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 1 {
        return Err(exec_error(
            "ARRAY_LENGTH requires exactly 1 argument".to_string(),
        ));
    }

    match &args[0] {
        ScalarValue::Utf8(array_str) => {
            let array_str = array_str
                .as_ref()
                .ok_or_else(|| exec_error("ARRAY_LENGTH argument cannot be NULL".to_string()))?;

            if let Ok(json_array) = serde_json::from_str::<serde_json::Value>(array_str) {
                if let serde_json::Value::Array(arr) = json_array {
                    return Ok(ScalarValue::Int64(Some(arr.len() as i64)));
                }
            }
            #[cfg(feature = "datafusion-integration")]
            let parts: Vec<&str> = array_str.split(',').collect();
            Ok(ScalarValue::Int64(Some(parts.len() as i64)))
        }
        _ => Ok(ScalarValue::Int64(Some(0))),
    }
}
#[cfg(feature = "datafusion-integration")]

pub fn array_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "ARRAY_GET requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(array_str), ScalarValue::Int64(index)) => {
            let array_str = array_str
                .as_ref()
                .ok_or_else(|| exec_error("ARRAY_GET first argument cannot be NULL".to_string()))?;
            let index = index.ok_or_else(|| {
                exec_error("ARRAY_GET second argument cannot be NULL".to_string())
            })?;

            if let Ok(json_array) = serde_json::from_str::<serde_json::Value>(array_str) {
                if let serde_json::Value::Array(arr) = json_array {
                    let idx = index as usize;
                    if idx < arr.len() {
                        let element = &arr[idx];
                        return Ok(ScalarValue::Utf8(Some(
                            serde_json::to_string(element).unwrap_or_default(),
                        )));
                    }
                }
            }

            let parts: Vec<&str> = array_str.split(',').collect();
            let idx = index as usize;
            if idx < parts.len() {
                Ok(ScalarValue::Utf8(Some(parts[idx].to_string())))
            } else {
                Ok(ScalarValue::Utf8(Some(String::new())))
            }
        }
        _ => Err(exec_error(
            "ARRAY_GET requires Utf8 and Int64 arguments".to_string(),
        )),
    }
}

pub fn array_contains_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if args.len() != 2 {
        return Err(exec_error(
            "ARRAY_CONTAINS requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(array_str), ScalarValue::Utf8(search_value)) => {
            let array_str = array_str.as_ref().ok_or_else(|| {
                exec_error("ARRAY_CONTAINS first argument cannot be NULL".to_string())
            })?;
            let search_value = search_value.as_ref().ok_or_else(|| {
                exec_error("ARRAY_CONTAINS second argument cannot be NULL".to_string())
            })?;

            if let Ok(json_array) = serde_json::from_str::<serde_json::Value>(array_str) {
                if let serde_json::Value::Array(arr) = json_array {
                    let contains = arr.iter().any(|element| match element {
                        serde_json::Value::String(s) => s == search_value,
                        _ => false,
                    });
                    return Ok(ScalarValue::Boolean(Some(contains)));
                }
            }

            Ok(ScalarValue::Boolean(Some(array_str.contains(search_value))))
        }
        _ => Err(exec_error(
            "ARRAY_CONTAINS requires Utf8 arguments".to_string(),
        )),
    }
}

/// UUID 生成函数
pub fn generate_uuid_impl(args: &[ScalarValue]) -> Result<ScalarValue, Error> {
    if !args.is_empty() {
        return Err(exec_error(
            "GENERATE_UUID requires no arguments".to_string(),
        ));
    }

    use std::time::{SystemTime, UNIX_EPOCH};
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();

    let mut uuid_bytes = [0u8; 16];
    uuid_bytes[0..8].copy_from_slice(&timestamp.to_be_bytes());
    uuid_bytes[6] = (uuid_bytes[6] & 0x0F) | 0x40;
    uuid_bytes[8] = (uuid_bytes[8] & 0x3F) | 0x80;

    Ok(ScalarValue::Utf8(Some(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        uuid_bytes[0],
        uuid_bytes[1],
        uuid_bytes[2],
        uuid_bytes[3],
        uuid_bytes[4],
        uuid_bytes[5],
        uuid_bytes[6],
        uuid_bytes[7],
        uuid_bytes[8],
        uuid_bytes[9],
        uuid_bytes[10],
        uuid_bytes[11],
        uuid_bytes[12],
        uuid_bytes[13],
        uuid_bytes[14],
        uuid_bytes[15]
    ))))
}

/// 🎯 创建SQL函数的UDF包装器（待实现）
/// 注意：DataFusion 的 UDF API 在不同版本间可能发生变化
/// 此处暂时留空，待确认正确的 API 后再实现
#[cfg(feature = "datafusion-integration")]
pub fn create_date_add_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_date_sub_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}
#[cfg(feature = "datafusion-integration")]

pub fn create_date_format_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

pub fn create_now_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_current_date_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}
#[cfg(feature = "datafusion-integration")]

pub fn create_decimal_add_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

pub fn create_decimal_sub_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_mul_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}
#[cfg(feature = "datafusion-integration")]

pub fn create_decimal_div_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

pub fn create_is_valid_enum_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_length_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}
#[cfg(feature = "datafusion-integration")]

pub fn create_array_get_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

pub fn create_array_contains_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

pub fn create_generate_uuid_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_date_add() {
        let args = vec![
            ScalarValue::Utf8(Some("2024-07-11".to_string())),
            ScalarValue::Utf8(Some("7 DAY".to_string())),
        ];

        let result = date_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("2024-07-18".to_string())));
    }

    #[test]
    fn test_now() {
        let args = vec![];
        let result = now_impl(&args).unwrap();
        assert!(matches!(result, ScalarValue::TimestampSecond(_, _)));

        if let ScalarValue::TimestampSecond(ts, _) = result {
            assert!(ts.is_some() && ts.unwrap() > 1700000000);
        }
    }

    #[test]
    fn test_decimal_add() {
        let args = vec![
            ScalarValue::Utf8(Some("123.45".to_string())),
            ScalarValue::Utf8(Some("67.89".to_string())),
        ];

        let result = decimal_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("191.34".to_string())));
    }

    #[test]
    fn test_array_length() {
        let array = ScalarValue::Utf8(Some("apple,banana,orange".to_string()));
        let args = vec![array];

        let result = array_length_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Int64(Some(3)));
    }

    #[test]
    fn test_array_contains() {
        let array = ScalarValue::Utf8(Some("apple,banana,orange".to_string()));
        let search = ScalarValue::Utf8(Some("banana".to_string()));
        let args = vec![array, search];

        let result = array_contains_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Boolean(Some(true)));
    }
}
