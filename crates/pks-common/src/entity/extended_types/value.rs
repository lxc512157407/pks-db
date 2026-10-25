//! ExtendedValue 类型与方法（自 extended_types.rs 1:1 下沉）：enum + impl + Display。

//! 扩展类型系统 - 新增类型的值表示和操作
//!
//! 为新增的类型（Date/Timestamp、Decimal、Enum、Array、Struct、UUID、Serial）
//! 提供值表示、序列化、反序列化和操作逻辑。

use super::super::field::FieldType;
use super::timezone::{PgTimeZone, parse_timezone, session_timezone};
use chrono::Datelike;
use serde::{Deserialize, Serialize};
use std::fmt;


/// 扩展值类型 - 支持所有新类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ExtendedValue {
    // 原有基础类型
    I64(i64),
    F64(f64),
    String(String),
    Bool(bool),
    Bytes(Vec<u8>),
    Json(serde_json::Value),

    // 🎯 新增：日期时间类型（P0 优先级）
    /// 日期类型（YYYY-MM-DD）
    Date(i32), // 存储为自 1970-01-01 的天数
    /// 时间戳类型（秒级精度）
    Timestamp(i64),
    /// 时间戳类型（毫秒级精度）
    TimestampMs(i64),

    // 🎯 新增：精确数值类型（P0 优先级）
    /// 定点数类型（高精度数值，金融场景）
    /// 存储为：符号位 + 精度 + 数值字符串
    Decimal {
        precision: u8,
        scale: u8,
        value: String, // 存储为字符串以保证精度
    },

    // 🎯 新增：枚举类型（P1 优先级）
    /// 枚举值
    Enum(String),

    // 🎯 新增：数组类型（P2 优先级）
    /// 数组值
    Array(Vec<ExtendedValue>),

    // 🎯 新增：结构体类型（P2 优先级）
    /// 结构体值（键值对）
    Struct(Vec<(String, ExtendedValue)>),

    // 🎯 新增：UUID 类型（P3 优先级）
    /// UUID 值（16 字节）
    Uuid([u8; 16]),

    // 🎯 新增：序列类型（P3 优先级）
    /// 序列值（自增 ID）
    Serial(i64),
}

impl ExtendedValue {
    /// 创建日期值（YYYY-MM-DD 格式）
    pub fn date(year: i32, month: u32, day: u32) -> Result<Self, String> {
        // 审计 11 🟠-2：原「每月30天+无闰年」手算错误。改用 chrono 格里高利历转换
        let naive = chrono::NaiveDate::from_ymd_opt(year, month, day)
            .ok_or_else(|| format!("Invalid date: {}-{:02}-{:02}", year, month, day))?;
        // 1970-01-01 恒为合法日期（None 分支不可达），用 unwrap_or(0) 消除 panic 家族调用
        let days_since_epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
            .map(|epoch| (naive - epoch).num_days())
            .unwrap_or(0) as i32;
        Ok(ExtendedValue::Date(days_since_epoch))
    }

    /// ISO 日期串 "YYYY-MM-DD" → 自纪元天数（Arrow Date32 同构）。
    /// 写路径类型边界转换：schema 为 Date 的列收到字符串字面量（SQL INSERT 的
    /// `'2019-01-02'` 经 JSON 到 CompactValue::SmallStr）时转成 days 存储；
    /// 非法格式返回 None（调用方标 null 位，不静默清零——与 Decimal 列脏值同语义）。
    pub fn iso_date_to_days(s: &str) -> Option<i32> {
        let d = chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()?;
        chrono::NaiveDate::from_ymd_opt(1970, 1, 1).map(|e| (d - e).num_days() as i32)
    }

    /// ISO 时间戳串 "YYYY-MM-DD[ T]HH:MM:SS" → 自纪元秒数。
    /// 与 [iso_date_to_days] 同一写路径边界（Timestamp 列收字符串字面量）。
    /// 无时区后缀按 UTC 解析；非法格式返回 None。
    pub fn iso_ts_to_secs(s: &str) -> Option<i64> {
        let t = s.trim().to_string();
        // horology 批：紧凑/点斜杠/带偏移形态先规范化（None=非该族原样走下述解析）
        let t = Self::normalize_pg_timestamp_text(&t).unwrap_or(t);
        let t = t.trim();
        // 三种形态依次尝试：空格分隔 / ISO T 分隔 / 纯日期（DATE 隐式转 TIMESTAMP 取零点）
        let naive = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S"))
            .ok()
            .or_else(|| {
                chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
            })?;
        Some(naive.and_utc().timestamp())
    }

    /// PG 紧凑时间戳文本规范化（plan64 horology 批）：
    /// `YYYYMMDD[ T]HHMMSS[.f][±HH[:MM]]` → 标准 ISO 形态（偏移剥成 UTC 折算）。
    /// 兼容点/斜杠分隔日期（`2001.12.27` / `2001/12/27`——PG 输入格式族）。
    /// 返回 None = 不受理（调用方原样交下游诚实报错）。
    /// 语料锚：horology.slt `timestamp with time zone '20011227 040506+08'` 等。
    pub fn normalize_pg_timestamp_text(s: &str) -> Option<String> {
        let t = s.trim();
        // ⓪ horology 续批：`allballs` = 00:00:00（PG 特殊词）
        if t.eq_ignore_ascii_case("allballs") {
            return Some("1970-01-01 00:00:00".to_string());
        }
        // ⓪' Julian 时间戳族：`J<JD>[.f][±HH]` / `J<JD>[ T]HHMMSS[.f][±HH]`
        //（J2452271 = 2001-12-27；.5 = 当日 12:00；horology.slt 7 条实锚。
        // J 前缀 + 7 位起数字，与 date 语境 J2451181 同族但此处带时间/偏移）
        if let Some(rest) = t.strip_prefix(['J', 'j']) {
            if let Some(iso) = normalize_julian_timestamp(rest) {
                return Some(iso);
            }
        }
        // ⓪''' plan70 ① horology：BC 后缀年号（4714 BC → 年 -4713；PG 天文记年：
        // 1 BC = 年 0，故 bc_year → -(bc_year - 1)）。仅受理数值/ISO 形态
        //（`Jan 1, 4713 BC` 月名 BC 属 interval 加法超 chrono 表示域深坑，不受理）。
        if let Some(iso) = parse_bc_date_to_iso(t) {
            return Some(format!("{iso} 00:00:00"));
        }
        // ① 剥尾部时区偏移（±HH / ±HHMM / ±HH:MM / Z）
        let (body, offset_secs) = parse_tz_offset(t)?;
        // ①b 命名时区后缀（plan65 S1：MSK / PST8PDT / America/New_York /
        // `MET DST`——显式时区按 tzdb 规则折算 UTC）
        let (body, named_zone, dst) = split_named_zone(body);
        // ①' `日期 allballs` = 该日 00:00:00（PG 特殊词，horology.slt 实锚）
        if let Some(date_part) = body
            .strip_suffix(" allballs")
            .or_else(|| body.strip_suffix(" ALLBALLS"))
        {
            let naive = chrono::NaiveDate::parse_from_str(date_part.trim(), "%Y-%m-%d").ok()?;
            return Some(naive.format("%Y-%m-%d 00:00:00").to_string());
        }
        // ② 分隔符归一：`.`/`/` → `-`——**只对日期段**（首个空格/T 之前）；
        // 时间段的 `.` 是亚秒小数点必须保留（首版全串替换吃掉 .789，测试实锚）
        let split_at = body
            .find(|c| c == ' ' || c == 'T')
            .unwrap_or(body.len());
        let mut norm = String::with_capacity(body.len());
        for (pos, c) in body.char_indices() {
            let is_date_sep = (c == '.' || c == '/') && pos < split_at;
            norm.push(if is_date_sep { '-' } else { c });
        }
        // ③ 紧凑 → 标准：YYYYMMDD[ T]HHMMSS[.f]
        let b = norm.as_bytes();
        let iso = if let Some(dt) = parse_flexible_datetime(body) {
            // plan65 S1：PG 灵活输入形态（asctime/月份名/日序/12 小时制）
            dt.format("%Y-%m-%d %H:%M:%S%.f").to_string()
        } else if b.len() >= 15
            && b[..8].iter().all(|c| c.is_ascii_digit())
            && (b[8] == b' ' || b[8] == b'T')
            && b[9..15].iter().all(|c| c.is_ascii_digit())
        {
            // 15 位起的扩展：`.ffffff` 小数尾（`20011227T040506.789+08` 剥
            // 偏移后剩 `.789`——take_while 到串尾，非 `:` 截断）
            let frac: &str = if b.len() > 15 && b[15] == b'.' {
                &norm[15..]
            } else {
                ""
            };
            format!(
                "{}-{}-{} {}:{}:{}{}",
                &norm[..4],
                &norm[4..6],
                &norm[6..8],
                &norm[9..11],
                &norm[11..13],
                &norm[13..15],
                if frac.starts_with('.') { frac } else { "" }
            )
        } else if b.len() == 8 && b.iter().all(|c| c.is_ascii_digit()) {
            // 纯日期紧凑 YYYYMMDD
            format!("{}-{}-{}", &norm[..4], &norm[4..6], &norm[6..8])
        } else if b.len() >= 19
            && b[4] == b'-'
            && b[7] == b'-'
            && (b[10] == b' ' || b[10] == b'T')
            && b[13] == b':'
            && b[16] == b':'
        {
            // 已是标准 ISO（含 .f 尾）原样
            norm.clone()
        } else {
            return None;
        };
        // ④ 时区折算 UTC：命名时区按 tzdb 规则，固定偏移按秒折算
        if let Some(zone) = named_zone {
            let dt = chrono::NaiveDateTime::parse_from_str(&iso, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(&iso, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                })?;
            let utc = if dst {
                zone.dst_forced_local_to_utc(dt)?
            } else {
                zone.local_to_utc(dt)?
            };
            return Some(utc.format("%Y-%m-%d %H:%M:%S%.f").to_string());
        }
        if offset_secs == 0 {
            Some(iso)
        } else {
            let dt = chrono::NaiveDateTime::parse_from_str(&iso, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(&iso, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                })?;
            let fixed = chrono::FixedOffset::east_opt(offset_secs)?;
            let shifted = dt - fixed;
            // 亚秒保留：%.f 在无小数时省略、有时输出（chrono 语义）
            Some(shifted.format("%Y-%m-%d %H:%M:%S%.f").to_string())
        }
    }

    /// 时间戳文本是否**自带**时区（偏移或命名区）——plan65 S1 写路径判据：
    /// 无显式时区的 timestamptz 按会话时区解释（PG 语义）。
    pub fn timestamp_has_explicit_zone(s: &str) -> bool {
        let t = s.trim();
        let (body, off) = match parse_tz_offset(t) {
            Some(x) => x,
            None => return true, // 形态异常按"带时区"处理，交下游诚实报错
        };
        if off != 0 || body.len() != t.len() {
            return true;
        }
        split_named_zone(body).1.is_some()
    }

    /// 朴素时间戳按**会话时区**解释 → UTC ISO 文本（plan65 S1 写路径）。
    /// 仅用于 `timestamp with time zone` 上下文；调用方先用
    /// [`Self::timestamp_has_explicit_zone`] 判定无显式时区。
    pub fn timestamp_apply_session_timezone(s: &str) -> Option<String> {
        let t = s.trim().to_string();
        let norm = Self::normalize_pg_timestamp_text(&t).unwrap_or(t);
        let dt = chrono::NaiveDateTime::parse_from_str(&norm, "%Y-%m-%d %H:%M:%S%.f")
            .ok()
            .or_else(|| {
                chrono::NaiveDate::parse_from_str(&norm, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
            })?;
        let utc = session_timezone().local_to_utc(dt)?;
        Some(utc.format("%Y-%m-%d %H:%M:%S%.f").to_string())
    }

    /// plan65 S1：timestamptz 上下文的时间戳文本 → UTC ISO 文本。
    ///
    /// 语义优先级（PG）：
    /// 1. `epoch` → 1970-01-01 00:00:00Z；
    /// 2. 显式时区/偏移（`MSK`/`PST8PDT`/`MET DST`/`±HH:MM`/`±HHMM`/`Z`）
    ///    → 按 tzdb/偏移折算 UTC（`normalize_pg_timestamp_text` 同源）；
    /// 3. 特殊词（today/yesterday/tomorrow/now）或朴素时间文本 → 按会话
    ///    时区解释后折算 UTC。
    ///
    /// 返回 None = 不受理（调用方原样交下游报错；`infinity` 由调用方先拦）。
    pub fn resolve_pg_timestamptz_literal_at(
        s: &str,
        anchor: chrono::DateTime<chrono::Local>,
    ) -> Option<String> {
        let t = s.trim();
        if t.eq_ignore_ascii_case("epoch") {
            return Some("1970-01-01 00:00:00".to_string());
        }
        // plan65 S11：±infinity 同 timestamp（哨兵 ISO 文本，见
        // resolve_pg_timestamp_literal_at 注——Nanosecond 域内侧端点）。
        match t.to_ascii_lowercase().as_str() {
            "infinity" | "+infinity" => return Some("2262-04-11 23:47:15+00".to_string()),
            "-infinity" => return Some("1677-09-21 00:12:45+00".to_string()),
            _ => {}
        }
        // plan70 ① horology：allballs = 00:00:00；timestamptz 语境下 PG 将其解释为
        // **UTC 午夜**（非本地午夜）——`2001-12-27 allballs` 期望 Dec 26 16:00 PST
        // （= UTC 00:00:00）。朴素 `2001-12-27 00:00:00`（无 allballs 关键词）仍按
        // 会话时区解释，故此处仅当字面量含 allballs 才强制 UTC。
        {
            let low = t.to_ascii_lowercase();
            if let Some(cut) = low.find("allballs") {
                let date_part = t[..cut].trim();
                let naive_date = if date_part.is_empty() {
                    anchor.date_naive()
                } else {
                    chrono::NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()?
                };
                let naive = naive_date.and_hms_opt(0, 0, 0)?;
                return Some(naive.format("%Y-%m-%d %H:%M:%S%.f").to_string());
            }
        }
        // ② 显式时区/偏移 + 普通时间文本（仅显式时区才可在此返回 UTC——
        // 朴素文本 normalize 也会返回 Some，必须走 ③ 的会话时区解释）
        if Self::timestamp_has_explicit_zone(t)
            && let Some(iso) = Self::normalize_pg_timestamp_text(t)
        {
            return Some(iso);
        }
        // ③ 特殊词 / 朴素时间文本 [+ 时区后缀]
        let (body, zone, dst) = split_named_zone(t);
        let (body, offset) = parse_tz_offset(body)?;
        let body = body.trim();
        let naive_iso = Self::resolve_pg_timestamp_literal_at(body, anchor)
            .or_else(|| Self::normalize_pg_timestamp_text(body))?;
        let naive = chrono::NaiveDateTime::parse_from_str(&naive_iso, "%Y-%m-%d %H:%M:%S%.f")
            .or_else(|_| {
                chrono::NaiveDate::parse_from_str(&naive_iso, "%Y-%m-%d")
                    .map(|d| d.and_hms_opt(0, 0, 0).unwrap_or_default())
            })
            .ok()?;
        let utc = if let Some(z) = zone {
            if dst {
                z.dst_forced_local_to_utc(naive)?
            } else {
                z.local_to_utc(naive)?
            }
        } else if offset != 0 {
            naive - chrono::Duration::seconds(offset as i64)
        } else {
            session_timezone().local_to_utc(naive)?
        };
        Some(utc.format("%Y-%m-%d %H:%M:%S%.f").to_string())
    }

    /// [`Self::resolve_pg_timestamptz_literal_at`] 的语句级时钟便捷入口。
    pub fn resolve_pg_timestamptz_literal(s: &str) -> Option<String> {
        Self::resolve_pg_timestamptz_literal_at(s, chrono::Local::now())
    }

    /// ISO 时间戳串 "YYYY-MM-DD[ T]HH:MM:SS[.ffffff]" → 自纪元**微秒**数
    /// （plan54 D4 配套，2026-09-22：亚秒字面量不再丢失；与 [iso_ts_to_secs]
    /// 同一写路径边界，格式集相同。无时区后缀按 UTC 解析；非法格式 None）。
    pub fn iso_ts_to_micros(s: &str) -> Option<i64> {
        let t = s.trim().to_string();
        // horology 批：紧凑/点斜杠/带偏移形态先规范化（与 secs 版同源）
        let t = Self::normalize_pg_timestamp_text(&t).unwrap_or(t);
        let t = t.trim();
        let naive = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S%.f")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f"))
            .ok()
            .or_else(|| {
                chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
            })?;
        Some(naive.and_utc().timestamp_micros())
    }

    /// 时间串 "HH:MM[:SS[.ffffff]]"（兼容 12 小时 `HH:MM:SS AM/PM`）→ 当天
    /// 微秒。Time 列写路径边界转换（schema 为 Time 的列收字符串字面量）与
    /// read_csv 时间列提升共用（2026-09-15 type_detection TIME 实锤）。
    /// 非法格式返回 None（调用方标 null 位，与 Date/Timestamp 列脏值同语义）。
    pub fn time_str_to_us(s: &str) -> Option<i64> {
        let t = Self::normalize_pg_time_text(s);
        let naive = chrono::NaiveTime::parse_from_str(&t, "%H:%M:%S%.f")
            .or_else(|_| chrono::NaiveTime::parse_from_str(&t, "%H:%M"))
            .or_else(|_| chrono::NaiveTime::parse_from_str(&t, "%I:%M:%S %p"))
            .or_else(|_| chrono::NaiveTime::parse_from_str(&t, "%I:%M %p"))
            .ok()?;
        use chrono::Timelike as _;
        Some(naive.num_seconds_from_midnight() as i64 * 1_000_000 + naive.nanosecond() as i64 / 1_000)
    }

    /// PG time 文本规范化（plan64 horology 批）：`HHMMSS[.f]` 紧凑 /
    /// `T` 前缀（`T04:05:06`）/ 尾部时区偏移（`04:05:06.789+08`——timetz→
    /// time 语义，PG 7.4 起接受并丢偏移）→ 标准 `HH:MM[:SS[.f]]`。
    /// 已是标准形态的零扰动；无法识别原样返回（调用方诚实报错）。
    /// 语料锚：horology.slt `time without time zone '040506.789+08'` 等 11 条。
    pub fn normalize_pg_time_text(s: &str) -> String {
        let t = s.trim();
        // ① 剥 T 前缀（`T04:05:06` / `T040506`）
        let t = t
            .strip_prefix(['T', 't'])
            .filter(|rest| !rest.is_empty() && rest.as_bytes()[0].is_ascii_digit())
            .unwrap_or(t);
        // ② 剥尾部时区偏移：`...+HH` / `...-HH`（偏移在最后 3 字节且前面
        //    是时间体）；带分钟偏移 `+HH:MM` 同剥
        let b = t.as_bytes();
        let cut = if b.len() > 3 {
            let last = b[b.len() - 3];
            if (last == b'+' || last == b'-')
                && b[b.len() - 2..].iter().all(|c| c.is_ascii_digit())
            {
                Some(b.len() - 3)
            } else if b.len() > 6 {
                let k = b.len() - 6;
                if (b[k] == b'+' || b[k] == b'-')
                    && b[k + 1..].iter().all(|c| c.is_ascii_digit() || *c == b':')
                {
                    Some(k)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let t = cut.map(|k| &t[..k]).unwrap_or(t);
        // ③ 紧凑 HHMMSS[.f]（无冒号全数字时间体：HHMM / HHMMSS / HHMMSS.f）
        if !t.contains(':') {
            let (hms, frac) = match t.find('.') {
                Some(p) => (&t[..p], &t[p..]), // 含点（".789"）
                None => (t, ""),
            };
            if hms.len() == 6 && hms.bytes().all(|c| c.is_ascii_digit()) {
                return format!("{}:{}:{}{}", &hms[0..2], &hms[2..4], &hms[4..6], frac);
            }
            if hms.len() == 4 && hms.bytes().all(|c| c.is_ascii_digit()) {
                return format!("{}:{}", &hms[0..2], &hms[2..4]);
            }
        }
        t.to_string()
    }

    /// 创建时间戳值（当前时间戳）
    pub fn timestamp_now() -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        ExtendedValue::Timestamp(duration.as_secs() as i64)
    }

    /// plan64 时钟基建：PG Timestamp 特殊字面量 → 规范化 ISO 文本。
    ///
    /// 返回 None = 非特殊字面量（普通 ISO 文本/带时区后缀形态，调用方原样
    /// 走 iso_ts 解析）。语料锚：pg-regress timestamptz.slt 17 条（today/
    /// yesterday/tomorrow/'now'/epoch；'tomorrow EST'/'zulu' 等时区后缀形态
    /// 属时区深水区，本层不受理；±infinity 由调用方直接产 i64 哨兵）。
    pub fn resolve_pg_timestamp_literal(s: &str) -> Option<String> {
        Self::resolve_pg_timestamp_literal_at(s, chrono::Local::now())
    }

    /// 同上，但由调用方提供**语句级时钟锚点**——PG 的特殊字面量在语句开始
    /// 时刻求值（同一语句内多个 `now` 共享同一时刻）。查询侧改写器
    /// （`rewrite_temporal_special`）一次调用只取一次 `Local::now()`，此入口
    /// 保证语句内一致性；写入侧 INSERT 矫正层仍用 `resolve_pg_timestamp_literal`。
    pub fn resolve_pg_timestamp_literal_at(
        s: &str,
        anchor: chrono::DateTime<chrono::Local>,
    ) -> Option<String> {
        let t = s.trim();
        match t.to_ascii_lowercase().as_str() {
            "epoch" => Some("1970-01-01 00:00:00".to_string()),
            // plan65 S11：timestamp ±infinity → 可排序哨兵 ISO 文本（与 date
            // 批同款策略；Arrow cast 拒 'Infinity' 原文）。哨兵取 Arrow
            // Nanosecond cast 域**内侧**端点（1677-09-21 ~ 2262-04-11；
            // 域端点本体仍 Overflow，实测 2262-04-11 23:59:59 被 Arrow 拒）。
            // 读侧渲染回 "infinity" 由 to_json 的 TS_SENTINEL_INF_SECS 承接；
            // 普通查询直显哨兵日期——挂账（date 'Infinity' 同款诚实边界）。
            "infinity" | "+infinity" => Some("2262-04-11 23:47:15".to_string()),
            "-infinity" => Some("1677-09-21 00:12:45".to_string()),
            "today" | "yesterday" | "tomorrow" => {
                let base = anchor.date_naive();
                let d = match t.to_ascii_lowercase().as_str() {
                    "yesterday" => base - chrono::Duration::days(1),
                    "tomorrow" => base + chrono::Duration::days(1),
                    _ => base,
                };
                d.and_hms_opt(0, 0, 0)
                    .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
            }
            "now" => Some(anchor.format("%Y-%m-%d %H:%M:%S").to_string()),
            _ => None,
        }
    }

    /// plan64 日期批：PG date 特殊输入格式 → ISO 日期文本（无歧义子集）。
    ///
    /// 受理形态（pg-regress date.slt 实锚，均跨 datestyle 段值全同）：
    /// - 月份名族：`January 8, 1999` / `Jan-08-1999` / `08-Jan-1999` /
    ///   `1999-Jan-08` / `08 Jan 1999` / `Jan 08 1999`（月名前缀三字区分）
    /// - Julian 日：`J2451187`（自公元前 4712-01-01 起的连续日序）
    /// - 8 位紧凑：`19990108`
    /// - 6 位紧凑 `990108` **不受理**（ymd/dmy 歧义：语料 ymd 段 1999-01-08
    ///   但 dmy 段 error——跨段矛盾，须 DateStyle 会话变量才可判定）。
    /// 斜杠/三段数字（`1/8/1999`/`01/02/03`）同理不受理（datestyle 依赖）。
    /// BC 后缀不受理（两段 error 一段成功，期望矛盾）。
    /// 返回 None = 不受理（调用方原样交下游诚实报错）。
    pub fn parse_pg_date_literal(s: &str) -> Option<String> {
        let t = s.trim();
        // plan64 日期批续：±infinity → 可排序哨兵 ISO 文本。哨兵取 DF/Arrow
        // Date32 cast 可解析域端点：+9999-12-31 / -0001-01-01（DF 拒 5 位
        // 年份与 0000，实测 YEAR-PROBE 锚）。正常业务数据不可达上界；负向
        // 哨兵 0001-01-01 与极端历史数据（公元 1 年 1 月 1 日）理论碰撞，
        // 记账（语料无此数据）。`'infinity'::date > 'today'::date` 比较语义
        // 成立；`+infinity` 归一 infinity（PG 同义）。诚实边界：读侧渲染回
        // "infinity" 文本挂账。
        match t.to_ascii_lowercase().as_str() {
            "infinity" | "+infinity" => return Some("9999-12-31".to_string()),
            "-infinity" => return Some("0001-01-01".to_string()),
            _ => {}
        }
        if t.len() < 6 {
            return None;
        }
        let up = t.to_ascii_uppercase();
        // Julian 日：J + 连续数字
        if let Some(rest) = up.strip_prefix('J')
            && rest.len() >= 7
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            let jd: i64 = rest.parse().ok()?;
            // Julian Day Number → 公历（JDN 0 = 公元前 4713-01-01 中午起算；
            // date 语义取 JDN 当日：days_since_epoch = jd - 2440588）
            let days = jd - 2_440_588;
            return chrono::NaiveDateTime::from_timestamp_opt(days * 86_400, 0).map(|dt| {
                dt.format("%Y-%m-%d").to_string()
            });
        }
        // 8 位紧凑 YYYYMMDD
        if t.len() == 8
            && t.bytes().all(|b| b.is_ascii_digit())
        {
            let (y, m, d) = (&t[..4], &t[4..6], &t[6..8]);
            return Self::valid_ymd(y, m, d);
        }
        // 月份名族：token 化后含三字以上月名前缀的形态
        const MONTHS: [&str; 12] = [
            "JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE", "JULY",
            "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER",
        ];
        let tokens: Vec<String> = up
            .split(|c: char| !(c.is_ascii_alphanumeric()))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if tokens.len() == 3 {
            // 月名 token = 前缀 ≥3 字符命中月名表（JAN/JANUARY 均可）且非
            // 纯数字（防 6 位紧凑数字误入月名分支）
            let month_idx = tokens.iter().position(|tk| {
                tk.len() >= 3
                    && !tk.bytes().all(|b| b.is_ascii_digit())
                    && MONTHS.iter().any(|mname| mname.starts_with(tk.as_str()))
            });
            if let Some(mi) = month_idx {
                let month = 1 + MONTHS
                    .iter()
                    .position(|mname| mname.starts_with(tokens[mi].as_str()))?;
                let others: Vec<&String> = tokens
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != mi)
                    .map(|(_, tk)| tk)
                    .collect();
                // 年/日 token 无序（`Jan-08-1999` / `1999-Jan-08`）：4 位为年、
                // 1-2 位为日；否则不受理
                let (y_tok, d_tok) = match (others[0].len(), others[1].len()) {
                    (4, 1..=2) => (others[0].as_str(), others[1].as_str()),
                    (1..=2, 4) => (others[1].as_str(), others[0].as_str()),
                    _ => return None,
                };
                return Self::valid_ymd_num(
                    y_tok.parse().ok()?,
                    month as u32,
                    d_tok.parse().ok()?,
                );
            }
        }
        None
    }

    /// parse_pg_date_literal 辅助：字符串年月日 → ISO（非法月/日 None）。
    fn valid_ymd(y: &str, m: &str, d: &str) -> Option<String> {
        Self::valid_ymd_num(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)
    }

    /// parse_pg_date_literal 辅助：数值年月日 → ISO（chrono 校验合法性）。
    fn valid_ymd_num(y: i32, m: u32, d: u32) -> Option<String> {
        chrono::NaiveDate::from_ymd_opt(y, m, d)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
    }

    /// 确定性时间默认表达式求值（plan60 G-07，2026-10-02）。
    ///
    /// `FieldDef.default_expr`（规范形：`CURRENT_TIMESTAMP` / `CURRENT_DATE` /
    /// `CURRENT_TIME` / `NOW`）在 INSERT 缺列填充时刻调用——SQL 标准要求函数
    /// 默认值按行插入时刻求值。输出为对应 ISO 字符串（写路径经
    /// `iso_ts_to_secs` / `iso_date_to_days` / `time_str_to_us` 同链解析，
    /// 与普通 INSERT 字符串字面量完全同构，无需新增编码分支）。
    /// 未知表达式返回 None（调用方按"无默认"走 NOT NULL 校验）。
    pub fn eval_default_expr(expr: &str) -> Option<serde_json::Value> {
        let now = chrono::Utc::now().naive_utc();
        match expr.trim().to_ascii_uppercase().as_str() {
            "CURRENT_TIMESTAMP" | "NOW" => {
                Some(serde_json::json!(now.format("%Y-%m-%d %H:%M:%S").to_string()))
            }
            "CURRENT_DATE" => Some(serde_json::json!(now.format("%Y-%m-%d").to_string())),
            "CURRENT_TIME" => Some(serde_json::json!(now.format("%H:%M:%S").to_string())),
            _ => None,
        }
    }

    /// 创建 Decimal 值
    pub fn decimal(precision: u8, scale: u8, value: &str) -> Result<Self, String> {
        // 验证精度设置
        if precision == 0 || precision > 38 {
            return Err(format!("Invalid precision: {}, must be 1-38", precision));
        }
        if scale >= precision {
            return Err(format!("Invalid scale: {}, must be < precision", scale));
        }

        // 验证数值格式
        if !Self::is_valid_decimal(value, scale) {
            return Err(format!(
                "Invalid decimal value: {} for scale {}",
                value, scale
            ));
        }

        Ok(ExtendedValue::Decimal {
            precision,
            scale,
            value: value.to_string(),
        })
    }

    /// 验证 decimal 字符串是否有效
    fn is_valid_decimal(value: &str, scale: u8) -> bool {
        // 审计 11 🟠-3：原 split('.')+逐字符校验接受空串/单点/1-2/--。改用状态机强制 [+-]?\d+(\.\d+)?
        let bytes = value.as_bytes();
        if bytes.is_empty() {
            return false;
        }
        let mut i = 0;
        if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
            i += 1;
        }
        let int_start = i;
        while bytes.get(i).is_some_and(|b| b.is_ascii_digit()) {
            i += 1;
        }
        if i == int_start {
            return false;
        } // 缺整数数字：""/"-"/"."/"+" 均拒
        if i < bytes.len() {
            if bytes.get(i).copied() != Some(b'.') {
                return false;
            } // 整数后非点：1-2/1a
            i += 1;
            let frac_start = i;
            while bytes.get(i).is_some_and(|b| b.is_ascii_digit()) {
                i += 1;
            }
            if i == frac_start {
                return false;
            } // 点后无数字：1.
            if (i - frac_start) > scale as usize {
                return false;
            }
        }
        i == bytes.len() // 必须消费完整串（拒 1.2.3/1.2x）
    }

    /// 创建 UUID 值
    pub fn uuid(uuid_str: &str) -> Result<Self, String> {
        // 解析 UUID 字符串格式 "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
        let bytes = Self::parse_uuid(uuid_str)?;
        Ok(ExtendedValue::Uuid(bytes))
    }

    /// 解析 UUID 字符串
    fn parse_uuid(uuid_str: &str) -> Result<[u8; 16], String> {
        let hex_str: String = uuid_str.chars().filter(|c| *c != '-').collect();

        if hex_str.len() != 32 {
            return Err(format!("Invalid UUID length: {}", hex_str.len()));
        }

        let mut bytes = [0u8; 16];
        for i in 0..16 {
            // len==32 已校验，切片恒在界内；get 双保险消除 panic 家族调用
            let Some(byte_str) = hex_str.get(i * 2..i * 2 + 2) else {
                return Err(format!("Invalid UUID length: {}", hex_str.len()));
            };
            let v = u8::from_str_radix(byte_str, 16)
                .map_err(|e| format!("Invalid UUID byte: {}", e))?;
            // i<16 恒在数组界内，get_mut 双保险消除 panic 家族索引
            if let Some(slot) = bytes.get_mut(i) {
                *slot = v;
            }
        }

        Ok(bytes)
    }

    /// 格式化为字符串（用于显示和调试）
    pub fn to_display_string(&self) -> String {
        match self {
            ExtendedValue::I64(v) => v.to_string(),
            ExtendedValue::F64(v) => v.to_string(),
            ExtendedValue::String(v) => v.clone(),
            ExtendedValue::Bool(v) => v.to_string(),
            ExtendedValue::Date(days) => {
                // 审计 11 🟠-2：原 days/365 手算会还原出不存在的日期，改用 chrono 反推
                // epoch 兜底 1970-01-01（None 分支不可达），失败时原样回退 epoch+days
                let date = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
                    .unwrap_or_default()
                    .checked_add_signed(chrono::Duration::days(*days as i64))
                    .unwrap_or_default();
                format!("{}", date.format("%Y-%m-%d"))
            }
            ExtendedValue::Timestamp(secs) => {
                use std::time::{Duration, UNIX_EPOCH};
                if *secs < 0 {
                    return format!("Invalid negative timestamp: {} seconds", secs);
                }
                let datetime = UNIX_EPOCH + Duration::from_secs(*secs as u64);
                format!("{:?}", datetime) // 简化格式
            }
            ExtendedValue::TimestampMs(ms) => {
                use std::time::{Duration, UNIX_EPOCH};
                if *ms < 0 {
                    return format!("Invalid negative timestamp: {} milliseconds", ms);
                }
                let datetime = UNIX_EPOCH + Duration::from_millis(*ms as u64);
                format!("{:?}", datetime) // 简化格式
            }
            ExtendedValue::Decimal {
                precision: _,
                scale: _,
                value,
            } => value.clone(),
            ExtendedValue::Enum(v) => v.clone(),
            ExtendedValue::Array(arr) => {
                let inner: Vec<String> = arr.iter().map(|v| v.to_display_string()).collect();
                format!("[{}]", inner.join(", "))
            }
            ExtendedValue::Struct(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.to_display_string()))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
            ExtendedValue::Uuid(bytes) => {
                // 标准 UUID 格式 8-4-4-4-12 hex = 4-2-2-2-6 字节分组（共 16 字节）。
                // 直接按 4-2-2-2-6 索引 bytes（原 chunks(4) 切分错误致 groups[4] 越界）。
                if bytes.len() < 16 {
                    return format!("<uuid: {} bytes>", bytes.len());
                }
                format!(
                    "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                    bytes[0],
                    bytes[1],
                    bytes[2],
                    bytes[3],
                    bytes[4],
                    bytes[5],
                    bytes[6],
                    bytes[7],
                    bytes[8],
                    bytes[9],
                    bytes[10],
                    bytes[11],
                    bytes[12],
                    bytes[13],
                    bytes[14],
                    bytes[15]
                )
            }
            ExtendedValue::Serial(v) => v.to_string(),
            ExtendedValue::Bytes(bytes) => format!("<{} bytes>", bytes.len()),
            ExtendedValue::Json(value) => serde_json::to_string_pretty(value).unwrap_or_default(),
        }
    }

    /// 获取类型信息
    pub fn get_type(&self) -> FieldType {
        match self {
            ExtendedValue::I64(_) => FieldType::I64,
            ExtendedValue::F64(_) => FieldType::F64,
            ExtendedValue::String(_) => FieldType::String,
            ExtendedValue::Bool(_) => FieldType::Bool,
            ExtendedValue::Bytes(_) => FieldType::Bytes,
            ExtendedValue::Json(_) => FieldType::Json,
            ExtendedValue::Date(_) => FieldType::Date,
            ExtendedValue::Timestamp(_) | ExtendedValue::TimestampMs(_) => FieldType::Timestamp,
            ExtendedValue::Decimal {
                precision, scale, ..
            } => FieldType::Decimal {
                precision: *precision,
                scale: *scale,
            },
            ExtendedValue::Enum(_) => FieldType::Enum {
                values: vec![],
                is_set: false,
            }, // 需要外部提供
            ExtendedValue::Array(_) => FieldType::Array {
                element_type: Box::new(FieldType::String), // 默认
                length: None,
            },
            ExtendedValue::Struct(_) => FieldType::Struct { fields: vec![] }, // 需要外部提供
            ExtendedValue::Uuid(_) => FieldType::Uuid,
            ExtendedValue::Serial(_) => FieldType::Serial,
        }
    }
}

impl fmt::Display for ExtendedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_display_string())
    }
}

/// normalize_pg_timestamp_text 辅助：剥尾部时区偏移。
/// 返回 (剥后的时间体, 偏移秒数)；无偏移 = (原文, 0)；无法解析的偏移形
/// 态（非 ±HH[:MM]/Z）返回 None（整串不受理，诚实报错）。
fn parse_tz_offset(s: &str) -> Option<(&str, i32)> {
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    // 纯日期形态（`1997-01-02` 末尾 `-02` 不是偏移！）——先判死，防日期
    // 日段被 ±HH 分支误吞（plan65 S1 实锚：timestamptz.slt 日期字面量）
    if chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").is_ok()
        || chrono::NaiveDate::parse_from_str(s.trim(), "%Y%m%d").is_ok()
    {
        return Some((s, 0));
    }
    // Z 后缀（UTC）
    if b[b.len() - 1] == b'Z' || b[b.len() - 1] == b'z' {
        return Some((&s[..b.len() - 1], 0));
    }
    // ±HHMM（末 5 字节、独立 token；PG 的 `-0800` 形态）。域守卫：
    // 时 ≤15、分 <60——防把年份 `-0097` 误当偏移。
    if b.len() > 5 {
        let k = b.len() - 5;
        let sign = b[k];
        if (sign == b'+' || sign == b'-')
            && b[k + 1..].iter().all(|c| c.is_ascii_digit())
            && (k == 0 || b[k - 1].is_ascii_whitespace())
        {
            let hh: i32 = s[k + 1..k + 3].parse().ok()?;
            let mm: i32 = s[k + 3..k + 5].parse().ok()?;
            if hh <= 15 && mm < 60 {
                let secs = hh * 3600 + mm * 60;
                return Some((s[..k].trim_end(), if sign == b'-' { -secs } else { secs }));
            }
        }
    }
    // ±HH（末 3 字节）
    if b.len() > 3 {
        let k = b.len() - 3;
        let sign = b[k];
        if (sign == b'+' || sign == b'-')
            && b[k + 1..].iter().all(|c| c.is_ascii_digit())
        {
            let hh: i32 = s[k + 1..].parse().ok()?;
            if hh <= 15 {
                let secs = hh * 3600;
                return Some((&s[..k], if sign == b'-' { -secs } else { secs }));
            }
        }
        // ±HH:MM（末 6 字节）
        if b.len() > 6 {
            let k = b.len() - 6;
            let sign = b[k];
            if (sign == b'+' || sign == b'-')
                && b[k + 1] == b':'
                && b[k + 2..].iter().all(|c| c.is_ascii_digit())
                && b[k + 4] == b':'
                && b[k + 5..].iter().all(|c| c.is_ascii_digit())
            {
                let hh: i32 = s[k + 1..k + 3].parse().ok()?;
                let mm: i32 = s[k + 4..k + 6].parse().ok()?;
                let secs = hh * 3600 + mm * 60;
                return Some((&s[..k], if sign == b'-' { -secs } else { secs }));
            }
        }
    }
    Some((s, 0))
}

/// 剥尾部命名时区（plan65 S1）：`MSK` / `PST8PDT` / `America/New_York` /
/// `MET DST`（`DST` 修饰词随前一词一起消费）。未命中返回 (原文, None, false)；
/// 命中且显式带 `DST` 修饰词时第三分量 = true（强制夏令时偏移，plan70 ③）。
fn split_named_zone(body: &str) -> (&str, Option<PgTimeZone>, bool) {
    fn split_last(s: &str) -> (&str, &str) {
        match s.rfind(|c: char| c.is_whitespace()) {
            Some(i) => (&s[..i], s[i + 1..].trim()),
            None => ("", s),
        }
    }
    let t = body.trim_end();
    if t.is_empty() {
        return (t, None, false);
    }
    let (head, last) = split_last(t);
    if let Some(z) = parse_timezone(last) {
        return (head.trim_end(), Some(z), false);
    }
    // `MET DST`：DST 是修饰词，时区名在前一词；显式 DST 强制夏令时偏移
    if last.eq_ignore_ascii_case("DST") && !head.is_empty() {
        let (head2, ztok) = split_last(head);
        if let Some(z) = parse_timezone(ztok) {
            return (head2.trim_end(), Some(z), true);
        }
    }
    (t, None, false)
}

/// PG 灵活时间戳文本 → 朴素时刻（plan65 S1）。
///
/// 覆盖 timestamptz.slt 输入面的无歧义子集：ISO/紧凑、asctime（带/不带
/// 星期）、月份名短横线、日序 `YYYY.DDD`、12 小时制、MDY 数字段。
/// 无法解析返回 None（调用方原样交下游诚实报错）。
fn parse_flexible_datetime(body: &str) -> Option<chrono::NaiveDateTime> {
    use chrono::NaiveDateTime;
    // 顺序：具体形态在前（chrono 要求整串消费，形态间不会互相吞）
    const DATE_TIME_FORMATS: &[&str] = &[
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%a %b %d %H:%M:%S%.f %Y",
        "%b %d %H:%M:%S%.f %Y",
        "%b %d %I:%M:%S%p %Y",
        "%b %d %I:%M%p %Y",
        "%b-%d-%Y %H:%M:%S%.f",
        "%m-%d-%Y %H:%M:%S%.f",
        "%Y.%j %H:%M:%S%.f",
        "%Y%m%d %H%M%S%.f",
        "%Y%m%dT%H%M%S%.f",
        "%y%b%d %I:%M:%S%p",
        "%y%b%d %H:%M:%S",
        "%y/%m/%d %H:%M:%S",
    ];
    const DATE_FORMATS: &[&str] = &["%Y-%m-%d", "%m-%d-%Y", "%Y.%j", "%Y%m%d"];
    for fmt in DATE_TIME_FORMATS {
        if let Ok(dt) = NaiveDateTime::parse_from_str(body, fmt) {
            return Some(dt);
        }
    }
    for fmt in DATE_FORMATS {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(body, fmt) {
            return d.and_hms_opt(0, 0, 0);
        }
    }
    None
}

/// plan70 ① horology：剥 BC 后缀（`BC` / `B.C.` / `B.C`，大小写不敏感）。
/// 返回 (去后缀体, 是否 BC)；无 BC 后缀返回 (原文, false)。
fn split_bc(s: &str) -> (String, bool) {
    let t = s.trim();
    for suf in ["BC", "B.C.", "B.C", "bc", "b.c.", "b.c"] {
        if let Some(prefix) = t.strip_suffix(suf) {
            let p = prefix.trim();
            if !p.is_empty() {
                return (p.to_string(), true);
            }
        }
    }
    (t.to_string(), false)
}

/// plan70 ① horology：BC 日期 → ISO 日期（年号转换）。受理：
/// `4714-11-24 BC` / `47141124 BC` / `4714 BC`（bare）。月名 BC（`Jan 1, 4713 BC`）
/// 不受理（interval 加法超 chrono 表示域，属类型子系统深坑）。
/// 返回 None = 非 BC 或无法解析。
fn parse_bc_date_to_iso(s: &str) -> Option<String> {
    let (body, is_bc) = split_bc(s);
    if !is_bc {
        return None;
    }
    let body = body.trim();
    // ISO YYYY-MM-DD
    if let Ok(d) = chrono::NaiveDate::parse_from_str(body, "%Y-%m-%d") {
        let y = if is_bc { -(d.year() - 1) } else { d.year() };
        return chrono::NaiveDate::from_ymd_opt(y, d.month(), d.day())
            .map(|x| x.format("%Y-%m-%d").to_string());
    }
    // YYYYMMDD
    if body.len() == 8 && body.bytes().all(|c| c.is_ascii_digit()) {
        let y: i32 = body[..4].parse().ok()?;
        let m: u32 = body[4..6].parse().ok()?;
        let d: u32 = body[6..8].parse().ok()?;
        let y = if is_bc { -(y - 1) } else { y };
        return chrono::NaiveDate::from_ymd_opt(y, m, d)
            .map(|x| x.format("%Y-%m-%d").to_string());
    }
    // bare YYYY BC
    if body.bytes().all(|c| c.is_ascii_digit()) {
        let y: i32 = body.parse().ok()?;
        let y = if is_bc { -(y - 1) } else { y };
        return chrono::NaiveDate::from_ymd_opt(y, 1, 1)
            .map(|x| x.format("%Y-%m-%d").to_string());
    }
    None
}

/// `normalize_pg_timestamp_text` 辅助（horology 续批 + plan70 ①）：Julian 时间戳族。
/// 输入 = J 后的剩余体：`<JD>[.f][±HH]` / `<JD>[ T]HHMMSS[.f][±HH]`。
/// JD（Julian Day Number，整数日，PG 以 2440588 = 1970-01-01 00:00 为基准）→
/// epoch days = jd - 2440588；.f 小数日（.5 = 12h）；时间体覆盖当日时刻。
/// 偏移**直接附**在时间体后（如 `040506-08`，无空格）→ `parse_tz_offset_appended`
/// 解析；亚秒由 time normalize 保真（nanosecond 进位，不得被整数除法吞掉）。
/// 无法解析返回 None（调用方走后续常规路径）。
fn normalize_julian_timestamp(rest: &str) -> Option<String> {
    let t = rest.trim();
    // 尾部偏移紧贴数字（Julian 时间戳族形态），先试"无空白"偏移解析。
    let (body, offset_secs) = match parse_tz_offset_appended(t) {
        Some((b, o)) => (b, o),
        None => parse_tz_offset(t)?,
    };
    // 分离 JD 段与时间段（空格/T 分隔）
    let (jd_part, time_part) = match body.find([' ', 'T', 't']) {
        Some(p) => (&body[..p], Some(&body[p + 1..])),
        None => (body, None),
    };
    // JD 可含小数日（J2452271.5）
    let (jd_int, day_frac): (&str, f64) = match jd_part.find('.') {
        Some(p) => {
            let f: f64 = jd_part[p..].parse().ok()?;
            (&jd_part[..p], f)
        }
        None => (jd_part, 0.0),
    };
    if jd_int.is_empty() || !jd_int.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let jd: i64 = jd_int.parse().ok()?;
    if !(2_400_000..=3_000_000).contains(&jd) {
        return None; // 合理 JD 域（≈1600-3400 年）；其他视作非 Julian 形态
    }
    let mut secs = (jd - 2_440_588) * 86_400;
    secs += (day_frac * 86_400.0).round() as i64;
    // 时间体（紧凑 HHMMSS[.f] 复用 time normalize；标准 HH:MM:SS 直收）；
    // 亚秒用 nanosecond 进位，避免 `nanos/1e9` 整数除吞掉 .789。
    let mut nanos = 0i64;
    if let Some(tp) = time_part {
        let tn = crate::entity::ExtendedValue::normalize_pg_time_text(tp);
        let naive = chrono::NaiveTime::parse_from_str(&tn, "%H:%M:%S%.f")
            .or_else(|_| chrono::NaiveTime::parse_from_str(&tn, "%H:%M"))
            .ok()?;
        use chrono::Timelike as _;
        secs += naive.num_seconds_from_midnight() as i64;
        nanos = naive.nanosecond() as i64;
    }
    secs -= offset_secs as i64; // 偏移折算 UTC
    let dt = chrono::DateTime::from_timestamp(secs, nanos as u32)?;
    Some(dt.format("%Y-%m-%d %H:%M:%S%.f").to_string())
}

/// 剥**直接附**在时间体后的时区偏移（无空格分隔）：`040506-08` / `040506.789+08` /
/// `040506-0830` / `040506-08:30`。`parse_tz_offset` 要求偏移前为空白（防把年份
/// 误当偏移），Julian 时间戳族偏移紧贴数字，需独立解析。
fn parse_tz_offset_appended(s: &str) -> Option<(&str, i32)> {
    let b = s.as_bytes();
    if b.len() < 3 {
        return None;
    }
    // ±HHMM（末 5 字节）
    if b.len() > 5 {
        let k = b.len() - 5;
        let sign = b[k];
        if (sign == b'+' || sign == b'-') && b[k + 1..].iter().all(|c| c.is_ascii_digit()) {
            let hh: i32 = s[k + 1..k + 3].parse().ok()?;
            let mm: i32 = s[k + 3..k + 5].parse().ok()?;
            if hh <= 15 && mm < 60 {
                let secs = hh * 3600 + mm * 60;
                return Some((&s[..k], if sign == b'-' { -secs } else { secs }));
            }
        }
    }
    // ±HH（末 3 字节）
    {
        let k = b.len() - 3;
        let sign = b[k];
        if (sign == b'+' || sign == b'-') && b[k + 1..].iter().all(|c| c.is_ascii_digit()) {
            let hh: i32 = s[k + 1..].parse().ok()?;
            if hh <= 15 {
                let secs = hh * 3600;
                return Some((&s[..k], if sign == b'-' { -secs } else { secs }));
            }
        }
    }
    // ±HH:MM（末 6 字节）
    if b.len() > 6 {
        let k = b.len() - 6;
        let sign = b[k];
        if (sign == b'+' || sign == b'-')
            && b[k + 1] == b':'
            && b[k + 2..k + 4].iter().all(|c| c.is_ascii_digit())
            && b[k + 4] == b':'
            && b[k + 5..].iter().all(|c| c.is_ascii_digit())
        {
            let hh: i32 = s[k + 1..k + 3].parse().ok()?;
            let mm: i32 = s[k + 4..k + 6].parse().ok()?;
            let secs = hh * 3600 + mm * 60;
            return Some((&s[..k], if sign == b'-' { -secs } else { secs }));
        }
    }
    None
}
