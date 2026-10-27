//! PG 时间类型特殊字面量的**查询侧**改写（plan64 时钟二刀，2026-10-20）。
//!
//! 背景：sqlparser 把 `timestamp with time zone 'today'` 解析为 TypedString，
//! DataFusion 的 SqlToRel 将其翻成「字符串常量 → cast」，Arrow 的
//! `cast_utf8_to_timestamp` 不认识 PG 特殊字面量（today/yesterday/tomorrow/
//! now/epoch），执行期报 "Error parsing timestamp ..."。写入侧已由 executor
//! 的 INSERT 矫正层处理（时钟首刀），本模块补读侧（SELECT/WHERE 等任意语境）。
//!
//! 语义：PG 在**语句开始时刻**求值这些字面量——同一语句内多个 `now` 共享
//! 同一时刻。本改写每次调用只取一次时钟锚点（`resolve_pg_timestamp_literal_at`），
//! 与 PG 口径一致；写入侧 INSERT 层仍按行求值时刻解析（与 PG 的
//! `DEFAULT now()` 行级语义对齐）。
//!
//! 窄化边界（如实声明，不造假）：
//! - 只认 typed-string 前缀形态 `TIMESTAMP[(p)] [WITH|WITHOUT TIME ZONE] 'x'`、
//!   `TIMESTAMPTZ 'x'`、`DATE 'x'`，以及 postfix cast `'x'::<type>`；
//! - 只改特殊字面量内容（today/yesterday/tomorrow/now/epoch）；普通 ISO 文本、
//!   普通字符串常量零动作；
//! - `'tomorrow EST'`/`'zulu'` 等时区后缀形态属时区深水区，原样放行
//!   （DF 报真实解析错误 = 诚实拒绝）；
//! - ±infinity 不受理：写入侧哨兵编码（i64::MAX/MIN 秒）与读侧渲染尚无语义
//!   闭环，强行改写会制造「能跑但值不可对拍」的假象；
//! - `TIMESTAMP(p)` 的精度在命中改写时被丢弃：PKS 时间戳存储精度为秒，PG 的
//!   任意精度(0-6)在 DF 的 SqlToRel 本就不可表达（直接拒 TIMESTAMP(2)）；
//!   丢精度是「能执行」与「语法拒绝」之间不撒谎的选择（秒级值不丢）。
//! - 引号与注释感知：`'...'` 内部、`--` 行注释、`/* */` 块注释均不触发改写。

use pks_common::entity::ExtendedValue;

/// 命中改写的时间类型（canonical 输出形态）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TemporalKind {
    /// `timestamp`
    Timestamp,
    /// `timestamp with time zone` / `timestamptz`
    TimestampTz,
    /// `timestamp without time zone`
    TimestampNoTz,
    /// `date`
    Date,
    /// `interval`（plan64 interval 批：@ 量化语法 + ago + HH:MM 二段改写）
    Interval,
}

impl TemporalKind {
    fn canonical(self) -> &'static str {
        match self {
            TemporalKind::Timestamp => "timestamp",
            TemporalKind::TimestampTz => "timestamp with time zone",
            TemporalKind::TimestampNoTz => "timestamp without time zone",
            TemporalKind::Date => "date",
            TemporalKind::Interval => "interval",
        }
    }

    fn is_date(self) -> bool {
        matches!(self, TemporalKind::Date)
    }
}

/// 词边界：head 末尾不是标识符字符（字母/数字/下划线/$）。
fn boundary_ok(head: &str) -> bool {
    match head.as_bytes().last() {
        None => true,
        Some(c) => !(c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$'),
    }
}

/// 若 `s`（trim_end 后）以关键字 `kw` 结尾（大小写不敏感、词边界合法），
/// 返回去掉该关键字后的前缀。
fn strip_kw<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let t = s.trim_end();
    if t.len() < kw.len() {
        return None;
    }
    // 字节偏移必须落在 UTF-8 字符边界：非 ASCII 文本（如 win1252 语料的
    // U+FFFD）会让 len-kw.len() 落进多字节字符内部 → split_at panic
    //（BATCH-96 实证：collate.windows.win1252 INSERT 触发，worker 死亡
    // 表现为 60s 硬杀挂死）。
    let cut = t.len() - kw.len();
    if !t.is_char_boundary(cut) {
        return None;
    }
    let (head, tail) = t.split_at(cut);
    if tail.eq_ignore_ascii_case(kw) && boundary_ok(head) {
        Some(head)
    } else {
        None
    }
}

/// 从引号**之前**的文本末尾识别时间类型前缀。
///
/// 返回 `(类型起点字节偏移, 类型)`；起点 = 前缀关键字首字节在 `before` 中的
/// 位置（`before[..start]` 是类型关键字之前的文本）。
fn match_prefix(before: &str) -> Option<(usize, TemporalKind)> {
    if let Some(h) = strip_kw(before, "timestamptz") {
        return Some((h.len(), TemporalKind::TimestampTz));
    }
    if let Some(h) = strip_kw(before, "date") {
        return Some((h.len(), TemporalKind::Date));
    }
    // plan64 interval 批：`interval '@ 10 days'`（PG 传统量化语法——DF
    // interval 解析拒 @ 前缀/ago 后缀/HH:MM 二段，IW2-PROBE 实证）
    if let Some(h) = strip_kw(before, "interval") {
        return Some((h.len(), TemporalKind::Interval));
    }
    let mut cur = before;
    let mut tz: Option<bool> = None; // Some(true)=WITH, Some(false)=WITHOUT
    if let Some(h) = strip_kw(cur, "zone") {
        let h = strip_kw(h, "time")?;
        if let Some(h2) = strip_kw(h, "with") {
            cur = h2;
            tz = Some(true);
        } else if let Some(h2) = strip_kw(h, "without") {
            cur = h2;
            tz = Some(false);
        } else {
            return None;
        }
    }
    // 可选精度 `(p)`（命中后 canonical 丢弃精度，见模块头边界说明）。
    let t = cur.trim_end();
    if t.ends_with(')')
        && let Some(open) = t.rfind('(')
    {
        let inner = t[open + 1..t.len() - 1].trim();
        if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
            cur = &t[..open];
        }
    }
    let h = strip_kw(cur, "timestamp")?;
    let kind = match tz {
        Some(true) => TemporalKind::TimestampTz,
        Some(false) => TemporalKind::TimestampNoTz,
        None => TemporalKind::Timestamp,
    };
    Some((h.len(), kind))
}

/// 在 `s` 的起始处匹配 `::<type>` 中的类型部分（`::` 已剥掉）。
///
/// 返回 `(类型之后的位置, 类型)`。
fn match_type_at(s: &str) -> Option<(usize, TemporalKind)> {
    fn kw_at(s: &str, i: usize, kw: &str) -> Option<usize> {
        let end = i + kw.len();
        if end > s.len() || !s[i..end].eq_ignore_ascii_case(kw) {
            return None;
        }
        if end < s.len() {
            let c = s.as_bytes()[end];
            if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
                return None;
            }
        }
        Some(end)
    }
    fn skip_ws(s: &str, mut i: usize) -> usize {
        while i < s.len() && (s.as_bytes()[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        i
    }

    if let Some(e) = kw_at(s, 0, "timestamptz") {
        return Some((e, TemporalKind::TimestampTz));
    }
    if let Some(e) = kw_at(s, 0, "date") {
        return Some((e, TemporalKind::Date));
    }
    let mut i = kw_at(s, 0, "timestamp")?;
    // 可选精度
    let j = skip_ws(s, i);
    if j < s.len() && s.as_bytes()[j] == b'(' {
        let close = s[j..].find(')')? + j;
        let inner = s[j + 1..close].trim();
        if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        i = close + 1;
    }
    // 可选 WITH/WITHOUT TIME ZONE
    let k = skip_ws(s, i);
    let (after_w, with) = if let Some(e) = kw_at(s, k, "with") {
        (e, Some(true))
    } else if let Some(e) = kw_at(s, k, "without") {
        (e, Some(false))
    } else {
        return Some((i, TemporalKind::Timestamp));
    };
    let t = skip_ws(s, after_w);
    let e = kw_at(s, t, "time")?;
    let z = skip_ws(s, e);
    let end = kw_at(s, z, "zone")?;
    let kind = if with == Some(true) {
        TemporalKind::TimestampTz
    } else {
        TemporalKind::TimestampNoTz
    };
    Some((end, kind))
}

/// 字面量闭引号之后若是 `::type`，返回 `(消费到的位置, 类型)`。
fn match_postfix_tail(s: &str) -> Option<(usize, TemporalKind)> {
    let mut k = 0;
    while k < s.len() && (s.as_bytes()[k] as char).is_ascii_whitespace() {
        k += 1;
    }
    if !s[k..].starts_with("::") {
        return None;
    }
    k += 2;
    while k < s.len() && (s.as_bytes()[k] as char).is_ascii_whitespace() {
        k += 1;
    }
    let (used, kind) = match_type_at(&s[k..])?;
    Some((k + used, kind))
}

/// 从 ISO 时间戳文本取日期部分（首个空格之前）。
///
/// 不能用固定 `get(..10)`：负年 ISO（如 BC 折算的 `-4713-11-24 00:00:00`）
/// 日期段为 11 字符，`get(..10)` 会吞掉日的末位（`24`→`2`）——BC 日期
/// 静默错日（plan70 ③ 实锚）。两个来源函数均返回空格分隔的
/// `YYYY-MM-DD HH:MM:SS`，空格切分对正负年均正确。
fn iso_date_part(iso: &str) -> Option<String> {
    Some(iso.split(' ').next()?.to_string())
}

/// 解析特殊字面量内容为 ISO 文本；`date` 取日期部分。
fn resolve_iso(
    content: &str,
    kind: TemporalKind,
    anchor: chrono::DateTime<chrono::Local>,
) -> Option<String> {
    // plan64 日期批：date 语境先走无歧义特殊格式（月份名/Julian/8 位紧凑），
    // 未命中再走时间特殊词（today/now 等）。普通 ISO 文本两者皆 None 原样。
    if kind.is_date()
        && let Some(iso) = ExtendedValue::parse_pg_date_literal(content)
    {
        return Some(iso);
    }
    // plan65 S1：timestamptz 上下文——显式时区（MSK/PST8PDT/MET DST/偏移）、
    // 特殊词（today/now…）与朴素文本统一按会话时区折算 UTC（语义在
    // pks-common `resolve_pg_timestamptz_literal_at`，写路径同源）。
    if kind == TemporalKind::TimestampTz
        && let Some(iso) = ExtendedValue::resolve_pg_timestamptz_literal_at(content, anchor)
    {
        return Some(iso);
    }
    // plan64 interval 批：@ 量化语法规范化（interval.slt 语料形态）——
    // ① `@ ` 前缀剥除 ② 尾部 ` ago` → 全段取负 ③ 单词缩写展开（sec/min/
    // hour/hr/day/week/month/mon/year/yr → DF 认的全词）④ HH:MM 二段 →
    // HH:MM:00（DF 拒二段）。已合法形态（DF 认）零扰动返回 None 由调用方
    // 原样保留。
    if kind == TemporalKind::Interval
        && let Some(norm) = normalize_pg_interval_quantified(content)
    {
        return Some(norm);
    }
    // plan64 horology 批：timestamp 族先走紧凑/点斜杠/偏移规范化
    //（`20011227 040506+08` 族——Arrow cast 只认标准 ISO）
    if let Some(iso) = ExtendedValue::normalize_pg_timestamp_text(content) {
        if kind.is_date() {
            return iso_date_part(&iso);
        }
        return Some(iso);
    }
    let iso = ExtendedValue::resolve_pg_timestamp_literal_at(content, anchor)?;
    if kind.is_date() {
        iso_date_part(&iso)
    } else {
        Some(iso)
    }
}

/// 改写 SQL 文本中的 PG 时间特殊字面量（命中才动，未命中逐字节原样返回）。
pub fn rewrite_temporal_special_literals(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let anchor = chrono::Local::now();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut i = 0usize;
    let mut copied = 0usize; // sql[..copied] 已写入 out（内容可能已改写）
    let mut changed = false;

    while i < n {
        // 行注释原样拷贝
        if b[i] == b'-' && i + 1 < n && b[i + 1] == b'-' {
            let end = sql[i..].find('\n').map(|p| i + p).unwrap_or(n);
            out.push_str(&sql[i..end]);
            i = end;
            copied = i;
            continue;
        }
        // 块注释原样拷贝
        if b[i] == b'/' && i + 1 < n && b[i + 1] == b'*' {
            let end = sql[i + 2..]
                .find("*/")
                .map(|p| i + 2 + p + 2)
                .unwrap_or(n);
            out.push_str(&sql[i..end]);
            i = end;
            copied = i;
            continue;
        }
        // 双引号标识符原样拷贝（体内单引号不是字符串起点）
        if b[i] == b'"' {
            let mut j = i + 1;
            while j < n {
                if b[j] == b'"' {
                    if j + 1 < n && b[j + 1] == b'"' {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            let end = (j + 1).min(n);
            out.push_str(&sql[i..end]);
            i = end;
            copied = i;
            continue;
        }
        // dollar-quote 原样拷贝（`$$`/`$tag$` 函数体内的时间词不是 SQL 字面量）
        if b[i] == b'$' {
            let mut j = i + 1;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if j < n && b[j] == b'$' {
                let delim_end = j + 1;
                let delim = &sql[i..delim_end];
                let close = sql[delim_end..]
                    .find(delim)
                    .map(|p| delim_end + p + delim.len())
                    .unwrap_or(n);
                out.push_str(&sql[i..close]);
                i = close;
                copied = i;
                continue;
            }
        }
        if b[i] != b'\'' {
            // UTF-8 安全逐字符拷贝（不同于按字节 push as char 的旧先例）
            let ch = sql[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
            copied = i;
            continue;
        }

        // 提取完整字符串字面量（'' 转义感知；内容切片不反转义——特殊字面量
        // 不含引号，含转义的普通内容自然不命中）。
        let start = i;
        let mut j = i + 1;
        while j < n && b[j] != b'\'' {
            j += 1;
        }
        if j >= n {
            // 未闭合：原样拷贝剩余（交由解析器报真实错误）
            out.push_str(&sql[start..]);
            return out;
        }
        let lit_end = j + 1;
        let content = &sql[start + 1..j];

        // ① 前缀 typed-string 形态
        if let Some((type_start, kind)) = match_prefix(&sql[..start]) {
            debug_assert!(type_start <= start);
            // plan65 S4a：`INTERVAL '...' unit [TO unit]` 量化尾缀——DF 拒收
            // 该形态（Unsupported Interval），消费引号后的尾缀并按单位域
            // 重解读内容为 verbose 数量词。**尾缀存在即接管**：apply 返回
            // None（PG 报错形态）时保持整段原样，不得 fall-through 到
            // 旧 normalizer 宽松解读（`'123 2:03 -2:04' day to hour` 在
            // PG 是 error，宽松改写 = 伪造通过）。
            if kind == TemporalKind::Interval
                && let Some((u1, u2, tail_len)) =
                    super::interval_unit_clause::match_tail(&sql[lit_end..])
            {
                if let Some(rewritten) = super::interval_unit_clause::apply(content, (u1, u2)) {
                    out.truncate(out.len() - (start - type_start));
                    out.push_str("interval '");
                    out.push_str(&rewritten);
                    out.push('\'');
                    changed = true;
                } else {
                    // PG 报错形态：连尾缀一起原样保留（只拷贝到 lit_end 会把
                    // ` day to hour` 吞掉，DF 见到残缺字面量——语义漂移，
                    // 2026-10-20 S4 首跑实锚）
                    out.push_str(&sql[start..lit_end + tail_len]);
                }
                i = lit_end + tail_len;
                copied = i;
                continue;
            }
            if let Some(iso) = resolve_iso(content, kind, anchor) {
                // out 中该类型前缀是逐字节原样拷贝的尾段，按字节截掉
                out.truncate(out.len() - (start - type_start));
                out.push_str(kind.canonical());
                out.push_str(" '");
                out.push_str(&iso);
                out.push('\'');
                i = lit_end;
                copied = i;
                changed = true;
                continue;
            }
            // 模式命中但内容非特殊：原样
            out.push_str(&sql[start..lit_end]);
            i = lit_end;
            copied = i;
            continue;
        }

        // ② postfix cast 形态 `'x'::type`
        if let Some((used, kind)) = match_postfix_tail(&sql[lit_end..]) {
            if let Some(iso) = resolve_iso(content, kind, anchor) {
                out.push('\'');
                out.push_str(&iso);
                out.push('\'');
                out.push_str("::");
                out.push_str(kind.canonical());
                i = lit_end + used;
                copied = i;
                changed = true;
                continue;
            }
        }

        out.push_str(&sql[start..lit_end]);
        i = lit_end;
        copied = i;
    }

    let _ = copied;
    if changed { out } else { sql.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn today() -> String {
        let d = chrono::Local::now().date_naive();
        format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
    }

    #[test]
    fn rewrites_prefix_typed_string_today() {
        let out = rewrite_temporal_special_literals(
            "SELECT count(*) FROM t WHERE d1 = timestamp with time zone 'today';",
        );
        assert!(!out.contains("'today'"), "got: {out}");
        assert!(
            out.contains(&format!("timestamp with time zone '{} 00:00:00'", today())),
            "got: {out}"
        );
    }

    #[test]
    fn rewrites_precision_form_and_drops_precision() {
        let out = rewrite_temporal_special_literals(
            "SELECT count(*) FROM t WHERE d1 = timestamp(2) with time zone 'now';",
        );
        assert!(!out.contains("timestamp(2)"), "got: {out}");
        assert!(!out.contains("'now'"), "got: {out}");
        assert!(out.contains("timestamp with time zone '"), "got: {out}");
    }

    #[test]
    fn plain_string_literal_untouched() {
        let sql = "INSERT INTO t VALUES ('today')";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn iso_literal_untouched() {
        let sql = "SELECT timestamp with time zone '2020-01-01 00:00:00'";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn iso_date_part_preserves_negative_year_bc_date() {
        // plan70 ③ 回归护栏：负年 ISO（`-4713-11-24 00:00:00`）日期段为 11 字符，
        // 旧 `iso.get(..10)` 会静默吞掉日末位（`24`→`2`）致 BC 日期错日；
        // `split(' ')` 对正负年均正确保留完整日期段。
        assert_eq!(
            super::iso_date_part("-4713-11-24 00:00:00").as_deref(),
            Some("-4713-11-24")
        );
        // 正年无回归
        assert_eq!(
            super::iso_date_part("2020-01-01 00:00:00").as_deref(),
            Some("2020-01-01")
        );
        // 裸日期（无空格）原样返回
        assert_eq!(
            super::iso_date_part("1969-12-31").as_deref(),
            Some("1969-12-31")
        );
        // 多空格理论防护：取首段
        assert_eq!(
            super::iso_date_part("2020-01-01  00:00:00").as_deref(),
            Some("2020-01-01")
        );
    }

    #[test]
    fn comments_untouched() {
        let sql = "-- timestamp with time zone 'today'\n/* TIMESTAMPTZ 'now' */\nSELECT 1";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn postfix_cast_rewritten() {
        let out = rewrite_temporal_special_literals("SELECT 'now'::timestamptz");
        assert!(!out.contains("'now'"), "got: {out}");
        assert!(out.starts_with("SELECT '"), "got: {out}");
        // canonical 形态：timestamptz → timestamp with time zone（DF 更稳）
        assert!(out.ends_with("::timestamp with time zone"), "got: {out}");
    }

    #[test]
    fn date_special_rewritten_to_date_only() {
        let out = rewrite_temporal_special_literals("SELECT date 'today'");
        assert_eq!(out, format!("SELECT date '{}'", today()));
    }

    #[test]
    fn interval_unit_clause_rewritten() {
        // plan65 S4a：`INTERVAL '...' unit [TO unit]` 尾缀消费 + 单位域重解读
        assert_eq!(
            rewrite_temporal_special_literals("SELECT interval '1-2' year to month"),
            "SELECT interval '1 years 2 months'"
        );
        assert_eq!(
            rewrite_temporal_special_literals("SELECT interval '1 2:03' day to hour"),
            "SELECT interval '1 days 2 hours'"
        );
        // minute-to-second 域 MM:SS + 逐段负号
        assert_eq!(
            rewrite_temporal_special_literals("SELECT interval '1 -2:03' minute to second"),
            "SELECT interval '1 days -2 minutes -3 seconds'"
        );
        // 单位尾缀裸数
        assert_eq!(
            rewrite_temporal_special_literals("SELECT interval '999' hour"),
            "SELECT interval '999 hours'"
        );
    }

    #[test]
    fn interval_unit_clause_errors_left_alone() {
        // PG 报错形态保持原样（DF 仍报错 = statement error 兼容）
        for sql in [
            "SELECT interval '1 2' hour to minute",
            "SELECT interval '1 2' minute to second",
            "SELECT interval '123 2:03 -2:04' day to hour",
        ] {
            assert_eq!(rewrite_temporal_special_literals(sql), sql);
        }
    }

    #[test]
    fn interval_unit_suffix_no_false_positive() {
        // `year_table` 等标识符不得误吞（尾缀后边界判定）
        let sql = "SELECT interval 'x', year_table.col FROM t";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn timezone_suffix_form_now_resolved() {
        // plan65 S1：`tomorrow EST` 由时区深水区转收编——折算 UTC 后交 DF
        let out = rewrite_temporal_special_literals("SELECT timestamp with time zone 'tomorrow EST'");
        assert!(!out.contains("EST"), "got: {out}");
        assert!(
            out.starts_with("SELECT timestamp with time zone '"),
            "got: {out}"
        );
        assert!(!out.contains("tomorrow"), "got: {out}");
    }

    #[test]
    fn unicode_content_not_corrupted() {
        let sql = "SELECT '中文文案', 1";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn replacement_char_at_suffix_boundary_does_not_panic() {
        // U+FFFD（3 字节）落在 `len - kw.len()` 偏移内部 → strip_kw 的
        // split_at 曾 panic（BATCH-96 实锚：collate.windows.win1252 的
        // INSERT，worker 死亡表现为 60s 硬杀挂死）。
        let sql = "INSERT INTO collate_test1 VALUES (1, 'abc'), (2, '\u{FFFD}bc'), (3, 'bbc'), (4, 'ABC');";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn dollar_quoted_body_untouched() {
        let sql = "CREATE FUNCTION f() RETURNS timestamptz AS $$ SELECT 'today'::timestamptz $$ LANGUAGE sql";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn double_quoted_identifier_untouched() {
        let sql = "SELECT \"timestamp with time zone 'today'\" FROM t";
        assert_eq!(rewrite_temporal_special_literals(sql), sql);
    }

    #[test]
    fn epoch_rewritten() {
        let out = rewrite_temporal_special_literals("SELECT timestamptz 'epoch'");
        assert_eq!(
            out,
            "SELECT timestamp with time zone '1970-01-01 00:00:00'"
        );
    }

    #[test]
    fn date_month_name_forms_rewritten() {
        // plan64 日期批：月份名族（date.slt 语料形态，跨段值全同可校验）
        for (sql_lit, expect) in [
            ("January 8, 1999", "1999-01-08"),
            ("Jan-08-1999", "1999-01-08"),
            ("08-Jan-1999", "1999-01-08"),
            ("1999-Jan-08", "1999-01-08"),
            ("08 Jan 1999", "1999-01-08"),
            ("Jan 08 1999", "1999-01-08"),
        ] {
            let out = rewrite_temporal_special_literals(&format!("SELECT date '{sql_lit}'"));
            assert_eq!(out, format!("SELECT date '{expect}'"), "lit={sql_lit}");
        }
    }

    #[test]
    fn date_julian_and_compact_rewritten() {
        assert_eq!(
            rewrite_temporal_special_literals("SELECT date 'J2451187'"),
            "SELECT date '1999-01-08'"
        );
        assert_eq!(
            rewrite_temporal_special_literals("SELECT date '19990108'"),
            "SELECT date '1999-01-08'"
        );
    }

    #[test]
    fn timestamp_compact_offset_rewritten() {
        // plan64 horology 批：紧凑+偏移 typed-string（horology.slt 8 条实锚）；
        // +08 偏移折算 UTC：2001-12-27 04:05:06+08 = 2001-12-26 20:05:06
        assert_eq!(
            rewrite_temporal_special_literals(
                "SELECT timestamp with time zone '20011227 040506+08'"
            ),
            "SELECT timestamp with time zone '2001-12-26 20:05:06'"
        );
        // 标准形态零扰动（normalize 原样返回 → resolve 走后续特殊词 None →
        // 原样；typed-context 普通文本不动）
        let plain = rewrite_temporal_special_literals(
            "SELECT timestamp with time zone '2001-12-27 04:05:06'",
        );
        assert_eq!(
            plain,
            "SELECT timestamp with time zone '2001-12-27 04:05:06'"
        );
    }

    #[test]
    fn date_ambiguous_forms_left_alone() {
        // 歧义形态不受理（datestyle 依赖）：斜杠三段 / 6 位紧凑 / BC 后缀。
        // 注：`1999.008` 不在此列——它是有序日期（年 1999 第 008 天 = 1999-01-08），
        // 由下方 `parse_flexible_datetime` 的 `%Y.%j` 合法解析，非歧义，故放行改写。
        for lit in ["1/8/1999", "01/02/03", "990108", "January 8, 99 BC"] {
            let sql = format!("SELECT date '{lit}'");
            assert_eq!(
                rewrite_temporal_special_literals(&sql),
                sql,
                "歧义形态必须原样：{lit}"
            );
        }
    }

    #[test]
    fn date_infinity_sentinels_rewritten() {
        // plan64 日期批续：±infinity → Date32 可解析域端点哨兵（YEAR-PROBE
        // 实测 DF 拒 5 位年份；比较语义成立）
        assert_eq!(
            rewrite_temporal_special_literals("SELECT 'infinity'::date"),
            "SELECT '9999-12-31'::date"
        );
        assert_eq!(
            rewrite_temporal_special_literals("SELECT '-infinity'::date"),
            "SELECT '0001-01-01'::date"
        );
        assert_eq!(
            rewrite_temporal_special_literals("SELECT 'infinity'::date = '+infinity'::date"),
            "SELECT '9999-12-31'::date = '9999-12-31'::date"
        );
    }
}

/// plan64 interval 批：PG @ 量化语法 → DF 可解析形态。
/// `@ 10 days` → `10 days`；`@ 14 seconds ago` → `-14 seconds`；
/// `01:00` → `1 hours`（DF 只认全词量化串，拒 HH:MM[:SS]——IT-PROBE 实证）；
/// `-1 +02:03` → `-1 days 2 hours 3 mins`（裸数字=days；混合符号逐段保号）。
/// 无法改进返回 None（已合法形态零扰动）。
fn normalize_pg_interval_quantified(content: &str) -> Option<String> {
    let t = content.trim();
    let had_at = t.starts_with('@');
    let body = if had_at { t[1..].trim_start() } else { t };
    // 尾部 ago → 全段取负
    let (body, ago) = match body.strip_suffix(" ago").or_else(|| body.strip_suffix(" AGO")) {
        Some(b) => (b.trim_end(), true),
        None => (body, false),
    };
    if body.is_empty() {
        return None;
    }
    let toks: Vec<&str> = body.split_whitespace().collect();
    let mut out_parts: Vec<String> = Vec::with_capacity(toks.len() + 2);
    let mut changed = false;
    let mut i = 0usize;
    while i < toks.len() {
        let tok = toks[i];
        // ① HH:MM[:SS[.f]] → 逐段量化（符号逐段保留：-01:30 → -1 hours -30 mins）
        if tok.contains(':') && !tok.chars().any(|c| c.is_ascii_alphabetic()) {
            if let Some(parts) = hm_to_verbose(tok) {
                out_parts.push(parts);
                changed = true;
                i += 1;
                continue;
            }
        }
        // ①b 小数周折算（PG 输入语义：1.5 weeks = 10 days 12:00:00）。
        // Arrow 把整数周留 days、小数周折 nanos（1.5w → 7 days + 84h），
        // 渲染端既不能按天溢出（999h 必须是 999:00:00，PG 只在输入侧折算），
        // 就必须在输入侧先按 PG 口径折成 days + 时间字段。
        if let Ok(q) = tok.parse::<f64>()
            && q.fract() != 0.0
            && toks.get(i + 1).is_some_and(|u| {
                matches!(
                    u.trim_end_matches(',').to_ascii_lowercase().as_str(),
                    "week" | "weeks" | "w"
                )
            })
        {
            let total = q * 7.0 * 86_400.0;
            let days = (total / 86_400.0).trunc();
            let rem = (total - days * 86_400.0).round();
            let sign = if q < 0.0 { "-" } else { "" };
            let rem_abs = rem.abs();
            let hh = (rem_abs / 3600.0) as u64;
            let mm = ((rem_abs % 3600.0) / 60.0) as u64;
            let ss = rem_abs % 60.0;
            // 时间字段必须量化输出（Arrow interval 解析不认 `HH:MM:SS`，
            // 见 parse.rs split_interval_components——冒号会落进单位词）
            let mut parts = vec![format!("{sign}{} days", days.abs())];
            if hh != 0 {
                parts.push(format!("{sign}{hh} hours"));
            }
            if mm != 0 {
                parts.push(format!("{sign}{mm} mins"));
            }
            if ss != 0.0 {
                if ss.fract() == 0.0 {
                    parts.push(format!("{sign}{} secs", ss as u64));
                } else {
                    parts.push(format!("{sign}{ss} secs"));
                }
            }
            out_parts.push(parts.join(" "));
            changed = true;
            i += 2;
            continue;
        }
        // ② 裸有符号整数（无单位）= days（PG 语义 `-1 +02:03` 的 -1）
        let next_is_unit = toks
            .get(i + 1)
            .is_some_and(|n| n.parse::<f64>().is_err() && !n.contains(':'));
        let signed = tok.starts_with(['+', '-']);
        let bare_num = signed
            && tok
                .trim_start_matches(['+', '-'])
                .bytes()
                .all(|c| c.is_ascii_digit())
            && tok.bytes().any(|c| c.is_ascii_digit());
        // 仅“有符号且多 token”语境视为 days（`-1 +02:03`）；单 token
        // `interval '999' hour` 的 999 是引号外单位量，不得误转（intv7 实锚）
        if bare_num && !next_is_unit && toks.len() > 1 {
            out_parts.push(format!("{tok} days"));
            changed = true;
            i += 1;
            continue;
        }
        out_parts.push(tok.to_string());
        i += 1;
    }
    if !changed && !had_at && !ago {
        // 完全零扰动：交调用方原样（DF 已能解析的形态不重写）
        return None;
    }
    let joined = out_parts.join(" ");
    if ago {
        // ago → 各段取负（数值段逐段加 -；已是负的不重复）
        let negated: Vec<String> = joined
            .split_whitespace()
            .map(|w| {
                if w.starts_with('-') {
                    w.trim_start_matches('-').to_string()
                } else if w.bytes().next().is_some_and(|c| c.is_ascii_digit()) {
                    format!("-{w}")
                } else {
                    w.to_string()
                }
            })
            .collect();
        return Some(negated.join(" "));
    }
    Some(joined)
}

/// `HH:MM[:SS[.f]]`（可带符号）→ `X hours Y mins Z secs`（非零段）。
fn hm_to_verbose(tok: &str) -> Option<String> {
    let neg = tok.starts_with('-');
    let body = tok.trim_start_matches(['+', '-']);
    let parts: Vec<&str> = body.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let sign = if neg { "-" } else { "" };
    let h: u32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let sec_txt = parts.get(2).copied().unwrap_or("0");
    let s: f64 = sec_txt.parse().ok()?;
    let mut out: Vec<String> = Vec::new();
    if h > 0 {
        out.push(format!("{sign}{h} hours"));
    }
    if m > 0 {
        out.push(format!("{sign}{m} mins"));
    }
    if s > 0.0 {
        if s.fract() == 0.0 {
            out.push(format!("{sign}{} secs", s as u64));
        } else {
            out.push(format!("{sign}{s} secs"));
        }
    }
    if out.is_empty() {
        // 全零（00:00）→ 0 secs（保 DF 可解析）
        return Some("0 secs".to_string());
    }
    Some(out.join(" "))
}

#[cfg(test)]
mod interval_quantified_tests {
    use super::rewrite_temporal_special_literals as rw;

    /// plan64 interval 批：@ 量化语法改写（IW2-PROBE 实证 DF 只认全词
    /// 量化串/负号，不认 @ 前缀与 ago）。
    #[test]
    fn interval_at_quantified_rewritten() {
        assert_eq!(
            rw("SELECT * FROM t WHERE f1 <> interval '@ 10 days'"),
            "SELECT * FROM t WHERE f1 <> interval '10 days'"
        );
        assert_eq!(
            rw("SELECT * FROM t WHERE f1 = interval '@ 14 seconds ago'"),
            "SELECT * FROM t WHERE f1 = interval '-14 seconds'"
        );
        assert_eq!(
            rw("SELECT * FROM t WHERE f1 <= interval '@ 5 hour'"),
            "SELECT * FROM t WHERE f1 <= interval '5 hour'"
        );
        // HH:MM 二段补秒
        assert_eq!(
            rw("SELECT INTERVAL '01:00' AS v"),
            "SELECT interval '1 hours' AS v"
        );
        // 已合法形态零扰动（无 @/ago/HH:MM/有符号裸数字 → 原样）
        assert_eq!(
            rw("SELECT INTERVAL '1 month -1 hour' AS v"),
            "SELECT INTERVAL '1 month -1 hour' AS v"
        );
    }

    /// plan65 S4：小数周按 PG 输入语义折成 days + 时间字段（Arrow 会把
    /// 整数周留 days、小数周折 nanos；渲染端保持 PG 不回溢 999h）。
    #[test]
    fn fractional_weeks_folded_to_days_time() {
        assert_eq!(
            rw("SELECT INTERVAL '1.5 weeks' AS v"),
            "SELECT interval '10 days 12 hours' AS v"
        );
        assert_eq!(
            rw("SELECT INTERVAL '0.5 week' AS v"),
            "SELECT interval '3 days 12 hours' AS v"
        );
        // 整周/非周单位不扰动
        assert_eq!(
            rw("SELECT INTERVAL '2 weeks' AS v"),
            "SELECT INTERVAL '2 weeks' AS v"
        );
    }
}


#[cfg(test)]
mod tz_s1_probe_tests {
    use super::rewrite_temporal_special_literals as rw;

    #[test]
    fn msk_postfix_and_prefix_resolved() {
        let out = rw("SELECT '2011-03-27 00:00:00 MSK'::timestamptz");
        assert!(!out.contains("MSK"), "postfix got: {out}");
        let out = rw("SELECT timestamp with time zone '2011-03-27 00:00:00 MSK'");
        assert!(!out.contains("MSK"), "prefix got: {out}");
        let out = rw("SELECT '2001-12-27 04:05:06.789 MET DST'::timestamptz");
        assert!(!out.contains("MET DST"), "met dst got: {out}");
    }

    #[test]
    fn met_dst_resolves_to_utc_daylight() {
        // plan70 ③ horology：端到端——`MET DST` 显式夏令时须折算成 UTC +2 偏移
        // 得到的 UTC 时刻（02:05:06.789），而非按日期推断的 +1（03:05:06.789）。
        let anchor = chrono::Local::now();
        let out = pks_common::entity::ExtendedValue::resolve_pg_timestamptz_literal_at(
            "2001-12-27 04:05:06.789 MET DST",
            anchor,
        );
        assert_eq!(out.as_deref(), Some("2001-12-27 02:05:06.789"));
    }
}
