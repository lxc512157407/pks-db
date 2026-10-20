//! PG 时区语义（plan65 S1）：命名时区解析、会话时区、asctime 渲染。
//!
//! 分工：
//! - 输入：`parse_timezone` 受理 IANA 名（`America/New_York`）、POSIX 名
//!   （`PST8PDT`/`MET`）与 PG 缩写（`PST`/`EDT`/`MSK`…）；显式时区后缀在
//!   `value.rs::normalize_pg_timestamp_text` 折算 UTC。
//! - 会话：`session_timezone()` 读 `PKS_TIMEZONE`（等价 PG harness 的 `PGTZ`
//!   与 PG `timezone` GUC 的服务器默认），缺省 UTC。
//! - 输出：`format_timestamptz_asctime` / `format_timestamp_asctime` 产出
//!   PG `DateStyle=Postgres` 文本（`Wed Dec 26 20:05:06 2001 PST`），
//!   语料面（runner）与 API 面共用同一函数。

use chrono::{Datelike, NaiveDateTime, Offset as _, TimeZone, Timelike, Utc};
use chrono_tz::{OffsetName, Tz};
use std::sync::OnceLock;

/// 时区规格：命名时区（含 DST 规则）或固定偏移（PG 缩写表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgTzSpec {
    Named(Tz),
    Fixed { offset: i32, abbr: &'static str },
}

/// 可渲染/可折算的时区句柄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgTimeZone(pub PgTzSpec);

impl PgTimeZone {
    pub const fn utc() -> Self {
        Self(PgTzSpec::Named(Tz::UTC))
    }

    pub fn named(tz: Tz) -> Self {
        Self(PgTzSpec::Named(tz))
    }

    pub fn fixed(offset: i32) -> Self {
        Self(PgTzSpec::Fixed {
            offset,
            abbr: "",
        })
    }

    /// UTC 朴素时刻 → (该时区本地朴素时刻, 偏移秒, 缩写)。
    ///
    /// 缩写优先取 tzdb 名称（`PST`/`PDT` 按日期判定）；无名称时按
    /// `UTC+HH:MM` 形态（PG 对无名固定偏移的渲染口径）。
    pub fn to_local(&self, utc: NaiveDateTime) -> (NaiveDateTime, i32, String) {
        match self.0 {
            PgTzSpec::Named(tz) => {
                let dt = tz.from_utc_datetime(&utc);
                let off = dt.offset();
                let secs = off.fix().local_minus_utc();
                let abbr = off
                    .abbreviation()
                    .map(str::to_string)
                    .unwrap_or_else(|| format_offset_name(secs));
                (dt.naive_local(), secs, abbr)
            }
            PgTzSpec::Fixed { offset, abbr } => {
                let local = utc + chrono::Duration::seconds(offset as i64);
                let name = if abbr.is_empty() {
                    format_offset_name(offset)
                } else {
                    abbr.to_string()
                };
                (local, offset, name)
            }
        }
    }

    /// 本地朴素时刻 → UTC。DST 空洞（不存在的本地时刻）按 PG 口径取
    /// 转换前偏移（用前 1 小时的偏移解释）；回拨歧义取较早时刻。
    pub fn local_to_utc(&self, local: NaiveDateTime) -> Option<NaiveDateTime> {
        match self.0 {
            PgTzSpec::Named(tz) => match tz.from_local_datetime(&local) {
                chrono::LocalResult::Single(dt) => Some(dt.naive_utc()),
                chrono::LocalResult::Ambiguous(a, b) => {
                    Some(a.min(b).naive_utc())
                }
                chrono::LocalResult::None => {
                    // DST 空洞：PG 用转换**后**偏移解释（MSK 2011-03-27 02:00
                    // → +04 得 22:00 UTC，timestamptz.slt pinned 实锚）
                    let off = tz.offset_from_utc_datetime(&(local + chrono::Duration::hours(1)));
                    Some(local - chrono::Duration::seconds(off.fix().local_minus_utc() as i64))
                }
            },
            PgTzSpec::Fixed { offset, .. } => {
                Some(local - chrono::Duration::seconds(offset as i64))
            }
        }
    }

    /// 当前时刻所在偏移（用于无参照时刻的展示场景）。
    pub fn offset_now(&self) -> i32 {
        self.to_local(Utc::now().naive_utc()).1
    }
}

fn format_offset_name(secs: i32) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let a = secs.unsigned_abs();
    let h = a / 3600;
    let m = (a % 3600) / 60;
    if m == 0 {
        format!("UTC{sign}{h:02}")
    } else {
        format!("UTC{sign}{h:02}:{m:02}")
    }
}

/// PG 缩写表（固定偏移；PG 把 `EST`/`PST` 这类缩写按固定偏移解释，
/// 不带 DST 规则——`PST8PDT`/`America/New_York` 才走命名时区）。
fn pg_abbreviation(s: &str) -> Option<PgTimeZone> {
    let (offset, abbr): (i32, &'static str) = match s.to_ascii_uppercase().as_str() {
        "Z" | "ZULU" | "UTC" | "GMT" | "UT" => (0, "UTC"),
        "EST" => (-5 * 3600, "EST"),
        "EDT" => (-4 * 3600, "EDT"),
        "CST" => (-6 * 3600, "CST"),
        "CDT" => (-5 * 3600, "CDT"),
        "MST" => (-7 * 3600, "MST"),
        "MDT" => (-6 * 3600, "MDT"),
        "PST" => (-8 * 3600, "PST"),
        "PDT" => (-7 * 3600, "PDT"),
        "AKST" => (-9 * 3600, "AKST"),
        "AKDT" => (-8 * 3600, "AKDT"),
        "HST" => (-10 * 3600, "HST"),
        "MSK" => (3 * 3600, "MSK"),
        "MSD" => (4 * 3600, "MSD"),
        _ => return None,
    };
    Some(PgTimeZone(PgTzSpec::Fixed { offset, abbr }))
}

/// 时区名 → 时区句柄。
///
/// 受理：PG 缩写（固定偏移）→ chrono-tz 命名字符串（IANA/POSIX，
/// 大小写敏感，`from_str` 语义）→ `UTC` 别名。
pub fn parse_timezone(s: &str) -> Option<PgTimeZone> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(z) = pg_abbreviation(t) {
        return Some(z);
    }
    t.parse::<Tz>().ok().map(PgTimeZone::named)
}

/// 会话时区（等价 PG `timezone` GUC 的服务器默认 / harness `PGTZ`）。
///
/// 环境变量 `PKS_TIMEZONE`（IANA 名、POSIX 名或 PG 缩写）；缺省/非法回退
/// UTC。进程内缓存一次（引擎侧写入解释与渲染必须同口径）。
pub fn session_timezone() -> PgTimeZone {
    static CACHE: OnceLock<PgTimeZone> = OnceLock::new();
    *CACHE.get_or_init(|| {
        std::env::var("PKS_TIMEZONE")
            .ok()
            .and_then(|s| parse_timezone(&s))
            .unwrap_or_else(PgTimeZone::utc)
    })
}

/// 微秒时间戳 → PG asctime 文本（无时区语义词：`Thu Jan 02 03:04:05 1997`）。
/// `None` = 超出 chrono 可表示域（调用方诚实降级）。
pub fn format_timestamp_asctime(us: i64) -> Option<String> {
    let naive = chrono::DateTime::<Utc>::from_timestamp_micros(us)?.naive_utc();
    Some(format_asctime_naive(&naive))
}

/// 微秒 UTC 时间戳 → 会话/指定时区的 PG asctime 文本
/// （`Wed Dec 26 20:05:06 2001 PST`）。
pub fn format_timestamptz_asctime(us: i64, tz: &PgTimeZone) -> Option<String> {
    let utc = chrono::DateTime::<Utc>::from_timestamp_micros(us)?.naive_utc();
    let (local, _, abbr) = tz.to_local(utc);
    Some(format!("{} {}", format_asctime_naive(&local), abbr))
}

/// 朴素时刻 → `%a %b %d %H:%M:%S[.f] %Y`（PG DateStyle=Postgres 口径，
/// 日零填充、月/星期英文三字、亚秒按需保留）。
pub fn format_asctime_naive(naive: &NaiveDateTime) -> String {
    let mut out = format!(
        "{} {} {:02} {:02}:{:02}:{:02}",
        weekday_abbr(naive.weekday()),
        month_abbr(naive.month()),
        naive.day(),
        naive.hour(),
        naive.minute(),
        naive.second(),
    );
    let nanos = naive.nanosecond();
    if nanos != 0 {
        let micros = nanos / 1_000; // 存储微秒精度
        if micros != 0 {
            let frac = format!("{micros:06}");
            out.push('.');
            out.push_str(frac.trim_end_matches('0'));
        }
    }
    out.push(' ');
    out.push_str(&naive.year().to_string());
    out
}

fn weekday_abbr(w: chrono::Weekday) -> &'static str {
    use chrono::Weekday::*;
    match w {
        Mon => "Mon",
        Tue => "Tue",
        Wed => "Wed",
        Thu => "Thu",
        Fri => "Fri",
        Sat => "Sat",
        Sun => "Sun",
    }
}

fn month_abbr(m: u32) -> &'static str {
    match m {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn named_and_abbrev_parse() {
        assert!(matches!(
            parse_timezone("America/New_York").unwrap().0,
            PgTzSpec::Named(Tz::America__New_York)
        ));
        assert!(matches!(
            parse_timezone("PST8PDT").unwrap().0,
            PgTzSpec::Named(Tz::PST8PDT)
        ));
        assert!(matches!(
            parse_timezone("MSK").unwrap().0,
            PgTzSpec::Fixed { offset: 10800, .. }
        ));
        assert!(parse_timezone("America/Does_not_exist").is_none());
    }

    #[test]
    fn pst_has_dst() {
        let pst = parse_timezone("PST8PDT").unwrap();
        let winter = NaiveDate::from_ymd_opt(2001, 12, 26)
            .unwrap()
            .and_hms_opt(20, 5, 6)
            .unwrap();
        let (l, off, abbr) = pst.to_local(winter);
        assert_eq!(l, NaiveDate::from_ymd_opt(2001, 12, 26).unwrap().and_hms_opt(12, 5, 6).unwrap());
        assert_eq!(off, -8 * 3600);
        assert_eq!(abbr, "PST");
        let summer = NaiveDate::from_ymd_opt(2001, 7, 11)
            .unwrap()
            .and_hms_opt(14, 51, 14)
            .unwrap();
        let (_, off, abbr) = pst.to_local(summer);
        assert_eq!(off, -7 * 3600);
        assert_eq!(abbr, "PDT");
    }

    #[test]
    fn localize_naive_in_zone() {
        let pst = parse_timezone("PST8PDT").unwrap();
        let local = NaiveDate::from_ymd_opt(1997, 2, 10)
            .unwrap()
            .and_hms_opt(17, 32, 1)
            .unwrap();
        let utc = pst.local_to_utc(local).unwrap();
        assert_eq!(
            utc,
            NaiveDate::from_ymd_opt(1997, 2, 11).unwrap().and_hms_opt(1, 32, 1).unwrap()
        );
    }

    #[test]
    fn asctime_formats() {
        let us = chrono::DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDate::from_ymd_opt(2001, 12, 26).unwrap().and_hms_opt(20, 5, 6).unwrap(),
            Utc,
        )
        .timestamp_micros();
        assert_eq!(
            format_timestamptz_asctime(us, &parse_timezone("PST8PDT").unwrap()).unwrap(),
            "Wed Dec 26 12:05:06 2001 PST"
        );
        assert_eq!(
            format_timestamp_asctime(us).unwrap(),
            "Wed Dec 26 20:05:06 2001"
        );
        // 亚秒：PG 按需打印
        let us2 = us + 1_500;
        assert!(
            format_timestamp_asctime(us2).unwrap().contains(".0015"),
            "got {}",
            format_timestamp_asctime(us2).unwrap()
        );
    }
}
