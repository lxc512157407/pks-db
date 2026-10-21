//! PG `AT TIME ZONE` 双向转换 UDF（plan65 S1 残差收口）。
//!
//! 语义锚（corpus/pg-regress-slt/timestamptz.slt 实锚）：
//! - `timestamp AT TIME ZONE zone`（naive 输入）→ **timestamptz**：
//!   本地时刻按 zone 折算 UTC。DST 空洞按转换**后**偏移解释
//!   （`'2011-03-27 02:00'::timestamp AT TIME ZONE 'Europe/Moscow'`
//!   → `Sat Mar 26 22:00:00 2011 UTC`，与 `PgTimeZone::local_to_utc`
//!   同源——S1a 已 pinned）；
//! - `timestamptz AT TIME ZONE zone`（tz-aware 输入）→ **timestamp**：
//!   UTC 时刻折算该区本地时刻，输出**无时区缩写**（期望
//!   `Sun Mar 27 01:00:00 2011`，与 timestamptz 渲染的 `… MSK` 区分）。
//!
//! 改写层（df_attimezone.rs）把 sqlparser 的 `Expr::AtTimeZone` 按左操作数
//! 是否 `::timestamptz` cast 分派到这两个 UDF；裸字符串左操作数（无 cast）
//! PG 按 timestamp 处理（输入本就是 naive 文本）。
//!
//! 时区串受理三类（与 make_timestamptz 同口径）：数字偏移（POSIX 符号）、
//! IANA/POSIX 名、PG 缩写。未知名报 `time zone "…" not recognized`
//! （`America/Does_not_exist` 语料 pinned statement error）。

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

use pks_common::entity::extended_types::{parse_timezone, PgTimeZone};

use super::parse_pg_numeric_zone;

/// tz 文本 → PgTimeZone（数字偏移按 POSIX 秒反转成 Fixed 东经秒）。
/// None = 未知名/非法偏移（调用方报 PG 同款错误）。
fn parse_zone_arg(s: &str) -> Option<PgTimeZone> {
    if let Some(posix_secs) = parse_pg_numeric_zone(s) {
        // parse_pg_numeric_zone 返回 POSIX 约定（+2 = UTC−2）；PgTimeZone
        // Fixed 用东经为正（local − offset = utc），需再取反。
        return Some(PgTimeZone::fixed(-(posix_secs as i32)));
    }
    parse_timezone(s)
}

/// tz 参数错误消息（与 make_timestamptz 同款三分类）。
fn zone_err(tz: &str) -> DataFusionError {
    let t = tz.trim();
    if t.starts_with(['+', '-']) || t.bytes().next().is_some_and(|c| c.is_ascii_digit()) {
        DataFusionError::Execution(format!("numeric time zone \"{t}\" out of range or invalid"))
    } else {
        DataFusionError::Execution(format!("time zone \"{t}\" not recognized"))
    }
}

/// tz 串实参 → 文本。
#[cfg(feature = "datafusion-integration")]
fn tz_text(sv: &ScalarValue) -> Result<String> {
    match sv {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Ok(s.clone()),
        other => Err(DataFusionError::Execution(format!(
            "AT TIME ZONE time zone argument must be text, got {:?}",
            other.data_type()
        ))),
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn at_time_zone_to_timestamptz_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(AtTimeZoneToTimestamptz::new())
}

/// `timestamp AT TIME ZONE zone` → timestamptz（UTC 微秒存储）。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct AtTimeZoneToTimestamptz {
    signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl AtTimeZoneToTimestamptz {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl Default for AtTimeZoneToTimestamptz {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for AtTimeZoneToTimestamptz {
    fn name(&self) -> &str {
        "pg_at_time_zone_to_timestamptz"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into())))
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        if args.args.len() != 2 {
            return Err(DataFusionError::Execution(
                "AT TIME ZONE requires exactly 2 arguments".into(),
            ));
        }
        let ts = super::to_scalar_value(&args.args[0])?;
        let tz = super::to_scalar_value(&args.args[1])?;
        let tz_s = tz_text(&tz)?;
        let zone = parse_zone_arg(&tz_s).ok_or_else(|| zone_err(&tz_s))?;
        // 输入：naive timestamp（任意时间单位→微秒）
        let Some(us) = super::ts_micros(&ts)? else {
            return Ok(ColumnarValue::Scalar(ScalarValue::TimestampMicrosecond(
                None,
                Some("+00:00".into()),
            )));
        };
        let naive = chrono::DateTime::from_timestamp_micros(us)
            .ok_or_else(|| DataFusionError::Execution("timestamp out of range".into()))?
            .naive_utc();
        let utc = zone
            .local_to_utc(naive)
            .ok_or_else(|| DataFusionError::Execution("time zone conversion out of range".into()))?;
        Ok(ColumnarValue::Scalar(ScalarValue::TimestampMicrosecond(
            Some(utc.and_utc().timestamp_micros()),
            Some("+00:00".into()),
        )))
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn at_time_zone_to_timestamp_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(AtTimeZoneToTimestamp::new())
}

/// `timestamptz AT TIME ZONE zone` → timestamp（该区本地时刻，naive）。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct AtTimeZoneToTimestamp {
    signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl AtTimeZoneToTimestamp {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl Default for AtTimeZoneToTimestamp {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for AtTimeZoneToTimestamp {
    fn name(&self) -> &str {
        "pg_at_time_zone_to_timestamp"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Timestamp(TimeUnit::Microsecond, None))
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        if args.args.len() != 2 {
            return Err(DataFusionError::Execution(
                "AT TIME ZONE requires exactly 2 arguments".into(),
            ));
        }
        let ts = super::to_scalar_value(&args.args[0])?;
        let tz = super::to_scalar_value(&args.args[1])?;
        let tz_s = tz_text(&tz)?;
        let zone = parse_zone_arg(&tz_s).ok_or_else(|| zone_err(&tz_s))?;
        // 输入：UTC 微秒（timestamptz 存储恒 UTC）
        let Some(us) = super::ts_micros(&ts)? else {
            return Ok(ColumnarValue::Scalar(ScalarValue::TimestampMicrosecond(
                None, None,
            )));
        };
        let utc = chrono::DateTime::from_timestamp_micros(us)
            .ok_or_else(|| DataFusionError::Execution("timestamp out of range".into()))?
            .naive_utc();
        let (local, _, _) = zone.to_local(utc);
        Ok(ColumnarValue::Scalar(ScalarValue::TimestampMicrosecond(
            Some(local.and_utc().timestamp_micros()),
            None,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_zone_arg;
    use pks_common::entity::extended_types::{PgTimeZone, PgTzSpec};

    #[test]
    fn zone_arg_three_families() {
        // 数字偏移（POSIX 反转两次 → 东经秒直存）
        let z = parse_zone_arg("+2").unwrap();
        assert!(matches!(z, PgTimeZone(PgTzSpec::Fixed { offset: 7200, .. })));
        // IANA 名
        assert!(matches!(
            parse_zone_arg("Europe/Moscow"),
            Some(PgTimeZone(PgTzSpec::Named(_)))
        ));
        // PG 缩写
        let z = parse_zone_arg("MSK").unwrap();
        assert!(matches!(z, PgTimeZone(PgTzSpec::Fixed { .. })));
        // 未知名
        assert!(parse_zone_arg("America/Does_not_exist").is_none());
    }

    /// 双向语义锚（timestamptz.slt 实锚）：
    /// naive → timestamptz 的 DST 空洞用转换后偏移；tz-aware → 本地无缩写。
    #[test]
    fn roundtrip_dst_semantics() {
        use chrono::NaiveDate;
        // ① '2011-03-27 02:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
        //    空洞时刻 → PG 期望 Sat Mar 26 22:00:00 2011 UTC
        let zone = parse_zone_arg("Europe/Moscow").unwrap();
        let local = NaiveDate::from_ymd_opt(2011, 3, 27)
            .unwrap()
            .and_hms_opt(2, 0, 0)
            .unwrap();
        let utc = zone.local_to_utc(local).unwrap();
        assert_eq!(utc.format("%a %b %d %H:%M:%S %Y").to_string(), "Sat Mar 26 22:00:00 2011");
        // ② '2011-03-26 22:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
        //    → PG 期望 Sun Mar 27 01:00:00 2011（本地、无缩写）
        let utc2 = NaiveDate::from_ymd_opt(2011, 3, 26)
            .unwrap()
            .and_hms_opt(22, 0, 0)
            .unwrap();
        let (l2, _, _) = zone.to_local(utc2);
        assert_eq!(l2.format("%a %b %d %H:%M:%S %Y").to_string(), "Sun Mar 27 01:00:00 2011");
    }
}
