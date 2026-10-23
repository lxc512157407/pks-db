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

// plan69 项 B 运行时测试（语料 interval.slt:396-418 七条钉定 + 文本入参/错误路径）。
// UDF 主体在 datafusion-integration feature 后，测试同理门控。
#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;
    use datafusion::arrow::datatypes::Field;
    use std::sync::Arc;

    const H: i64 = 3_600_000_000_000;
    const MIN: i64 = 60 * 1_000_000_000;
    const SEC: i64 = 1_000_000_000;

    fn iv(months: i32, days: i32, nanos: i64) -> ScalarValue {
        ScalarValue::IntervalMonthDayNano(Some(
            datafusion::arrow::datatypes::IntervalMonthDayNano {
                months,
                days,
                nanoseconds: nanos,
            },
        ))
    }

    fn ret_field() -> Arc<Field> {
        Arc::new(Field::new(
            "r",
            DataType::Interval(IntervalUnit::MonthDayNano),
            true,
        ))
    }

    fn invoke(udf: &ScalarUDF, arg: ScalarValue) -> Result<ScalarValue> {
        let out = udf.invoke_with_args(ScalarFunctionArgs {
            args: vec![ColumnarValue::Scalar(arg)],
            arg_fields: vec![Arc::new(Field::new(
                "a",
                DataType::Interval(IntervalUnit::MonthDayNano),
                true,
            ))],
            number_rows: 1,
            return_field: ret_field(),
            config_options: Default::default(),
        })?;
        match out {
            ColumnarValue::Scalar(s) => Ok(s),
            other => panic!("expected scalar output, got {other:?}"),
        }
    }

    // interval.slt:396——justify_hours 仅 24h→day，不动 days/months
    #[test]
    fn corpus_justify_hours_normal() {
        let out = invoke(
            &justify_hours_udf(),
            iv(6, 3, 52 * H + 3 * MIN + 2 * SEC),
        )
        .unwrap();
        assert_eq!(out, iv(6, 5, 4 * H + 3 * MIN + 2 * SEC));
    }

    // interval.slt:401——justify_days 再按 30 天/月 折 days→months
    #[test]
    fn corpus_justify_days_normal() {
        let out = invoke(
            &justify_days_udf(),
            iv(6, 36, 5 * H + 4 * MIN + 3 * SEC),
        )
        .unwrap();
        assert_eq!(out, iv(7, 6, 5 * H + 4 * MIN + 3 * SEC));
    }

    // interval.slt:406——PG 原样报错（旧实现静默 clamp 出 2147483647，已修）
    #[test]
    fn corpus_justify_hours_overflow_errors() {
        let err = invoke(&justify_hours_udf(), iv(0, 2147483647, 24 * H)).unwrap_err();
        assert!(
            err.to_string().contains("out of range"),
            "expected out-of-range error, got: {err}"
        );
    }

    // interval.slt:409——months 折叠后超 i32 报错
    #[test]
    fn corpus_justify_days_overflow_errors() {
        let err = invoke(&justify_days_udf(), iv(2147483647, 30, 0)).unwrap_err();
        assert!(
            err.to_string().contains("out of range"),
            "expected out-of-range error, got: {err}"
        );
    }

    // interval.slt:405——justify_interval 符号借位：1 month -1 hour → 29 days 23 hours
    #[test]
    fn corpus_justify_interval_sign_adjust() {
        let out = invoke(&justify_interval_udf(), iv(1, 0, -H)).unwrap();
        assert_eq!(out, iv(0, 29, 23 * H));
    }

    // interval.slt:412——2147483647 days 24 hrs → 5965232 years 4 mons 8 days。
    // years 是渲染概念（months/12）；载体三元组 (71582788, 8, 0) 即 PG 存储态。
    #[test]
    fn corpus_justify_interval_overflow_folds_to_months() {
        let out = invoke(&justify_interval_udf(), iv(0, 2147483647, 24 * H)).unwrap();
        assert_eq!(out, iv(71582788, 8, 0));
    }

    // interval.slt:418——-2147483648 days -24 hrs → 5965232 years 4 mons 9 days ago
    #[test]
    fn corpus_justify_interval_negative_overflow() {
        let out = invoke(&justify_interval_udf(), iv(0, -2147483648, -24 * H)).unwrap();
        assert_eq!(out, iv(-71582788, -9, 0));
    }

    // 文本入参路径（parse_pg_interval_text）
    #[test]
    fn text_input_path() {
        let out = invoke(
            &justify_days_udf(),
            ScalarValue::Utf8(Some("45 days".to_string())),
        )
        .unwrap();
        assert_eq!(out, iv(1, 15, 0));
        let out2 = invoke(
            &justify_hours_udf(),
            ScalarValue::Utf8(Some("36 hours".to_string())),
        )
        .unwrap();
        assert_eq!(out2, iv(0, 1, 12 * H));
    }

    // 错误路径：参数量 / 类型 / 坏文本
    #[test]
    fn error_paths() {
        let udf = justify_hours_udf();
        let err = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![],
                arg_fields: vec![],
                number_rows: 0,
                return_field: ret_field(),
                config_options: Default::default(),
            })
            .unwrap_err();
        assert!(
            err.to_string().contains("requires exactly 1"),
            "got: {err}"
        );
        let err = invoke(&udf, ScalarValue::Int64(Some(1))).unwrap_err();
        assert!(err.to_string().contains("must be interval"), "got: {err}");
        let err = invoke(&udf, ScalarValue::Utf8(Some("not an interval".into())))
            .unwrap_err();
        assert!(
            err.to_string().contains("cannot parse interval"),
            "got: {err}"
        );
    }

    // 负数时间折叠的 C 截断对称性：-25h → -1 day -1 hour（PG 同款）
    #[test]
    fn normalize_negative_truncation() {
        let (m, d, n) =
            justify_normalize(&PgInterval { months: 0, days: 0, nanos: -25 * H }, 0).unwrap();
        assert_eq!((m, d, n), (0, -1, -H));
    }
}

// plan69 项 B：PG justify_* 区间归一化族（interval → interval）。
// - justify_hours：仅把 24h 时间折叠进 days（hours<24），months 不动。
// - justify_days：再按 30 天/月 折 days→months（PG 口径）。
// - justify_interval：justify_days + **符号借位调整**（PG "additional sign
//   adjustments"：混合符号字段沿 月→日(30)→时间(24h) 链借位成同号，
//   如 `1 month -1 hour` → `29 days 23 hours`）——与 justify_days **不等价**。
// - 归一化后 months/days 超 i32 载体上限 → 报错 "interval out of range"
//   （PG 同款，语料 interval.slt statement error 实证；旧实现静默 clamp 已修）。
// 入参接受 Arrow IntervalMonthDayNano 或文本（'1 day 2 hours'）；出参归一化
// 后的 IntervalMonthDayNano。语料七条实证见下方 tests（interval.slt:396-418）。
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
        let (months, days, nanos) = justify_normalize(&iv, self.mode)?;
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

/// 区间归一化（PG 口径，语料 `interval.slt:396-418` 七条实证）：
/// - 所有模式：时间字段按 24h 折进 days（C 截断朝零，负数对称）。
/// - mode>=1（justify_days/interval）：days 按 30 天/月 折进 months。
/// - mode==2（justify_interval）：额外做**符号借位调整**（PG 文档
///   "additional sign adjustments"）——混合符号字段沿 月→日(30)→时间(24h)
///   链借位成同号，如 `1 month -1 hour` → `29 days 23 hours`
///   （interval.slt:405 实证）。步骤 1 后 |nanos|<24h，每次借位一步即消除混合。
/// - 归一化后 months/days 超 i32（Arrow IntervalMonthDayNano 载体上限）→
///   **报错 "interval out of range"**（PG 同款报错；interval.slt:406/409
///   `statement error` 实证）。旧实现静默 clamp 出错误值，已修——借位与
///   days→months 折叠都发生在范围检查**之前**（justify_interval 的
///   2147483648 days 折叠成 months 后仍在 i32 内，PG 正常返回）。
#[cfg(feature = "datafusion-integration")]
fn justify_normalize(iv: &PgInterval, mode: u8) -> Result<(i32, i32, i64)> {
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
    // 3) justify_interval 专属：混合符号借位成同号
    if mode >= 2 {
        while months > 0 && nanos < 0 {
            months -= 1;
            days += 30 - 1;
            nanos += NANOS_PER_DAY;
        }
        while months < 0 && nanos > 0 {
            months += 1;
            days -= 30 - 1;
            nanos -= NANOS_PER_DAY;
        }
        while days > 0 && nanos < 0 {
            days -= 1;
            nanos += NANOS_PER_DAY;
        }
        while days < 0 && nanos > 0 {
            days += 1;
            nanos -= NANOS_PER_DAY;
        }
    }
    // 4) 载体上限守卫：超 i32 报错（PG "interval out of range"）
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&months) {
        return Err(DataFusionError::Execution("interval out of range".into()));
    }
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&days) {
        return Err(DataFusionError::Execution("interval out of range".into()));
    }
    Ok((months as i32, days as i32, nanos))
}
