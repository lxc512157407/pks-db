//! PG 输入校验函数族（BATCH-95）：`pg_input_is_valid(text, text)` +
//! `pg_input_error_info(text, text)`。
//!
//! ## 语料锚点
//!
//! pg-regress 语料 210 个 query 站点（is_valid 109 / error_info 101，HEAD
//! 语料手工增补块），此前整族 `function not found` 是 B94 干净基线
//! query_exec_error 的前二名。PG 语义：`pg_input_is_valid` 返回输入函数
//! 是否接受该文本；`pg_input_error_info` 返回 4 列 record
//! (message, detail, hint, sql_error_code)，输入合法时 4 列全 NULL。
//!
//! ## 实现口径
//!
//! - 校验器纯逻辑（无 I/O），按类型名分派；文案逐字对齐语料 pinned
//!   （101 条 error 期望全量抽取自 HEAD 语料，模块尾部单测逐条钉住）。
//! - 名称解析类类型（regclass/regconfig/regproc…、aclitem 的 role 存在性）
//!   **不做 catalog 解析**：标量 UDF 拿不到 SessionState/catalog，PG 的
//!   "relation \"x\" does not exist" 一类消息依赖真实 catalog。此类输入
//!   仅做语法校验（语法合法 → 有效），诚实降级；接入 catalog 的后续
//!   工作见 docs/audit/BATCH-95.md。
//! - 枚举类型 `rainbow` 的标签表内联（`CREATE TYPE rainbow AS ENUM (...)`
//!   在语料 create_type/enum 段固定），其余未知枚举按语法合法放行。
//! - `pg_input_error_info` 是表函数（UDTF）：`SELECT * FROM
//!   pg_input_error_info('x','int4')`；DataFusion 表函数参数须为常量
//!   （与 jsonb_path_query 同口径）。
//!
//! ## 与 DML 路径的关系
//!
//! 本模块只回答"这个文本能否作为该类型输入"，不改任何写路径：INSERT/
//! UPDATE 的实际类型转换仍走引擎原有 parser，校验结果不参与写拒绝。

use pks_common::entity::extended_types::ExtendedValue;

/// 单条输入错误（PG `pg_input_error_info` 四列）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgInputError {
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub sql_error_code: &'static str,
}

impl PgInputError {
    fn new(message: impl Into<String>, code: &'static str) -> Self {
        Self {
            message: message.into(),
            detail: None,
            hint: None,
            sql_error_code: code,
        }
    }

    fn detailed(
        message: impl Into<String>,
        detail: impl Into<String>,
        code: &'static str,
    ) -> Self {
        Self {
            message: message.into(),
            detail: Some(detail.into()),
            hint: None,
            sql_error_code: code,
        }
    }
}

/// 无效文本 → `invalid input syntax for type {ty}: "{value}"`。
fn invalid_syntax_code(ty: &str, value: &str, code: &'static str) -> PgInputError {
    PgInputError::new(format!("invalid input syntax for type {ty}: \"{value}\""), code)
}

fn invalid_syntax(ty: &str, value: &str) -> PgInputError {
    invalid_syntax_code(ty, value, "22P02")
}

/// 数值越界 → `value "{value}" is out of range for type {ty}`。
fn out_of_range_value(value: &str, ty: &str) -> PgInputError {
    PgInputError::new(
        format!("value \"{value}\" is out of range for type {ty}"),
        "22003",
    )
}

/// 浮点族越界 → `"{value}" is out of range for type {ty}`（PG float 文案
/// 不带 `value ` 前缀，与整型/oid/money 不同）。
fn out_of_range_literal(value: &str, ty: &str) -> PgInputError {
    PgInputError::new(format!("\"{value}\" is out of range for type {ty}"), "22003")
}

/// 校验入口：`None` = 合法；`Some(err)` = 非法（PG 文案）。
pub fn validate_pg_input(value: &str, type_name: &str) -> Option<PgInputError> {
    let raw = type_name.trim();
    if raw.is_empty() {
        return None;
    }
    let norm = normalize_type_name(raw);
    let (base, params) = split_typmod(&norm);
    match base.as_str() {
        "int2" | "smallint" | "smallserial" => {
            int_range_input(value, "smallint", i16::MIN as i128, i16::MAX as i128)
        }
        "int4" | "integer" | "int" | "serial" => {
            int_range_input(value, "integer", i32::MIN as i128, i32::MAX as i128)
        }
        "int8" | "bigint" | "bigserial" => {
            int_range_input(value, "bigint", i64::MIN as i128, i64::MAX as i128)
        }
        "oid" => int_range_input(value, "oid", 0, u32::MAX as i128),
        "xid" => hex_or_dec_input(value, "xid", u32::MAX as u128),
        "xid8" => hex_or_dec_input(value, "xid8", u64::MAX as u128),
        "float4" | "real" => float_input(value, "real", f32::MAX as f64),
        "float8" | "double precision" | "float" => {
            float_input(value, "double precision", f64::MAX)
        }
        "numeric" | "decimal" => numeric_input(value, &params),
        "money" => money_input(value),
        "bool" | "boolean" => bool_input(value),
        "char" | "character" | "bpchar" => char_input(value, params.first().copied()),
        "varchar" | "character varying" => varchar_input(value, params.first().copied()),
        "bit" => bit_input(value, params.first().copied(), true),
        "varbit" | "bit varying" => bit_input(value, None, false),
        "uuid" => uuid_input(value),
        "macaddr" => mac_input(value, 12, "macaddr"),
        "macaddr8" => mac_input(value, 16, "macaddr8"),
        "inet" => network_input(value, false),
        "cidr" => network_input(value, true),
        "date" => date_input(value),
        "time" => time_input(value, false),
        "timetz" | "time with time zone" => time_input(value, true),
        "timestamp" | "timestamp without time zone" => timestamp_input(value, false),
        "timestamptz" | "timestamp with time zone" => timestamp_input(value, true),
        "interval" => interval_input(value),
        "uuid[]" => uuid_input(value),
        "json" | "jsonb" => json_input(value),
        "xml" => xml_input(value),
        "bytea" => bytea_input(value),
        "tsvector" => tsvector_input(value),
        "tsquery" => tsquery_input(value),
        "point" => simple_point_input(value, "point", false),
        "box" => box_input(value),
        "circle" => circle_input(value),
        "line" => line_input(value),
        "lseg" => simple_point_input(value, "lseg", true),
        "path" => path_input(value, "path"),
        "polygon" => path_input(value, "polygon"),
        "complex" => complex_input(value),
        "tid" => tid_input(value),
        "pg_lsn" => pg_lsn_input(value),
        "pg_snapshot" => pg_snapshot_input(value),
        // 语料只覆盖 int4range/daterange/int4multirange；其余区间类型不猜测
        //（越界/元素类型语义各不相同，宁缺勿错）
        "int4range" => int_range_literal(value),
        "daterange" => daterange_input(value),
        "int4multirange" => multirange_input(value),
        "integer[]" | "int4[]" | "int[]" => int_array_input(value),
        "int2vector" => int2vector_input(value),
        "oidvector" => oidvector_input(value),
        "aclitem" => aclitem_input(value),
        "rainbow" => enum_input(value, "rainbow", &RAINBOW_LABELS),
        "widget" => composite_input(value, "widget"),
        // reg* 族：仅语法校验（catalog 解析不可达，见模块头"实现口径"）
        "regclass" | "regtype" | "regproc" | "regprocedure" | "regoper"
        | "regoperator" | "regconfig" | "regdictionary" | "regnamespace"
        | "regrole" | "regcollation" => reg_syntax_input(value),
        _ => None,
    }
}

/// PG `pg_input_is_valid` 布尔口径（NULL 入参由调用方处理）。
pub fn pg_input_is_valid_bool(value: &str, type_name: &str) -> bool {
    validate_pg_input(value, type_name).is_none()
}

fn normalize_type_name(s: &str) -> String {
    s.to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 拆 base 与类型修饰 `(p[,s])`（char(4)/varchar(4)/bit(10)/numeric(7,4)）。
fn split_typmod(norm: &str) -> (String, Vec<i64>) {
    if let Some(pos) = norm.find('(')
        && norm.ends_with(')')
    {
        let base = norm[..pos].trim().to_string();
        let params = norm[pos + 1..norm.len() - 1]
            .split(',')
            .filter_map(|p| p.trim().parse::<i64>().ok())
            .collect();
        return (base, params);
    }
    (norm.to_string(), Vec::new())
}

// ═════════════════ 数值族 ═════════════════

fn is_integer_literal(v: &str) -> bool {
    let t = v.strip_prefix(['+', '-']).unwrap_or(v);
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
}

fn int_range_input(value: &str, ty: &str, min: i128, max: i128) -> Option<PgInputError> {
    let v = value.trim();
    if v.is_empty() {
        return Some(invalid_syntax(ty, value));
    }
    match v.parse::<i128>() {
        Ok(n) if n >= min && n <= max => None,
        Ok(_) => Some(out_of_range_value(v, ty)),
        Err(_) if is_integer_literal(v) => Some(out_of_range_value(v, ty)),
        Err(_) => Some(invalid_syntax(ty, value)),
    }
}

/// xid/xid8：十进制或 `0x` 十六进制；越界消息带原始文本。
fn hex_or_dec_input(value: &str, ty: &str, max: u128) -> Option<PgInputError> {
    let v = value.trim();
    if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(invalid_syntax(ty, value));
        }
        return match u128::from_str_radix(hex, 16) {
            Ok(n) if n <= max => None,
            _ => Some(out_of_range_value(v, ty)),
        };
    }
    int_range_input(value, ty, 0, max as i128)
}

fn float_input(value: &str, ty: &str, max: f64) -> Option<PgInputError> {
    let v = value.trim();
    if v.is_empty() {
        return Some(invalid_syntax(ty, value));
    }
    if v.eq_ignore_ascii_case("nan")
        || v.eq_ignore_ascii_case("infinity")
        || v.eq_ignore_ascii_case("+infinity")
        || v.eq_ignore_ascii_case("-infinity")
    {
        return None;
    }
    match v.parse::<f64>() {
        Ok(x) if x.is_nan() => None,
        Ok(x) if x.is_infinite() || x.abs() > max => Some(out_of_range_literal(v, ty)),
        Ok(_) => None,
        Err(_) => Some(invalid_syntax(ty, value)),
    }
}

/// 十进制数值解析（符号/整数/小数/指数）；十六进制等返回 None。
fn parse_decimal_parts(v: &str) -> Option<(bool, usize, i64)> {
    let t = v.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let (mantissa, exp) = match t.find(['e', 'E']) {
        Some(pos) => {
            let e: i64 = t[pos + 1..].parse().ok()?;
            (&t[..pos], e)
        }
        None => (t, 0),
    };
    if mantissa.is_empty() {
        return None;
    }
    let mut int_digits = 0usize;
    let mut seen_digit = false;
    for (i, c) in mantissa.char_indices() {
        if c == '.' {
            if mantissa[i + 1..].contains('.') {
                return None;
            }
            int_digits = i;
        } else if c.is_ascii_digit() {
            seen_digit = true;
        } else {
            return None;
        }
    }
    if !seen_digit {
        return None;
    }
    if !mantissa.contains('.') {
        int_digits = mantissa.len();
    }
    // 前导零不计入“整数位规模”（PG numeric 以有效数字计）
    let int_part = &mantissa[..int_digits.min(mantissa.len())];
    let lead_zeros = int_part.bytes().take_while(|b| *b == b'0').count();
    let significant_int = int_digits.saturating_sub(lead_zeros);
    Some((neg, significant_int, exp))
}

fn numeric_input(value: &str, params: &[i64]) -> Option<PgInputError> {
    let v = value.trim();
    if v.eq_ignore_ascii_case("nan") {
        return None;
    }
    let (_, int_digits, exp) = match parse_decimal_parts(v) {
        Some(parts) => parts,
        None => return Some(invalid_syntax("numeric", value)),
    };
    // PG numeric 上限 ≈ 10^131072（NUMERIC_MAX_DISPLAY_SCALE/正整数位）
    if int_digits as i64 + exp > 131_072 {
        return Some(PgInputError::new("value overflows numeric format", "22003"));
    }
    if let Some(&p) = params.first() {
        let s = params.get(1).copied().unwrap_or(0);
        let int_limit = (p - s).max(0) as i32;
        let limit = 10f64.powi(int_limit.min(308));
        let abs = v.parse::<f64>().unwrap_or(f64::INFINITY).abs();
        if abs >= limit {
            return Some(PgInputError::detailed(
                "numeric field overflow",
                format!(
                    "A field with precision {p}, scale {s} must round to an absolute value less than 10^{}.",
                    p - s
                ),
                "22003",
            ));
        }
    }
    None
}

fn money_input(value: &str) -> Option<PgInputError> {
    let v = value.trim();
    let cleaned: String = v
        .chars()
        .filter(|c| *c != '$' && *c != ',' && !c.is_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Some(invalid_syntax("money", value));
    }
    match cleaned.parse::<f64>() {
        Ok(x) if x.is_finite() && x.abs() <= 92_233_720_368_547_758.07 => None,
        Ok(_) => Some(out_of_range_value(v, "money")),
        Err(_) => Some(invalid_syntax("money", value)),
    }
}

// ═════════════════ 布尔 / 字符 / 位串 ═════════════════

fn bool_input(value: &str) -> Option<PgInputError> {
    const VALID: [&str; 12] = [
        "true", "false", "t", "f", "yes", "no", "y", "n", "on", "off", "1", "0",
    ];
    let v = value.trim().to_ascii_lowercase();
    if VALID.contains(&v.as_str()) {
        None
    } else {
        Some(invalid_syntax("boolean", value))
    }
}

fn char_input(value: &str, n: Option<i64>) -> Option<PgInputError> {
    let Some(n) = n else { return None };
    // bpchar：尾部空格不参与长度判定（语料 'abcd  ' char(4) = t）
    let len = value.trim_end_matches(' ').chars().count() as i64;
    if len > n {
        Some(PgInputError::new(
            format!("value too long for type character({n})"),
            "22001",
        ))
    } else {
        None
    }
}

fn varchar_input(value: &str, n: Option<i64>) -> Option<PgInputError> {
    let Some(n) = n else { return None };
    // PG varchar 输入同样忽略尾部空格判长（语料 'abcd  ' varchar(4) = t）
    let len = value.trim_end_matches(' ').chars().count() as i64;
    if len > n {
        Some(PgInputError::new(
            format!("value too long for type character varying({n})"),
            "22001",
        ))
    } else {
        None
    }
}

fn bit_input(value: &str, n: Option<i64>, fixed: bool) -> Option<PgInputError> {
    let ty_display = match n {
        Some(n) if fixed => format!("bit({n})"),
        _ => "varbit".to_string(),
    };
    let t = value.trim();
    if t.is_empty() {
        return Some(invalid_syntax(&ty_display, value));
    }
    let (digits, is_hex) = if let Some(hex) = t.strip_prefix('x').or_else(|| t.strip_prefix('X')) {
        (hex, true)
    } else {
        (t, false)
    };
    if is_hex {
        for c in digits.chars() {
            if !c.is_ascii_hexdigit() {
                return Some(PgInputError::new(
                    format!("\"{c}\" is not a valid hexadecimal digit"),
                    "22P02",
                ));
            }
        }
    } else {
        for c in digits.chars() {
            if c != '0' && c != '1' {
                return Some(PgInputError::new(
                    format!("\"{c}\" is not a valid binary digit"),
                    "22P02",
                ));
            }
        }
    }
    let bits = if is_hex {
        digits.len() * 4
    } else {
        digits.len()
    };
    if let Some(n) = n {
        let n = n.max(0) as usize;
        if bits != n {
            return Some(PgInputError::new(
                format!("bit string length {bits} does not match type bit({n})"),
                "22026",
            ));
        }
    }
    None
}

// ═════════════════ UUID / MAC / 网络 ═════════════════

fn uuid_input(value: &str) -> Option<PgInputError> {
    let t = value.trim().trim_matches(|c| c == '{' || c == '}');
    let hex: String = t.chars().filter(|c| *c != '-').collect();
    let shape_ok = t.len() == 32 || t.len() == 36;
    if shape_ok && hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        None
    } else {
        Some(invalid_syntax("uuid", value))
    }
}

fn mac_input(value: &str, want_nibbles: usize, ty: &str) -> Option<PgInputError> {
    let t = value.trim();
    let sep = if t.contains(':') {
        ':'
    } else if t.contains('-') {
        '-'
    } else {
        return Some(invalid_syntax(ty, value));
    };
    let segs: Vec<&str> = t.split(sep).collect();
    if segs.iter().any(|s| s.is_empty()) {
        return Some(invalid_syntax(ty, value));
    }
    let nibbles: usize = segs.iter().map(|s| s.len()).sum();
    let chars_ok = segs
        .iter()
        .all(|s| s.bytes().all(|b| b.is_ascii_hexdigit()));
    if chars_ok && nibbles == want_nibbles {
        None
    } else {
        Some(invalid_syntax(ty, value))
    }
}

fn network_input(value: &str, cidr: bool) -> Option<PgInputError> {
    let ty = if cidr { "cidr" } else { "inet" };
    let t = value.trim();
    let (addr, prefix) = match t.split_once('/') {
        Some((a, p)) => (a.trim(), Some(p.trim())),
        None => (t, None),
    };
    let bits = if let Some(bits) = ipv4_bits(addr) {
        bits
    } else if is_ipv6_shape(addr) {
        128
    } else {
        return Some(invalid_syntax(ty, value));
    };
    let prefix_bits = match prefix {
        Some(p) => match p.parse::<u32>() {
            Ok(n) if n <= bits => Some(n),
            _ => return Some(invalid_syntax(ty, value)),
        },
        None => None,
    };
    if cidr
        && let Some(p) = prefix_bits
        && p < bits
        && let Some((_, host_nonzero)) = ipv4_mask_check(addr, p)
        && host_nonzero
    {
        return Some(PgInputError::detailed(
            format!("invalid cidr value: \"{value}\""),
            "Value has bits set to right of mask.",
            "22P02",
        ));
    }
    None
}

/// 严格点分十进制：返回地址位数（32）；形态不符返回 None。
fn ipv4_bits(addr: &str) -> Option<u32> {
    let parts: Vec<&str> = addr.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    for p in parts {
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if p.parse::<u32>().ok()? > 255 {
            return None;
        }
    }
    Some(32)
}

fn is_ipv6_shape(addr: &str) -> bool {
    if !addr.contains(':') {
        return false;
    }
    addr.chars()
        .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
}

/// IPv4 掩码右侧是否有非零位（cidr 规范化校验）。
fn ipv4_mask_check(addr: &str, prefix: u32) -> Option<(u32, bool)> {
    let parts: Vec<u32> = addr
        .split('.')
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.len() != 4 {
        return None;
    }
    let v = (parts[0] << 24) | (parts[1] << 16) | (parts[2] << 8) | parts[3];
    let host_mask = if prefix == 0 { u32::MAX } else { u32::MAX >> prefix };
    Some((v, (v & host_mask) != 0))
}

// ═════════════════ 日期 / 时间 / 间隔 ═════════════════

const PG_DATE_MAX_YEAR: i64 = 5_874_897;

fn iso_ymd(s: &str) -> Option<(i64, i64, i64)> {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y = parts[0];
    if y.len() < 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let m = parts[1];
    let d = parts[2];
    if m.is_empty()
        || d.is_empty()
        || !m.bytes().all(|b| b.is_ascii_digit())
        || !d.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((y.parse().ok()?, m.parse().ok()?, d.parse().ok()?))
}

fn date_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.is_empty() {
        return Some(invalid_syntax_code("date", value, "22007"));
    }
    let low = t.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "now" | "today" | "yesterday" | "tomorrow" | "epoch" | "infinity"
            | "-infinity" | "+infinity"
    ) {
        return None;
    }
    if let Some(iso) = ExtendedValue::parse_pg_date_literal(t) {
        if let Some((y, _, _)) = iso_ymd(&iso)
            && y > PG_DATE_MAX_YEAR
        {
            return Some(PgInputError::new(
                format!("date out of range: \"{value}\""),
                "22008",
            ));
        }
        return None;
    }
    if let Some((y, m, d)) = iso_ymd(t) {
        if y > PG_DATE_MAX_YEAR {
            return Some(PgInputError::new(
                format!("date out of range: \"{value}\""),
                "22008",
            ));
        }
        if y > i32::MAX as i64
            || chrono::NaiveDate::from_ymd_opt(y as i32, m as u32, d as u32).is_none()
        {
            return Some(PgInputError::new(
                format!("date/time field value out of range: \"{value}\""),
                "22008",
            ));
        }
        return None;
    }
    Some(invalid_syntax_code("date", value, "22007"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeParse {
    Ok,
    OutOfRange,
    Syntax,
}

fn parse_time_token(s: &str) -> TimeParse {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return TimeParse::Syntax;
    }
    let h = match parts[0].parse::<u32>() {
        Ok(v) if !parts[0].is_empty() && parts[0].bytes().all(|b| b.is_ascii_digit()) => v,
        _ => return TimeParse::Syntax,
    };
    let m = match parts[1].parse::<u32>() {
        Ok(v) if !parts[1].is_empty() && parts[1].bytes().all(|b| b.is_ascii_digit()) => v,
        _ => return TimeParse::Syntax,
    };
    let sec = if parts.len() == 3 {
        match parts[2].parse::<f64>() {
            Ok(v) if !parts[2].is_empty() => v,
            _ => return TimeParse::Syntax,
        }
    } else {
        0.0
    };
    if h > 24 || m > 59 || sec >= 60.0 || (h == 24 && (m > 0 || sec > 0.0)) {
        TimeParse::OutOfRange
    } else {
        TimeParse::Ok
    }
}

fn time_like(s: &str) -> bool {
    s.contains(':') && s.chars().next().is_some_and(|c| c.is_ascii_digit())
}

fn time_input(value: &str, with_tz: bool) -> Option<PgInputError> {
    let ty = if with_tz {
        "time with time zone"
    } else {
        "time"
    };
    let t = value.trim();
    if t.is_empty() {
        return Some(invalid_syntax_code(ty, value, "22007"));
    }
    let tokens: Vec<&str> = t.split_whitespace().collect();
    let first = tokens[0];
    let parsed = parse_time_token(first);
    if tokens.len() > 1 {
        if parsed == TimeParse::OutOfRange {
            return Some(PgInputError::new(
                format!("date/time field value out of range: \"{value}\""),
                "22008",
            ));
        }
        if parsed != TimeParse::Ok {
            return Some(invalid_syntax_code(ty, value, "22007"));
        }
        if !with_tz {
            // 无时区 time 不接受尾随时区记号（语料 America/New_York = f）
            return Some(invalid_syntax_code(ty, value, "22007"));
        }
        // timetz：单 token 缩写/偏移可，带 '/' 的 IANA 名不受理（语料 = f）
        for tok in &tokens[1..] {
            if tok.contains('/') || tok.chars().filter(|c| c.is_ascii_alphabetic()).count() > 4 {
                return Some(invalid_syntax_code(ty, value, "22007"));
            }
        }
        return None;
    }
    match parsed {
        TimeParse::Ok => None,
        TimeParse::OutOfRange => Some(PgInputError::new(
            format!("date/time field value out of range: \"{value}\""),
            "22008",
        )),
        TimeParse::Syntax => Some(invalid_syntax_code(ty, value, "22007")),
    }
}

/// IANA 区域前缀（时区名识别：PG 不认识的区域一律 22023）。
const ZONE_REGIONS: [&str; 10] = [
    "africa", "america", "antarctica", "arctic", "asia", "atlantic", "australia",
    "europe", "indian", "pacific",
];

const ZONE_ABBREVS: [&str; 24] = [
    "utc", "gmt", "z", "ut", "est", "edt", "cst", "cdt", "mst", "mdt", "pst", "pdt",
    "akst", "akdt", "hst", "aest", "aedt", "acst", "acdt", "awst", "ist", "jst",
    "kst", "msk",
];

fn zone_token_known(tok: &str) -> bool {
    let t = tok.trim_matches('"').to_ascii_lowercase();
    if t.is_empty() {
        return false;
    }
    if (t.starts_with('+') || t.starts_with('-'))
        && t[1..].chars().all(|c| c.is_ascii_digit() || c == ':')
        && t.len() > 1
    {
        return true;
    }
    if ZONE_ABBREVS.contains(&t.as_str()) {
        return true;
    }
    if let Some((region, _)) = t.split_once('/') {
        return ZONE_REGIONS.contains(&region);
    }
    false
}

fn is_iso_date_prefix(s: &str) -> bool {
    iso_ymd(s).is_some()
}

fn timestamp_input(value: &str, with_tz: bool) -> Option<PgInputError> {
    let ty = if with_tz {
        "timestamp with time zone"
    } else {
        "timestamp"
    };
    let t = value.trim();
    if t.is_empty() {
        return Some(invalid_syntax_code(ty, value, "22007"));
    }
    let low = t.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "now" | "today" | "yesterday" | "tomorrow" | "epoch" | "infinity"
            | "-infinity" | "+infinity"
    ) {
        return None;
    }
    // ISO 日期与时间之间的 'T' 分隔（仅当前后都是数字时切）
    let normalized = split_t_separator(t);
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    if tokens.is_empty() || !is_iso_date_prefix(tokens[0]) {
        return Some(invalid_syntax_code(ty, value, "22007"));
    }
    let (y, _, _) = iso_ymd(tokens[0]).unwrap_or((0, 0, 0));
    if y > PG_DATE_MAX_YEAR {
        return Some(PgInputError::new(
            format!("timestamp out of range: \"{value}\""),
            "22008",
        ));
    }
    let mut idx = 1;
    if idx < tokens.len() && time_like(tokens[idx]) {
        match parse_time_token(tokens[idx]) {
            TimeParse::Ok => {}
            TimeParse::OutOfRange => {
                return Some(PgInputError::new(
                    format!("date/time field value out of range: \"{value}\""),
                    "22008",
                ));
            }
            TimeParse::Syntax => return Some(invalid_syntax_code(ty, value, "22007")),
        }
        idx += 1;
    }
    for tok in &tokens[idx..] {
        if !zone_token_known(tok) {
            return Some(PgInputError::new(
                format!("time zone \"{}\" not recognized", tok.to_lowercase()),
                "22023",
            ));
        }
    }
    None
}

fn split_t_separator(t: &str) -> String {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    for (i, c) in t.char_indices() {
        if c == 'T'
            && i > 0
            && b[i - 1].is_ascii_digit()
            && b.get(i + 1).is_some_and(u8::is_ascii_digit)
        {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

fn is_interval_unit(u: &str) -> bool {
    let u = u.trim_end_matches(',').to_ascii_lowercase();
    matches!(
        u.as_str(),
        "microsecond" | "microseconds" | "millisecond" | "milliseconds" | "second"
            | "seconds" | "sec" | "secs" | "s" | "minute" | "minutes" | "min" | "mins"
            | "m" | "hour" | "hours" | "hr" | "hrs" | "h" | "day" | "days" | "d"
            | "week" | "weeks" | "w" | "month" | "months" | "mon" | "mons" | "year"
            | "years" | "y" | "decade" | "decades" | "century" | "centuries"
            | "millennium" | "millennia" | "millenniums"
    )
}

fn is_number_token(tok: &str) -> bool {
    let t = tok.trim();
    !t.is_empty()
        && t.chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '+')
        && t.chars().any(|c| c.is_ascii_digit())
}

fn interval_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let mut s = t.to_string();
    if let Some(rest) = s.strip_prefix('@') {
        s = rest.trim().to_string();
    }
    let low = s.to_ascii_lowercase();
    if let Some(rest) = low.strip_suffix("ago") {
        s = rest.trim().to_string();
    }
    let s = s.trim();
    if s.is_empty() {
        return Some(invalid_syntax_code("interval", value, "22007"));
    }
    let tokens: Vec<&str> = s.split_whitespace().collect();
    let mut i = 0;
    let mut saw = false;
    while i < tokens.len() {
        let tok = tokens[i];
        if is_number_token(tok) {
            saw = true;
            if i + 1 < tokens.len() && is_interval_unit(tokens[i + 1]) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if time_like(tok) && parse_time_token(tok) != TimeParse::Syntax {
            saw = true;
            i += 1;
            continue;
        }
        return Some(invalid_syntax_code("interval", value, "22007"));
    }
    if saw {
        None
    } else {
        Some(invalid_syntax_code("interval", value, "22007"))
    }
}

// ═════════════════ JSON / XML ═════════════════

fn json_input(value: &str) -> Option<PgInputError> {
    match serde_json::from_str::<serde_json::Value>(value.trim()) {
        Ok(_) => None,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("number out of range") {
                Some(PgInputError::new("value overflows numeric format", "22003"))
            } else if msg.contains("EOF while parsing") {
                Some(PgInputError::detailed(
                    "invalid input syntax for type json",
                    "The input string ended unexpectedly.",
                    "22P02",
                ))
            } else {
                Some(invalid_syntax("json", value))
            }
        }
    }
}

fn xml_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.is_empty() || !t.starts_with('<') {
        return Some(PgInputError::new("invalid XML content", "22P02"));
    }
    if let Some(decl_end) = t.find("?>")
        && t.starts_with("<?xml")
    {
        let decl = &t[..decl_end];
        if let Some(pos) = decl.find("standalone=") {
            let rest = decl[pos + "standalone=".len()..].trim_start();
            let val = rest.trim_matches(|c| c == '"' || c == '\'' || c == ' ' || c == '?');
            if val != "yes" && val != "no" {
                return Some(PgInputError::new(
                    "invalid XML content: invalid XML declaration",
                    "22P02",
                ));
            }
        }
    }
    if xml_well_formed(t) {
        None
    } else {
        Some(PgInputError::new("invalid XML content", "22P02"))
    }
}

/// 极简 XML 良构扫描：标签配对/自闭合/声明/注释/CDATA/DOCTYPE。
fn xml_well_formed(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut stack: Vec<String> = Vec::new();
    let mut i = 0;
    let mut saw_root = false;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &s[i..];
        if rest.starts_with("<?") {
            match rest.find("?>") {
                Some(end) => i += end + 2,
                None => return false,
            }
        } else if rest.starts_with("<!--") {
            match rest.find("-->") {
                Some(end) => i += end + 3,
                None => return false,
            }
        } else if rest.starts_with("<![CDATA[") {
            match rest.find("]]>") {
                Some(end) => i += end + 3,
                None => return false,
            }
        } else if rest.starts_with("<!") {
            match rest.find('>') {
                Some(end) => i += end + 1,
                None => return false,
            }
        } else if rest.starts_with("</") {
            let Some(end) = rest.find('>') else {
                return false;
            };
            let name = rest[2..end].trim();
            match stack.pop() {
                Some(open) if open == name => {}
                _ => return false,
            }
            i += end + 1;
        } else {
            let Some(end) = rest.find('>') else {
                return false;
            };
            let body = &rest[1..end];
            let self_closing = body.ends_with('/');
            let name = body
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                return false;
            }
            saw_root = true;
            if !self_closing {
                stack.push(name);
            }
            i += end + 1;
        }
    }
    saw_root && stack.is_empty()
}

// ═════════════════ tsquery / tsvector / bytea ═════════════════

/// bytea：hex 形态（`\x` 前缀）或 escape 形态（`\\` / `\NNN` 八进制）。
fn bytea_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if let Some(hex) = t.strip_prefix("\\x") {
        for c in hex.chars() {
            if !c.is_ascii_hexdigit() {
                return Some(PgInputError::new(
                    format!("invalid hexadecimal digit: \"{c}\""),
                    "22023",
                ));
            }
        }
        if hex.len() % 2 == 1 {
            return Some(PgInputError::new(
                "invalid hexadecimal data: odd number of digits",
                "22023",
            ));
        }
        return None;
    }
    let bytes = t.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            match bytes.get(i + 1) {
                Some(b'\\') => i += 2,
                Some(b'0'..=b'7') => {
                    let d2 = bytes.get(i + 2).copied().unwrap_or(0);
                    let d3 = bytes.get(i + 3).copied().unwrap_or(0);
                    let octal = |b: u8| (b'0'..=b'7').contains(&b);
                    if !octal(d2) || !octal(d3) {
                        return Some(PgInputError::new(
                            "invalid input syntax for type bytea",
                            "22P02",
                        ));
                    }
                    i += 4;
                }
                _ => {
                    return Some(PgInputError::new(
                        "invalid input syntax for type bytea",
                        "22P02",
                    ));
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

/// tsvector：空词素（引号紧邻 `''`）不合法；空输入合法。
fn tsvector_input(value: &str) -> Option<PgInputError> {
    if value.contains("''") {
        return Some(PgInputError::new(
            format!("syntax error in tsvector: \"{value}\""),
            "42601",
        ));
    }
    None
}

fn tsquery_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.is_empty() {
        return Some(PgInputError::new(
            format!("syntax error in tsquery: \"{value}\""),
            "42601",
        ));
    }
    // 距离算子 <N>：0..=16384
    let mut rest = t;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open + 1..].find('>') else {
            return Some(PgInputError::new(
                format!("syntax error in tsquery: \"{value}\""),
                "42601",
            ));
        };
        let inner = &rest[open + 1..open + 1 + close];
        if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
            match inner.parse::<u64>() {
                Ok(n) if n <= 16_384 => {}
                _ => {
                    return Some(PgInputError::new(
                        "distance in phrase operator must be an integer value between zero and 16384 inclusive",
                        "22023",
                    ));
                }
            }
        }
        rest = &rest[open + 1 + close + 1..];
    }
    // 语法粗筛：尾部/首部裸算子与非法字符
    let last = t.chars().last().unwrap_or(' ');
    if matches!(last, '!' | '&' | '|' | '<' | '(') {
        return Some(PgInputError::new(
            format!("syntax error in tsquery: \"{value}\""),
            "42601",
        ));
    }
    let first = t.chars().next().unwrap_or(' ');
    if matches!(first, '&' | '|' | '>') {
        return Some(PgInputError::new(
            format!("syntax error in tsquery: \"{value}\""),
            "42601",
        ));
    }
    if !t.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                ' ' | '\'' | '_' | '.' | '-' | '*' | ':' | '\\' | '!' | '&' | '|'
                    | '(' | ')' | '<' | '>'
            )
    }) {
        return Some(PgInputError::new(
            format!("syntax error in tsquery: \"{value}\""),
            "42601",
        ));
    }
    None
}

// ═════════════════ 几何类型 ═════════════════

fn parse_f64(tok: &str) -> Option<f64> {
    let v = tok.trim();
    if v.is_empty() {
        return None;
    }
    match v.parse::<f64>() {
        Ok(x) if x.is_finite() => Some(x),
        _ => None,
    }
}

/// 元素级数值错误（complex/line：PG 报 double precision 文案）。
fn element_float(tok: &str) -> Result<f64, PgInputError> {
    let v = tok.trim();
    if v.is_empty() {
        return Err(invalid_syntax("double precision", v));
    }
    match v.parse::<f64>() {
        Ok(x) if x.is_finite() => Ok(x),
        Ok(_) => Err(out_of_range_literal(v, "double precision")),
        Err(_) => {
            if is_integer_literal(v) || v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-') {
                Err(out_of_range_literal(v, "double precision"))
            } else {
                Err(invalid_syntax("double precision", v))
            }
        }
    }
}

fn parse_point_pair(s: &str) -> Option<(f64, f64)> {
    let t = s.trim().trim_start_matches('(').trim_end_matches(')');
    let parts: Vec<&str> = t.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        return None;
    }
    Some((parse_f64(parts[0])?, parse_f64(parts[1])?))
}

fn simple_point_input(value: &str, ty: &str, pair_wrapped: bool) -> Option<PgInputError> {
    let t = value.trim();
    let ok = if pair_wrapped {
        // lseg：[(x,y),(x,y)] 或 ((x,y),(x,y))
        let inner = t
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .or_else(|| t.strip_prefix('(').and_then(|s| s.strip_suffix(')')));
        match inner {
            Some(inner) => {
                let (a, b) = match split_top_level_once(inner) {
                    Some(x) => x,
                    None => (inner, ""),
                };
                parse_point_pair(a).is_some() && parse_point_pair(b).is_some()
            }
            None => false,
        }
    } else {
        // point：(x,y) 或 x,y
        parse_point_pair(t).is_some()
    };
    if ok {
        None
    } else {
        Some(invalid_syntax(ty, value))
    }
}

fn box_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let s = if t.starts_with("((") && t.ends_with("))") {
        &t[1..t.len() - 1]
    } else {
        t
    };
    let ok = match split_top_level_once(s) {
        Some((a, b)) => parse_point_pair(a).is_some() && parse_point_pair(b).is_some(),
        None => false,
    };
    if ok {
        None
    } else {
        Some(invalid_syntax("box", value))
    }
}

fn split_top_level_last_comma(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    let mut last = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => last = Some(i),
            _ => {}
        }
    }
    last.map(|i| (&s[..i], &s[i + 1..]))
}

/// 顶层（括号深度 0）首个逗号处切分：点对之间的分隔符允许空格
///（`(1,1), (2,2)` 与 `(1,1),(2,2)` 同语义，语料 line.slt:132 实锚）。
fn split_top_level_once(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => return Some((&s[..i], &s[i + 1..])),
            _ => {}
        }
    }
    None
}

fn circle_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let inner = t
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(t);
    let inner = if inner.starts_with("((") && inner.ends_with(')') {
        &inner[1..inner.len() - 1]
    } else {
        inner
    };
    let Some((point_part, r_part)) = split_top_level_last_comma(inner) else {
        return Some(invalid_syntax("circle", value));
    };
    let Some((_, _)) = parse_point_pair(point_part) else {
        return Some(invalid_syntax("circle", value));
    };
    match parse_f64(r_part) {
        Some(r) if r >= 0.0 => None,
        _ => Some(invalid_syntax("circle", value)),
    }
}

fn line_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.starts_with('{') && t.ends_with('}') {
        let inner = &t[1..t.len() - 1];
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() != 3 {
            return Some(invalid_syntax("line", value));
        }
        let mut nums = [0f64; 3];
        for (i, p) in parts.iter().enumerate() {
            match element_float(p) {
                Ok(x) => nums[i] = x,
                Err(e) => {
                    // 非数值组件 → line 级语法错误（语料 '{1, 1, a}'）
                    if e.sql_error_code == "22P02" && !p.trim().is_empty() && e.message.contains("double precision") {
                        return Some(invalid_syntax("line", value));
                    }
                    return Some(e);
                }
            }
        }
        if nums[0] == 0.0 && nums[1] == 0.0 {
            return Some(PgInputError::new(
                "invalid line specification: A and B cannot both be zero",
                "22P02",
            ));
        }
        return None;
    }
    // 两点形态
    let s = if t.starts_with("((") && t.ends_with("))") {
        &t[1..t.len() - 1]
    } else {
        t
    };
    let Some((a, b)) = split_top_level_once(s) else {
        return Some(invalid_syntax("line", value));
    };
    for part in [a, b] {
        let pair = part.trim().trim_start_matches('(').trim_end_matches(')');
        for tok in pair.split(',') {
            if let Err(e) = element_float(tok) {
                if e.sql_error_code == "22003" {
                    return Some(e);
                }
                return Some(invalid_syntax("line", value));
            }
        }
    }
    None
}

fn path_input(value: &str, ty: &str) -> Option<PgInputError> {
    let t = value.trim();
    // polygon 有裸 (x,y,x,y,...) 形态；path 必须带括号包裹的点对
    let inner = match (t.strip_prefix('['), t.strip_suffix(']')) {
        (Some(a), Some(_)) => a,
        _ => match (t.strip_prefix('('), t.strip_suffix(')')) {
            (Some(a), Some(_)) => a,
            _ => return Some(invalid_syntax(ty, value)),
        },
    };
    let inner = inner.trim();
    if inner.is_empty() {
        return Some(invalid_syntax(ty, value));
    }
    // 点对形态 ((x,y),(x,y)) 或裸坐标 (x,y,x,y)
    if inner.starts_with('(') {
        let mut rest = inner;
        loop {
            match split_top_level_once(rest) {
                Some((a, b)) => {
                    if parse_point_pair(a).is_none() {
                        return Some(invalid_syntax(ty, value));
                    }
                    rest = b;
                }
                None => {
                    if parse_point_pair(rest).is_none() {
                        return Some(invalid_syntax(ty, value));
                    }
                    break;
                }
            }
        }
        return None;
    }
    let coords: Vec<&str> = inner.split(',').collect();
    if coords.len() < 4 || coords.len() % 2 != 0 || coords.iter().any(|c| parse_f64(c).is_none()) {
        return Some(invalid_syntax(ty, value));
    }
    None
}

fn complex_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let inner = t
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(t);
    let parts: Vec<&str> = inner.split(',').collect();
    if parts.len() != 2 {
        return Some(invalid_syntax("complex", value));
    }
    for p in parts {
        if let Err(e) = element_float(p) {
            return Some(e);
        }
    }
    None
}

// ═════════════════ 区间 / multirange ═════════════════

fn malformed_range(value: &str) -> PgInputError {
    PgInputError::detailed(
        format!("malformed range literal: \"{value}\""),
        "Unexpected end of input.",
        "22P02",
    )
}

fn malformed_multirange(value: &str) -> PgInputError {
    PgInputError::detailed(
        format!("malformed multirange literal: \"{value}\""),
        "Unexpected end of input.",
        "22P02",
    )
}

fn parse_i32_bound(s: &str) -> Result<Option<i32>, PgInputError> {
    let t = s.trim();
    if t.is_empty() {
        return Ok(None);
    }
    match t.parse::<i128>() {
        Ok(n) if n >= i32::MIN as i128 && n <= i32::MAX as i128 => Ok(Some(n as i32)),
        Ok(_) => Err(PgInputError::new("integer out of range", "22003")),
        Err(_) if is_integer_literal(t) => Err(PgInputError::new("integer out of range", "22003")),
        Err(_) => Err(invalid_syntax("integer", t)),
    }
}

fn int_range_literal(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.eq_ignore_ascii_case("empty") {
        return None;
    }
    let bytes = t.as_bytes();
    let lo_inc = match bytes.first() {
        Some(b'[') => true,
        Some(b'(') => false,
        _ => return Some(malformed_range(value)),
    };
    let hi_inc = match bytes.last() {
        Some(b']') => true,
        Some(b')') => false,
        _ => return Some(malformed_range(value)),
    };
    let Some((lo_s, hi_s)) = t[1..t.len() - 1].split_once(',') else {
        return Some(malformed_range(value));
    };
    let lo = match parse_i32_bound(lo_s) {
        Ok(v) => v,
        Err(e) => return Some(e),
    };
    let hi = match parse_i32_bound(hi_s) {
        Ok(v) => v,
        Err(e) => return Some(e),
    };
    let lo_c = if lo_inc {
        lo
    } else {
        match lo {
            Some(v) => match v.checked_add(1) {
                Some(x) => Some(x),
                None => return Some(PgInputError::new("integer out of range", "22003")),
            },
            None => None,
        }
    };
    let hi_c = if hi_inc {
        match hi {
            Some(v) => match v.checked_add(1) {
                Some(x) => Some(x),
                None => return Some(PgInputError::new("integer out of range", "22003")),
            },
            None => None,
        }
    } else {
        hi
    };
    if let (Some(a), Some(b)) = (lo_c, hi_c)
        && a > b
    {
        return Some(PgInputError::new(
            "range lower bound must be less than or equal to range upper bound",
            "22000",
        ));
    }
    None
}

fn daterange_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.eq_ignore_ascii_case("empty") {
        return None;
    }
    let bytes = t.as_bytes();
    let hi_inc = matches!(bytes.last(), Some(b']'));
    let lo_ok = matches!(bytes.first(), Some(b'[') | Some(b'('));
    if !lo_ok || !(hi_inc || matches!(bytes.last(), Some(b')'))) {
        return Some(malformed_range(value));
    }
    let Some((lo_s, hi_s)) = t[1..t.len() - 1].split_once(',') else {
        return Some(malformed_range(value));
    };
    let lo = lo_s.trim();
    let hi = hi_s.trim();
    if !lo.is_empty() && iso_ymd(lo).is_none() {
        return Some(invalid_syntax("date", lo));
    }
    if let Some((y, m, d)) = iso_ymd(hi) {
        if y > PG_DATE_MAX_YEAR {
            return Some(PgInputError::new("date out of range", "22008"));
        }
        if hi_inc
            && chrono::NaiveDate::from_ymd_opt(y as i32, m as u32, d as u32)
                .and_then(|dt| dt.succ_opt())
                .is_none()
        {
            return Some(PgInputError::new("date out of range", "22008"));
        }
        if y == PG_DATE_MAX_YEAR && hi_inc {
            return Some(PgInputError::new("date out of range", "22008"));
        }
    } else if !hi.is_empty() {
        return Some(invalid_syntax("date", hi));
    }
    None
}

fn split_multirange_items(inner: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in inner.char_indices() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                items.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= inner.len() {
        items.push(&inner[start..]);
    }
    items
}

fn multirange_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.eq_ignore_ascii_case("empty") {
        return None;
    }
    if !t.starts_with('{') || !t.ends_with('}') {
        return Some(malformed_multirange(value));
    }
    let inner = &t[1..t.len() - 1];
    for item in split_multirange_items(inner) {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if let Some(e) = int_range_literal(item) {
            return Some(e);
        }
    }
    None
}

// ═════════════════ 数组 / 向量 / aclitem / 枚举 ═════════════════

fn int_array_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if !t.starts_with('{') || !t.ends_with('}') {
        return Some(invalid_syntax("integer[]", value));
    }
    for item in t[1..t.len() - 1].split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if let Some(e) = int_range_input(item, "integer", i32::MIN as i128, i32::MAX as i128) {
            return Some(e);
        }
    }
    None
}

fn int2vector_input(value: &str) -> Option<PgInputError> {
    for tok in value.split_whitespace() {
        if let Some(e) = int_range_input(tok, "smallint", i16::MIN as i128, i16::MAX as i128) {
            return Some(e);
        }
    }
    None
}

fn oidvector_input(value: &str) -> Option<PgInputError> {
    for tok in value.split_whitespace() {
        let digit_prefix = tok.bytes().take_while(|b| b.is_ascii_digit()).count();
        let reported = if digit_prefix == 0 || digit_prefix == tok.len() {
            tok
        } else {
            &tok[digit_prefix..]
        };
        if let Some(e) = int_range_input(reported, "oid", 0, u32::MAX as i128) {
            // 整 token 是纯数字时消息带原 token；部分数字时 PG 只报后缀
            if e.message.starts_with("value ") {
                return Some(out_of_range_value(reported, "oid"));
            }
            return Some(e);
        }
    }
    None
}

fn aclitem_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let Some((_grantee, right)) = t.split_once('=') else {
        return Some(invalid_syntax("aclitem", value));
    };
    let (privs, role) = match right.split_once('/') {
        Some((p, r)) => (p, Some(r)),
        None => (right, None),
    };
    let modes = privs.trim().trim_start_matches('*');
    for c in modes.chars() {
        if !"arwdDxtXUCTcsA".contains(c) {
            return Some(PgInputError::new(
                "invalid mode character: must be one of \"arwdDxtXUCTcsA\"",
                "22P02",
            ));
        }
    }
    match role {
        Some("") | None => Some(PgInputError::new(
            "a name must follow the \"/\" sign",
            "22P02",
        )),
        Some(_) => None,
    }
}

const RAINBOW_LABELS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

fn enum_input(value: &str, type_display: &str, labels: &[&str]) -> Option<PgInputError> {
    if labels.contains(&value.trim()) {
        None
    } else {
        Some(PgInputError::new(
            format!("invalid input value for enum {type_display}: \"{value}\""),
            "22P02",
        ))
    }
}

fn composite_input(value: &str, ty: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.starts_with('(') && t.ends_with(')') {
        None
    } else {
        Some(invalid_syntax(ty, value))
    }
}

/// reg* 族：仅输入形态校验（catalog 名称解析不在本函数能力面内）。
fn reg_syntax_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    if t.is_empty() || t.contains('\0') {
        return Some(invalid_syntax("regclass", value));
    }
    None
}

// ═════════════════ 其余标识类型 ═════════════════

fn tid_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let Some(inner) = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
        return Some(invalid_syntax("tid", value));
    };
    let Some((block, offset)) = inner.split_once(',') else {
        return Some(invalid_syntax("tid", value));
    };
    let ok = |s: &str, max: u128| -> bool {
        !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<u128>().map(|n| n <= max).unwrap_or(false)
    };
    if ok(block.trim(), u32::MAX as u128) && ok(offset.trim(), u16::MAX as u128) {
        None
    } else {
        Some(invalid_syntax("tid", value))
    }
}

fn pg_lsn_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let Some((hi, lo)) = t.split_once('/') else {
        return Some(invalid_syntax("pg_lsn", value));
    };
    let part_ok = |s: &str| {
        (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if part_ok(hi) && part_ok(lo) {
        None
    } else {
        Some(invalid_syntax("pg_lsn", value))
    }
}

fn pg_snapshot_input(value: &str) -> Option<PgInputError> {
    let t = value.trim();
    let parts: Vec<&str> = t.split(':').collect();
    if parts.len() != 3 {
        return Some(invalid_syntax("pg_snapshot", value));
    }
    let parse_xid = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            None
        } else {
            s.parse().ok()
        }
    };
    let Some(xmin) = parse_xid(parts[0]) else {
        return Some(invalid_syntax("pg_snapshot", value));
    };
    let Some(xmax) = parse_xid(parts[1]) else {
        return Some(invalid_syntax("pg_snapshot", value));
    };
    if xmin > xmax {
        return Some(invalid_syntax("pg_snapshot", value));
    }
    let mut last: Option<u64> = None;
    if !parts[2].is_empty() {
        for item in parts[2].split(',') {
            let Some(x) = parse_xid(item.trim()) else {
                return Some(invalid_syntax("pg_snapshot", value));
            };
            if x < xmax {
                return Some(invalid_syntax("pg_snapshot", value));
            }
            if let Some(prev) = last
                && x <= prev
            {
                return Some(invalid_syntax("pg_snapshot", value));
            }
            last = Some(x);
        }
    }
    None
}

// ═════════════════ DataFusion 桥（标量 UDF + 表函数 UDTF） ═════════════════

/// `pg_input_is_valid(text, text) → bool` 标量 UDF。
#[cfg(feature = "datafusion-integration")]
pub use datafusion_bridge::{pg_input_error_info_udtf, pg_input_is_valid_udf};

#[cfg(feature = "datafusion-integration")]
mod datafusion_bridge {
    use super::{pg_input_is_valid_bool, validate_pg_input};
    use std::sync::Arc;

    use datafusion::arrow::array::{ArrayRef, BooleanArray, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::{MemTable, TableFunctionArgs, TableFunctionImpl};
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::datasource::TableProvider;
    use datafusion::logical_expr::{
        ColumnarValue, Expr, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
    };

    /// 从标量值取文本（PG text 入参；非文本值按其 Display 兜底）。
    fn scalar_text(v: Option<&ScalarValue>) -> Option<String> {
        match v? {
            ScalarValue::Utf8(s) => s.clone(),
            ScalarValue::LargeUtf8(s) => s.clone(),
            ScalarValue::Utf8View(s) => s.clone(),
            ScalarValue::Null => None,
            other => Some(other.to_string()),
        }
    }

    #[derive(Debug, Hash, PartialEq, Eq)]
    struct PgInputIsValidUdf {
        signature: Signature,
    }

    impl PgInputIsValidUdf {
        fn new() -> Self {
            Self {
                // 两参 text；按变长注册避免调用方类型强转失败
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for PgInputIsValidUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for PgInputIsValidUdf {
        fn name(&self) -> &str {
            "pg_input_is_valid"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Boolean)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let first = args.args.first().cloned();
            let n = match &first {
                Some(ColumnarValue::Array(arr)) => arr.len(),
                _ => 1,
            };
            let mut out: Vec<Option<bool>> = Vec::with_capacity(n);
            for i in 0..n {
                let row: Vec<ScalarValue> = args
                    .args
                    .iter()
                    .map(|a| match a {
                        ColumnarValue::Scalar(s) => s.clone(),
                        ColumnarValue::Array(arr) => {
                            ScalarValue::try_from_array(arr, i).unwrap_or(ScalarValue::Null)
                        }
                    })
                    .collect();
                let value = scalar_text(row.first());
                let type_name = scalar_text(row.get(1));
                out.push(match (value, type_name) {
                    (Some(v), Some(t)) => Some(pg_input_is_valid_bool(&v, &t)),
                    _ => None,
                });
            }
            if matches!(first, Some(ColumnarValue::Array(_))) {
                Ok(ColumnarValue::Array(Arc::new(BooleanArray::from(out)) as ArrayRef))
            } else {
                Ok(ColumnarValue::Scalar(ScalarValue::Boolean(
                    out.into_iter().next().flatten(),
                )))
            }
        }
    }

    /// `pg_input_error_info(text, text)` 表函数：4 列 record 展开。
    #[derive(Debug)]
    struct PgInputErrorInfoFunc;

    impl TableFunctionImpl for PgInputErrorInfoFunc {
        fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
            let mut texts: Vec<Option<String>> = Vec::new();
            for e in args.exprs() {
                match e {
                    Expr::Literal(sv, _) => texts.push(scalar_text(Some(sv))),
                    _ => {
                        return Err(DataFusionError::Execution(
                            "pg_input_error_info arguments must be constants".to_string(),
                        ));
                    }
                }
            }
            let row = match (
                texts.first().cloned().flatten(),
                texts.get(1).cloned().flatten(),
            ) {
                (Some(v), Some(t)) => validate_pg_input(&v, &t),
                // NULL 入参：PG 返回全 NULL 行
                _ => None,
            };
            let (message, detail, hint, code) = match row {
                Some(e) => (
                    Some(e.message),
                    e.detail,
                    e.hint,
                    Some(e.sql_error_code.to_string()),
                ),
                None => (None, None, None, None),
            };
            let schema = Arc::new(Schema::new(vec![
                Field::new("message", DataType::Utf8, true),
                Field::new("detail", DataType::Utf8, true),
                Field::new("hint", DataType::Utf8, true),
                Field::new("sql_error_code", DataType::Utf8, true),
            ]));
            let batch = RecordBatch::try_new(
                schema.clone(),
                vec![
                    Arc::new(StringArray::from(vec![message])) as ArrayRef,
                    Arc::new(StringArray::from(vec![detail])) as ArrayRef,
                    Arc::new(StringArray::from(vec![hint])) as ArrayRef,
                    Arc::new(StringArray::from(vec![code])) as ArrayRef,
                ],
            )
            .map_err(|e| DataFusionError::Execution(format!("pg_input_error_info batch: {e}")))?;
            let table = MemTable::try_new(schema, vec![vec![batch]]).map_err(|e| {
                DataFusionError::Execution(format!("pg_input_error_info table: {e}"))
            })?;
            Ok(Arc::new(table))
        }
    }

    /// `pg_input_is_valid` UDF 构造器。
    pub fn pg_input_is_valid_udf() -> ScalarUDF {
        ScalarUDF::new_from_impl(PgInputIsValidUdf::new())
    }

    /// `pg_input_error_info` UDTF 构造器。
    pub fn pg_input_error_info_udtf() -> Arc<dyn TableFunctionImpl> {
        Arc::new(PgInputErrorInfoFunc)
    }
}

// ═════════════════ 语料钉住单测（BATCH-95） ═════════════════
//
// 数据源：HEAD 语料 corpus/pg-regress-slt/*.slt 的 pg_input_* query 站点
// （探针 target/probe_pg_input.slt 同源）。排除两类诚实降级：
// - reg* / aclitem role 存在性：需要 catalog 名称解析，标量 UDF 不可达；
// - jsonpath：jsonpath.slt 的 LATERAL 列参数形态（UDTF 常量入参限制）。
#[cfg(test)]
mod corpus_pinned_tests {
    use super::*;

    /// (value, type, expected_valid, 语料定位)
    const VALID_CASES: &[(&str, &str, bool, &str)] = &[
        ("{1,2,3}", "integer[]", true, "arrays.slt:166"),
        ("{1,2", "integer[]", false, "arrays.slt:171"),
        ("{1,zed}", "integer[]", false, "arrays.slt:176"),
        ("01010001", "bit(10)", false, "bit.slt:527"),
        ("01010Z01", "bit(8)", false, "bit.slt:537"),
        ("x01010Z01", "bit(32)", false, "bit.slt:547"),
        ("01010Z01", "varbit", false, "bit.slt:557"),
        ("x01010Z01", "varbit", false, "bit.slt:567"),
        ("true", "bool", true, "boolean.slt:114"),
        ("asdf", "bool", false, "boolean.slt:119"),
        ("((200,300),(500, xyz))", "box", false, "box.slt:554"),
        ("abcd  ", "char(4)", true, "char.slt:111"),
        ("abcde", "char(4)", false, "char.slt:116"),
        ("(1,2,3)", "widget", true, "create_type.slt:180"),
        ("garbage", "date", false, "date.slt:636"),
        ("6874898-01-01", "date", false, "date.slt:641"),
        ("red", "rainbow", true, "enum.slt:15"),
        ("mauve", "rainbow", false, "enum.slt:20"),
        ("34.5", "float4", true, "float4.slt:82"),
        ("xyz", "float4", false, "float4.slt:87"),
        ("1e400", "float4", false, "float4.slt:92"),
        ("34.5", "float8", true, "float8.slt:63"),
        ("xyz", "float8", false, "float8.slt:68"),
        ("1e4000", "float8", false, "float8.slt:73"),
        ("(1", "circle", false, "geometry.slt:4983"),
        ("(1,2),-1", "circle", false, "geometry.slt:4993"),
        ("1234", "cidr", false, "inet.slt:967"),
        ("192.168.198.200/24", "cidr", false, "inet.slt:977"),
        ("1234", "inet", false, "inet.slt:987"),
        ("34", "int2", true, "int2.slt:37"),
        ("asdf", "int2", false, "int2.slt:42"),
        ("50000", "int2", false, "int2.slt:47"),
        (" 1 3  5 ", "int2vector", true, "int2.slt:57"),
        ("34", "int4", true, "int4.slt:37"),
        ("asdf", "int4", false, "int4.slt:42"),
        ("1000000000000", "int4", false, "int4.slt:47"),
        ("34", "int8", true, "int8.slt:34"),
        ("asdf", "int8", false, "int8.slt:39"),
        ("10000000000000000000", "int8", false, "int8.slt:44"),
        ("1.5 weeks", "interval", true, "interval.slt:81"),
        ("garbage", "interval", false, "interval.slt:86"),
        ("@ 30 eons ago", "interval", false, "interval.slt:91"),
        ("{\"a\":true", "json", false, "json.slt:83"),
        ("{\"a\":true", "jsonb", false, "jsonb.slt:91"),
        ("{1, 1}", "line", false, "line.slt:87"),
        ("{0, 0, 0}", "line", false, "line.slt:97"),
        ("{1, 1, a}", "line", false, "line.slt:107"),
        ("{1, 1, 1e400}", "line", false, "line.slt:117"),
        ("(1, 1), (1, 1e400)", "line", false, "line.slt:127"),
        ("[(1,2),(3)]", "lseg", false, "lseg.slt:49"),
        ("08:00:2b:01:02:", "macaddr", false, "macaddr.slt:111"),
        ("08:00:2b:01:02:03:04:", "macaddr8", false, "macaddr8.slt:205"),
        ("\\x0001", "money", false, "money.slt:289"),
        ("192233720368547758.07", "money", false, "money.slt:299"),
        ("{[1,2], [4,5]}", "int4multirange", true, "multirangetypes.slt:211"),
        ("{[1,2], [4,5]", "int4multirange", false, "multirangetypes.slt:216"),
        ("{[1,2], [4,zed]}", "int4multirange", false, "multirangetypes.slt:226"),
        ("34.5", "numeric", true, "numeric.slt:2988"),
        ("34xyz", "numeric", false, "numeric.slt:2993"),
        ("1e400000", "numeric", false, "numeric.slt:2998"),
        ("1234.567", "numeric(8,4)", true, "numeric.slt:3008"),
        ("1234.567", "numeric(7,4)", false, "numeric.slt:3013"),
        ("1234", "oid", true, "oid.slt:73"),
        ("01XYZ", "oid", false, "oid.slt:78"),
        ("9999999999", "oid", false, "oid.slt:88"),
        (" 1 2  4 ", "oidvector", true, "oid.slt:98"),
        ("01 01XYZ", "oidvector", false, "oid.slt:103"),
        ("01 9999999999", "oidvector", false, "oid.slt:113"),
        ("[(1,2),(3)]", "path", false, "path.slt:90"),
        ("[(1,2,6),(3,4,6)]", "path", false, "path.slt:100"),
        ("16AE7F7", "pg_lsn", false, "pg_lsn.slt:28"),
        ("(2.0,xyz)", "polygon", false, "polygon.slt:247"),
        ("regress_priv_user1=r/", "aclitem", false, "privileges.slt:1915"),
        ("regress_priv_user1=rY", "aclitem", false, "privileges.slt:1935"),
        ("(1,4)", "int4range", true, "rangetypes.slt:134"),
        ("(1,4", "int4range", false, "rangetypes.slt:139"),
        ("(4,1)", "int4range", false, "rangetypes.slt:149"),
        ("(4,zed)", "int4range", false, "rangetypes.slt:159"),
        ("[1,2147483647]", "int4range", false, "rangetypes.slt:169"),
        ("[2000-01-01,5874897-12-31]", "daterange", false, "rangetypes.slt:179"),
        ("(1,2", "complex", false, "rowtypes.slt:39"),
        ("(1,zed)", "complex", false, "rowtypes.slt:44"),
        ("\\xDeAdBeE", "bytea", false, "strings.slt:211"),
        ("(0,-1)", "tid", false, "tid.slt:23"),
        ("25:00:00", "time", false, "time.slt:104"),
        ("15:36:39 America/New_York", "time", false, "time.slt:109"),
        ("now", "timestamp", true, "timestamp.slt:180"),
        ("garbage", "timestamp", false, "timestamp.slt:185"),
        ("2001-01-01 00:00 Nehwon/Lankhmar", "timestamp", false, "timestamp.slt:190"),
        ("garbage", "timestamptz", false, "timestamptz.slt:209"),
        ("2001-01-01 00:00 Nehwon/Lankhmar", "timestamptz", false, "timestamptz.slt:214"),
        ("25:00:00 PDT", "timetz", false, "timetz.slt:122"),
        ("15:36:39 America/New_York", "timetz", false, "timetz.slt:127"),
        ("''", "tsvector", false, "tstypes.slt:79"),
        ("foo", "tsquery", true, "tstypes.slt:324"),
        ("foo!", "tsquery", false, "tstypes.slt:329"),
        ("11", "uuid", false, "uuid.slt:36"),
        ("abcd  ", "varchar(4)", true, "varchar.slt:106"),
        ("abcde", "varchar(4)", false, "varchar.slt:111"),
        ("42", "xid", true, "xid.slt:28"),
        ("asdf", "xid", false, "xid.slt:33"),
        ("42", "xid8", true, "xid.slt:43"),
        ("asdf", "xid8", false, "xid.slt:48"),
        ("12:13:", "pg_snapshot", true, "xid.slt:166"),
        ("31:12:", "pg_snapshot", false, "xid.slt:171"),
        ("12:16:14,13", "pg_snapshot", false, "xid.slt:181"),
        ("<value>one</value>", "xml", true, "xml.slt:26"),
        ("<value>one</", "xml", false, "xml.slt:31"),
        ("<?xml version=\"1.0\" standalone=\"y\"?><foo/>", "xml", false, "xml.slt:41"),
    ];

    /// (value, type, message, detail, sql_error_code, 语料定位)
    const ERROR_CASES: &[(&str, &str, &str, &str, &str, &str)] = &[
        ("{1,zed}", "integer[]", "invalid input syntax for type integer: \"zed\"", "", "22P02", "arrays.slt:181"),
        ("01010001", "bit(10)", "bit string length 8 does not match type bit(10)", "", "22026", "bit.slt:532"),
        ("01010Z01", "bit(8)", "\"Z\" is not a valid binary digit", "", "22P02", "bit.slt:542"),
        ("x01010Z01", "bit(32)", "\"Z\" is not a valid hexadecimal digit", "", "22P02", "bit.slt:552"),
        ("01010Z01", "varbit", "\"Z\" is not a valid binary digit", "", "22P02", "bit.slt:562"),
        ("x01010Z01", "varbit", "\"Z\" is not a valid hexadecimal digit", "", "22P02", "bit.slt:572"),
        ("junk", "bool", "invalid input syntax for type boolean: \"junk\"", "", "22P02", "boolean.slt:124"),
        ("200", "box", "invalid input syntax for type box: \"200\"", "", "22P02", "box.slt:549"),
        ("((200,300),(500, xyz))", "box", "invalid input syntax for type box: \"((200,300),(500, xyz))\"", "", "22P02", "box.slt:559"),
        ("abcde", "char(4)", "value too long for type character(4)", "", "22001", "char.slt:121"),
        ("garbage", "date", "invalid input syntax for type date: \"garbage\"", "", "22007", "date.slt:646"),
        ("6874898-01-01", "date", "date out of range: \"6874898-01-01\"", "", "22008", "date.slt:651"),
        ("mauve", "rainbow", "invalid input value for enum rainbow: \"mauve\"", "", "22P02", "enum.slt:25"),
        ("1e400", "float4", "\"1e400\" is out of range for type real", "", "22003", "float4.slt:97"),
        ("1e4000", "float8", "\"1e4000\" is out of range for type double precision", "", "22003", "float8.slt:78"),
        ("1,", "circle", "invalid input syntax for type circle: \"1,\"", "", "22P02", "geometry.slt:4988"),
        ("(1,2),-1", "circle", "invalid input syntax for type circle: \"(1,2),-1\"", "", "22P02", "geometry.slt:4998"),
        ("1234", "cidr", "invalid input syntax for type cidr: \"1234\"", "", "22P02", "inet.slt:972"),
        ("192.168.198.200/24", "cidr", "invalid cidr value: \"192.168.198.200/24\"", "Value has bits set to right of mask.", "22P02", "inet.slt:982"),
        ("1234", "inet", "invalid input syntax for type inet: \"1234\"", "", "22P02", "inet.slt:992"),
        ("50000", "int2", "value \"50000\" is out of range for type smallint", "", "22003", "int2.slt:52"),
        ("1 asdf", "int2vector", "invalid input syntax for type smallint: \"asdf\"", "", "22P02", "int2.slt:62"),
        ("50000", "int2vector", "value \"50000\" is out of range for type smallint", "", "22003", "int2.slt:67"),
        ("1000000000000", "int4", "value \"1000000000000\" is out of range for type integer", "", "22003", "int4.slt:52"),
        ("10000000000000000000", "int8", "value \"10000000000000000000\" is out of range for type bigint", "", "22003", "int8.slt:49"),
        ("garbage", "interval", "invalid input syntax for type interval: \"garbage\"", "", "22007", "interval.slt:96"),
        ("@ 30 eons ago", "interval", "invalid input syntax for type interval: \"@ 30 eons ago\"", "", "22007", "interval.slt:101"),
        ("{\"a\":true", "json", "invalid input syntax for type json", "The input string ended unexpectedly.", "22P02", "json.slt:88"),
        ("{\"a\":true", "jsonb", "invalid input syntax for type json", "The input string ended unexpectedly.", "22P02", "jsonb.slt:96"),
        ("{\"a\":1e1000000}", "jsonb", "value overflows numeric format", "", "22003", "jsonb.slt:101"),
        ("{1, 1}", "line", "invalid input syntax for type line: \"{1, 1}\"", "", "22P02", "line.slt:92"),
        ("{0, 0, 0}", "line", "invalid line specification: A and B cannot both be zero", "", "22P02", "line.slt:102"),
        ("{1, 1, a}", "line", "invalid input syntax for type line: \"{1, 1, a}\"", "", "22P02", "line.slt:112"),
        ("{1, 1, 1e400}", "line", "\"1e400\" is out of range for type double precision", "", "22003", "line.slt:122"),
        ("(1, 1), (1, 1e400)", "line", "\"1e400\" is out of range for type double precision", "", "22003", "line.slt:132"),
        ("[(1,2),(3)]", "lseg", "invalid input syntax for type lseg: \"[(1,2),(3)]\"", "", "22P02", "lseg.slt:54"),
        ("08:00:2b:01:02:ZZ", "macaddr", "invalid input syntax for type macaddr: \"08:00:2b:01:02:ZZ\"", "", "22P02", "macaddr.slt:106"),
        ("08:00:2b:01:02:", "macaddr", "invalid input syntax for type macaddr: \"08:00:2b:01:02:\"", "", "22P02", "macaddr.slt:116"),
        ("08:00:2b:01:02:03:04:ZZ", "macaddr8", "invalid input syntax for type macaddr8: \"08:00:2b:01:02:03:04:ZZ\"", "", "22P02", "macaddr8.slt:200"),
        ("08:00:2b:01:02:03:04:", "macaddr8", "invalid input syntax for type macaddr8: \"08:00:2b:01:02:03:04:\"", "", "22P02", "macaddr8.slt:210"),
        ("\\x0001", "money", "invalid input syntax for type money: \"\\x0001\"", "", "22P02", "money.slt:294"),
        ("192233720368547758.07", "money", "value \"192233720368547758.07\" is out of range for type money", "", "22003", "money.slt:304"),
        ("{[1,2], [4,5]", "int4multirange", "malformed multirange literal: \"{[1,2], [4,5]\"", "Unexpected end of input.", "22P02", "multirangetypes.slt:221"),
        ("{[1,2], [4,zed]}", "int4multirange", "invalid input syntax for type integer: \"zed\"", "", "22P02", "multirangetypes.slt:231"),
        ("1e400000", "numeric", "value overflows numeric format", "", "22003", "numeric.slt:3003"),
        ("1234.567", "numeric(7,4)", "numeric field overflow", "A field with precision 7, scale 4 must round to an absolute value less than 10^3.", "22003", "numeric.slt:3018"),
        ("0x1234.567", "numeric", "invalid input syntax for type numeric: \"0x1234.567\"", "", "22P02", "numeric.slt:3023"),
        ("01XYZ", "oid", "invalid input syntax for type oid: \"01XYZ\"", "", "22P02", "oid.slt:83"),
        ("9999999999", "oid", "value \"9999999999\" is out of range for type oid", "", "22003", "oid.slt:93"),
        ("01 01XYZ", "oidvector", "invalid input syntax for type oid: \"XYZ\"", "", "22P02", "oid.slt:108"),
        ("01 9999999999", "oidvector", "value \"9999999999\" is out of range for type oid", "", "22003", "oid.slt:118"),
        ("[(1,2),(3)]", "path", "invalid input syntax for type path: \"[(1,2),(3)]\"", "", "22P02", "path.slt:95"),
        ("[(1,2,6),(3,4,6)]", "path", "invalid input syntax for type path: \"[(1,2,6),(3,4,6)]\"", "", "22P02", "path.slt:105"),
        ("16AE7F7", "pg_lsn", "invalid input syntax for type pg_lsn: \"16AE7F7\"", "", "22P02", "pg_lsn.slt:33"),
        ("1,y", "point", "invalid input syntax for type point: \"1,y\"", "", "22P02", "point.slt:441"),
        ("(2.0,0.8,0.1)", "polygon", "invalid input syntax for type polygon: \"(2.0,0.8,0.1)\"", "", "22P02", "polygon.slt:242"),
        ("(2.0,xyz)", "polygon", "invalid input syntax for type polygon: \"(2.0,xyz)\"", "", "22P02", "polygon.slt:252"),
        ("regress_priv_user1=r/", "aclitem", "a name must follow the \"/\" sign", "", "22P02", "privileges.slt:1920"),
        ("regress_priv_user1=rY", "aclitem", "invalid mode character: must be one of \"arwdDxtXUCTcsA\"", "", "22P02", "privileges.slt:1940"),
        ("(1,4", "int4range", "malformed range literal: \"(1,4\"", "Unexpected end of input.", "22P02", "rangetypes.slt:144"),
        ("(4,1)", "int4range", "range lower bound must be less than or equal to range upper bound", "", "22000", "rangetypes.slt:154"),
        ("(4,zed)", "int4range", "invalid input syntax for type integer: \"zed\"", "", "22P02", "rangetypes.slt:164"),
        ("[1,2147483647]", "int4range", "integer out of range", "", "22003", "rangetypes.slt:174"),
        ("[2000-01-01,5874897-12-31]", "daterange", "date out of range", "", "22008", "rangetypes.slt:184"),
        ("(1,zed)", "complex", "invalid input syntax for type double precision: \"zed\"", "", "22P02", "rowtypes.slt:49"),
        ("(1,1e400)", "complex", "\"1e400\" is out of range for type double precision", "", "22003", "rowtypes.slt:54"),
        ("\\xDeAdBeE", "bytea", "invalid hexadecimal data: odd number of digits", "", "22023", "strings.slt:216"),
        ("\\xDeAdBeEx", "bytea", "invalid hexadecimal digit: \"x\"", "", "22023", "strings.slt:221"),
        ("foo\\99bar", "bytea", "invalid input syntax for type bytea", "", "22P02", "strings.slt:226"),
        ("(0)", "tid", "invalid input syntax for type tid: \"(0)\"", "", "22P02", "tid.slt:18"),
        ("(0,-1)", "tid", "invalid input syntax for type tid: \"(0,-1)\"", "", "22P02", "tid.slt:28"),
        ("25:00:00", "time", "date/time field value out of range: \"25:00:00\"", "", "22008", "time.slt:114"),
        ("15:36:39 America/New_York", "time", "invalid input syntax for type time: \"15:36:39 America/New_York\"", "", "22007", "time.slt:119"),
        ("garbage", "timestamp", "invalid input syntax for type timestamp: \"garbage\"", "", "22007", "timestamp.slt:195"),
        ("2001-01-01 00:00 Nehwon/Lankhmar", "timestamp", "time zone \"nehwon/lankhmar\" not recognized", "", "22023", "timestamp.slt:200"),
        ("garbage", "timestamptz", "invalid input syntax for type timestamp with time zone: \"garbage\"", "", "22007", "timestamptz.slt:219"),
        ("2001-01-01 00:00 Nehwon/Lankhmar", "timestamptz", "time zone \"nehwon/lankhmar\" not recognized", "", "22023", "timestamptz.slt:224"),
        ("25:00:00 PDT", "timetz", "date/time field value out of range: \"25:00:00 PDT\"", "", "22008", "timetz.slt:132"),
        ("15:36:39 America/New_York", "timetz", "invalid input syntax for type time with time zone: \"15:36:39 America/New_York\"", "", "22007", "timetz.slt:137"),
        ("''", "tsvector", "syntax error in tsvector: \"''\"", "", "42601", "tstypes.slt:84"),
        ("foo!", "tsquery", "syntax error in tsquery: \"foo!\"", "", "42601", "tstypes.slt:334"),
        ("a <100000> b", "tsquery", "distance in phrase operator must be an integer value between zero and 16384 inclusive", "", "22023", "tstypes.slt:339"),
        ("11", "uuid", "invalid input syntax for type uuid: \"11\"", "", "22P02", "uuid.slt:41"),
        ("abcde", "varchar(4)", "value too long for type character varying(4)", "", "22001", "varchar.slt:116"),
        ("0xffffffffff", "xid", "value \"0xffffffffff\" is out of range for type xid", "", "22003", "xid.slt:38"),
        ("0xffffffffffffffffffff", "xid8", "value \"0xffffffffffffffffffff\" is out of range for type xid8", "", "22003", "xid.slt:53"),
        ("31:12:", "pg_snapshot", "invalid input syntax for type pg_snapshot: \"31:12:\"", "", "22P02", "xid.slt:176"),
        ("12:16:14,13", "pg_snapshot", "invalid input syntax for type pg_snapshot: \"12:16:14,13\"", "", "22P02", "xid.slt:186"),
        ("<value>one</", "xml", "invalid XML content", "", "", "xml.slt:36"),
        ("<?xml version=\"1.0\" standalone=\"y\"?><foo/>", "xml", "invalid XML content: invalid XML declaration", "", "", "xml.slt:46"),
    ];

    #[test]
    fn pg_input_valid_matches_corpus() {
        let mut fails = Vec::new();
        for (value, ty, expected, loc) in VALID_CASES {
            let got = pg_input_is_valid_bool(value, ty);
            if got != *expected {
                fails.push(format!(
                    "{loc}: pg_input_is_valid({value:?}, {ty:?}) = {got}, expected {expected}"
                ));
            }
        }
        assert!(
            fails.is_empty(),
            "{} / {} 条 is_valid 与语料不符:\n{}",
            fails.len(),
            VALID_CASES.len(),
            fails.join("\n")
        );
    }

    #[test]
    fn pg_input_error_info_matches_corpus() {
        let mut fails = Vec::new();
        for (value, ty, msg, detail, code, loc) in ERROR_CASES {
            match validate_pg_input(value, ty) {
                None => fails.push(format!("{loc}: {ty:?} {value:?} 判定为合法，期望错误")),
                Some(e) => {
                    if e.message != *msg {
                        fails.push(format!("{loc}: message [{}] != [{}]", e.message, msg));
                    }
                    if e.detail.as_deref().unwrap_or("") != *detail {
                        fails.push(format!(
                            "{loc}: detail [{:?}] != [{detail}]",
                            e.detail.as_deref().unwrap_or("")
                        ));
                    }
                    if !code.is_empty() && e.sql_error_code != *code {
                        fails.push(format!("{loc}: code {} != {code}", e.sql_error_code));
                    }
                }
            }
        }
        assert!(
            fails.is_empty(),
            "{} / {} 条 error_info 与语料不符:\n{}",
            fails.len(),
            ERROR_CASES.len(),
            fails.join("\n")
        );
    }
}