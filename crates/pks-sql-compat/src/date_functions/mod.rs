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

// Helper function to convert ColumnarValue to ScalarValue
#[cfg(feature = "datafusion-integration")]
pub(crate) fn to_scalar_value(col_val: &ColumnarValue) -> Result<ScalarValue, DataFusionError> {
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
pub(crate) fn to_columnar_value(scalar: ScalarValue) -> ColumnarValue {
    ColumnarValue::Scalar(scalar)
}

/// 🎯 辅助函数：创建执行错误
#[cfg(feature = "datafusion-integration")]
pub(crate) fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// 判断闰年（格雷戈里历：400 年周期，97 个闰年）。
pub(crate) fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// 年内月份天数前缀和（到月底的总天数）。
///
/// 索引 0 = 1 月前（0 天），索引 1 = 1 月底（31 天），索引 2 = 2 月底，以此类推。
pub(crate) const MONTH_DAYS: [[i32; 13]; 2] = [
    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365], // 平年
    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366], // 闰年
];

/// 获取指定年月的最后一天（考虑闰年）。
pub(crate) fn month_last_day(year: i32, month: u32) -> u32 {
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
pub(crate) fn days_since_epoch(year: i32, month: u32, day: u32) -> i32 {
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
pub(crate) fn target_days_to_ymd(days: i32) -> Result<(i32, u32, u32), String> {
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

mod basic_udf;
mod at_time_zone;
mod core;
mod family_entries;
mod family_name;
mod make_timestamptz;
mod mysql_family;
mod typeof_udf;

pub use at_time_zone::*;
pub use basic_udf::*;
pub use core::*;
pub use family_entries::*;
pub use make_timestamptz::*;
pub use mysql_family::*;
pub use typeof_udf::*;

/// 时间戳 ScalarValue → UTC 微秒（BATCH-115：AT TIME ZONE 双向 UDF 共用）。
///
/// 受理 naive 与 tz-aware 两种形态（AT TIME ZONE 两侧的输入本就各异）；
/// None = NULL。非时间戳类型 → Err（诚实报错）。
#[cfg(feature = "datafusion-integration")]
pub(crate) fn ts_micros(sv: &ScalarValue) -> Result<Option<i64>, DataFusionError> {
    let out = match sv {
        ScalarValue::Null => None,
        ScalarValue::TimestampMicrosecond(v, _) => *v,
        ScalarValue::TimestampMillisecond(v, _) => v.map(|x| x * 1000),
        ScalarValue::TimestampSecond(v, _) => v.map(|x| x * 1_000_000),
        ScalarValue::TimestampNanosecond(v, _) => v.map(|x| x / 1000),
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
            // 字符串左操作数（裸 '…' AT TIME ZONE，无 cast）：PG 按 timestamp
            // （naive）对待，转换语义由 AT TIME ZONE 的 zone 参数承担——这里
            // 解析出 naive 微秒，时区折算交给 UDF 的 local_to_utc。复用
            // ExtendedValue::iso_ts_to_micros（含紧凑/偏移形态规范化：带偏移
            // 后缀的文本已折算 UTC，不二次位移——罕见兜底面）。
            let micros = pks_common::entity::extended_types::ExtendedValue::iso_ts_to_micros(s)
                .ok_or_else(|| {
                    DataFusionError::Execution(format!(
                        "invalid input syntax for type timestamp: \"{s}\""
                    ))
                })?;
            Some(micros)
        }
        other => {
            return Err(DataFusionError::Execution(format!(
                "AT TIME ZONE timestamp argument must be a timestamp, got {:?}",
                other.data_type()
            )))
        }
    };
    Ok(out)
}

#[cfg(feature = "datafusion-integration")]
pub(crate) use mysql_family::mysql_date_family::{
    addsubtime_of, date_of, datediff_of, dayname_of, dayofweek_of, dayofyear_of, month_of,
    from_days_of, last_day_of, makedate_of, maketime_of, materialize_rows, monthname_of,
    period_add_of, quarter_of, sv_to_i64, sv_to_string, time_of, time_to_sec_of,
    timediff_of, timestamp_of, weekday_of,
};
#[cfg(feature = "datafusion-integration")]
pub(crate) use mysql_family::{DateFamilyRet, MysqlDateFamilyUdf};

#[cfg(test)]
mod mysql_date_family_tests;
#[cfg(test)]
mod time_extract_family_tests;
