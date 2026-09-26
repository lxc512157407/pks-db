use super::*;
use datafusion::common::Result;
use super::super::lex::{logical_lines, quoted_field_count, split_quote_aware};
use std::sync::Arc;


/// 日期串 → 候选解释集合（ISO / Mdy4 / Dmy4 / Mdy2 / Dmy2 全试，合法者保留）。
pub(crate) fn parse_date_candidates(t: &str) -> Vec<(DateFmt, i32, u32, u32)> {
    let d1 = if t.contains('-') {
        '-'
    } else if t.contains('/') {
        '/'
    } else if t.contains('.') {
        '.'
    } else {
        return Vec::new();
    };
    let seg: Vec<&str> = t.split(d1).collect();
    if seg.len() != 3 {
        return Vec::new();
    }
    let num = |x: &str| -> Option<i32> {
        if x.is_empty() || !x.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        x.parse().ok()
    };
    let (Some(a), Some(b), Some(c)) = (num(seg[0]), num(seg[1]), num(seg[2])) else {
        return Vec::new();
    };
    let valid = |y: i32, m: i32, d: i32| -> bool {
        (1..=12).contains(&m) && (1..=31).contains(&d) && (1..=9999).contains(&y)
    };
    let two = |y: i32| -> i32 { if y >= 51 { 1900 + y } else { 2000 + y } };
    let mut out = Vec::new();
    if seg[0].len() == 4 && valid(a, b, c) {
        out.push((DateFmt::Iso, a, b as u32, c as u32));
    }
    if seg[2].len() == 4 {
        if valid(c, a, b) {
            out.push((DateFmt::Mdy4, c, a as u32, b as u32));
        }
        if valid(c, b, a) {
            out.push((DateFmt::Dmy4, c, b as u32, a as u32));
        }
    }
    if seg[0].len() == 2 && seg[2].len() == 2 {
        if valid(two(c), a, b) {
            out.push((DateFmt::Mdy2, two(c), a as u32, b as u32));
        }
        if valid(two(c), b, a) {
            out.push((DateFmt::Dmy2, two(c), b as u32, a as u32));
        }
    }
    if d1 == '.' {
        // 点式：DuckDB 语料 YYYY.MM.DD / YY.MM.DD（年首）
        if seg[0].len() == 4 && valid(a, b, c) {
            out.push((DateFmt::YmdDot, a, b as u32, c as u32));
        }
        if seg[0].len() == 2 && valid(two(a), b, c) {
            out.push((DateFmt::YmdDot2, two(a), b as u32, c as u32));
        }
    }
    out
}

/// 时间部分（HH:MM[:SS[.fff]] / 12h AM/PM）→ (h, m, sec, usec)。
pub(crate) fn parse_time_public(t: &str) -> Option<(u32, u32, u32, u32)> {
    let (core, suffix) = match t.split_once(' ') {
        Some((c, suf)) if suf.eq_ignore_ascii_case("AM") || suf.eq_ignore_ascii_case("PM") => {
            (c, Some(suf.to_ascii_uppercase()))
        }
        _ => (t, None),
    };
    let mut it = core.split(':');
    let h: u32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let (sec, usec) = match it.next() {
        Some(sec_part) => {
            let (s, frac) = match sec_part.split_once('.') {
                Some((a, b)) => {
                    let frac = format!("{:0<6}", b);
                    let u: u32 = frac.get(..6)?.parse().ok()?;
                    (a.parse().ok()?, u)
                }
                None => (sec_part.parse().ok()?, 0),
            };
            (s, frac)
        }
        None => (0, 0),
    };
    let mut h = h;
    if matches!(suffix.as_deref(), Some("PM")) && h < 12 {
        h += 12;
    }
    if matches!(suffix.as_deref(), Some("AM")) && h == 12 {
        h = 0;
    }
    if h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some((h, m, sec, usec))
}

pub(crate) fn parse_date_public(t: &str) -> Option<(i32, u32, u32)> {
    let cands = parse_date_candidates(t);
    cands.first().map(|(_, y, m, d)| (*y, *m, *d))
}

/// Hinnant days_from_civil（与 arrow_conv::iso_to_days 同源算法）。
pub(crate) fn iso_days_from_ymd(y: i32, m: u32, d: u32) -> Option<i32> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy: i32 = (153 * (mp as i32) + 2) / 5 + d as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// 时间值 → (epoch 天, 当天微秒)；Date 形态微秒为 None。
pub(crate) fn parse_temporal_value(s: &str, kind: TemporalKind) -> Option<(i32, Option<u64>)> {
    let s = s.trim();
    match kind {
        TemporalKind::Time => {
            let (h, m, sec, usec) = parse_time_public(s)?;
            Some((
                0,
                Some(((h as u64 * 60 + m as u64) * 60 + sec as u64) * 1_000_000 + usec as u64),
            ))
        }
        TemporalKind::Date(fmt) => {
            let (y, m, d) = parse_date_with_fmt(s, fmt)?;
            Some((iso_days_from_ymd(y, m, d)?, None))
        }
        TemporalKind::Timestamp(fmt) => {
            let (date_part, time_part) = s.split_once(' ')?;
            let (y, m, d) = parse_date_with_fmt(date_part, fmt)?;
            let days = iso_days_from_ymd(y, m, d)?;
            let (h, mi, sec, usec) = parse_time_public(time_part)?;
            let usec_day =
                ((h as u64 * 60 + mi as u64) * 60 + sec as u64) * 1_000_000 + usec as u64;
            Some((days, Some(usec_day)))
        }
    }
}

/// 按固定格式解析日期串。
pub(crate) fn parse_date_with_fmt(t: &str, fmt: DateFmt) -> Option<(i32, u32, u32)> {
    parse_date_candidates(t)
        .into_iter()
        .find(|(f, _, _, _)| *f == fmt)
        .map(|(_, y, m, d)| (y, m, d))
}

/// `'HH:MM:SS[.fff]'` / 12h AM/PM → 当天微秒。规则下沉 pks-common
/// （ExtendedValue::time_str_to_us），storage 写路径与 UDTF 提升链共用。
pub fn parse_time_str_to_us(s: &str) -> Option<i64> {
    pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s)
}
