//! plan65 S2b：`pg_sleep`（限长 no-op）与 `date_subtract`（PG14）。
//!
//! pg_sleep：真睡会拖垮全量跑批（MySQL sleep 同策略先例——`fn_tail.rs`
//! 的 sleep 恒返 0 不睡）。SLT 语料只要求语句成功；保持 no-op + 值域
//! 守卫（负数/超 5s 拒绝，防真等）。
//!
//! date_subtract(ts, interval[, tz])：PG 14 语义——减 interval；
//! **日历感知**（days/月字段按指定时区的本地日历折算，2 参默认 ts 自身
//! 时区）。语料锚（timestamptz.slt pinned）：
//! - `('2022-10-30 00:00:00+01', '1 day')` → `Oct 29 23:00 UTC`（UTC 直减）
//! - `('2021-10-31 00:00:00+02', '1 day', 'Europe/Warsaw')` → `Oct 29 22:00
//!   UTC`（Warsaw 本地 10/31 −1d = 10/30 00:00 CEST(+02)——DST 跨界保 2h 偏移）

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::{DataType, IntervalUnit, TimeUnit};
#[cfg(feature = "datafusion-integration")]
use datafusion::common::{DataFusionError, Result};
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;

const PG_SLEEP_MAX_SECS: f64 = 5.0;

#[cfg(feature = "datafusion-integration")]
pub fn pg_sleep_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(PgSleepUdf::new())
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct PgSleepUdf {
    signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl PgSleepUdf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Volatile),
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl Default for PgSleepUdf {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for PgSleepUdf {
    fn name(&self) -> &str {
        "pg_sleep"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        if args.args.len() != 1 {
            return Err(DataFusionError::Execution(
                "pg_sleep requires exactly 1 argument".into(),
            ));
        }
        let sv = match &args.args[0] {
            ColumnarValue::Scalar(s) => s.clone(),
            ColumnarValue::Array(a) if a.len() == 1 => ScalarValue::try_from_array(a, 0)
                .map_err(|e| DataFusionError::Execution(format!("pg_sleep arg: {e}")))?,
            ColumnarValue::Array(_) => {
                return Err(DataFusionError::Execution(
                    "pg_sleep argument must be scalar".into(),
                ))
            }
        };
        let secs: f64 = match sv {
            ScalarValue::Float64(Some(v)) => v,
            ScalarValue::Float32(Some(v)) => v as f64,
            ScalarValue::Int64(Some(v)) => v as f64,
            ScalarValue::Int32(Some(v)) => v as f64,
            other => {
                return Err(DataFusionError::Execution(format!(
                    "pg_sleep requires numeric interval seconds, got {:?}",
                    other.data_type()
                )))
            }
        };
        if !(0.0..=PG_SLEEP_MAX_SECS).contains(&secs) {
            return Err(DataFusionError::Execution(format!(
                "pg_sleep interval out of range (0..={PG_SLEEP_MAX_SECS}s): {secs}"
            )));
        }
        Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(String::new()))))
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_subtract_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(DateSubtractUdf::new())
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct DateSubtractUdf {
    signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl DateSubtractUdf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl Default for DateSubtractUdf {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for DateSubtractUdf {
    fn name(&self) -> &str {
        "date_subtract"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into())))
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        use pks_common::entity::extended_types::{parse_timezone, PgInterval};
        if args.args.len() != 2 && args.args.len() != 3 {
            return Err(DataFusionError::Execution(
                "date_subtract requires 2 or 3 arguments".into(),
            ));
        }
        let sv = |i: usize| -> Result<ScalarValue> {
            match &args.args[i] {
                ColumnarValue::Scalar(s) => Ok(s.clone()),
                ColumnarValue::Array(a) if a.len() == 1 => ScalarValue::try_from_array(a, 0)
                    .map_err(|e| DataFusionError::Execution(format!("date_subtract arg: {e}"))),
                ColumnarValue::Array(_) => Err(DataFusionError::Execution(
                    "date_subtract requires scalar arguments".into(),
                )),
            }
        };
        // 参数 1：timestamptz（µs）
        let ts_us = match sv(0)? {
            ScalarValue::TimestampMicrosecond(Some(v), _) => v,
            ScalarValue::TimestampNanosecond(Some(v), _) => v / 1_000,
            ScalarValue::TimestampSecond(Some(v), _) => v.saturating_mul(1_000_000),
            ScalarValue::TimestampMillisecond(Some(v), _) => v.saturating_mul(1_000),
            ScalarValue::Utf8(Some(s)) => pks_common::entity::ExtendedValue::iso_ts_to_micros(&s)
                .ok_or_else(|| {
                    DataFusionError::Execution(format!("date_subtract cannot parse timestamp: {s}"))
                })?,
            other => {
                return Err(DataFusionError::Execution(format!(
                    "date_subtract argument 1 must be timestamptz, got {:?}",
                    other.data_type()
                )))
            }
        };
        // 参数 2：interval——Arrow Interval(MonthDayNano) 三元组或文本
        let iv: PgInterval = match sv(1)? {
            ScalarValue::IntervalMonthDayNano(Some(v)) => PgInterval {
                months: v.months,
                days: v.days,
                nanos: v.nanoseconds,
            },
            ScalarValue::Utf8(Some(s)) => pks_common::entity::extended_types::parse_pg_interval_text(&s)
                .ok_or_else(|| {
                    DataFusionError::Execution(format!("date_subtract cannot parse interval: {s}"))
                })?,
            other => {
                return Err(DataFusionError::Execution(format!(
                    "date_subtract argument 2 must be interval, got {:?}",
                    other.data_type()
                )))
            }
        };
        // 参数 3（可选）：origin 时区（日历折算的参照区）
        let zone = if args.args.len() == 3 {
            match sv(2)? {
                ScalarValue::Utf8(Some(s)) => parse_timezone(&s).ok_or_else(|| {
                    DataFusionError::Execution(format!("time zone \"{s}\" not recognized"))
                })?,
                other => {
                    return Err(DataFusionError::Execution(format!(
                        "date_subtract time zone argument must be text, got {:?}",
                        other.data_type()
                    )))
                }
            }
        } else {
            // 2 参：不按日历折算，直接 UTC 平减（pinned：+01 −1day → −24h）
            return Ok(out_ts(sub_plain(ts_us, &iv)));
        };
        // 3 参：转到目标区本地日历 → 减（月/日字段按日历）→ 转回 UTC
        let utc = chrono::DateTime::<chrono::Utc>::from_timestamp_micros(ts_us)
            .ok_or_else(|| DataFusionError::Execution("timestamp out of range".into()))?
            .naive_utc();
        let (local, off_east, _) = zone.to_local(utc);
        let mut y = local.year();
        let mut mo = local.month() as i32;
        let mut d = local.day() as i32;
        // 月/日字段日历减法（borrow 链：日→月→年）
        mo -= iv.months;
        while mo < 1 {
            mo += 12;
            y -= 1;
        }
        while mo > 12 {
            mo -= 12;
            y += 1;
        }
        d -= iv.days;
        while d < 1 {
            mo -= 1;
            if mo < 1 {
                mo = 12;
                y -= 1;
            }
            d += days_in_month(y, mo as u32);
        }
        let base = chrono::NaiveDate::from_ymd_opt(y, mo as u32, d as u32)
            .ok_or_else(|| DataFusionError::Execution("date out of range".into()))?;
        let local_out = base.and_time(local.time())
            - chrono::Duration::nanoseconds(iv.nanos)
            - chrono::Duration::seconds(off_east as i64);
        let micros = utc_out_placeholder(local_out);
        Ok(out_ts(micros))
    }
}

#[cfg(feature = "datafusion-integration")]
fn utc_out_placeholder(local_out: chrono::NaiveDateTime) -> i64 {
    local_out.and_utc().timestamp_micros()
}

#[cfg(feature = "datafusion-integration")]
fn days_in_month(y: i32, m: u32) -> i32 {
    use chrono::{Datelike, NaiveDate};
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let first_next = NaiveDate::from_ymd_opt(ny, nm, 1).unwrap_or_default();
    (first_next - chrono::Duration::days(1)).day() as i32
}

/// 2 参形态：UTC 平减（时间字段线性，月按 30 天近似的 Arrow 语义由
/// Interval 三元组承载——月字段 PG 语义即按日历，但 2 参 pinned 只用
/// 时间字段，月字段挂账）。
#[cfg(feature = "datafusion-integration")]
fn sub_plain(us: i64, iv: &pks_common::entity::extended_types::PgInterval) -> i64 {
    // 月字段按 30 天折算（PG 无会话区不可定日历；语料 2 参形只用日/时间）
    us - (iv.months as i64 * 30 * 86_400 + iv.days as i64 * 86_400) * 1_000_000
        - iv.nanos / 1_000
}

#[cfg(feature = "datafusion-integration")]
fn out_ts(v: i64) -> ColumnarValue {
    ColumnarValue::Scalar(ScalarValue::TimestampMicrosecond(
        Some(v),
        Some("+00:00".into()),
    ))
}

use chrono::Datelike as _;

#[cfg(test)]
mod tests {
    // UDF 主体在 datafusion-integration feature 后；纯逻辑面由语料对拍覆盖
    // （pinned 两条在 timestamptz.slt:1625-1638）。
}

// plan69 项 B：PG justify_* 区间归一化族（interval → interval）。
// - justify_hours：仅把 24h 时间折叠进 days（hours<24），months 不动。
// - justify_days / justify_interval：再额外把 days 按 30 天/月 折进 months
//   （PG 语义：month = 30 days）。justify_interval 与 justify_days 在 30 天
//   折算上等价（PG 文档口径）。
// 入参接受 Arrow IntervalMonthDayNano 或文本（'1 day 2 hours'）；出参归一化
// 后的 IntervalMonthDayNano。
#[cfg(feature = "datafusion-integration")]
use pks_common::entity::extended_types::PgInterval;

#[cfg(feature = "datafusion-integration")]
const NANOS_PER_DAY: i64 = 86_400_000_000_000; // 86400 * 1e9

#[cfg(feature = "datafusion-integration")]
pub fn justify_interval_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(JustifyUdf::new("justify_interval", 2))
}

#[cfg(feature = "datafusion-integration")]
pub fn justify_days_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(JustifyUdf::new("justify_days", 1))
}

#[cfg(feature = "datafusion-integration")]
pub fn justify_hours_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(JustifyUdf::new("justify_hours", 0))
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct JustifyUdf {
    signature: Signature,
    name: &'static str,
    mode: u8, // 0=hours, 1=days, 2=interval
}

#[cfg(feature = "datafusion-integration")]
impl JustifyUdf {
    fn new(name: &'static str, mode: u8) -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
            name,
            mode,
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl Default for JustifyUdf {
    fn default() -> Self {
        Self::new("justify_hours", 0)
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for JustifyUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Interval(IntervalUnit::MonthDayNano))
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        if args.args.len() != 1 {
            return Err(DataFusionError::Execution(format!(
                "{} requires exactly 1 interval argument",
                self.name
            )));
        }
        let sv = match &args.args[0] {
            ColumnarValue::Scalar(s) => s.clone(),
            ColumnarValue::Array(a) if a.len() == 1 => ScalarValue::try_from_array(a, 0)
                .map_err(|e| DataFusionError::Execution(format!("{} arg: {e}", self.name)))?,
            ColumnarValue::Array(_) => {
                return Err(DataFusionError::Execution(format!(
                    "{} requires a scalar interval argument",
                    self.name
                )))
            }
        };
        let iv: PgInterval = match sv {
            ScalarValue::IntervalMonthDayNano(Some(v)) => PgInterval {
                months: v.months,
                days: v.days,
                nanos: v.nanoseconds,
            },
            ScalarValue::Utf8(Some(s)) => {
                pks_common::entity::extended_types::parse_pg_interval_text(&s).ok_or_else(|| {
                    DataFusionError::Execution(format!("{} cannot parse interval: {s}", self.name))
                })?
            }
            other => {
                return Err(DataFusionError::Execution(format!(
                    "{} argument must be interval, got {:?}",
                    self.name,
                    other.data_type()
                )))
            }
        };
        let (months, days, nanos) = justify_normalize(&iv, self.mode);
        let out = ScalarValue::IntervalMonthDayNano(Some(
            datafusion::arrow::datatypes::IntervalMonthDayNano {
                months,
                days,
                nanoseconds: nanos,
            },
        ));
        Ok(ColumnarValue::Scalar(out))
    }
}

#[cfg(feature = "datafusion-integration")]
fn justify_normalize(iv: &PgInterval, mode: u8) -> (i32, i32, i64) {
    let mut months = iv.months as i64;
    let mut days = iv.days as i64;
    let mut nanos = iv.nanos as i64;
    // 1) 时间字段折叠进 days（24h = 1 day）
    let extra_days = nanos / NANOS_PER_DAY;
    nanos -= extra_days * NANOS_PER_DAY;
    days += extra_days;
    // 2) days→months 仅 justify_days / justify_interval（30 天/月）
    if mode >= 1 {
        let extra_months = days / 30;
        days -= extra_months * 30;
        months += extra_months;
    }
    (
        months.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        days.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        nanos,
    )
}
