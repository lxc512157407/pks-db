//! MySQL 日期家族 UDF 主体（自 date_functions.rs 1:1 下沉）。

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

use super::{to_scalar_value, to_columnar_value, exec_error, is_leap_year, MONTH_DAYS, month_last_day, days_since_epoch, target_days_to_ymd};

#[cfg(feature = "datafusion-integration")]
pub(crate) mod mysql_date_family {
    use super::{days_since_epoch, is_leap_year, month_last_day, target_days_to_ymd};
    use datafusion::arrow::array::{Int64Array, StringArray};
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs};
    use std::sync::Arc;

    /// 参数物化成行矩阵（标量广播到全行长）。
    pub(crate) fn materialize_rows(
        args: &ScalarFunctionArgs,
    ) -> Result<Vec<Vec<ScalarValue>>> {
        let len = {
                // 行数口径（if.rs 2026-10-07 先例，locate.rs insert.slt panic 同族
                // 批量加固 2026-10-10）：数组侧真实最大长度；有数组参数但全为
                // 空数组 → 0 行；全标量 → 广播 1 行。取 max 会把「标量×空数组」
                // 混参撑成 1 行 → 数组侧 rows 越界 panic。
                let array_max = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        ColumnarValue::Array(arr) => Some(arr.len()),
                        ColumnarValue::Scalar(_) => None,
                    })
                    .max()
                    .unwrap_or(0);
                if array_max == 0 {
                    if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                        0
                    } else {
                        1
                    }
                } else {
                    array_max
                }
            };
        args.args
            .iter()
            .map(|a| match a {
                ColumnarValue::Scalar(s) => {
                    Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>())
                }
                ColumnarValue::Array(arr) => (0..arr.len())
                    .map(|i| ScalarValue::try_from_array(arr, i))
                    .collect::<Result<Vec<_>, _>>(),
            })
            .collect()
    }

    pub(crate) fn sv_to_string(sv: &ScalarValue) -> Option<String> {
        match sv {
            ScalarValue::Utf8(v) | ScalarValue::LargeUtf8(v) => v.clone(),
            _ => None,
        }
    }

    pub(crate) fn sv_to_i64(sv: &ScalarValue) -> Option<i64> {
        match sv {
            ScalarValue::Int64(v) => *v,
            ScalarValue::Int32(v) => v.map(i64::from),
            ScalarValue::Int16(v) => v.map(i64::from),
            ScalarValue::Int8(v) => v.map(i64::from),
            ScalarValue::UInt64(v) => v.map(|x| x as i64),
            ScalarValue::UInt32(v) => v.map(i64::from),
            ScalarValue::Utf8(v) => v.as_ref().and_then(|s| s.parse().ok()),
            ScalarValue::LargeUtf8(v) => v.as_ref().and_then(|s| s.parse().ok()),
            _ => None,
        }
    }

    /// 解析日期部分 "YYYY-MM-DD" → 天序号（1970-01-01 起）。
    /// 无效日期（如 11-31）/ 超范围年（<1600 或 >9999）→ None。
    fn parse_date_days(d: &str) -> Option<i64> {
        let mut it = d.split('-');
        let y: i32 = it.next()?.parse().ok()?;
        let m: u32 = it.next()?.parse().ok()?;
        let dd: u32 = it.next()?.parse().ok()?;
        if it.next().is_some() {
            return None;
        }
        if !(1600..=9999).contains(&y) {
            return None;
        }
        if m == 0 || m > 12 || dd == 0 || dd > month_last_day(y, m) {
            return None;
        }
        Some(days_since_epoch(y, m, dd) as i64)
    }

    /// 解析 "HH:MM:SS[.ffffff]" → 微秒；分/秒必须 <60，时可 ≥24（时间差形态）。
    fn parse_hms_micros(t: &str) -> Option<i64> {
        let (hms, frac_micros) = match t.find('.') {
            Some(pos) => {
                let frac = &t[pos + 1..];
                if frac.is_empty()
                    || frac.len() > 6
                    || !frac.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let mut f = frac.to_string();
                while f.len() < 6 {
                    f.push('0');
                }
                (&t[..pos], f.parse::<i64>().ok()?)
            }
            None => (t, 0),
        };
        let mut it = hms.split(':');
        let h: i64 = it.next()?.parse().ok()?;
        let m: i64 = it.next()?.parse().ok()?;
        let s: i64 = it.next()?.parse().ok()?;
        if it.next().is_some() {
            return None;
        }
        if h < 0 || !(0..60).contains(&m) || !(0..60).contains(&s) {
            return None;
        }
        Some(((h * 60 + m) * 60 + s) * 1_000_000 + frac_micros)
    }

    /// 解析 MySQL 日期时间串 → (天序号, 日内微秒, 是否含日期部分)。
    /// 支持三形态："YYYY-MM-DD[ HH:MM:SS[.f]]"、"HH:MM:SS[.f]"、"YYYY-MM-DD"。
    pub(crate) fn parse_dt(s: &str) -> Option<(i64, i64, bool)> {
        let s = s.trim();
        if let Some(pos) = s.find(' ') {
            let days = parse_date_days(&s[..pos])?;
            let micros = parse_hms_micros(&s[pos + 1..])?;
            Some((days, micros, true))
        } else if s.contains(':') {
            Some((0, parse_hms_micros(s)?, false))
        } else {
            Some((parse_date_days(s)?, 0, true))
        }
    }

    /// 解析时间跨度 "[D ]HH:MM:SS[.ffffff]"（addtime/subtime 第二参数）→ 总微秒。
    fn parse_time_span(s: &str) -> Option<i64> {
        let s = s.trim();
        match s.find(' ') {
            Some(pos) => {
                let d: i64 = s[..pos].parse().ok()?;
                Some(d * 86_400_000_000 + parse_hms_micros(&s[pos + 1..])?)
            }
            None => parse_hms_micros(s),
        }
    }

    /// 微秒时间差 → "[-]HH:MM:SS.ffffff"（小时可超 24，不封顶）。
    fn format_time_span_micros(micros: i64) -> String {
        let neg = micros < 0;
        let m = micros.unsigned_abs();
        let total_secs = m / 1_000_000;
        let frac = m % 1_000_000;
        let h = total_secs / 3600;
        let mi = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        format!(
            "{}{:02}:{:02}:{:02}.{:06}",
            if neg { "-" } else { "" },
            h,
            mi,
            s,
            frac
        )
    }

    /// (天, 日内微秒) → "YYYY-MM-DD HH:MM:SS.ffffff"。
    fn format_datetime(days: i64, micros: i64) -> Option<String> {
        let (y, mo, d) = target_days_to_ymd(days as i32).ok()?;
        let total_secs = micros / 1_000_000;
        let frac = micros % 1_000_000;
        let h = total_secs / 3600;
        let mi = (total_secs % 3600) / 60;
        let s = total_secs % 60;
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
            y, mo, d, h, mi, s, frac
        ))
    }

    /// MySQL `time(x)`（BATCH-21）：取时间部分。
    /// - datetime 形态 `'1997-12-31 23:59:59.000001'` → `'23:59:59.000001'`；
    ///   小时 >23 → NULL（MySQL warning 语义，`25:59:59` 非法）
    /// - 纯时间字面量（可负、±838h 宽时分秒）→ 校验分/秒 <60、|h| ≤838 后原样
    /// - date-only → `'00:00:00'`
    /// - NULL/无效 → NULL
    pub(crate) fn time_of(x: Option<&str>) -> Option<String> {
        let s = x?.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(pos) = s.find(' ') {
            let t = &s[pos + 1..];
            let micros = parse_hms_micros(t)?;
            if micros / 3_600_000_000 > 23 {
                return None;
            }
            Some(t.to_string())
        } else if s.contains(':') {
            // 纯时间字面量：可负号前缀（parse_hms_micros 不认负，另走宽校验）
            let (body, neg) = match s.strip_prefix('-') {
                Some(rest) => (rest, true),
                None => (s, false),
            };
            let micros = parse_hms_micros(body)?;
            if micros / 3_600_000_000 > 838 {
                return None;
            }
            let _ = neg;
            Some(s.to_string())
        } else {
            parse_date_days(s)?;
            Some("00:00:00".to_string())
        }
    }

    /// MySQL `date(x)`（BATCH-21）：取日期部分。time-only → NULL；
    /// 非法日期（月份 13 等）→ NULL。
    pub(crate) fn date_of(x: Option<&str>) -> Option<String> {
        let s = x?.trim();
        let (days, _, has_date) = parse_dt(s)?;
        if !has_date {
            return None;
        }
        let (y, m, d) = target_days_to_ymd(days as i32).ok()?;
        Some(format!("{y:04}-{m:02}-{d:02}"))
    }

    /// MySQL `timestamp(d[, t])`（BATCH-21）：date(+time) 拼合 → datetime 文本。
    /// - 双参：日期与时间分别校验（`'2001-13-01'`/`'25:01:01'` → NULL）
    /// - 单参 datetime → 校验后归一化；date-only → 补 `' 00:00:00'`
    pub(crate) fn timestamp_of(d: Option<&str>, t: Option<&str>) -> Option<String> {
        match t {
            Some(ts) => {
                let days = parse_date_days(d?.trim())?;
                let (y, m, day) = target_days_to_ymd(days as i32).ok()?;
                let tstr = ts.trim();
                let micros = parse_hms_micros(tstr)?;
                if micros / 3_600_000_000 > 23 {
                    return None;
                }
                Some(format!("{y:04}-{m:02}-{day:02} {tstr}"))
            }
            None => {
                let s = d?.trim();
                let (days, micros, has_date) = parse_dt(s)?;
                if !has_date {
                    return None;
                }
                let (y, m, day) = target_days_to_ymd(days as i32).ok()?;
                if let Some(pos) = s.find(' ') {
                    if micros / 3_600_000_000 > 23 {
                        return None;
                    }
                    Some(format!("{y:04}-{m:02}-{day:02} {}", &s[pos + 1..]))
                } else {
                    Some(format!("{y:04}-{m:02}-{day:02} 00:00:00"))
                }
            }
        }
    }

    /// datediff(a, b)：a - b 的天数差（只看日期部分）。NULL/无效/纯时间 → NULL。
    pub(crate) fn datediff_of(a: Option<&str>, b: Option<&str>) -> Option<i64> {
        let (da, _, ha) = parse_dt(a?)?;
        let (db, _, hb) = parse_dt(b?)?;
        if !ha || !hb {
            return None;
        }
        Some(da - db)
    }

    /// timediff(a, b)：时间差（微秒精度）。双 datetime / 双 time 合法，混合 → NULL。
    pub(crate) fn timediff_of(a: Option<&str>, b: Option<&str>) -> Option<String> {
        let (da, ma, ha) = parse_dt(a?)?;
        let (db, mb, hb) = parse_dt(b?)?;
        if ha != hb {
            return None;
        }
        Some(format_time_span_micros(
            (da - db) * 86_400_000_000 + (ma - mb),
        ))
    }

    /// makedate(year, dayofyear)：两位年按 MySQL 规则折算（<70 → 20xx，70-99 → 19xx）。
    /// doy 超出当年天数 → NULL（如平年 366）。
    /// from_days(n)（BATCH-43）：MySQL 天数序（0000-01-01 起算）→ 日期文本。
    /// 目标内部纪元是 1970-01-01 起算——偏移 719528 天（1970-01-01 的
    /// MySQL 序号）。越界（早于 1600 支持下限/超 9999）→ NULL。
    pub(crate) fn from_days_of(n: Option<i64>) -> Option<String> {
        let n = n?;
        let epoch_days = n.checked_sub(719_528)?;
        // i64→i32 域守卫（BATCH-49 评审）：极端 n 的 `as i32` 静默截断会产出
        // 错日期而非 NULL——与"越界→NULL"声明一致，先显式拒域外值
        let ed = i32::try_from(epoch_days).ok()?;
        let (y, m, d) = target_days_to_ymd(ed).ok()?;
        Some(format!("{y:04}-{m:02}-{d:02}"))
    }

    pub(crate) fn makedate_of(year: Option<i64>, doy: Option<i64>) -> Option<String> {
        let mut y = year?;
        if y < 0 || y > 9999 {
            return None;
        }
        if y < 100 {
            y += if y < 70 { 2000 } else { 1900 };
        }
        let doy = doy?;
        if doy < 1 || !(1600..=9999).contains(&y) {
            return None;
        }
        let days_in_year: i64 = if is_leap_year(y as i32) { 366 } else { 365 };
        if doy > days_in_year {
            return None;
        }
        let jan1 = days_since_epoch(y as i32, 1, 1) as i64;
        let (yy, mm, dd) = target_days_to_ymd((jan1 + doy - 1) as i32).ok()?;
        Some(format!("{:04}-{:02}-{:02}", yy, mm, dd))
    }

    /// maketime(h, m, s)：超 MySQL TIME 上限（838:59:59）或分/秒越界 → NULL。
    pub(crate) fn maketime_of(
        h: Option<i64>,
        m: Option<i64>,
        s: Option<i64>,
    ) -> Option<String> {
        let (h, m, s) = (h?, m?, s?);
        if !(0..60).contains(&m) || !(0..60).contains(&s) || h > 838 {
            return None;
        }
        let neg = h < 0;
        let h = h.abs();
        Some(format!(
            "{}{:02}:{:02}:{:02}",
            if neg { "-" } else { "" },
            h,
            m,
            s
        ))
    }

    /// addtime/subtime 核心：datetime ± 跨度 → datetime；time ± 跨度 → 时间差形态。
    pub(crate) fn addsubtime_of(
        a: Option<&str>,
        b: Option<&str>,
        sign: i64,
    ) -> Option<String> {
        let (da, ma, ha) = parse_dt(a?)?;
        let delta = sign * parse_time_span(b?)?;
        if ha {
            let total = da * 86_400_000_000 + ma + delta;
            let days = total.div_euclid(86_400_000_000);
            let micros = total.rem_euclid(86_400_000_000);
            format_datetime(days, micros)
        } else {
            Some(format_time_span_micros(ma + delta))
        }
    }

    // ── plan62 F-02② 日期函数批量收编（登记册 A 类 MySQL 日期族 ~100 条）──
    // 值语义全部按 MySQL 手册手工锚定；NULL 传播三值逻辑。

    /// dayname(d)：星期名（'Monday'…'Sunday'）。锚：'2026-10-10' 是 Saturday。
    pub(crate) fn dayname_of(d: Option<&str>) -> Option<String> {
        const NAMES: [&str; 7] = [
            "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday",
        ];
        let (days, _, has_date) = parse_dt(d?)?;
        if !has_date {
            return None;
        }
        // 1970-01-01 是 Thursday（MySQL DAYNAME 口径；Zeller/历法常量锚）
        let idx = days.rem_euclid(7);
        // days=0 → Thursday：Thursday 在 NAMES 数组（Mon 起）下标 3
        let offset = (idx + 3).rem_euclid(7) as usize;
        NAMES.get(offset).map(|s| s.to_string())
    }

    /// dayofweek(d)：周日=1 … 周六=7（MySQL/ODBC 口径，与 ISO 相反）。
    /// 锚：'2026-10-10' Saturday → 7。
    pub(crate) fn dayofweek_of(d: Option<&str>) -> Option<i64> {
        let (days, _, has_date) = parse_dt(d?)?;
        if !has_date {
            return None;
        }
        // days=0（1970-01-01 Thursday）→ ODBC dow=5；rem_euclid(7)+5 后
        // 落 5..=11，>7 折回 1..=4（负天数由 rem_euclid 防住）
        let shifted = days.rem_euclid(7) + 5;
        Some(if shifted > 7 { shifted - 7 } else { shifted })
    }

    /// dayofyear(d)：年内序数（1 起）。锚：'2026-01-01' → 1。
    pub(crate) fn dayofyear_of(d: Option<&str>) -> Option<i64> {
        let s = d?;
        let mut it = s.trim().split('-');
        let y: i32 = it.next()?.parse().ok()?;
        let m: u32 = it.next()?.parse().ok()?;
        let dd: u32 = it.next()?.parse().ok()?;
        if !(1600..=9999).contains(&y) || m == 0 || m > 12 || dd == 0 {
            return None;
        }
        let mut doy: i64 = dd as i64;
        for mm in 1..m {
            doy += month_last_day(y, mm) as i64;
        }
        Some(doy)
    }

    /// weekday(d)：周一=0 … 周日=6（MySQL 口径）。锚：'2026-10-10' Saturday → 5。
    pub(crate) fn weekday_of(d: Option<&str>) -> Option<i64> {
        let (days, _, has_date) = parse_dt(d?)?;
        if !has_date {
            return None;
        }
        // days=0 Thursday → weekday=3；Mon 起 0-6
        Some((days + 3).rem_euclid(7))
    }

    /// monthname(d)：'January'…'December'。
    pub(crate) fn monthname_of(d: Option<&str>) -> Option<String> {
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June", "July", "August",
            "September", "October", "November", "December",
        ];
        let s = d?;
        let m: usize = s.trim().split('-').nth(1)?.parse().ok()?;
        MONTHS.get(m.checked_sub(1)?).map(|s| s.to_string())
    }

    /// quarter(d)：1-4。锚：10 月 → 4。
    /// month(d)：月份 1-12。锚：'2026-05-06' → 5（BATCH-140 对拍缺口 #1，
    /// 与 quarter 同族同形态；EXTRACT(MONTH) 的语义实现已在 plan62 时间差
    /// 分派里，此处补单函数注册面）。
    pub(crate) fn month_of(d: Option<&str>) -> Option<i64> {
        let s = d?;
        let m: i64 = s.trim().split('-').nth(1)?.parse().ok()?;
        if !(1..=12).contains(&m) {
            return None;
        }
        Some(m)
    }

    pub(crate) fn quarter_of(d: Option<&str>) -> Option<i64> {
        let s = d?;
        let m: i64 = s.trim().split('-').nth(1)?.parse().ok()?;
        if !(1..=12).contains(&m) {
            return None;
        }
        Some((m - 1) / 3 + 1)
    }

    /// last_day(d)：当月最后一天日期文本。锚：'2026-02' → '2026-02-28'。
    pub(crate) fn last_day_of(d: Option<&str>) -> Option<String> {
        let s = d?;
        let mut it = s.trim().split('-');
        let y: i32 = it.next()?.parse().ok()?;
        let m: u32 = it.next()?.parse().ok()?;
        if !(1600..=9999).contains(&y) || m == 0 || m > 12 {
            return None;
        }
        Some(format!("{y:04}-{m:02}-{:02}", month_last_day(y, m)))
    }

    /// time_to_sec(t)：日内秒数（0-86399）。锚：'01:02:03' → 3723。
    pub(crate) fn time_to_sec_of(t: Option<&str>) -> Option<i64> {
        let micros = parse_hms_micros(t?)?;
        // parse_hms_micros 允许 h≥24（时间差形态）；TIME_TO_SEC MySQL 口径
        // 对 '01:02:03' → 3723；超 24h 的 time 值按实际秒数给（MySQL 同）
        Some(micros / 1_000_000)
    }

    /// sec_to_time 已在 fn_tail（ok 块语境）。period_add(p, n)：YYMM + n 月。
    pub(crate) fn period_add_of(p: Option<i64>, n: Option<i64>) -> Option<i64> {
        let p = p?;
        let n = n?;
        if !(1..=99_9912).contains(&p) {
            return None;
        }
        let yy = p / 100;
        let mm = p % 100;
        if mm == 0 || mm > 12 {
            return None;
        }
        let total = yy * 12 + (mm - 1) + n;
        let ny = total.div_euclid(12);
        let nm = total.rem_euclid(12) + 1;
        Some(ny * 100 + nm)
    }
}

/// 日期族 UDF 出参类型。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DateFamilyRet {
    Int64,
    Utf8,
}

/// 日期族统一 UDF 主体（variadic_any 签名；函数名分发到 mysql_date_family 的实现）。
#[cfg(feature = "datafusion-integration")]
pub(crate) struct MysqlDateFamilyUdf {
    pub(crate) name: &'static str,
    pub(crate) ret: DateFamilyRet,
    pub(crate) signature: Signature,
}

#[cfg(feature = "datafusion-integration")]
impl MysqlDateFamilyUdf {
    pub(crate) fn new(name: &'static str, ret: DateFamilyRet) -> Self {
        MysqlDateFamilyUdf {
            name,
            ret,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }

    pub(crate) fn expected_arity(&self) -> &'static [usize] {
        match self.name {
            "maketime" => &[3],
            "timestamp" => &[1, 2],
            "time" | "date" => &[1],
            // BATCH-43：三新员（sysdate/curdate 无参；from_days 单参）
            "sysdate" | "curdate" => &[0],
            "from_days" => &[1],
            "datediff" | "timediff" | "makedate" | "addtime" | "subtime" => &[2],
            // plan62 F-02② 日期族新员（单参日期标量）
            "dayname" | "dayofweek" | "dayofyear" | "weekday" | "monthname" | "quarter"
            | "last_day" | "time_to_sec" | "month" => &[1],
            "period_add" => &[2],
            _ => &[2],
        }
    }
}
