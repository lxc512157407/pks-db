//! PG `make_timestamptz(y,m,d,h,mi,s[,tz])`（plan65 S2a）。
//!
//! 语义锚（corpus/pg-regress-slt/timestamptz.slt + expected/timestamptz.out）：
//! - 6 参：按**会话时区**解释本地时刻；
//! - 7 参：tz 串受理三类——数字偏移（PG 细粒度语法，见下方解析器）、
//!   IANA/POSIX 名（Europe/Prague、PST8PDT,M3.2.0）、PG 缩写（EST/EDT）；
//! - 偏移域守卫：`±16` 报 out of range；无符号数字（`'2'`）报
//!   invalid input syntax（必须以 +/- 开头）——pinned error 三条实锚；
//! - 无名声（`FOO8BAR`）：PG 按 POSIX 解析出偏移 8h west——首版不受理
//!   该生僻形态（返回错，pinned 1 条挂账）。
//!
//! 返回 Timestamp(Microsecond, "+00:00")（存储恒 UTC 微秒；渲染缩写由
//! 会话时区在渲染端折算——与 S1b 口径一致）。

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

/// PG 数字时区偏移串 → 东经为正的秒数（**POSIX 符号约定**：`+2` = UTC−2）。
///
/// 受理形态（expected/timestamptz.out `WITH tzs` 15 值逐条锚定）：
/// `±H` / `±HH` / `±H:` / `±H:M` / `±HHMM` / `±HH:MM` /
/// `±HH:MM:` / `±HH:MM:S` / `±HH:MM:SS`（秒参与折算）。
/// 无符号数字 = None（PG 报 invalid input syntax）；
/// |偏移| ≥ 16h = None（PG 报 out of range）。
pub fn parse_pg_numeric_zone(s: &str) -> Option<i64> {
    let t = s.trim();
    let b = t.as_bytes();
    if b.is_empty() {
        return None;
    }
    let (west, body) = match b[0] {
        b'+' => (true, &t[1..]),
        b'-' => (false, &t[1..]),
        // 必须带符号（pinned `'2'` → invalid input syntax）
        _ => return None,
    };
    if body.is_empty() {
        return None;
    }
    // 全体只能是数字与冒号
    if !body.bytes().all(|c| c.is_ascii_digit() || c == b':') {
        return None;
    }
    let parts: Vec<&str> = body.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let parse_seg = |p: &str| -> Option<i64> {
        if p.is_empty() {
            Some(0) // 尾悬冒号（`+10:`）合法
        } else if p.len() > 2 {
            None // `+100` 是 HHMM 整体，单段不得超 2 位
        } else {
            p.parse::<i64>().ok()
        }
    };
    // `+100`/`+1000` 形态：无冒号时按 HHMM 连续数字解读（1-4 位）
    if parts.len() == 1 {
        let p = parts[0];
        let (hh, mm) = match p.len() {
            1 | 2 => (p.parse::<i64>().ok()?, 0),
            3 => (p[..1].parse().ok()?, p[1..].parse().ok()?),
            4 => (p[..2].parse().ok()?, p[2..].parse().ok()?),
            _ => return None,
        };
        return Some(offs(west, hh, mm, 0)?);
    }
    let hh = parse_seg(parts[0])?;
    let mm = parse_seg(parts[1])?;
    let ss = match parts.get(2) {
        Some(p) => parse_seg(p)?,
        None => 0,
    };
    Some(offs(west, hh, mm, ss)?)
}

fn offs(west: bool, hh: i64, mm: i64, ss: i64) -> Option<i64> {
    if hh > 15 || mm > 59 || ss > 59 {
        return None; // ±16 → out of range（pinned）
    }
    let east = -(hh * 3600 + mm * 60 + ss); // POSIX 反转：+2 = UTC−2
    Some(if west { east } else { -east })
}

/// tz 参数 → 本地时刻到 UTC 的偏移秒（东经为正 = local − offset = utc）。
/// 命名区（IANA/POSIX/缩写）按该时刻的 DST 规则折算（DST 空洞用转换后
/// 偏移，与 pks-common `local_to_utc` 同源）。
pub fn zone_offset_at(
    zone: &pks_common::entity::extended_types::PgTimeZone,
    local: chrono::NaiveDateTime,
) -> Option<i64> {
    use pks_common::entity::extended_types::PgTzSpec;
    match zone.0 {
        PgTzSpec::Fixed { offset, .. } => Some(offset as i64),
        PgTzSpec::Named(_) => {
            let utc = zone.local_to_utc(local)?;
            Some(local.and_utc().timestamp() - utc.and_utc().timestamp())
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn make_timestamptz_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MakeTimestamptzUdf::new())
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct MakeTimestamptzUdf {
    signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl MakeTimestamptzUdf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl Default for MakeTimestamptzUdf {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for MakeTimestamptzUdf {
    fn name(&self) -> &str {
        "make_timestamptz"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into())))
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        use pks_common::entity::extended_types::{parse_timezone, session_timezone};
        if args.args.len() != 6 && args.args.len() != 7 {
            return Err(DataFusionError::Execution(
                "make_timestamptz requires 6 or 7 arguments".into(),
            ));
        }
        let svs: Vec<ScalarValue> = args
            .args
            .iter()
            .map(super::to_scalar_value)
            .collect::<Result<_>>()?;
        // 标量取数助手：整数参（年/月/日/时/分）——DF 字面量常落 Int64，
        // 列面可能 Int32/Float64；全部宽收，非法类型诚实报错。
        let as_int = |sv: &ScalarValue, idx: usize| -> Result<i64> {
            match sv {
                ScalarValue::Int8(Some(v)) => Ok(*v as i64),
                ScalarValue::Int16(Some(v)) => Ok(*v as i64),
                ScalarValue::Int32(Some(v)) => Ok(*v as i64),
                ScalarValue::Int64(Some(v)) => Ok(*v),
                ScalarValue::UInt32(Some(v)) => Ok(*v as i64),
                ScalarValue::UInt64(Some(v)) => Ok(*v as i64),
                ScalarValue::Float64(Some(v)) => Ok(*v as i64),
                ScalarValue::Null => Err(DataFusionError::Execution(format!(
                    "make_timestamptz argument {} must not be null",
                    idx + 1
                ))),
                other => Err(DataFusionError::Execution(format!(
                    "make_timestamptz argument {} must be an integer, got {:?}",
                    idx + 1,
                    other.data_type()
                ))),
            }
        };
        let mut nums = [0i64; 5];
        for (i, sv) in svs.iter().take(5).enumerate() {
            nums[i] = as_int(sv, i)?;
        }
        // 第六参：秒（可带小数）
        let secs: f64 = match &svs[5] {
            ScalarValue::Float64(Some(v)) => *v,
            ScalarValue::Float32(Some(v)) => *v as f64,
            ScalarValue::Int64(Some(v)) => *v as f64,
            ScalarValue::Int32(Some(v)) => *v as f64,
            other => {
                return Err(DataFusionError::Execution(format!(
                    "make_timestamptz argument 6 must be numeric, got {:?}",
                    other.data_type()
                )))
            }
        };
        let (y, mo, d, h, mi) = (
            nums[0] as i32,
            nums[1] as u32,
            nums[2] as u32,
            nums[3] as u32,
            nums[4] as u32,
        );
        let naive = chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .and_then(|dd| dd.and_hms_micro_opt(h, mi, secs.trunc() as u32, (secs.fract() * 1e6).round() as u32))
            .ok_or_else(|| {
                DataFusionError::Execution(format!(
                    "timestamp out of range: {y}-{mo}-{d} {h}:{mi}:{secs}"
                ))
            })?;
        // 时区参数（7 参）或会话时区（6 参）
        let offset_east: i64 = if let Some(tz_sv) = svs.get(6) {
            let tz_txt = match tz_sv {
                ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
                other => {
                    return Err(DataFusionError::Execution(format!(
                        "make_timestamptz time zone argument must be text, got {:?}",
                        other.data_type()
                    )))
                }
            };
            if let Some(off) = parse_pg_numeric_zone(&tz_txt) {
                off
            } else if let Some(zone) = parse_timezone(&tz_txt) {
                zone_offset_at(&zone, naive).ok_or_else(|| {
                    DataFusionError::Execution("time zone conversion out of range".to_string())
                })?
            } else {
                // 与 PG 错误面区分：数字语法/域错 vs 未知名
                if tz_txt.starts_with(['+', '-'])
                    || tz_txt.bytes().next().is_some_and(|c| c.is_ascii_digit())
                {
                    return Err(DataFusionError::Execution(format!(
                        "numeric time zone \"{}\" out of range or invalid",
                        tz_txt.trim()
                    )));
                }
                return Err(DataFusionError::Execution(format!(
                    "time zone \"{}\" not recognized",
                    tz_txt.trim()
                )));
            }
        } else {
            zone_offset_at(&session_timezone(), naive).ok_or_else(|| {
                DataFusionError::Execution("time zone conversion out of range".to_string())
            })?
        };
        let utc = naive - chrono::Duration::seconds(offset_east);
        let micros = utc
            .and_utc()
            .timestamp_micros();
        Ok(to_out(Some(micros)))
    }
}

#[cfg(feature = "datafusion-integration")]
fn to_out(v: Option<i64>) -> ColumnarValue {
    ColumnarValue::Scalar(ScalarValue::TimestampMicrosecond(
        v,
        Some("+00:00".into()),
    ))
}

#[cfg(test)]
mod tests {
    use super::parse_pg_numeric_zone;

    #[test]
    fn numeric_zone_with_tzs_table() {
        // expected/timestamptz.out WITH tzs 15 值逐条（POSIX 反转：+10 = UTC−10）
        assert_eq!(parse_pg_numeric_zone("+1"), Some(-3600));
        assert_eq!(parse_pg_numeric_zone("+1:"), Some(-3600));
        assert_eq!(parse_pg_numeric_zone("+1:0"), Some(-3600));
        assert_eq!(parse_pg_numeric_zone("+100"), Some(-3600));
        assert_eq!(parse_pg_numeric_zone("+1:00"), Some(-3600));
        assert_eq!(parse_pg_numeric_zone("+01:00"), Some(-3600));
        assert_eq!(parse_pg_numeric_zone("+10"), Some(-10 * 3600));
        assert_eq!(parse_pg_numeric_zone("+1000"), Some(-10 * 3600));
        assert_eq!(parse_pg_numeric_zone("+10:"), Some(-10 * 3600));
        assert_eq!(parse_pg_numeric_zone("+10:0"), Some(-10 * 3600));
        assert_eq!(parse_pg_numeric_zone("+10:00"), Some(-10 * 3600));
        assert_eq!(parse_pg_numeric_zone("+10:00:"), Some(-10 * 3600));
        assert_eq!(parse_pg_numeric_zone("+10:00:1"), Some(-(10 * 3600 + 1)));
        assert_eq!(parse_pg_numeric_zone("+10:00:01"), Some(-(10 * 3600 + 1)));
        assert_eq!(parse_pg_numeric_zone("+10:00:10"), Some(-(10 * 3600 + 10)));
        // PG 域守卫（pinned error 三条）
        assert_eq!(parse_pg_numeric_zone("2"), None); // 必须带符号
        assert_eq!(parse_pg_numeric_zone("+16"), None); // out of range
        assert_eq!(parse_pg_numeric_zone("-16"), None);
        // 基本符号
        assert_eq!(parse_pg_numeric_zone("+2"), Some(-2 * 3600));
        assert_eq!(parse_pg_numeric_zone("-2"), Some(2 * 3600));
    }
}
