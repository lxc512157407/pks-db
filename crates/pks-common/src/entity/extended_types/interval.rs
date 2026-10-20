//! PG interval 文本解析与规范化（plan65 S4）。
//!
//! 单一真相源：INSERT 写路径校验（pks-executor `insert_main`）与
//! DataFusion 读路径（`pks-datafusion` `rows_batch`）共用同一解析器，
//! 避免写侧收、读侧不认的语法漂移（S4 前读侧独立短语法把 `@ 1 minute`/
//! `5 mons 12:00:00` 整列解析成 NULL 的根因之一）。
//!
//! 语义锚：`corpus/pg-regress-slt/interval.slt` pinned 形态——
//! `@` 量化前缀、`ago` 后缀、`Y-M` 年月、`D HH:MM:SS[.f]`、`N unit` 序列，
//! 以及单位域 millennium/century/decade/year/month/week/day/hour/min/sec/
//! millisecond/microsecond（含常用缩写）。
//!
//! 存储口径：`months/days/nanos` 三元组与 Arrow `IntervalMonthDayNano`
//! 同构；`canonicalize_pg_interval_text` 产出可回读的 verbose 文本
//! （`N years N mons N days N hours N mins N.NNN secs`），供 JSON 文本
//! 承载通道（plan54 D11①）落库。

/// Arrow `IntervalMonthDayNano` 同构三元组。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PgInterval {
    pub months: i32,
    pub days: i32,
    pub nanos: i64,
}

const NS_PER_MICRO: i128 = 1_000;
const NS_PER_MILLI: i128 = 1_000_000;
const NS_PER_SEC: i128 = 1_000_000_000;
const NS_PER_MIN: i128 = 60 * NS_PER_SEC;
const NS_PER_HOUR: i128 = 60 * NS_PER_MIN;
const NS_PER_DAY: i128 = 24 * NS_PER_HOUR;

/// 单位族：月域按 30 天/月折算小数，日域按 86400s 折算，时间域直折 nanos。
#[derive(Debug, Clone, Copy)]
enum Unit {
    Months,
    Years,
    Decades,
    Centuries,
    Millenniums,
    Weeks,
    Days,
    Hours,
    Minutes,
    Seconds,
    Millis,
    Micros,
}

/// PG 单位词 → 单位族。大小写不敏感，容忍复数与末尾逗号。
fn parse_unit(word: &str) -> Option<Unit> {
    let w = word.trim_end_matches(',');
    let low = w.to_ascii_lowercase();
    Some(match low.as_str() {
        "millennium" | "millenniums" | "millennia" | "mil" | "mils" => Unit::Millenniums,
        "century" | "centuries" | "cent" | "cents" => Unit::Centuries,
        "decade" | "decades" | "dec" | "decs" => Unit::Decades,
        "year" | "years" | "yr" | "yrs" | "y" => Unit::Years,
        "month" | "months" | "mon" | "mons" => Unit::Months,
        "week" | "weeks" | "w" => Unit::Weeks,
        "day" | "days" | "d" => Unit::Days,
        "hour" | "hours" | "hr" | "hrs" | "h" => Unit::Hours,
        "minute" | "minutes" | "min" | "mins" | "m" => Unit::Minutes,
        "second" | "seconds" | "sec" | "secs" | "s" => Unit::Seconds,
        "millisecond" | "milliseconds" | "msec" | "msecs" | "ms" => Unit::Millis,
        "microsecond" | "microseconds" | "usec" | "usecs" | "us" => Unit::Micros,
        _ => return None,
    })
}

/// 小数累加器：月域小数按 PG 口径 1 month = 30 days 折算。
fn add_months(total: f64, months: &mut i128, days: &mut i128, nanos: &mut i128) {
    let whole = total.trunc();
    // f64→i128 在 Rust 中饱和（1e300 也不会 UB），越界由出口 try_from 拒绝
    *months += whole as i128;
    add_days((total - whole) * 30.0, days, nanos);
}

fn add_days(total: f64, days: &mut i128, nanos: &mut i128) {
    let whole = total.trunc();
    *days += whole as i128;
    *nanos += ((total - whole) * NS_PER_DAY as f64).round() as i128;
}

fn add_nanos(total: f64, nanos: &mut i128) {
    *nanos += total.round() as i128;
}

/// 量化段 `N unit` 累加。
fn apply_quantity(q: f64, unit: Unit, months: &mut i128, days: &mut i128, nanos: &mut i128) {
    match unit {
        Unit::Months => add_months(q, months, days, nanos),
        Unit::Years => add_months(q * 12.0, months, days, nanos),
        Unit::Decades => add_months(q * 120.0, months, days, nanos),
        Unit::Centuries => add_months(q * 1200.0, months, days, nanos),
        Unit::Millenniums => add_months(q * 12_000.0, months, days, nanos),
        Unit::Weeks => add_days(q * 7.0, days, nanos),
        Unit::Days => add_days(q, days, nanos),
        Unit::Hours => add_nanos(q * NS_PER_HOUR as f64, nanos),
        Unit::Minutes => add_nanos(q * NS_PER_MIN as f64, nanos),
        Unit::Seconds => add_nanos(q * NS_PER_SEC as f64, nanos),
        Unit::Millis => add_nanos(q * NS_PER_MILLI as f64, nanos),
        Unit::Micros => add_nanos(q * NS_PER_MICRO as f64, nanos),
    }
}

/// `Y-M` 年月形态（PG 传统年份-月份字段）。
fn parse_year_month(tok: &str) -> Option<i128> {
    let (sign, body) = match tok.strip_prefix('-') {
        Some(b) => (-1i128, b),
        None => (1i128, tok.strip_prefix('+').unwrap_or(tok)),
    };
    let (y, m) = body.split_once('-')?;
    if y.is_empty() || m.is_empty() {
        return None;
    }
    if !y.bytes().all(|b| b.is_ascii_digit()) || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let years: i128 = y.parse().ok()?;
    let months: i128 = m.parse().ok()?;
    Some(sign * (years * 12 + months))
}

/// `HH:MM[:SS[.f]]`（可带符号）→ nanoseconds。
fn parse_time_token(tok: &str) -> Option<i128> {
    let (sign, body) = match tok.strip_prefix('-') {
        Some(b) => (-1f64, b),
        None => (1f64, tok.strip_prefix('+').unwrap_or(tok)),
    };
    let parts: Vec<&str> = body.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let h: f64 = parts[0].trim().parse().ok()?;
    let m: f64 = parts[1].trim().parse().ok()?;
    let s: f64 = match parts.get(2) {
        Some(p) => p.trim().parse().ok()?,
        None => 0.0,
    };
    let secs = h * 3600.0 + m * 60.0 + s;
    Some((sign * secs * NS_PER_SEC as f64).round() as i128)
}

/// PG interval 文本 → 三元组。非法文本返回 `None`（调用方决定报错口径）。
///
/// 受理形态：`[@] N unit ... [ago]`、`Y-M`、`[D] HH:MM[:SS[.f]]`；
/// 裸数字在跟时间字段时按 days 解读（`-1 +02:03`），单独出现按 seconds
/// （PG 缺省字段）。`0` 与 NULL 区分由调用方处理（本函数对空串返回 None）。
pub fn parse_pg_interval_text(s: &str) -> Option<PgInterval> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    // `@` 量化前缀（PG 传统语法）
    let body = t.strip_prefix('@').map(str::trim_start).unwrap_or(t);
    // `ago` 后缀 → 全段取负
    let (body, ago) = match body.split_whitespace().last() {
        Some(last) if last.eq_ignore_ascii_case("ago") => {
            let cut = body.len() - last.len();
            if !body.is_char_boundary(cut) {
                return None;
            }
            (body[..cut].trim_end(), true)
        }
        _ => (body, false),
    };
    if body.is_empty() {
        return None;
    }
    let toks: Vec<&str> = body.split_whitespace().collect();
    let mut months: i128 = 0;
    let mut days: i128 = 0;
    let mut nanos: i128 = 0;
    let mut i = 0usize;
    while i < toks.len() {
        let tok = toks[i];
        if tok.contains(':') {
            nanos += parse_time_token(tok)?;
            i += 1;
            continue;
        }
        if let Some(ym) = parse_year_month(tok) {
            months += ym;
            i += 1;
            continue;
        }
        let Ok(q) = tok.parse::<f64>() else {
            return None;
        };
        // `N unit`
        if let Some(unit) = toks.get(i + 1).and_then(|w| parse_unit(w)) {
            apply_quantity(q, unit, &mut months, &mut days, &mut nanos);
            i += 2;
            continue;
        }
        // 裸数字：后接时间字段 = days（`-1 +02:03`）；单独出现 = seconds
        let next_is_time = toks
            .get(i + 1)
            .is_some_and(|w| w.contains(':') && parse_time_token(w).is_some());
        if next_is_time {
            add_days(q, &mut days, &mut nanos);
        } else {
            add_nanos(q * NS_PER_SEC as f64, &mut nanos);
        }
        i += 1;
    }
    if ago {
        months = -months;
        days = -days;
        nanos = -nanos;
    }
    Some(PgInterval {
        months: i32::try_from(months).ok()?,
        days: i32::try_from(days).ok()?,
        nanos: i64::try_from(nanos).ok()?,
    })
}

/// 三元组 → verbose 文本（可被 `parse_pg_interval_text` 回读）。
///
/// 时间档位保持原值不按天溢出（PG 输出语义：`999 hours` 印 `999:00:00`，
/// 只有输入侧的周/小数日折算才落 days）。
pub fn format_interval_verbose(v: PgInterval) -> String {
    let m = v.months as i64;
    let years = m / 12;
    let mons = m % 12;
    let mut parts: Vec<String> = Vec::new();
    if years != 0 {
        parts.push(format!(
            "{years} year{}",
            if years == 1 || years == -1 { "" } else { "s" }
        ));
    }
    if mons != 0 {
        parts.push(format!("{mons} mons"));
    }
    if v.days != 0 {
        parts.push(format!(
            "{} day{}",
            v.days,
            if v.days == 1 || v.days == -1 { "" } else { "s" }
        ));
    }
    // 时间档位逐段带号（与 PG 混合符号口径一致）
    let n = v.nanos as i128;
    if n != 0 {
        let neg = n < 0;
        let abs = n.unsigned_abs();
        let hours = (abs / NS_PER_HOUR as u128) as i64;
        let rem = abs % NS_PER_HOUR as u128;
        let mins = (rem / NS_PER_MIN as u128) as i64;
        let rem2 = rem % NS_PER_MIN as u128;
        let secs = (rem2 / NS_PER_SEC as u128) as i64;
        let sub = rem2 % NS_PER_SEC as u128;
        let sign = if neg { "-" } else { "" };
        if hours != 0 {
            parts.push(format!("{sign}{hours} hours"));
        }
        if mins != 0 {
            parts.push(format!("{sign}{mins} mins"));
        }
        if secs != 0 || sub != 0 {
            if sub == 0 {
                parts.push(format!("{sign}{secs} secs"));
            } else {
                let frac = format!("{sub:09}");
                parts.push(format!("{sign}{secs}.{} secs", frac.trim_end_matches('0')));
            }
        }
    }
    if parts.is_empty() {
        return "0 secs".to_string();
    }
    parts.join(" ")
}

/// 合法文本 → verbose 规范形；非法返回 None。
pub fn canonicalize_pg_interval_text(s: &str) -> Option<String> {
    parse_pg_interval_text(s).map(format_interval_verbose)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PgInterval {
        parse_pg_interval_text(s).unwrap_or_else(|| panic!("parse failed: {s:?}"))
    }

    #[test]
    fn at_prefix_and_ago() {
        assert_eq!(p("@ 1 minute").nanos, 60 * NS_PER_SEC as i64);
        assert_eq!(p("@ 5 hour").nanos, 5 * NS_PER_HOUR as i64);
        assert_eq!(p("@ 10 day").days, 10);
        assert_eq!(p("@ 34 year").months, 34 * 12);
        assert_eq!(p("@ 3 months").months, 3);
        assert_eq!(p("@ 14 seconds ago").nanos, -14 * NS_PER_SEC as i64);
    }

    #[test]
    fn plain_quantified_forms() {
        let v = p("1 day 2 hours 3 minutes 4 seconds");
        assert_eq!((v.days, v.nanos), (1, 2 * NS_PER_HOUR as i64 + 3 * NS_PER_MIN as i64 + 4 * NS_PER_SEC as i64));
        assert_eq!(p("6 years").months, 72);
        assert_eq!(p("5 months").months, 5);
        let v = p("5 months 12 hours");
        assert_eq!((v.months, v.nanos), (5, 12 * NS_PER_HOUR as i64));
    }

    #[test]
    fn dirty_forms_rejected() {
        assert!(parse_pg_interval_text("badly formatted interval").is_none());
        assert!(parse_pg_interval_text("@ 30 eons ago").is_none());
        assert!(parse_pg_interval_text("").is_none());
    }

    #[test]
    fn year_month_and_time_forms() {
        assert_eq!(p("1-2").months, 14);
        assert_eq!(p("1 2:03").days, 1);
        assert_eq!(p("1 2:03").nanos, (2 * 3600 + 3 * 60) * NS_PER_SEC as i64);
        assert_eq!(p("-1 +02:03").days, -1);
        assert_eq!(p("-1 +02:03").nanos, (2 * 3600 + 3 * 60) * NS_PER_SEC as i64);
        assert_eq!(p("76:54:32.189").nanos, (76 * 3600 + 54 * 60) * NS_PER_SEC as i64 + 32_189_000_000);
    }

    #[test]
    fn fractional_units() {
        // 1.5 weeks = 10 days 12:00:00（PG 输入折算）
        let v = p("1.5 weeks");
        assert_eq!(v.days, 10);
        assert_eq!(v.nanos, 12 * NS_PER_HOUR as i64);
        // 1.5 months = 1 mon 15 days
        let v = p("1.5 months");
        assert_eq!((v.months, v.days), (1, 15));
        // 3 days 5 milliseconds
        let v = p("3 days 5 milliseconds");
        assert_eq!(v.days, 3);
        assert_eq!(v.nanos, 5_000_000);
    }

    #[test]
    fn pg_unit_domain_expansion() {
        // 4 millenniums 5 centuries 4 decades 1 year 4 months 4 days 17 min 31 s
        let v = p("4 millenniums 5 centuries 4 decades 1 year 4 months 4 days 17 minutes 31 seconds");
        assert_eq!(v.months, 4 * 12_000 + 5 * 1200 + 4 * 120 + 12 + 4);
        assert_eq!(v.days, 4);
        assert_eq!(v.nanos, (17 * 60 + 31) * NS_PER_SEC as i64);
    }

    #[test]
    fn int32_domain_overflow_rejected() {
        assert!(parse_pg_interval_text("2147483648 days").is_none());
        assert!(parse_pg_interval_text("-2147483649 days").is_none());
        assert!(parse_pg_interval_text("2147483647 years").is_none());
        assert!(parse_pg_interval_text("-2147483648 years").is_none());
        // 边界值本身合法
        assert_eq!(p("2147483647 days").days, i32::MAX);
        assert_eq!(p("-2147483648 days").days, i32::MIN);
        assert_eq!(p("2147483647 months").months, i32::MAX);
        assert_eq!(p("-2147483648 months").months, i32::MIN);
    }

    #[test]
    fn canonical_roundtrip() {
        for s in [
            "@ 1 minute",
            "@ 14 seconds ago",
            "1 day 2 hours 3 minutes 4 seconds",
            "1.5 weeks",
            "1.5 months",
            "3 days 5 milliseconds",
            "999 hours",
            "76:54:32.189",
            "1-2",
        ] {
            let c = canonicalize_pg_interval_text(s).unwrap();
            let a = parse_pg_interval_text(s).unwrap();
            let b = parse_pg_interval_text(&c).unwrap();
            assert_eq!(a, b, "roundtrip mismatch for {s:?} -> {c:?}");
        }
    }

    #[test]
    fn zero_interval() {
        let v = parse_pg_interval_text("0").unwrap();
        assert_eq!(v, PgInterval::default());
        assert_eq!(format_interval_verbose(v), "0 secs");
    }
}
