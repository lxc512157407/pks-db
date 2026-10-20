//! plan65 S4a：PG `INTERVAL '...' unit [TO unit]` 量化尾缀改写。
//!
//! 背景：DataFusion 对 `INTERVAL '1-2' YEAR TO MONTH` 报
//! "Unsupported Interval Express…"（intv8 台账 19 条同指纹）——DF 的
//! interval 解析不认引号外的单位范围子句。PG 语义（interval.slt pinned
//! 期望实锚，L513-627）：
//! - `'1' year to month` → `1 mon`（单字段落末位 month）；`'1-2' year to
//!   month` → `1 year 2 mons`
//! - `'1 2' day to hour` → `1 day 02:00:00`（日域裸次段=小时，仅此域合法）
//! - `'1 2' hour to minute` / `'1 2' minute to second` → **error**（非法）
//! - `'1 2:03' day to hour` → `1 day 02:00:00`（分/秒截断）
//! - `'1 2:03' minute to second` → `1 day 00:02:03`（该域下 2 字段=MM:SS）
//! - `'1 -2:03' minute to second` → `1 day -00:02:03`（time 段独立符号）
//!
//! 改写策略：内容按尾缀单位域重解读为 verbose 数量词串（day 段与 time 段
//! 符号各自保留），交 DF 已认的量化语法。期望 error 的形态一律返回 None
//! 保持原样（DF 报 Unsupported Interval = 仍是 error，pinned 兼容）。

/// 单位 → 规范词 + 日时域层级（day=4 hour=3 minute=2 second=1；年月=0）。
fn unit_rank(u: &str) -> Option<i32> {
    Some(match u {
        "year" | "years" | "y" => 0,
        "month" | "months" | "mon" | "mons" => 0,
        "week" | "weeks" | "w" => 0, // 周单独处理，见 reinterpret
        "day" | "days" | "d" => 4,
        "hour" | "hours" | "hr" | "hrs" | "h" => 3,
        "minute" | "minutes" | "min" | "mins" | "m" => 2,
        "second" | "seconds" | "sec" | "secs" | "s" => 1,
        _ => return None,
    })
}

/// 词形规范化：单位词统一规范形（单数）。
fn canon_unit(u: &str) -> Option<&'static str> {
    // 单位词大小写不敏感（`YEAR TO MONTH` / `year to month` 等价）
    Some(match u.to_ascii_lowercase().as_str() {
        "year" | "years" | "y" => "year",
        "month" | "months" | "mon" | "mons" => "month",
        "week" | "weeks" | "w" => "week",
        "day" | "days" | "d" => "day",
        "hour" | "hours" | "hr" | "hrs" | "h" => "hour",
        "minute" | "minutes" | "min" | "mins" | "m" => "minute",
        "second" | "seconds" | "sec" | "secs" | "s" => "second",
        _ => return None,
    })
}

/// 单位换算秒（周按 7 天）。
fn unit_secs(u: &str) -> Option<i64> {
    Some(match u {
        "year" => 365 * 86400,
        "month" => 30 * 86400,
        "week" => 7 * 86400,
        "day" => 86400,
        "hour" => 3600,
        "minute" => 60,
        "second" => 1,
        _ => return None,
    })
}

/// 解析 `unit [TO unit]` 尾缀（大小写不敏感）→ (规范首单位, 规范次单位)。
pub fn parse_unit_clause(tail: &str) -> Option<(&'static str, Option<&'static str>)> {
    let t = tail.trim();
    let mut it = t.split_whitespace();
    let first = canon_unit(it.next()?)?;
    let second = match it.next() {
        Some(w) if w.eq_ignore_ascii_case("to") => Some(canon_unit(it.next()?)?),
        Some(_) => return None,
        None => None,
    };
    if it.next().is_some() {
        return None;
    }
    // 域合法性（PG grammar）：TO 仅 year-month 与日时域内相邻档组合
    if let Some(s) = second {
        let ok = matches!(
            (first, s),
            ("year", "month")
                | ("day", "hour" | "minute" | "second")
                | ("hour", "minute" | "second")
                | ("minute", "second")
        );
        if !ok {
            return None;
        }
    }
    Some((first, second))
}

/// 把字面量内容按尾缀单位域重解读为 verbose 数量词串。
///
/// None = 保持原样（含 PG 也报错的形态——错误兼容：DF 报 Unsupported
/// Interval 仍是 error，pinned 的 statement error 照样过）。
/// 匹配字面量闭引号之后的 ` unit [TO unit]` 尾缀（到语句边界为止）。
///
/// 返回 (单位对, 尾缀字节长度——含前导空白)。**误吞防护**：尾缀后必须
/// 是语句/子句边界（`,`/`)`/`;`/结尾/注释），否则不匹配（防止把
/// `INTERVAL 'x' year_table` 这类标识符误当单位）。
pub fn match_tail(after: &str) -> Option<(&'static str, Option<&'static str>, usize)> {
    let ws_end = after.len() - after.trim_start().len();
    let rest = &after[ws_end..];
    // 逐词取最长合法 `w1 [to w2]`，词界 = 空白/边界符
    let word_end = |s: &str| -> usize {
        s.find(|c: char| c.is_whitespace() || matches!(c, ',' | ')' | ';' | '('))
            .unwrap_or(s.len())
    };
    let w1_len = word_end(rest);
    if w1_len == 0 {
        return None;
    }
    let mut consumed = ws_end + w1_len;
    let first = canon_unit(&rest[..w1_len])?;
    // 尝试 `TO w2`
    let mut second = None;
    let after_w1 = &after[consumed..];
    let gap = after_w1.len() - after_w1.trim_start().len();
    let w1t = after_w1.trim_start();
    if let Some(stripped) = w1t
        .strip_prefix("TO ")
        .or_else(|| w1t.strip_prefix("to "))
        .or_else(|| w1t.strip_prefix("To "))
    {
        let w2_len = word_end(stripped);
        if w2_len > 0 {
            if let Some(s) = canon_unit(&stripped[..w2_len]) {
                second = Some(s);
                consumed += gap + 3 + w2_len;
            }
        }
    }
    // 尾缀后必须是边界（防 `year_table` 误吞）
    let after_tail = &after[consumed..];
    let ok_boundary = after_tail.is_empty()
        || after_tail
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | ')' | ';' | '('));
    if !ok_boundary {
        return None;
    }
    Some((first, second, consumed))
}

/// 解析后的单位对应用到字面量内容 → verbose 改写串。
pub fn apply(content: &str, units: (&'static str, Option<&'static str>)) -> Option<String> {
    reinterpret(content, units.0, units.1)
}

fn reinterpret(content: &str, first: &str, second: Option<&str>) -> Option<String> {
    let t = content.trim();
    if t.is_empty() {
        return None;
    }
    match second {
        // ── 年-月二段式 ──
        Some("month") if first == "year" => {
            if let Some((y, m)) = t.split_once('-') {
                let y = y.trim().parse::<i64>().ok()?;
                let m = m.trim().parse::<i64>().ok()?;
                if !(0..=11).contains(&m.abs()) {
                    return None; // PG：月段超域报错
                }
                return Some(if m == 0 {
                    fmt_part(y, "year", 1)
                } else {
                    format!("{} {}", fmt_part(y, "year", 1), fmt_part(m, "month", 1))
                });
            }
            // 单字段按**末位字段**解读（pinned L513：`interval '1' year to
            // month` 期望 `1 mon`——SQL 标准下 year-to-month 的单值落在
            // month 字段，不是 year）。
            let m = t.parse::<i64>().ok()?;
            Some(fmt_part(m, "month", 1))
        }
        // ── 日-时域范围式 ──
        // pinned L524-617：day/hour/minute 起的范围式都允许 `D T` 两段式，
        // 差别只在时间字段的解读——minute-to-second 域 2 字段 = MM:SS，
        // 其余 = HH:MM（reinterpret_daytime_split 内 m2s 判定）。
        Some(_) => {
            let m2s = first == "minute" && second? == "second";
            let s_rank = unit_rank(second?)?;
            reinterpret_daytime_split(t, s_rank, m2s)
        }
        // ── 单单位尾缀：数值按该单位解读 ──
        None => {
            // 已是数量词形态且单位一致：规范化零扰动；不一致 → None（DF
            // 报错，避免错误改写 `'6 months' year` 这类语料未测形态）
            let toks: Vec<&str> = t.split_whitespace().collect();
            if toks.len() == 2 {
                if let (Some(_), Some(w)) = (toks[0].replace('+', "").parse::<i64>().ok(), canon_unit(toks[1])) {
                    if w == first {
                        return Some(format!("{} {}", toks[0].replace('+', ""), plural_of(w)));
                    }
                    return None;
                }
            }
            if !t.contains(':') {
                let n: f64 = t.trim_start_matches(['+']).parse().ok()?;
                return num_to_verbose(n, first);
            }
            // 时间形态按单位档截断（`'2:03' hour` → 2 hours）
            let secs = split_signed_time(t, false)?;
            Some(time_to_verbose(secs, unit_rank(first)?))
        }
    }
}

/// `D [T]` 两段式：日段 + 时间段（时间段可带符号，符号独立保留）。
/// `m2s`=该范围式是 minute-to-second（时间字段 2 段按 MM:SS 解读）。
fn reinterpret_daytime_split(t: &str, s_rank: i32, m2s: bool) -> Option<String> {
    // 裸次段数值（无冒号）仅 day-to-hour 域合法（pinned L524-527：该域
    // 次段裸数=小时；hour-to-minute 等域同形态是 error → None）。
    let toks: Vec<&str> = t.split_whitespace().collect();
    match toks.len() {
        1 => {
            if toks[0].contains(':') {
                let two_f = toks[0].split(':').count() == 2;
                let secs = split_signed_time(toks[0], m2s && two_f)?;
                return Some(time_to_verbose(secs, s_rank));
            }
            let d: i64 = toks[0].parse().ok()?;
            Some(fmt_part(d, "day", 1))
        }
        2 => {
            let d: i64 = toks[0].parse::<i64>().ok().filter(|_| !toks[0].contains(':'))?;
            let tk = toks[1];
            if tk.contains(':') {
                let two_f = tk.trim_start_matches(['+', '-']).split(':').count() == 2;
                let secs = split_signed_time(tk, m2s && two_f)?;
                return Some(join_day_time(d, secs, s_rank));
            }
            // 裸次段：仅 day-to-hour 合法（=小时）
            if s_rank == 3 {
                let h: i64 = tk.parse().ok()?;
                return Some(join_day_time(d, h * 3600, s_rank));
            }
            None // pinned L560-591：`'1 2' hour to minute` 等 → error
        }
        _ => None, // `'123 2:03 -2:04'` 冗余字段 → error（pinned L628）
    }
}

/// 带符号时间字段 → 带符号秒。`m2s`=true 时 2 字段按 MM:SS 解读。
fn split_signed_time(tk: &str, m2s: bool) -> Option<i64> {
    let (sign, body) = if let Some(b) = tk.strip_prefix('-') {
        (-1, b)
    } else if let Some(b) = tk.strip_prefix('+') {
        (1, b)
    } else {
        (1, tk)
    };
    let fields: Vec<&str> = body.split(':').collect();
    if fields.is_empty() || fields.len() > 3 {
        return None;
    }
    let (h_or_m, m_or_s, s): (&str, &str, Option<&str>) = match (fields.len(), m2s) {
        (2, true) => (fields[0], fields[1], None),           // MM:SS
        (2, false) => (fields[0], fields[1], None),          // HH:MM
        (3, _) => (fields[0], fields[1], Some(fields[2])),   // H:M:S
        _ => return None,
    };
    let a: i64 = h_or_m.trim().parse().ok()?;
    let b: i64 = m_or_s.trim().parse().ok()?;
    let secs = if m2s && fields.len() == 2 {
        a * 60 + b
    } else if fields.len() == 2 {
        a * 3600 + b * 60
    } else {
        let c: f64 = s?.trim().parse().ok()?;
        a * 3600 + b * 60 + c as i64
    };
    Some(sign * secs)
}

/// 日段 + 时间段（符号独立）→ verbose；时间档位截断到 s_rank。
fn join_day_time(days: i64, time_secs: i64, s_rank: i32) -> String {
    let mut out = fmt_part(days, "day", 1);
    if time_secs != 0 {
        out.push(' ');
        out.push_str(&time_to_verbose(time_secs, s_rank));
    }
    out
}

/// 秒（带符号）→ verbose，截断到 rank（不输出低于 s_rank 的档位）。
/// 负值逐段继承符号（pinned L611-617：`1 day -00:02:03` 的时间段
/// `-2 minutes -3 seconds`——DF 逐段负号语义）。
fn time_to_verbose(secs: i64, s_rank: i32) -> String {
    let neg = secs < 0;
    let v = secs.abs();
    let (h, m, s) = (v / 3600, (v % 3600) / 60, v % 60);
    let mut parts: Vec<String> = Vec::new();
    if s_rank <= 3 && h != 0 {
        parts.push(fmt_part(if neg { -h } else { h }, "hour", 1));
    }
    if s_rank <= 2 && m != 0 {
        parts.push(fmt_part(if neg { -m } else { m }, "minute", 1));
    }
    if s_rank <= 1 && s != 0 {
        parts.push(fmt_part(if neg { -s } else { s }, "second", 1));
    }
    if parts.is_empty() {
        parts.push("0 seconds".into());
    }
    parts.join(" ")
}

/// 数值 → `N units`；小数非秒域折秒展开。
fn num_to_verbose(n: f64, u: &str) -> Option<String> {
    if n.fract() == 0.0 {
        let v = n as i64;
        if u == "second" {
            return Some(fmt_part(v, "second", 1));
        }
        if u == "minute" {
            return Some(time_to_verbose(v * 60, 2));
        }
        if u == "hour" {
            return Some(time_to_verbose(v * 3600, 3));
        }
        return Some(fmt_part(v, u, 1));
    }
    // 小数：折成秒展开（`0.5 hours` = 1800 seconds）
    let secs = (n * unit_secs(u)? as f64) as i64;
    Some(time_to_verbose(secs, 1))
}

fn fmt_part(n: i64, unit: &str, _sg: i32) -> String {
    let w = plural_of(unit);
    if n < 0 {
        format!("-{} {}", -n, w)
    } else {
        format!("{n} {w}")
    }
}

fn plural_of(u: &str) -> &'static str {
    match u {
        "year" => "years",
        "month" => "months",
        "week" => "weeks",
        "day" => "days",
        "hour" => "hours",
        "minute" => "minutes",
        "second" => "seconds",
        _ => "seconds",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_to_month_forms() {
        // pinned L513-522：单字段落末位字段（month）——`'1' year to month` = 1 mon
        assert_eq!(reinterpret("1", "year", Some("month")).unwrap(), "1 months");
        assert_eq!(
            reinterpret("1-2", "year", Some("month")).unwrap(),
            "1 years 2 months"
        );
    }

    #[test]
    fn day_to_hour_forms() {
        // pinned L524-537
        assert_eq!(reinterpret("1 2", "day", Some("hour")).unwrap(), "1 days 2 hours");
        assert_eq!(
            reinterpret("1 2:03", "day", Some("hour")).unwrap(),
            "1 days 2 hours"
        );
        assert_eq!(
            reinterpret("1 2:03:04", "day", Some("hour")).unwrap(),
            "1 days 2 hours"
        );
    }

    #[test]
    fn illegal_bare_second_token_errors() {
        // pinned L560-591：`'1 2' hour to minute` / minute to second → error
        assert!(reinterpret("1 2", "hour", Some("minute")).is_none());
        assert!(reinterpret("1 2", "minute", Some("second")).is_none());
    }

    #[test]
    fn minute_to_second_mm_ss() {
        // pinned L594-597：2 字段按 MM:SS
        assert_eq!(
            reinterpret("1 2:03", "minute", Some("second")).unwrap(),
            "1 days 2 minutes 3 seconds"
        );
        assert_eq!(
            reinterpret("1 2:03:04", "minute", Some("second")).unwrap(),
            "1 days 2 hours 3 minutes 4 seconds"
        );
    }

    #[test]
    fn minute_to_second_signed() {
        // pinned L606-617：time 段独立符号
        assert_eq!(
            reinterpret("1 -2:03", "minute", Some("second")).unwrap(),
            "1 days -2 minutes -3 seconds"
        );
        assert_eq!(
            reinterpret("1 +2:03", "minute", Some("second")).unwrap(),
            "1 days 2 minutes 3 seconds"
        );
    }

    #[test]
    fn hour_to_ranges() {
        // pinned L570-588：截断到档位
        assert_eq!(
            reinterpret("1 2:03", "hour", Some("minute")).unwrap(),
            "1 days 2 hours 3 minutes"
        );
        assert_eq!(
            reinterpret("1 2:03:04", "hour", Some("second")).unwrap(),
            "1 days 2 hours 3 minutes 4 seconds"
        );
    }

    #[test]
    fn single_unit_forms() {
        assert_eq!(reinterpret("999", "hour", None).unwrap(), "999 hours");
        assert_eq!(reinterpret("6 months", "month", None).unwrap(), "6 months");
    }

    #[test]
    fn redundant_fields_error() {
        // pinned L628：`'123 2:03 -2:04'` → error
        assert!(reinterpret("123 2:03 -2:04", "day", Some("hour")).is_none());
    }

    #[test]
    fn parse_unit_clause_domains() {
        assert_eq!(parse_unit_clause("YEAR TO MONTH"), Some(("year", Some("month"))));
        assert_eq!(parse_unit_clause("day to hour"), Some(("day", Some("hour"))));
        assert_eq!(parse_unit_clause("hour"), Some(("hour", None)));
        assert_eq!(parse_unit_clause("year to day"), None); // 跨域
        assert_eq!(parse_unit_clause("minute to hour"), None); // 反向
    }
}
