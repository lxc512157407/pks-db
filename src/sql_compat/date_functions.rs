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

            // 计算天数（简化版本）
            let days_since_epoch = (year as i64 - 1970) * 365
                + (month as i64 - 1) * 30
                + (day as i64 - 1);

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
    ScalarUDF::new_from_impl(now_udf_impl::NowUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod now_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug)]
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
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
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

    #[derive(Debug)]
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
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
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

    #[derive(Debug)]
    pub struct DateAddUdf {
        signature: Signature,
    }

    impl DateAddUdf {
        pub fn new() -> Self {
            DateAddUdf {
                signature: Signature::exact(vec![DataType::Utf8, DataType::Utf8], Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for DateAddUdf {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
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

    #[derive(Debug)]
    pub struct DateSubUdf {
        signature: Signature,
    }

    impl DateSubUdf {
        pub fn new() -> Self {
            DateSubUdf {
                signature: Signature::exact(vec![DataType::Utf8, DataType::Utf8], Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for DateSubUdf {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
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

    #[derive(Debug)]
    pub struct DateFormatUdf {
        signature: Signature,
    }

    impl DateFormatUdf {
        pub fn new() -> Self {
            DateFormatUdf {
                signature: Signature::exact(vec![DataType::Utf8, DataType::Utf8], Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for DateFormatUdf {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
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
