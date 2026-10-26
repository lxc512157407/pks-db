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

use chrono::{Datelike, NaiveDate, NaiveDateTime, Offset as _, TimeZone, Timelike, Utc};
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

    /// 强制夏令时（DST）的本地→UTC 折算（plan70 ③ horology：`MET DST` 等
    /// 显式 DST 修饰词——PG 语义：给定的本地时刻"已在夏令时"，须用 DST 偏移
    /// 而非按日期推断的标准偏移）。
    ///
    /// DST 恒为该时区年内**最大偏移**（南北半球皆然：CET +1/+2、PST -8/-7、
    /// Sydney +10/+11 均取较大者），故采样 1 月与 7 月偏移取最大值即得 DST
    /// 偏移。固定偏移时区（PG 缩写表）无 DST 规则，DST 修饰词无意义→按原偏移。
    pub fn dst_forced_local_to_utc(&self, local: NaiveDateTime) -> Option<NaiveDateTime> {
        match self.0 {
            PgTzSpec::Named(tz) => {
                let jan = tz
                    .offset_from_utc_datetime(
                        &NaiveDate::from_ymd_opt(2021, 1, 1)
                            .unwrap()
                            .and_hms_opt(0, 0, 0)
                            .unwrap(),
                    )
                    .fix()
                    .local_minus_utc();
                let jul = tz
                    .offset_from_utc_datetime(
                        &NaiveDate::from_ymd_opt(2021, 7, 1)
                            .unwrap()
                            .and_hms_opt(0, 0, 0)
                            .unwrap(),
                    )
                    .fix()
                    .local_minus_utc();
                let dst_off = jan.max(jul);
                Some(local - chrono::Duration::seconds(dst_off as i64))
            }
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

/// 无名固定偏移 → PG 输出形态（`+02`/`-04:30`/`+00`；timestamptz.sql
/// 的 `OF` 列与 psql 文本同口径）。
fn format_offset_name(secs: i32) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let a = secs.unsigned_abs();
    let h = a / 3600;
    let m = (a % 3600) / 60;
    if m == 0 {
        format!("{sign}{h:02}")
    } else {
        format!("{sign}{h:02}:{m:02}")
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

/// `SET timezone` 值 → 时区句柄（plan65 S1b）。
///
/// 与 [`parse_timezone`] 的差别：额外受理**数字偏移**（`'00:00'`/`'+02:00'`/
/// `'-13:00'`/`'04:15'`），且按 **PG/POSIX 符号约定**——值里的 `+` 表示
/// 西经（UTC−），`-` 表示东经（UTC+）。语料锚：timestamptz.sql
/// `SET timezone = '+02:00'` 期望 `OF` 为 `-02`。
pub fn parse_session_timezone_value(s: &str) -> Option<PgTimeZone> {
    let t = s.trim().trim_matches('\'').trim();
    if t.is_empty() {
        return None;
    }
    // plan65 S9：纯数字小时形式（`SET TIME ZONE 10.5` / `-8`）——PG 按小时
    // 解析且**符号即方向**（东正：10.5 → +10:30、-8 → −08:00；
    // expected/json.out:474-486 实锚）。与字符串 POSIX 偏移（`'+02:00'`
    // → UTC−2）不是同一套符号约定，故先于 offset 分支判定。
    if let Some(east_secs) = parse_numeric_hours_offset(t) {
        return Some(PgTimeZone(PgTzSpec::Fixed {
            offset: east_secs,
            abbr: "",
        }));
    }
    if let Some(east_secs) = parse_offset_zone_spec(t) {
        return Some(PgTimeZone(PgTzSpec::Fixed {
            offset: east_secs,
            abbr: "",
        }));
    }
    // plan70 ③：POSIX TZ 规范形（`UTC-2` / `GMT+3` / `ABC-5:30`）——PG 的
    // TimeZone GUC 在 IANA/缩写查表后按 POSIX 规范受理
    // （horology.out:2399 `SET TimeZone = 'UTC-2'` 成功实锤）。置于既有
    // 分支之后：`PST8PDT`/`CST7CDT,M4.1.0,…` 等带 DST 规则段形态仍由
    // chrono-tz 先行覆盖，本分支零扰动。
    if let Some(z) = parse_posix_tz_spec(t) {
        return Some(z);
    }
    parse_timezone(t)
}

/// 纯数字小时偏移（`10.5` / `-8` / `+05`）→ 东经为正的秒数。域守卫 |h| < 16。
/// 含冒号/字母的串不归本函数（走 POSIX offset 或命名时区）。
fn parse_numeric_hours_offset(t: &str) -> Option<i32> {
    let body = t
        .strip_prefix('+')
        .or_else(|| t.strip_prefix('-'))
        .unwrap_or(t);
    if body.is_empty()
        || !body.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || body.matches('.').count() > 1
    {
        return None;
    }
    let hours: f64 = t.parse().ok()?;
    if !(-15.999..=15.999).contains(&hours) {
        return None;
    }
    Some((hours * 3600.0).round() as i32)
}

/// 数字偏移串 → 东经为正的秒数。受理 `HH` / `HH:MM` / `±HH` / `±HH:MM`；
/// 符号按 POSIX 约定反转（`+02:00` → −7200）。域守卫：时 ≤15、分 <60。
fn parse_offset_zone_spec(t: &str) -> Option<i32> {
    // 无符号偏移 = 东经为正（PG ISO 习惯；`00:30` = UTC+00:30——
    // timestamptz.out `SET timezone = '00:30'` 期望 OF `-00:30` 实锚）。
    // 带符号：POSIX 习惯 `+` = 西经、`-` = 东经（`+02:00` = UTC−2，
    // `'-13:00'` = UTC+13——同文件两段并存，PG 就是这么定义的）。
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (-1i32, &t[1..]),
        Some(b'-') => (1i32, &t[1..]),
        _ => (1i32, t),
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h, m),
        None => (body, "0"),
    };
    if h.is_empty() || m.is_empty() || m.len() > 2 {
        return None;
    }
    if !h.bytes().all(|b| b.is_ascii_digit()) || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hh: i32 = h.parse().ok()?;
    let mm: i32 = m.parse().ok()?;
    if hh > 15 || mm >= 60 {
        return None;
    }
    Some(sign * (hh * 3600 + mm * 60))
}

/// POSIX TZ 规范形（无 DST 规则段）：`<std><offset>`——std 为 3+ ASCII
/// 字母，offset 为 `[±]HH[:MM]`（小时 ≤15、分 <60）。POSIX 符号约定：
/// 偏移值**负 = 东经**（`UTC-2` = UTC+2）——horology.out:2399 实锤反推：
/// 默认 PST（西经）下 `'4714-11-24 BC'::date::timestamptz` 成功，
/// `SET TimeZone='UTC-2'` 后同查询报 `date out of range`，UTC 侧必须
/// 更早才能越界 ⇒ 'UTC-2' 为东经。std 后必须紧跟符号偏移（PG 亦受理
/// 无符号 `ABC3`，语料无锚，不收）；带 DST 规则段形态
/// （`PST8PDT`/`CST7CDT,M4.1.0,M10.5.0`）由 chrono-tz 分支先行覆盖。
fn parse_posix_tz_spec(t: &str) -> Option<PgTimeZone> {
    let alpha_end = t.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(t.len());
    if alpha_end < 3 {
        return None;
    }
    let off = &t[alpha_end..];
    if off.is_empty() {
        return None; // 纯缩写无偏移 → 非本形态（交既有分支）
    }
    let east_sign = match off.as_bytes()[0] {
        b'-' => 1i32,  // POSIX 负 = 东经
        b'+' => -1i32, // POSIX 正 = 西经
        _ => return None,
    };
    let body = &off[1..];
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h, m),
        None => (body, "0"),
    };
    if h.is_empty() || m.is_empty() || m.len() > 2 {
        return None;
    }
    if !h.bytes().all(|b| b.is_ascii_digit()) || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hh: i32 = h.parse().ok()?;
    let mm: i32 = m.parse().ok()?;
    if hh > 15 || mm >= 60 {
        return None;
    }
    Some(PgTimeZone(PgTzSpec::Fixed {
        offset: east_sign * (hh * 3600 + mm * 60),
        abbr: "",
    }))
}

/// 服务器默认会话时区（环境变量 `PKS_TIMEZONE`，等价 PG `PGTZ`/服务器
/// `timezone` GUC 默认；缺省/非法回退 UTC）。
pub fn default_session_timezone() -> PgTimeZone {
    std::env::var("PKS_TIMEZONE")
        .ok()
        .and_then(|s| parse_session_timezone_value(&s))
        .unwrap_or_else(PgTimeZone::utc)
}

fn tz_cell() -> &'static parking_lot::RwLock<PgTimeZone> {
    static CELL: OnceLock<parking_lot::RwLock<PgTimeZone>> = OnceLock::new();
    CELL.get_or_init(|| parking_lot::RwLock::new(default_session_timezone()))
}

/// 当前会话时区（PG `timezone` GUC 等价语义）。
///
/// **边界（plan65 S1b）**：进程级可变状态，服务嵌入式/单会话路径
/// （SLT runner 顺序执行）。pgwire 多连接共享同一全局——按连接落态
/// 属后续切片（pgwire 目前对 SET timezone 仍 short-circuit no-op，
/// 不引入跨连接串扰）。
pub fn session_timezone() -> PgTimeZone {
    *tz_cell().read()
}

/// `SET timezone = <值>`：解析并落态。非法值返回 false（由调用方报错）。
pub fn set_session_timezone_value(s: &str) -> bool {
    match parse_session_timezone_value(s) {
        Some(tz) => {
            *tz_cell().write() = tz;
            true
        }
        None => false,
    }
}

/// 直接设置会话时区（已解析句柄）。
pub fn set_session_timezone(tz: PgTimeZone) {
    *tz_cell().write() = tz;
}

/// `RESET timezone`：回到服务器默认（`PKS_TIMEZONE`/UTC）。
pub fn reset_session_timezone() {
    *tz_cell().write() = default_session_timezone();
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
    fn met_dst_forces_daylight_offset() {
        // plan70 ③ horology：`MET` 解析为 CET（冬季 +1）；`MET DST` 显式夏令时
        // 须强制 +2（CEST），而非按日期推断出的 +1。
        let met = parse_timezone("MET").expect("MET 应解析为 CET 别名");
        let winter_local =
            NaiveDate::from_ymd_opt(2001, 12, 27).unwrap().and_hms_opt(4, 5, 6).unwrap();
        let utc_dst = met.dst_forced_local_to_utc(winter_local).unwrap();
        assert_eq!(
            utc_dst,
            NaiveDate::from_ymd_opt(2001, 12, 27).unwrap().and_hms_opt(2, 5, 6).unwrap(),
            "MET DST 应强制 +2：本地 04:05:06 → UTC 02:05:06"
        );
        let utc_std = met.local_to_utc(winter_local).unwrap();
        assert_eq!(
            utc_std,
            NaiveDate::from_ymd_opt(2001, 12, 27).unwrap().and_hms_opt(3, 5, 6).unwrap(),
            "对照：非强制（冬季 CET=+1）→ UTC 03:05:06"
        );
    }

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
    fn session_zone_value_posix_sign() {
        // 带符号 = POSIX 习惯（`+02:00` = UTC−2，`-13:00` = UTC+13；
        // 无符号 = 东经为正（`00:30` = UTC+00:30）——timestamptz.out 的
        // OF 期望双向实锚：`'+02:00'`→OF `-02`、`'00:30'`→OF `-00:30`、
        // `'-00:30'`→OF `+00:30`。
        assert_eq!(
            parse_session_timezone_value("+02:00").unwrap().offset_now(),
            -2 * 3600
        );
        assert_eq!(
            parse_session_timezone_value("-13:00").unwrap().offset_now(),
            13 * 3600
        );
        assert_eq!(
            parse_session_timezone_value("00:30").unwrap().offset_now(),
            30 * 60
        );
        assert_eq!(
            parse_session_timezone_value("-00:30").unwrap().offset_now(),
            30 * 60
        );
        assert_eq!(
            parse_session_timezone_value("04:15").unwrap().offset_now(),
            4 * 3600 + 15 * 60
        );
        assert!(parse_session_timezone_value("16:00").is_none()); // 时域守卫
        assert!(parse_session_timezone_value("00:60").is_none());
        // 命名区/缩写仍走原解析
        assert!(parse_session_timezone_value("Europe/Moscow").is_some());
        assert!(parse_session_timezone_value("UTC").is_some());
    }

    #[test]
    fn posix_tz_spec_parse() {
        // plan70 ③：POSIX TZ 规范形（`UTC-2`）——horology.out:2399 实锤
        // PG 受理且为东经（SET 成功后 BC 查询越界报错反推符号）。
        assert_eq!(
            parse_session_timezone_value("UTC-2").unwrap().offset_now(),
            2 * 3600,
            "POSIX 负 = 东经：'UTC-2' = UTC+2"
        );
        assert_eq!(
            parse_session_timezone_value("GMT+3").unwrap().offset_now(),
            -3 * 3600,
            "POSIX 正 = 西经：'GMT+3' = UTC−3"
        );
        assert_eq!(
            parse_session_timezone_value("ABC-5:30").unwrap().offset_now(),
            5 * 3600 + 30 * 60,
            "HH:MM 偏移"
        );
        // 窄化守卫：std < 3 字母 / 无符号偏移 / 越域 / 非数字 → 拒
        assert!(parse_session_timezone_value("AB-2").is_none());
        assert!(parse_session_timezone_value("UTC2").is_none());
        assert!(parse_session_timezone_value("UTC-16").is_none());
        assert!(parse_session_timezone_value("UTC-2:99").is_none());
        assert!(parse_session_timezone_value("UTC-x").is_none());
        // 既有分支零扰动：带 DST 规则段与 IANA 名仍走原路径
        assert!(matches!(
            parse_timezone("PST8PDT").unwrap().0,
            PgTzSpec::Named(Tz::PST8PDT)
        ));
        assert!(matches!(
            parse_session_timezone_value("America/New_York").unwrap().0,
            PgTzSpec::Named(Tz::America__New_York)
        ));
    }

    #[test]
    fn session_zone_set_and_reset() {
        assert!(set_session_timezone_value("Europe/Moscow"));
        let winter = NaiveDate::from_ymd_opt(2001, 12, 27)
            .unwrap()
            .and_hms_opt(9, 5, 6)
            .unwrap();
        let (_, off, abbr) = session_timezone().to_local(winter);
        assert_eq!(off, 3 * 3600);
        assert_eq!(abbr, "MSK");
        reset_session_timezone();
        assert_eq!(session_timezone(), default_session_timezone());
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
