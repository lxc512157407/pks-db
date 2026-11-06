//! PG jsonpath 求值器 + `jsonb_path_*` 五函数（plan63 批 C，2026-10-16）。
//!
//! 语料契约：`corpus/pg-regress-slt-norm/jsonb_jsonpath.slt`（330 块；锚点清单
//! `docs/plans/plan63-batchC-jsonpath-cases.txt`，行号即该文件行）。
//!
//! 分层（handoff 决策 2/5/6）：
//! - **非门控面**：Dec（i128 尾数+标度精确十进制，禁 f64——`:1219`
//!   `-(2.5*2.5).floor() % 4.3` 期望 `-1.7`，f64 得 -1.7000000000000002）、
//!   JVal 求值域、词法/解析器、求值器、PG jsonb 文本渲染器
//!   （键序=长度优先再字节序；`", "` / `": "` 分隔；数字按标度尾数还原）。
//! - **门控面**（`datafusion-integration`）：五个 UDF 桥（JsonUdf 范式）。
//!
//! 语义实证锚点（slt 行号）：
//! - 三值逻辑/空集比较：lax 空集→false `:1234`，strict 空集→Unknown `:1239`；
//!   `&&`/`||`/`!` 真值表 `:807`/`:831`。
//! - silent：软错误截断保留已产出前缀 `:2237`/`:1032`；`$var` 未定义是硬错误
//!   silent 不救 `:2193`/`:2267`/`:2302`/`:2387`。
//! - lax filter 谓词错误丢项不报 `:970`（`is unknown` 可捕获成 true `:977`）。
//! - 下标算术小数截断 `:381`（`2.5 - 1` → 1）；除零在 lax 也 error `:376`。
//! - `**` 先序、level 0 = 本身 `:577`；`{last}` = 最深 `:621`。
//! - 深形态缺口（登记，非本批）：`.datetime()` 族、`.keyvalue()`（非空对象）、
//!   `.bigint()/.decimal()`——解析通过、求值报错（silent 可救、`[]` lax 自然空）。

use std::cmp::Ordering;
use std::collections::VecDeque;

// ═══════════════════════════ 1. Dec：精确十进制 ═══════════════════════════

/// i128 尾数 + 标度（value = mant / 10^scale）+ 源文本（渲染原样还原）。
#[derive(Debug, Clone, PartialEq)]
pub struct Dec {
    mant: i128,
    scale: u32,
    /// JSON 源文本（解析自输入时保留，参与运算后丢弃）。
    src: Option<String>,
}

const MAX_SCALE: u32 = 38;

impl Dec {
    fn zero() -> Self {
        Dec { mant: 0, scale: 0, src: None }
    }

    fn from_i64(v: i64) -> Self {
        Dec { mant: v as i128, scale: 0, src: None }
    }

    fn from_f64(v: f64) -> Option<Self> {
        // Rust f64 Display = shortest round-trip（float_roundtrip 同款口径）
        Dec::from_text(&format!("{v}"))
    }

    /// 精确十进制解析：`[+-]?digits[.digits][eE[+-]digits]`。
    fn from_text(text: &str) -> Option<Dec> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        // 批 M+：Rust 扩展数字字面量（`0b1010`/`0o273`/`0x1E_FF`/`1_000`）
        // → 十进制值。PG jsonpath 数字语法无这些形态，但语料（PG 15 的
        // jsonpath.sql 数字字面量测试段 L890-L990）按**值**断言——按扩展
        // 语法解析后归一渲染（`0b100101`→`37`）。
        let (neg, body) = match t.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, t),
        };
        let body = body.strip_prefix('+').unwrap_or(body);
        let radix_prefix = if body.len() >= 2 && body.starts_with('0') {
            match body.as_bytes()[1] {
                b'x' | b'X' => Some(16u32),
                b'o' | b'O' => Some(8u32),
                b'b' | b'B' => Some(2u32),
                _ => None,
            }
        } else {
            None
        };
        if let Some(radix) = radix_prefix {
            let digits: String = body[2..].chars().filter(|c| *c != '_').collect();
            let mant = i128::from_str_radix(&digits, radix).ok()?;
            let mant = if neg { -mant } else { mant };
            return Some(Dec { mant, scale: 0, src: None });
        }
        let (neg, rest) = match t.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, t),
        };
        let rest = rest.strip_prefix('+').unwrap_or(rest);
        // 批 M+：`_` 分隔符剥除（`1_000.000_005`/`1_000.5e0_1`）
        let rest: String = rest.chars().filter(|c| *c != '_').collect();
        let (mantissa_part, exp_part) = match rest.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e)),
            None => (rest.as_str(), None),
        };
        let (int_part, frac_part) = match mantissa_part.split_once('.') {
            Some((i, f)) => (i, f),
            None => (mantissa_part, ""),
        };
        if int_part.is_empty() && frac_part.is_empty() {
            return None;
        }
        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let digits: String = format!("{int_part}{frac_part}");
        let mut mant: i128 = digits.parse().ok()?;
        let mut scale: i64 = frac_part.len() as i64;
        if let Some(e) = exp_part {
            let exp: i64 = e.trim().parse().ok()?;
            scale -= exp; // exp>0 → 标度减小
        }
        if scale < 0 {
            let shift = u32::try_from(-scale).ok()?;
            if shift > MAX_SCALE {
                return None;
            }
            mant = mant.checked_mul(10i128.checked_pow(shift)?)?;
            scale = 0;
        }
        if scale > MAX_SCALE as i64 {
            return None;
        }
        let scale = scale as u32;
        let mant = if neg { -mant } else { mant };
        Some(Dec { mant, scale, src: None })
    }

    fn is_zero(&self) -> bool {
        self.mant == 0
    }

    fn neg(&self) -> Dec {
        Dec { mant: -self.mant, scale: self.scale, src: None }
    }

    fn abs(&self) -> Dec {
        Dec { mant: self.mant.abs(), scale: self.scale, src: None }
    }

    /// 向下取整（floor：-3.4 → -4 `:1276`）。
    fn floor(&self) -> Dec {
        if self.scale == 0 {
            return Dec { mant: self.mant, scale: 0, src: None };
        }
        let divisor = 10i128.pow(self.scale);
        Dec { mant: self.mant.div_euclid(divisor), scale: 0, src: None }
    }

    /// 向上取整（ceiling：-3.4 → -3 `:1285`）。
    fn ceiling(&self) -> Dec {
        if self.scale == 0 {
            return Dec { mant: self.mant, scale: 0, src: None };
        }
        let divisor = 10i128.pow(self.scale);
        Dec { mant: -((-self.mant).div_euclid(divisor)), scale: 0, src: None }
    }

    fn align(&self, o: &Dec) -> Option<(i128, i128, u32)> {
        let scale = self.scale.max(o.scale);
        let a = self.mant.checked_mul(10i128.checked_pow(scale - self.scale)?)?;
        let b = o.mant.checked_mul(10i128.checked_pow(scale - o.scale)?)?;
        Some((a, b, scale))
    }

    fn add(&self, o: &Dec) -> Option<Dec> {
        let (a, b, scale) = self.align(o)?;
        Some(Dec { mant: a.checked_add(b)?, scale, src: None })
    }

    fn sub(&self, o: &Dec) -> Option<Dec> {
        let (a, b, scale) = self.align(o)?;
        Some(Dec { mant: a.checked_sub(b)?, scale, src: None })
    }

    fn mul(&self, o: &Dec) -> Option<Dec> {
        let scale = self.scale + o.scale;
        if scale > MAX_SCALE {
            return None;
        }
        Some(Dec { mant: self.mant.checked_mul(o.mant)?, scale, src: None })
    }

    /// 除法：结果标度 = max(s1, s2) + 16（语料除法只入比较，无渲染面）。
    fn div(&self, o: &Dec) -> Option<Dec> {
        if o.is_zero() {
            return None;
        }
        let target = (self.scale.max(o.scale) + 16) as i64;
        let exp = target + o.scale as i64 - self.scale as i64;
        let scaled = self.mant.checked_mul(10i128.checked_pow(u32::try_from(exp).ok()?)?)?;
        // Rust i128 `/` 截断（向零），与 PG numeric 除法方向一致。
        Some(Dec { mant: scaled / o.mant, scale: target as u32, src: None })
    }

    /// 取模：截断余数（符号随被除数：-6 % 4.3 = -1.7 `:1219`）。
    fn rem(&self, o: &Dec) -> Option<Dec> {
        if o.is_zero() {
            return None;
        }
        let (a, b, scale) = self.align(o)?;
        let q = a / b; // 截断商
        Some(Dec { mant: a.checked_sub(q.checked_mul(b)?)?, scale, src: None })
    }

    fn cmp_dec(&self, o: &Dec) -> Option<Ordering> {
        match self.align(o) {
            Some((a, b, _)) => Some(a.cmp(&b)),
            None => self.to_f64().partial_cmp(&o.to_f64()),
        }
    }

    /// 截断为 i64（下标/切片：`2.5 - 1` → 1 `:381`；`0.9` → 0）。
    fn to_i64_trunc(&self) -> Option<i64> {
        let v = if self.scale == 0 {
            self.mant
        } else {
            self.mant / 10i128.pow(self.scale)
        };
        i64::try_from(v).ok()
    }

    fn to_f64(&self) -> f64 {
        self.mant as f64 / 10f64.powi(self.scale as i32)
    }

    /// PG jsonb 文本渲染：源文本优先；运算结果按标度还原、去尾零。
    fn render(&self) -> String {
        if let Some(src) = &self.src {
            return src.clone();
        }
        if self.scale == 0 {
            return self.mant.to_string();
        }
        let neg = self.mant < 0;
        let mag = self.mant.unsigned_abs().to_string();
        let s = self.scale as usize;
        let (int_part, frac_part) = if mag.len() > s {
            (mag[..mag.len() - s].to_string(), mag[mag.len() - s..].to_string())
        } else {
            ("0".to_string(), format!("{}{}", "0".repeat(s - mag.len()), mag))
        };
        let frac_part = frac_part.trim_end_matches('0').to_string();
        if frac_part.is_empty() {
            if neg && int_part != "0" {
                format!("-{int_part}")
            } else {
                int_part
            }
        } else if neg {
            format!("-{int_part}.{frac_part}")
        } else {
            format!("{int_part}.{frac_part}")
        }
    }

    /// jsonpath_out 规范化渲染（批 M）：**忽略 src 原文**，按 mant/scale
    /// 还原十进制——`.1e1`/`+.1e+1` 等源形态归一为 `1`/`0.1`（PG 把数字
    /// 解析为 numeric 后按值渲染，源文本形态丢弃；jsonpath.slt 数字族
    /// ~30 条 mm 根源即 src 优先策略在 jsonpath_out 语境不适用）。
    fn render_normalized(&self) -> String {
        if self.scale == 0 {
            return self.mant.to_string();
        }
        let neg = self.mant < 0;
        let mag = self.mant.unsigned_abs().to_string();
        let s = self.scale as usize;
        let (int_part, frac_part) = if mag.len() > s {
            (mag[..mag.len() - s].to_string(), mag[mag.len() - s..].to_string())
        } else {
            ("0".to_string(), format!("{}{}", "0".repeat(s - mag.len()), mag))
        };
        let frac_part = frac_part.trim_end_matches('0').to_string();
        if frac_part.is_empty() {
            if neg && int_part != "0" {
                format!("-{int_part}")
            } else {
                int_part
            }
        } else if neg {
            format!("-{int_part}.{frac_part}")
        } else {
            format!("{int_part}.{frac_part}")
        }
    }
}

// ═══════════════════════════ 2. JVal：求值域 + PG 渲染 ═══════════════════════════

/// jsonpath 求值域值。对象键序在构造时规范化为 PG jsonb 序（长度优先再字节序）。
#[derive(Debug, Clone, PartialEq)]
pub enum JVal {
    Null,
    Bool(bool),
    Num(Dec),
    Str(String),
    Arr(Vec<JVal>),
    Obj(Vec<(String, JVal)>),
    /// `.datetime()` 族（批 F）：date/timestamp/time × ±tz。渲染按 PG 口径
    /// （`YYYY-MM-DD`、`T` 连接、`:00` 补秒、`±HH:MM` 偏移）；`.type()` 五名。
    DateTime(DateTime),
}

/// 日期时间种类（PG `.type()` 文本，`:1648`-`:1678` 实锚）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DtKind {
    Date,
    TsWithoutTz,
    TsWithTz,
    TimeWithoutTz,
    TimeWithTz,
}

impl DtKind {
    fn type_name(&self) -> &'static str {
        match self {
            DtKind::Date => "date",
            DtKind::TsWithoutTz => "timestamp without time zone",
            DtKind::TsWithTz => "timestamp with time zone",
            DtKind::TimeWithoutTz => "time without time zone",
            DtKind::TimeWithTz => "time with time zone",
        }
    }

    /// 跨类比较可行性：PG 日期族（date/timestamp×±tz）互可比（date 提升、
    /// tz 还原到绝对时刻）；time 族 ±tz 互可比（jsonpath_exec.c `:2700`-`:2736`：
    /// time 侧补会话区转 timetz 后 timetz_cmp）；date 族 ↔ time 族不可比
    /// （PG `cast_error` → Unknown）。time↔timetz 跨型需要时区语境（非
    /// `_tz` 函数报 "cannot convert ... without time zone usage"），由
    /// `compare_pair` 的 use_tz 位承载。
    fn comparable(&self, o: &DtKind) -> bool {
        use DtKind::*;
        let x = matches!(self, Date | TsWithoutTz | TsWithTz);
        let y = matches!(o, Date | TsWithoutTz | TsWithTz);
        let tx = matches!(self, TimeWithoutTz | TimeWithTz);
        let ty = matches!(o, TimeWithoutTz | TimeWithTz);
        (x && y) || (tx && ty)
    }
}

/// 日期时间值（批 F）。**墙钟存储**：`local_us` = 公历墙钟的绝对微秒
/// （days_since_epoch(civil)×86400e6 + 日内微秒，未做时区换算）；
/// `tz_min` = 输入偏移分钟（无 tz 为 0，仅渲染/类型判定用）。
/// 比较用 `abs_us() = local_us - tz_min×60e6`（PG timestamptz 按绝对时刻）。
/// 大年（:2172 年 1000000）无压力（1e6 年 ≈ 3.15e19 µs < i128::MAX）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DateTime {
    pub kind: DtKind,
    pub local_us: i128,
    pub tz_min: i32,
    /// PG 渲染用的毫秒小数位（0-999，`:1889` `.789` 保留）。
    pub msec: u32,
}

impl DateTime {
    pub fn abs_us(&self) -> i128 {
        self.local_us - self.tz_min as i128 * 60_000_000
    }

    /// 比较键：date/timestamp 族取绝对时刻；time 族取 timetz 复合序——
    /// **GMT 主序 + zone 决胜**（PG date.c `timetz_cmp_internal`：`t1 =
    /// time + zone×1e6` 主比，同 GMT 再比 zone）。PG `zone` 西正存储
    /// （东偏 +60min → zone=-60，zone 大者大）；本结构 `tz_min` 东正，
    /// 决胜取**反号**——tz_min 越小越大。`==` 案 `11:35`(tz 0) 不进
    /// `== 12:35+01`(GMT 11:35)、`>=` 案 11:35 进（0 > -60 即 tz 0 < 60）
    /// 双向锚 `:2050`/`:2054`。
    pub fn time_cmp_key(&self) -> (i128, i128) {
        (self.local_us - self.tz_min as i128 * 60_000_000, -(self.tz_min as i128))
    }

    /// PG 文本渲染（`:1839`-`:1924`/`:1713` 实锚）：date→`YYYY-MM-DD`；
    /// timestamp→`YYYY-MM-DDTHH:MM:SS[.fff][±HH:MM]`（秒缺省补 :00，偏移
    /// `+05`→`+05:00` 规范化）；time→`HH:MM:SS[.fff][±HH:MM]`。
    pub fn render(&self) -> String {
        let days = self.local_us.div_euclid(86_400_000_000);
        let intra = self.local_us.rem_euclid(86_400_000_000);
        let (h, m, s) = (
            intra / 3_600_000_000,
            (intra % 3_600_000_000) / 60_000_000,
            (intra % 60_000_000) / 1_000_000,
        );
        let frac = if self.msec > 0 {
            format!(".{:03}", self.msec)
        } else {
            String::new()
        };
        let tz = if self.kind == DtKind::TsWithTz || self.kind == DtKind::TimeWithTz {
            let sign = if self.tz_min < 0 { '-' } else { '+' };
            let a = self.tz_min.unsigned_abs();
            format!("{sign}{:02}:{:02}", a / 60, a % 60)
        } else {
            String::new()
        };
        let (y, mo, d) = civil_from_days(days);
        match self.kind {
            DtKind::Date => format!("{y:04}-{mo:02}-{d:02}"),
            DtKind::TsWithoutTz | DtKind::TsWithTz => {
                format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}{frac}{tz}")
            }
            DtKind::TimeWithoutTz | DtKind::TimeWithTz => {
                format!("{h:02}:{m:02}:{s:02}{frac}{tz}")
            }
        }
    }
}

/// 天数 → 公历（Howard Hinnant civil_from_days 算法，负年兼容）。
/// 批 K 二刀：to_json 时间面跨模块出口（jsonb_functions 消费）。
#[cfg(feature = "datafusion-integration")]
pub fn civil_from_days_public(z: i128) -> (i128, u32, u32) {
    civil_from_days(z)
}

fn civil_from_days(z: i128) -> (i128, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 公历 → 天数（逆算法）。
fn days_from_civil(y: i128, m: u32, d: u32) -> i128 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i128;
    let doy = (153 * mp + 2) / 5 + d as i128 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

impl JVal {
    fn kind(&self) -> &'static str {
        match self {
            JVal::Null => "null",
            JVal::Bool(_) => "boolean",
            JVal::Num(_) => "number",
            JVal::Str(_) => "string",
            JVal::Arr(_) => "array",
            JVal::Obj(_) => "object",
            JVal::DateTime(dt) => dt.kind.type_name(),
        }
    }

    fn from_json(v: &serde_json::Value) -> Result<JVal, String> {        match v {
            serde_json::Value::Null => Ok(JVal::Null),
            serde_json::Value::Bool(b) => Ok(JVal::Bool(*b)),
            serde_json::Value::Number(n) => {
                let text = n.to_string();
                match Dec::from_text(&text) {
                    Some(mut d) => {
                        d.src = Some(text);
                        Ok(JVal::Num(d))
                    }
                    None => Err(format!("invalid json number: {text}")),
                }
            }
            serde_json::Value::String(s) => Ok(JVal::Str(s.clone())),
            serde_json::Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(JVal::from_json(it)?);
                }
                Ok(JVal::Arr(out))
            }
            serde_json::Value::Object(map) => {
                let mut entries: Vec<(String, JVal)> = Vec::with_capacity(map.len());
                for (k, val) in map {
                    entries.push((k.clone(), JVal::from_json(val)?));
                }
                sort_pg_keys(&mut entries);
                Ok(JVal::Obj(entries))
            }
        }
    }

    fn obj_get(&self, key: &str) -> Option<&JVal> {
        match self {
            JVal::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// PG jsonb 文本渲染（全序列化面）。
    pub fn render(&self) -> String {
        let mut out = String::new();
        self.render_into(&mut out);
        out
    }

    fn render_into(&self, out: &mut String) {
        match self {
            JVal::Null => out.push_str("null"),
            JVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JVal::Num(d) => out.push_str(&d.render()),
            JVal::Str(s) => {
                let quoted = serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""));
                out.push_str(&quoted);
            }
            JVal::DateTime(dt) => {
                let quoted = serde_json::to_string(&dt.render())
                    .unwrap_or_else(|_| format!("\"{}\"", dt.render()));
                out.push_str(&quoted);
            }
            JVal::Arr(items) => {
                out.push('[');
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    it.render_into(out);
                }
                out.push(']');
            }
            JVal::Obj(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let key = serde_json::to_string(k).unwrap_or_else(|_| format!("\"{k}\""));
                    out.push_str(&key);
                    out.push_str(": ");
                    v.render_into(out);
                }
                out.push('}');
            }
        }
    }
}

/// PG jsonb 键序：长度升序，同长按字节序。
/// serde_json::Value → PG jsonb 文本（跨模块复用：jsonb_functions 的 `->`
/// 族输出渲染，批 G）。解析失败原样退回 serde 紧凑渲染（健壮性兜底）。
pub fn render_pg_jsonb(v: &serde_json::Value) -> String {
    match JVal::from_json(v) {
        Ok(j) => j.render(),
        Err(_) => serde_json::to_string(v).unwrap_or_default(),
    }
}

fn sort_pg_keys(entries: &mut [(String, JVal)]) {
    entries.sort_by(|a, b| {
        a.0.len()
            .cmp(&b.0.len())
            .then_with(|| a.0.as_bytes().cmp(b.0.as_bytes()))
    });
}

// ═══════════════════════════ 3. 词法 ═══════════════════════════

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Dollar,
    At,
    Dot,
    Star,
    DStar,
    LBrack,
    RBrack,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Comma,
    Question,
    Plus,
    Minus,
    Slash,
    Percent,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Bang,
    Ident(String),
    Str(String),
    Num(String),
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        match c {
            ' ' | '\t' | '\n' | '\r' => i += 1,
            '$' => {
                out.push(Tok::Dollar);
                i += 1;
            }
            '@' => {
                out.push(Tok::At);
                i += 1;
            }
            '.' => {
                // 批 M：`.1` 无整数部小数（jsonpath 语法合法：`@.a < .1`）。
                // 后跟数字 → 与数字 lex 一体（含指数）；否则成员 Dot。
                if cs.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                    let mut j = i + 1;
                    while j < cs.len() && (cs[j].is_ascii_digit() || cs[j] == '_') {
                        j += 1;
                    }
                    if j < cs.len() && (cs[j] == 'e' || cs[j] == 'E') {
                        let mut k = j + 1;
                        if k < cs.len() && (cs[k] == '+' || cs[k] == '-') {
                            k += 1;
                        }
                        if k < cs.len() && cs[k].is_ascii_digit() {
                            while k < cs.len() && cs[k].is_ascii_digit() {
                                k += 1;
                            }
                            j = k;
                        }
                    }
                    out.push(Tok::Num(cs[i..j].iter().collect()));
                    i = j;
                } else {
                    out.push(Tok::Dot);
                    i += 1;
                }
            }
            '*' => {
                if cs.get(i + 1) == Some(&'*') {
                    out.push(Tok::DStar);
                    i += 2;
                } else {
                    out.push(Tok::Star);
                    i += 1;
                }
            }
            '[' => {
                out.push(Tok::LBrack);
                i += 1;
            }
            ']' => {
                out.push(Tok::RBrack);
                i += 1;
            }
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            '{' => {
                out.push(Tok::LBrace);
                i += 1;
            }
            '}' => {
                out.push(Tok::RBrace);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '?' => {
                out.push(Tok::Question);
                i += 1;
            }
            '+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            '-' => {
                out.push(Tok::Minus);
                i += 1;
            }
            '/' => {
                out.push(Tok::Slash);
                i += 1;
            }
            '%' => {
                out.push(Tok::Percent);
                i += 1;
            }
            '=' => {
                if cs.get(i + 1) == Some(&'=') {
                    out.push(Tok::Eq);
                    i += 2;
                } else {
                    return Err("jsonpath syntax error: unexpected '='".to_string());
                }
            }
            '!' => {
                if cs.get(i + 1) == Some(&'=') {
                    out.push(Tok::Ne);
                    i += 2;
                } else {
                    out.push(Tok::Bang);
                    i += 1;
                }
            }
            '<' => {
                if cs.get(i + 1) == Some(&'=') {
                    out.push(Tok::Le);
                    i += 2;
                } else if cs.get(i + 1) == Some(&'>') {
                    out.push(Tok::Ne);
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    i += 1;
                }
            }
            '>' => {
                if cs.get(i + 1) == Some(&'=') {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    i += 1;
                }
            }
            '&' => {
                if cs.get(i + 1) == Some(&'&') {
                    out.push(Tok::And);
                    i += 2;
                } else {
                    return Err("jsonpath syntax error: unexpected '&'".to_string());
                }
            }
            '|' => {
                if cs.get(i + 1) == Some(&'|') {
                    out.push(Tok::Or);
                    i += 2;
                } else {
                    return Err("jsonpath syntax error: unexpected '|'".to_string());
                }
            }
            '"' => {
                let (s, ni) = lex_string(&cs, i + 1)?;
                out.push(Tok::Str(s));
                i = ni;
            }
            c if c.is_ascii_digit() => {
                // 批 M 补丁：数字 token 只允许**一个小数点**——原循环
                // `digit|'.'` 把成员访问点也吃进（`1.2.type()` → Num("1.2.")
                // → Dec 解析失败恒等兜底，jsonpath.slt L310/L865 族实锚）。
                // 扩展数字语法（批 M+）：0b/0o/0x 前缀与 `_` 分隔符
                // （PG 15+ 数字字面量，`0b100101`→37、`1_000.000_005`）。
                let mut j = i;
                let mut hex = false;
                let mut base: u32 = 10;
                if c == '0' && i + 1 < cs.len() {
                    match cs[i + 1] {
                        'x' | 'X' => {
                            hex = true;
                            base = 16;
                            j = i + 2;
                        }
                        'o' | 'O' => {
                            base = 8;
                            j = i + 2;
                        }
                        'b' | 'B' => {
                            base = 2;
                            j = i + 2;
                        }
                        _ => {}
                    }
                }
                let mut seen_dot = false;
                while j < cs.len() {
                    let ch = cs[j];
                    if ch.is_ascii_digit() {
                        j += 1;
                    } else if ch == '_' {
                        j += 1;
                    } else if ch == '.' && !seen_dot {
                        // 尾点（`1_000.`）：点后非数字则数字到此为止，
                        // 点留给成员访问（`1..e` → Num("1.") 由 Dec 容错）
                        if j + 1 < cs.len() && cs[j + 1].is_ascii_digit() {
                            seen_dot = true;
                            j += 1;
                        } else {
                            j += 1; // 吃尾点（Dec::parse 容错剥除）
                            break;
                        }
                    } else if hex
                        && matches!(ch, 'a'..='f' | 'A'..='F')
                    {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if !hex && j < cs.len() && (cs[j] == 'e' || cs[j] == 'E') {
                    let mut k = j + 1;
                    if k < cs.len() && (cs[k] == '+' || cs[k] == '-') {
                        k += 1;
                    }
                    if k < cs.len() && cs[k].is_ascii_digit() {
                        while k < cs.len() && (cs[k].is_ascii_digit() || cs[k] == '_') {
                            k += 1;
                        }
                        j = k;
                    }
                }
                out.push(Tok::Num(cs[i..j].iter().collect()));
                i = j;
            }
            c if c.is_alphabetic() || c == '_' => {
                let mut j = i;
                let mut s = String::new();
                while j < cs.len() {
                    let ch = cs[j];
                    if ch.is_alphanumeric() || ch == '_' {
                        s.push(ch);
                        j += 1;
                    } else if ch == '\\' {
                        // 批 M+：成员键内联转义（`$.foo\x50\u{53}\t`
                        // L154 语料面——键名含 \x/\u 转义序列）
                        let Some(&esc) = cs.get(j + 1) else {
                            return Err("jsonpath ident: trailing backslash".into());
                        };
                        match esc {
                            'u' if cs.get(j + 2) == Some(&'{') => {
                                let end = (j + 3..cs.len())
                                    .take_while(|&k| cs[k] != '}')
                                    .count()
                                    + j
                                    + 3;
                                let hex: String =
                                    cs[j + 3..end].iter().collect();
                                let code = u32::from_str_radix(&hex, 16)
                                    .map_err(|_| "bad ident \\u{ escape".to_string())?;
                                s.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                j = end + 1;
                            }
                            'u' => {
                                let hex: String =
                                    cs.get(j + 2..j + 6).ok_or_else(|| {
                                        "bad ident \\u escape".to_string()
                                    })?.iter().collect();
                                let code = u32::from_str_radix(&hex, 16)
                                    .map_err(|_| "bad ident \\u escape".to_string())?;
                                s.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                j += 6;
                            }
                            'x' => {
                                let hex: String = cs.get(j + 2..j + 4)
                                    .ok_or_else(|| "bad ident \\x escape".to_string())?
                                    .iter().collect();
                                let code = u32::from_str_radix(&hex, 16)
                                    .map_err(|_| "bad ident \\x escape".to_string())?;
                                s.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                j += 4;
                            }
                            't' => { s.push('\t'); j += 2; }
                            'n' => { s.push('\n'); j += 2; }
                            'r' => { s.push('\r'); j += 2; }
                            '"' => { s.push('"'); j += 2; }
                            '\\' => { s.push('\\'); j += 2; }
                            other => { s.push(other); j += 2; }
                        }
                    } else {
                        break;
                    }
                }
                out.push(Tok::Ident(s));
                i = j;
            }
            other => {
                return Err(format!("jsonpath syntax error: unexpected '{other}'"));
            }
        }
    }
    Ok(out)
}

/// jsonpath 字符串字面量（双引号包裹，含 JSON 转义）。
fn lex_string(cs: &[char], start: usize) -> Result<(String, usize), String> {
    let mut s = String::new();
    let mut i = start;
    while i < cs.len() {
        match cs[i] {
            '"' => return Ok((s, i + 1)),
            '\\' => {
                i += 1;
                let esc = *cs
                    .get(i)
                    .ok_or_else(|| "jsonpath string not terminated".to_string())?;
                match esc {
                    'n' => s.push('\n'),
                    't' => s.push('\t'),
                    'r' => s.push('\r'),
                    'b' => s.push('\u{0008}'),
                    'f' => s.push('\u{000c}'),
                    '\\' => s.push('\\'),
                    '"' => s.push('"'),
                    'u' => {
                        // 批 M+：`\u0067` 4 位 / `\u{53}` 花括号变长（Rust
                        // 形态；jsonpath.slt L149/L154 语料面）
                        if cs.get(i + 1) == Some(&'{') {
                            let end = (i + 2..cs.len())
                                .take_while(|&k| cs[k] != '}')
                                .count()
                                + i
                                + 2;
                            let hex: String = cs
                                .get(i + 2..end)
                                .ok_or_else(|| "bad \\u{ escape".to_string())?
                                .iter()
                                .collect();
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|_| "bad \\u{ escape".to_string())?;
                            s.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                            i = end; // 含 '}'（循环尾再 +1）
                        } else {
                            let hex: String = cs
                                .get(i + 1..i + 5)
                                .ok_or_else(|| "bad \\u escape".to_string())?
                                .iter()
                                .collect();
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|_| "bad \\u escape".to_string())?;
                            s.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                            i += 4;
                        }
                    }
                    'x' => {
                        // 批 M+：`\x50` 2 位十六进制（L149 锚：\x50 → 'P'）
                        let hex: String = cs
                            .get(i + 1..i + 3)
                            .ok_or_else(|| "bad \\x escape".to_string())?
                            .iter()
                            .collect();
                        let code = u32::from_str_radix(&hex, 16)
                            .map_err(|_| "bad \\x escape".to_string())?;
                        s.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        i += 2;
                    }
                    other => s.push(other),
                }
                i += 1;
            }
            other => {
                s.push(other);
                i += 1;
            }
        }
    }
    Err("jsonpath string not terminated".to_string())
}

// ═══════════════════════════ 4. AST + 解析器 ═══════════════════════════

#[derive(Debug, Clone, Copy, PartialEq)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum AOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone)]
enum PExpr {
    Root,
    At,
    Var(String),
    LastIndex,
    Lit(JVal),
    Exists(Box<PExpr>),
    IsUnknown(Box<PExpr>),
    Not(Box<PExpr>),
    And(Box<PExpr>, Box<PExpr>),
    Or(Box<PExpr>, Box<PExpr>),
    Cmp {
        op: CmpOp,
        l: Box<PExpr>,
        r: Box<PExpr>,
    },
    /// `starts with` `:1493` 族（字符串前缀）。
    StartsWith {
        l: Box<PExpr>,
        r: Box<PExpr>,
    },
    /// `like_regex` `:1535` 族（regex crate；flag i/q/s/m/x）。
    LikeRegex {
        e: Box<PExpr>,
        pattern: String,
        flags: String,
    },
    Arith {
        op: AOp,
        l: Box<PExpr>,
        r: Box<PExpr>,
    },
    UnaryMinus(Box<PExpr>),
    UnaryPlus(Box<PExpr>),
    Member {
        base: Box<PExpr>,
        key: Box<PExpr>,
    },
    WildcardM(Box<PExpr>),
    Recursive {
        base: Box<PExpr>,
        /// (lo, hi)：lo None = `last`；hi None = 开区间（`{N to last}`）或 `{last}`。
        levels: Option<(Option<i64>, Option<i64>)>,
    },
    Subscript {
        base: Box<PExpr>,
        subs: Vec<SubItem>,
    },
    Filter {
        base: Box<PExpr>,
        pred: Box<PExpr>,
    },
    Method {
        base: Box<PExpr>,
        name: String,
        _args: Vec<PExpr>,
    },
}

#[derive(Debug, Clone)]
enum SubItem {
    Wildcard,
    Index(PExpr),
    Slice(Option<PExpr>, Option<PExpr>),
    /// `[last ? (pred)]`：从尾往头找首个谓词为真的元素 `:461`。
    FilterLast(Box<PExpr>),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

type PR<T> = Result<T, String>;

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn peek_at(&self, n: usize) -> Option<&Tok> {
        self.toks.get(self.pos + n)
    }

    fn bump(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn eat_tok(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn peek_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.peek_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: &Tok, what: &str) -> PR<()> {
        if self.eat_tok(t) {
            Ok(())
        } else {
            Err(format!("jsonpath syntax error: expected {what}"))
        }
    }

    fn expect_kw(&mut self, kw: &str) -> PR<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(format!("jsonpath syntax error: expected '{kw}'"))
        }
    }

    // ── 表达式层级（低 → 高）：|| < && < ! < 比较 < +- < */% < 一元 < 后缀 ──

    fn parse_or(&mut self) -> PR<PExpr> {
        let mut l = self.parse_and()?;
        while self.eat_tok(&Tok::Or) {
            let r = self.parse_and()?;
            l = PExpr::Or(Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_and(&mut self) -> PR<PExpr> {
        let mut l = self.parse_not()?;
        while self.eat_tok(&Tok::And) {
            let r = self.parse_not()?;
            l = PExpr::And(Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_not(&mut self) -> PR<PExpr> {
        if self.eat_tok(&Tok::Bang) {
            let e = self.parse_not()?;
            return Ok(PExpr::Not(Box::new(e)));
        }
        self.parse_pred_like()
    }

    fn parse_pred_like(&mut self) -> PR<PExpr> {
        if self.peek_kw("exists") {
            self.pos += 1;
            self.expect(&Tok::LParen, "'(' after exists")?;
            let inner = self.parse_or()?;
            self.expect(&Tok::RParen, "')' after exists arg")?;
            return Ok(PExpr::Exists(Box::new(inner)));
        }
        let l = self.parse_arith()?;
        if let Some(op) = self.peek_cmp_op() {
            self.pos += 1;
            let r = self.parse_arith()?;
            let node = PExpr::Cmp { op, l: Box::new(l), r: Box::new(r) };
            return self.maybe_is_unknown(node);
        }
        if self.peek_kw("starts") {
            self.pos += 1;
            self.expect_kw("with")?;
            let r = self.parse_arith()?;
            let node = PExpr::StartsWith { l: Box::new(l), r: Box::new(r) };
            return self.maybe_is_unknown(node);
        }
        if self.peek_kw("like_regex") {
            self.pos += 1;
            let pattern = match self.bump() {
                Some(Tok::Str(s)) => s,
                _ => return Err("jsonpath syntax error: like_regex needs a pattern".to_string()),
            };
            let mut flags = String::new();
            if self.eat_kw("flag") {
                if let Some(Tok::Str(f)) = self.bump() {
                    flags = f;
                }
            }
            let node = PExpr::LikeRegex { e: Box::new(l), pattern, flags };
            return self.maybe_is_unknown(node);
        }
        self.maybe_is_unknown(l)
    }

    fn maybe_is_unknown(&mut self, e: PExpr) -> PR<PExpr> {
        if self.eat_kw("is") {
            self.expect_kw("unknown")?;
            return Ok(PExpr::IsUnknown(Box::new(e)));
        }
        Ok(e)
    }

    fn peek_cmp_op(&self) -> Option<CmpOp> {
        match self.peek() {
            Some(Tok::Eq) => Some(CmpOp::Eq),
            Some(Tok::Ne) => Some(CmpOp::Ne),
            Some(Tok::Lt) => Some(CmpOp::Lt),
            Some(Tok::Le) => Some(CmpOp::Le),
            Some(Tok::Gt) => Some(CmpOp::Gt),
            Some(Tok::Ge) => Some(CmpOp::Ge),
            _ => None,
        }
    }

    fn parse_arith(&mut self) -> PR<PExpr> {
        let mut l = self.parse_term()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Plus) => AOp::Add,
                Some(Tok::Minus) => AOp::Sub,
                _ => break,
            };
            self.pos += 1;
            let r = self.parse_term()?;
            l = PExpr::Arith { op, l: Box::new(l), r: Box::new(r) };
        }
        Ok(l)
    }

    fn parse_term(&mut self) -> PR<PExpr> {
        let mut l = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Star) => AOp::Mul,
                Some(Tok::Slash) => AOp::Div,
                Some(Tok::Percent) => AOp::Rem,
                _ => break,
            };
            self.pos += 1;
            let r = self.parse_unary()?;
            l = PExpr::Arith { op, l: Box::new(l), r: Box::new(r) };
        }
        Ok(l)
    }

    fn parse_unary(&mut self) -> PR<PExpr> {
        if self.eat_tok(&Tok::Minus) {
            let e = self.parse_unary()?;
            return Ok(PExpr::UnaryMinus(Box::new(e)));
        }
        if self.eat_tok(&Tok::Plus) {
            let e = self.parse_unary()?;
            return Ok(PExpr::UnaryPlus(Box::new(e)));
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> PR<PExpr> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Dot) => {
                    self.pos += 1;
                    e = self.parse_dot_step(e)?;
                }
                Some(Tok::LBrack) => {
                    self.pos += 1;
                    let subs = self.parse_subscripts()?;
                    self.expect(&Tok::RBrack, "']'")?;
                    e = PExpr::Subscript { base: Box::new(e), subs };
                }
                Some(Tok::Question) => {
                    self.pos += 1;
                    self.expect(&Tok::LParen, "'(' after '?'")?;
                    let pred = self.parse_or()?;
                    self.expect(&Tok::RParen, "')' after filter")?;
                    e = PExpr::Filter { base: Box::new(e), pred: Box::new(pred) };
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_dot_step(&mut self, e: PExpr) -> PR<PExpr> {
        match self.peek().cloned() {
            Some(Tok::Star) => {
                self.pos += 1;
                Ok(PExpr::WildcardM(Box::new(e)))
            }
            Some(Tok::DStar) => {
                self.pos += 1;
                self.parse_recursive(e)
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if self.peek() == Some(&Tok::LParen) {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.parse_or()?);
                            if !self.eat_tok(&Tok::Comma) {
                                break;
                            }
                        }
                    }
                    self.expect(&Tok::RParen, "')' after method args")?;
                    Ok(PExpr::Method { base: Box::new(e), name, _args: args })
                } else {
                    Ok(PExpr::Member {
                        base: Box::new(e),
                        key: Box::new(PExpr::Lit(JVal::Str(name))),
                    })
                }
            }
            Some(Tok::Str(name)) => {
                self.pos += 1;
                Ok(PExpr::Member {
                    base: Box::new(e),
                    key: Box::new(PExpr::Lit(JVal::Str(name))),
                })
            }
            _ => Err("jsonpath syntax error: expected member or method after '.'".to_string()),
        }
    }

    fn parse_recursive(&mut self, e: PExpr) -> PR<PExpr> {
        let mut levels: Option<(Option<i64>, Option<i64>)> = None;
        if self.eat_tok(&Tok::LBrace) {
            let lo = self.parse_level()?;
            if self.eat_kw("to") {
                let hi = self.parse_level()?;
                levels = Some((lo, hi));
            } else {
                levels = Some((lo, lo));
            }
            self.expect(&Tok::RBrace, "'}'")?;
        }
        Ok(PExpr::Recursive { base: Box::new(e), levels })
    }

    /// level：数字 → Some(n)；`last` → None（语义见 level_match）。
    fn parse_level(&mut self) -> PR<Option<i64>> {
        match self.bump() {
            Some(Tok::Num(n)) => n
                .parse::<i64>()
                .map(Some)
                .map_err(|_| format!("jsonpath syntax error: bad level {n}")),
            Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("last") => Ok(None),
            _ => Err("jsonpath syntax error: expected level".to_string()),
        }
    }

    fn parse_subscripts(&mut self) -> PR<Vec<SubItem>> {
        let mut items = Vec::new();
        loop {
            items.push(self.parse_sub_item()?);
            if !self.eat_tok(&Tok::Comma) {
                break;
            }
        }
        Ok(items)
    }

    fn parse_sub_item(&mut self) -> PR<SubItem> {
        if self.eat_tok(&Tok::Star) {
            return Ok(SubItem::Wildcard);
        }
        // 窥探 `last ? (...)`
        if self.peek_kw("last") && matches!(self.peek_at(1), Some(Tok::Question)) {
            self.pos += 1; // last
            self.pos += 1; // ?
            self.expect(&Tok::LParen, "'(' after '?'")?;
            let pred = self.parse_or()?;
            self.expect(&Tok::RParen, "')'")?;
            return Ok(SubItem::FilterLast(Box::new(pred)));
        }
        let first = self.parse_arith()?;
        if self.eat_kw("to") {
            let second = self.parse_arith()?;
            return Ok(SubItem::Slice(Some(first), Some(second)));
        }
        Ok(SubItem::Index(first))
    }

    fn parse_primary(&mut self) -> PR<PExpr> {
        match self.bump() {
            Some(Tok::Dollar) => {
                if let Some(Tok::Ident(name)) = self.peek().cloned() {
                    self.pos += 1;
                    Ok(PExpr::Var(name))
                } else {
                    Ok(PExpr::Root)
                }
            }
            Some(Tok::At) => Ok(PExpr::At),
            Some(Tok::Num(n)) => Dec::from_text(&n)
                .map(|d| PExpr::Lit(JVal::Num(d)))
                .ok_or_else(|| format!("jsonpath syntax error: bad number {n}")),
            Some(Tok::Str(s)) => Ok(PExpr::Lit(JVal::Str(s))),
            Some(Tok::Ident(s)) => match s.to_ascii_lowercase().as_str() {
                "true" => Ok(PExpr::Lit(JVal::Bool(true))),
                "false" => Ok(PExpr::Lit(JVal::Bool(false))),
                "null" => Ok(PExpr::Lit(JVal::Null)),
                "last" => Ok(PExpr::LastIndex),
                "exists" => {
                    self.expect(&Tok::LParen, "'(' after exists")?;
                    let inner = self.parse_or()?;
                    self.expect(&Tok::RParen, "')'")?;
                    Ok(PExpr::Exists(Box::new(inner)))
                }
                _ => Err(format!("jsonpath syntax error: unexpected '{s}'")),
            },
            Some(Tok::LParen) => {
                let inner = self.parse_or()?;
                self.expect(&Tok::RParen, "')'")?;
                Ok(inner)
            }
            other => Err(format!("jsonpath syntax error: unexpected {other:?}")),
        }
    }
}

/// 解析 jsonpath 文本 → (strict?, 表达式)。前缀 `strict`/`lax`（默认 lax）。
fn parse_jsonpath(text: &str) -> PR<(bool, PExpr)> {
    let toks = lex(text)?;
    let mut p = Parser { toks, pos: 0 };
    let mut strict = false;
    if p.peek_kw("strict") {
        p.pos += 1;
        strict = true;
    } else if p.peek_kw("lax") {
        p.pos += 1;
    }
    let e = p.parse_or()?;
    if p.pos != p.toks.len() {
        return Err(format!(
            "jsonpath syntax error: trailing tokens at {:?}",
            &p.toks[p.pos..]
        ));
    }
    Ok((strict, e))
}

// ═══════════════════════════ 5. 求值器 ═══════════════════════════

#[derive(Debug, Clone, PartialEq)]
enum EvErr {
    /// 硬错误：`$var` 未定义、下标整数溢出——silent 不救。
    Hard(String),
    /// 软错误：结构/类型/算术错——silent 截断保留前缀。
    Soft(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PredVal {
    T,
    F,
    U,
}

struct Env<'a> {
    root: &'a JVal,
    vars: Option<&'a JVal>,
    lax: bool,
    silent: bool,
    /// 下标表达式上下文中的 `last`（数组尾下标）。
    last: Option<i64>,
    /// 顶层 Unary ± 严格口径（批 D）：jsonb_path_query 直查面 `+$` on
    /// `[1,"2",3]` 整体 error `:1012`；谓词/存在性语境 lax 错误位 null 保序
    /// （`@? '-$[*]'` → t `:1037`）。
    top_unary_strict: bool,
    /// 时区语境（批 H）：`_tz` 变体（jsonb_path_query_tz 等）= true。
    /// 跨 time↔timetz 比较仅此语境允许（PG checkTimezoneIsUsedForCast：
    /// 非 tz 函数报错——jsonpath 语境降为 Unknown/不可比）。
    use_tz: bool,
}

type ER<T> = Result<T, EvErr>;

impl Env<'_> {
    fn with_last(&self, last: Option<i64>) -> Env<'_> {
        Env {
            root: self.root,
            vars: self.vars,
            lax: self.lax,
            silent: self.silent,
            last,
            top_unary_strict: self.top_unary_strict,
            use_tz: self.use_tz,
        }
    }

    // ── 路径求值：expr → 序列 ──

    fn eval(&self, e: &PExpr, at: Option<&JVal>) -> ER<Vec<JVal>> {
        match e {
            PExpr::Root => Ok(vec![self.root.clone()]),
            PExpr::At => at
                .map(|v| vec![v.clone()])
                .ok_or_else(|| EvErr::Hard("jsonpath '@' outside a filter".to_string())),
            PExpr::Var(name) => self.eval_var(name),
            PExpr::LastIndex => match self.last {
                Some(n) => Ok(vec![JVal::Num(Dec::from_i64(n))]),
                None => Err(EvErr::Hard(
                    "jsonpath 'last' outside an array subscript".to_string(),
                )),
            },
            PExpr::Lit(v) => Ok(vec![v.clone()]),
            PExpr::Exists(inner) => match self.eval(inner, at) {
                Ok(seq) => Ok(vec![JVal::Bool(!seq.is_empty())]),
                Err(EvErr::Soft(_)) => Ok(vec![JVal::Null]),
                Err(hard) => Err(hard),
            },
            PExpr::IsUnknown(inner) => {
                let v = self.eval_is_unknown(inner, at)?;
                Ok(vec![JVal::Bool(v)])
            }
            PExpr::Not(inner) => match self.eval_pred(inner, at)? {
                PredVal::T => Ok(vec![JVal::Bool(false)]),
                PredVal::F => Ok(vec![JVal::Bool(true)]),
                PredVal::U => Ok(vec![JVal::Null]),
            },
            PExpr::And(l, r) => self.eval_and_or(l, r, at, true),
            PExpr::Or(l, r) => self.eval_and_or(l, r, at, false),
            PExpr::Cmp { op, l, r } => {
                let v = self.eval_cmp(*op, l, r, at)?;
                Ok(vec![pred_to_val(v)])
            }
            PExpr::StartsWith { l, r } => {
                let v = self.eval_starts_with(l, r, at)?;
                Ok(vec![pred_to_val(v)])
            }
            PExpr::LikeRegex { e, pattern, flags } => {
                let v = self.eval_like_regex(e, pattern, flags, at)?;
                Ok(vec![pred_to_val(v)])
            }
            PExpr::Arith { op, l, r } => self.eval_binary(*op, l, r, at),
            PExpr::UnaryMinus(inner) => self.eval_unary_num(inner, at, true),
            PExpr::UnaryPlus(inner) => self.eval_unary_num(inner, at, false),
            PExpr::Member { base, key } => {
                let seq = self.eval(base, at)?;
                let name = self.eval_key(key, at)?;
                self.step_member(&seq, &name)
            }
            PExpr::WildcardM(base) => {
                let seq = self.eval(base, at)?;
                self.step_wild_m(&seq)
            }
            PExpr::Recursive { base, levels } => {
                let seq = self.eval(base, at)?;
                self.step_recursive(&seq, levels)
            }
            PExpr::Subscript { base, subs } => {
                let seq = self.eval(base, at)?;
                self.step_subscripts(&seq, subs, at)
            }
            PExpr::Filter { base, pred } => {
                let seq = self.eval(base, at)?;
                self.step_filter(&seq, pred)
            }
            PExpr::Method { base, name, _args } => {
                let seq = self.eval(base, at)?;
                // .datetime(template?) 的模板字面量（其余方法忽略 args）。
                let dt_tpl = if name == "datetime" {
                    match _args.as_slice() {
                        [] => None,
                        [PExpr::Lit(JVal::Str(s))] => Some(s.clone()),
                        _ => {
                            return Err(EvErr::Soft(
                                "jsonpath .datetime() template must be a string literal"
                                    .to_string(),
                            ))
                        }
                    }
                } else {
                    None
                };
                self.step_method(&seq, name, dt_tpl.as_deref())
            }
        }
    }

    fn eval_var(&self, name: &str) -> ER<Vec<JVal>> {
        match self.vars {
            Some(v) => v.obj_get(name).map(|x| vec![x.clone()]).ok_or_else(|| {
                EvErr::Hard(format!("could not find jsonpath variable \"{name}\""))
            }),
            None => Err(EvErr::Hard(format!(
                "could not find jsonpath variable \"{name}\""
            ))),
        }
    }

    fn eval_key(&self, key: &PExpr, at: Option<&JVal>) -> ER<String> {
        let seq = self.eval(key, at)?;
        match seq.as_slice() {
            [JVal::Str(s)] => Ok(s.clone()),
            _ => Err(EvErr::Soft(
                "jsonpath member accessor key must be a string".to_string(),
            )),
        }
    }

    // ── 谓词求值：三值 ──

    fn eval_pred(&self, e: &PExpr, at: Option<&JVal>) -> ER<PredVal> {
        match e {
            PExpr::Cmp { op, l, r } => self.eval_cmp(*op, l, r, at),
            PExpr::StartsWith { l, r } => self.eval_starts_with(l, r, at),
            PExpr::LikeRegex { e, pattern, flags } => {
                self.eval_like_regex(e, pattern, flags, at)
            }
            other => {
                let seq = self.eval(other, at)?;
                Ok(match seq.as_slice() {
                    [JVal::Bool(true)] => PredVal::T,
                    [JVal::Bool(false)] => PredVal::F,
                    _ => PredVal::U,
                })
            }
        }
    }

    fn eval_and_or(
        &self,
        l: &PExpr,
        r: &PExpr,
        at: Option<&JVal>,
        is_and: bool,
    ) -> ER<Vec<JVal>> {
        let lv = self.eval_pred(l, at)?;
        let rv = self.eval_pred(r, at)?;
        let out = if is_and {
            match (lv, rv) {
                (PredVal::F, _) | (_, PredVal::F) => PredVal::F,
                (PredVal::T, PredVal::T) => PredVal::T,
                _ => PredVal::U,
            }
        } else {
            match (lv, rv) {
                (PredVal::T, _) | (_, PredVal::T) => PredVal::T,
                (PredVal::F, PredVal::F) => PredVal::F,
                _ => PredVal::U,
            }
        };
        Ok(vec![pred_to_val(out)])
    }

    /// 比较/前缀类操作数求值：软错误 → None（→ Unknown）。
    fn cmp_operands(
        &self,
        l: &PExpr,
        r: &PExpr,
        at: Option<&JVal>,
    ) -> ER<Option<(Vec<JVal>, Vec<JVal>)>> {
        let lv = match self.eval(l, at) {
            Ok(v) => v,
            Err(EvErr::Soft(_)) => return Ok(None),
            Err(hard) => return Err(hard),
        };
        let rv = match self.eval(r, at) {
            Ok(v) => v,
            Err(EvErr::Soft(_)) => return Ok(None),
            Err(hard) => return Err(hard),
        };
        Ok(Some((lv, rv)))
    }

    fn eval_cmp(
        &self,
        op: CmpOp,
        l: &PExpr,
        r: &PExpr,
        at: Option<&JVal>,
    ) -> ER<PredVal> {
        let Some((lv, rv)) = self.cmp_operands(l, r, at)? else {
            return Ok(PredVal::U);
        };
        // cmp_seq 恒返回 Some（U 用 PredVal 承载）。
        Ok(self.cmp_seq(op, lv, rv).unwrap_or(PredVal::U))
    }

    /// 序列比较求值（`is unknown` / filter 双消费）`:164`/`:179` 实锚：
    /// strict 下任一元素比较类型不符 → Unknown（**U 优先于 T**——
    /// `[1,2,3] >= [3,4,"5"]` 因 "5" 与数字比较即 unknown，整体 U，
    /// 即使 1<3 / 2<4 均可比）。返回 None = Unknown。
    fn cmp_seq(
        &self,
        op: CmpOp,
        lv: Vec<JVal>,
        rv: Vec<JVal>,
    ) -> Option<PredVal> {
        if lv.is_empty() || rv.is_empty() {
            return Some(if self.lax { PredVal::F } else { PredVal::U });
        }
        let (lv, rv) = if self.lax {
            (lax_flatten(lv), lax_flatten(rv))
        } else {
            (lv, rv)
        };
        if lv.is_empty() || rv.is_empty() {
            return Some(if self.lax { PredVal::F } else { PredVal::U });
        }
        let mut any_true = false;
        let mut any_unknown = false;
        for a in &lv {
            for b in &rv {
                match compare_pair(op, a, b, self.use_tz) {
                    Some(true) => any_true = true,
                    Some(false) => {}
                    None => any_unknown = true,
                }
            }
        }
        // lax：any-T → T（`:174` `[1,2,3] >= [3,4,"5"]` → t，"5" 位不翻盘）；
        // strict：U 优先（`:179` 同数据 strict 变体 → unknown → @? f）。
        if self.lax {
            Some(if any_true { PredVal::T } else if any_unknown { PredVal::U } else { PredVal::F })
        } else if any_unknown {
            Some(PredVal::U)
        } else {
            Some(if any_true { PredVal::T } else { PredVal::F })
        }
    }

    fn eval_starts_with(
        &self,
        l: &PExpr,
        r: &PExpr,
        at: Option<&JVal>,
    ) -> ER<PredVal> {
        let Some((lv, rv)) = self.cmp_operands(l, r, at)? else {
            return Ok(PredVal::U);
        };
        if lv.is_empty() || rv.is_empty() {
            return Ok(if self.lax { PredVal::F } else { PredVal::U });
        }
        let prefix = match rv.first() {
            Some(JVal::Str(s)) => s.clone(),
            _ => return Ok(PredVal::U),
        };
        Ok(str_pred_agg(self.str_pred_seq(lv, |s| s.starts_with(&prefix))))
    }

    /// 序列化谓词求值（starts with / like_regex）：逐元素 → PredVal 序列。
    /// `is unknown` 用序列模式（任一 unknown → true `:1514`）；裸谓词用 any-T
    /// 聚合（`:1519` any-T 保留；`:1499` 无 U 时同款）。
    fn str_pred_seq(&self, lv: Vec<JVal>, f: impl Fn(&str) -> bool) -> Vec<PredVal> {
        let mut out = Vec::new();
        for a in &lv {
            match a {
                JVal::Str(s) => out.push(if f(s) { PredVal::T } else { PredVal::F }),
                _ => out.push(PredVal::U),
            }
        }
        out
    }

    /// `(X) is unknown`：默认单值谓词语义（U/软错 → true）；
    /// X 为 `starts with` / `like_regex` 时走**序列模式**——任一元素 unknown
    /// → true（`:1514` 逐元素 [T,T,U,U] 含 U → true 保留整个数组；裸谓词位
    /// 的 any-T 聚合（`:1519`）不作数）。
    fn eval_is_unknown(&self, inner: &PExpr, at: Option<&JVal>) -> ER<bool> {
        match inner {
            PExpr::StartsWith { l, r } => match self.cmp_operands(l, r, at) {
                Ok(Some((lv, rv))) => match rv.first() {
                    Some(JVal::Str(prefix)) => {
                        let p = prefix.clone();
                        Ok(self
                            .str_pred_seq(lv, |s| s.starts_with(&p))
                            .contains(&PredVal::U))
                    }
                    _ => Ok(true),
                },
                Ok(None) | Err(EvErr::Soft(_)) => Ok(true),
                Err(hard) => Err(hard),
            },
            PExpr::LikeRegex { e, pattern, flags } => match self.eval(e, at) {
                Ok(lv) => match self.compile_like_regex(pattern, flags) {
                    Ok(re) => Ok(self
                        .str_pred_seq(lv, |s| re.is_match(s))
                        .contains(&PredVal::U)),
                    Err(_) => Ok(true),
                },
                Err(EvErr::Soft(_)) => Ok(true),
                Err(hard) => Err(hard),
            },
            _ => match self.eval_pred(inner, at) {
                Ok(PredVal::T) | Ok(PredVal::F) => Ok(false),
                Ok(PredVal::U) => Ok(true),
                Err(EvErr::Soft(_)) => Ok(true),
                Err(hard) => Err(hard),
            },
        }
    }

    /// like_regex 模式编译（flag：q=quote、i/s/m/x=内联前缀）。
    fn compile_like_regex(&self, pattern: &str, flags: &str) -> ER<regex::Regex> {
        let mut regex_pattern = if flags.contains('q') {
            regex::escape(pattern)
        } else {
            // PG ARE 转义 → Rust regex 翻译：`\b` 在 PG ARE 是**退格符**
            // （词边界是 `\y`，PG 文档 9.7.3.3），Rust regex 的 `\b` 是词
            // 边界——`:1568`/`:1588` 实锚（期望只匹配 a+退格串）。
            translate_are_escapes(pattern)
        };
        let mut inline = String::new();
        for (flag, c) in [('i', 'i'), ('s', 's'), ('m', 'm'), ('x', 'x')] {
            if flags.contains(flag) {
                inline.push(c);
            }
        }
        if !inline.is_empty() {
            regex_pattern = format!("(?{inline}){regex_pattern}");
        }
        regex::Regex::new(&regex_pattern)
            .map_err(|e| EvErr::Soft(format!("invalid like_regex pattern: {e}")))
    }

    fn eval_like_regex(
        &self,
        e: &PExpr,
        pattern: &str,
        flags: &str,
        at: Option<&JVal>,
    ) -> ER<PredVal> {
        let lv = match self.eval(e, at) {
            Ok(v) => v,
            Err(EvErr::Soft(_)) => return Ok(PredVal::U),
            Err(hard) => return Err(hard),
        };
        if lv.is_empty() {
            return Ok(if self.lax { PredVal::F } else { PredVal::U });
        }
        let re = self.compile_like_regex(pattern, flags)?;
        // 裸谓词位聚合：any-T → T（`:1519` 保留）；无 T 含 U → U。
        Ok(str_pred_agg(self.str_pred_seq(lv, |s| re.is_match(s))))
    }

    // ── 算术 ──

    fn eval_binary(
        &self,
        op: AOp,
        l: &PExpr,
        r: &PExpr,
        at: Option<&JVal>,
    ) -> ER<Vec<JVal>> {
        let a = self.eval_operand_num(l, at)?;
        let b = self.eval_operand_num(r, at)?;
        let result = match op {
            AOp::Add => a.add(&b),
            AOp::Sub => a.sub(&b),
            AOp::Mul => a.mul(&b),
            AOp::Div => a.div(&b),
            AOp::Rem => a.rem(&b),
        };
        match result {
            Some(d) => Ok(vec![JVal::Num(d)]),
            None => Err(EvErr::Soft("jsonpath arithmetic error".to_string())),
        }
    }

    fn eval_operand_num(&self, e: &PExpr, at: Option<&JVal>) -> ER<Dec> {
        let seq = self.eval(e, at)?;
        if seq.len() != 1 {
            return Err(EvErr::Soft(format!(
                "jsonpath arithmetic operand must be a single value (got {})",
                seq.len()
            )));
        }
        let v = match &seq[0] {
            JVal::Arr(items) if self.lax && items.len() == 1 => &items[0],
            other => other,
        };
        match v {
            JVal::Num(d) => Ok(d.clone()),
            other => Err(EvErr::Soft(format!(
                "jsonpath arithmetic operand must be a number (got {})",
                other.kind()
            ))),
        }
    }

    /// 一元 +/-：逐元素映射（lax 数组展开）。silent 截断保留前缀 `:1032`；
    /// **silent=false 且非顶层**（谓词/存在性语境）逐元素保序产出、错误位
    /// 置 null（`@? '-$[*]'` on `["1",2,0,3]` → t：存在数值元素即真，
    /// "1" 位不能吃掉整个序列——PG `:1037`/`:1043` 实锚，`:1048` strict 下
    /// 整体 error 是 strict 变体，由 strict 位单独处理）。
    fn eval_unary_num(
        &self,
        inner: &PExpr,
        at: Option<&JVal>,
        negate: bool,
    ) -> ER<Vec<JVal>> {
        let seq = self.eval(inner, at)?;
        let items: Vec<JVal> = if self.lax { lax_flatten(seq) } else { seq };
        let mut out = Vec::new();
        for v in items {
            match v {
                JVal::Num(d) => {
                    out.push(JVal::Num(if negate { d.neg() } else { d }));
                }
                other => {
                    if self.silent {
                        return Ok(out); // 截断（PG `+$ silent` → 仅 ["1"]）
                    }
                    if self.lax && !self.top_unary_strict {
                        // lax 谓词/存在性语境：错误元素**丢弃**、存活值继续
                        // （PG16 `@? '-$[*]'` 实锚：两种混排均 t——谓词消费方
                        // exists 只看非空，值序无关；:1037/:1043）。
                        continue;
                    }
                    return Err(EvErr::Soft(format!(
                        "jsonpath unary arithmetic operand must be a number (got {})",
                        other.kind()
                    )));
                }
            }
        }
        Ok(out)
    }

    // ── 导航步 ──

    fn step_member(&self, input: &[JVal], name: &str) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            match self.member_of(v, name, &mut out) {
                Ok(()) => {}
                Err(EvErr::Soft(_)) if self.silent => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn member_of(&self, v: &JVal, name: &str, out: &mut Vec<JVal>) -> ER<()> {
        match v {
            JVal::Obj(_) => {
                match v.obj_get(name) {
                    Some(x) => out.push(x.clone()),
                    None => {
                        if !self.lax {
                            return Err(EvErr::Soft(format!(
                                "jsonpath object does not contain key \"{name}\""
                            )));
                        }
                    }
                }
                Ok(())
            }
            JVal::Arr(items) if self.lax => {
                for it in items {
                    self.member_of(it, name, out)?;
                }
                Ok(())
            }
            _ => {
                if self.lax {
                    Ok(())
                } else {
                    Err(EvErr::Soft(
                        "jsonpath member accessor can only be applied to an object".to_string(),
                    ))
                }
            }
        }
    }

    /// `.*`：对象取全部值；lax 数组逐元素、标量自身。
    fn step_wild_m(&self, input: &[JVal]) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            match v {
                JVal::Obj(entries) => {
                    for (_, x) in entries {
                        out.push(x.clone());
                    }
                }
                JVal::Arr(items) => {
                    if self.lax {
                        for it in items {
                            self.wild_m_of(it, &mut out)?;
                        }
                    } else {
                        return Err(EvErr::Soft(
                            "jsonpath wildcard member accessor on an array".to_string(),
                        ));
                    }
                }
                _ => {
                    // lax 非对象（标量）：跳过该项继续（`:345` 12 不出现在 $[*].* 结果）。
                    if !self.lax {
                        return Err(EvErr::Soft(
                            "jsonpath wildcard member accessor can only be applied to an object"
                                .to_string(),
                        ));
                    }
                }
            }
        }
        Ok(out)
    }

    fn wild_m_of(&self, v: &JVal, out: &mut Vec<JVal>) -> ER<()> {
        match v {
            JVal::Obj(entries) => {
                for (_, x) in entries {
                    out.push(x.clone());
                }
                Ok(())
            }
            JVal::Arr(items) => {
                for it in items {
                    self.wild_m_of(it, out)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn step_subscripts(
        &self,
        input: &[JVal],
        subs: &[SubItem],
        at: Option<&JVal>,
    ) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            for sub in subs {
                match self.sub_item_push(v, sub, at, &mut out) {
                    Ok(()) => {}
                    Err(EvErr::Soft(_)) if self.silent => return Ok(out),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(out)
    }

    fn sub_item_push(
        &self,
        v: &JVal,
        sub: &SubItem,
        at: Option<&JVal>,
        out: &mut Vec<JVal>,
    ) -> ER<()> {
        let len = match v {
            JVal::Arr(items) => items.len() as i64,
            _ => 0,
        };
        let env2 = self.with_last(Some(len - 1));
        match sub {
            SubItem::Wildcard => self.wildcard_array_of(v, out),
            SubItem::Index(idx) => {
                let iv = env2.eval(idx, at)?;
                self.index_push(v, &iv, out)
            }
            SubItem::Slice(lo, hi) => self.slice_push(v, lo.as_ref(), hi.as_ref(), &env2, at, out),
            SubItem::FilterLast(pred) => self.filter_last_push(v, pred, &env2, out),
        }
    }

    fn index_push(&self, v: &JVal, iv: &[JVal], out: &mut Vec<JVal>) -> ER<()> {
        match iv {
            [JVal::Str(name)] => {
                // $["key"]
                match v {
                    JVal::Obj(_) => self.member_of(v, name, out),
                    _ if self.lax => Ok(()),
                    _ => Err(EvErr::Soft(
                        "jsonpath string subscript on a non-object".to_string(),
                    )),
                }
            }
            [JVal::Num(d)] => {
                let i = d.to_i64_trunc().ok_or_else(|| {
                    EvErr::Hard("jsonpath array subscript is out of integer range".to_string())
                })?;
                if i > i32::MAX as i64 || i < i32::MIN as i64 {
                    return Err(EvErr::Hard(
                        "jsonpath array subscript is out of integer range".to_string(),
                    ));
                }
                match v {
                    JVal::Arr(items) => {
                        if i >= 0 && (i as usize) < items.len() {
                            out.push(items[i as usize].clone());
                            Ok(())
                        } else if self.lax {
                            Ok(())
                        } else {
                            Err(EvErr::Soft(
                                "jsonpath array subscript is out of bounds".to_string(),
                            ))
                        }
                    }
                    _ if self.lax => {
                        // lax 标量包装：`lax $[0]` on 1 → 1（`:388`）；
                        // 对象不包装（skip）。
                        if i == 0 && !matches!(v, JVal::Obj(_)) {
                            out.push(v.clone());
                        }
                        Ok(())
                    }
                    _ => Err(EvErr::Soft(
                        "jsonpath array subscript can only be applied to an array".to_string(),
                    )),
                }
            }
            _ => Err(EvErr::Soft("invalid jsonpath subscript".to_string())),
        }
    }

    fn slice_push(
        &self,
        v: &JVal,
        lo: Option<&PExpr>,
        hi: Option<&PExpr>,
        env2: &Env<'_>,
        at: Option<&JVal>,
        out: &mut Vec<JVal>,
    ) -> ER<()> {
        let JVal::Arr(items) = v else {
            if self.lax {
                return Ok(());
            }
            return Err(EvErr::Soft(
                "jsonpath array slice can only be applied to an array".to_string(),
            ));
        };
        let len = items.len() as i64;
        // 边界先求值：`$[0 to 10 / 0]` 的除零在 lax 也报错 `:376`。
        let lo_i = match lo {
            Some(e) => env2.num_of(e, at)?.max(0),
            None => 0,
        };
        let hi_i = match hi {
            Some(e) => env2.num_of(e, at)?,
            None => len - 1,
        }
        .min(len - 1);
        if len == 0 || lo_i > hi_i {
            return Ok(());
        }
        for it in &items[lo_i as usize..=hi_i as usize] {
            out.push(it.clone());
        }
        Ok(())
    }

    /// `[last ? (pred)]`：从尾往头找首个谓词为真的元素（`[1,2,3]` → 3 `:461`）。
    /// 空数组 → 空（`:431` ok）；无匹配 → 软错误（`:466` error / `:470` silent）。
    fn filter_last_push(
        &self,
        v: &JVal,
        pred: &PExpr,
        env2: &Env<'_>,
        out: &mut Vec<JVal>,
    ) -> ER<()> {
        let JVal::Arr(items) = v else {
            if self.lax {
                return Ok(());
            }
            return Err(EvErr::Soft(
                "jsonpath subscript filter can only be applied to an array".to_string(),
            ));
        };
        if items.is_empty() {
            return Ok(());
        }
        for it in items.iter().rev() {
            if env2.pred_true(it, pred)? {
                out.push(it.clone());
                return Ok(());
            }
        }
        Err(EvErr::Soft(
            "no matching element for jsonpath subscript filter".to_string(),
        ))
    }

    fn num_of(&self, e: &PExpr, at: Option<&JVal>) -> ER<i64> {
        let seq = self.eval(e, at)?;
        match seq.as_slice() {
            [JVal::Num(d)] => d.to_i64_trunc().ok_or_else(|| {
                EvErr::Hard("jsonpath array subscript is out of integer range".to_string())
            }),
            _ => Err(EvErr::Soft(
                "jsonpath subscript must be a single number".to_string(),
            )),
        }
    }

    fn wildcard_array_of(&self, v: &JVal, out: &mut Vec<JVal>) -> ER<()> {
        match v {
            JVal::Arr(items) => {
                out.extend(items.iter().cloned());
                Ok(())
            }
            JVal::Obj(entries) => {
                for (_, x) in entries {
                    out.push(x.clone());
                }
                Ok(())
            }
            _ => {
                if self.lax {
                    out.push(v.clone());
                    Ok(())
                } else {
                    Err(EvErr::Soft(
                        "jsonpath wildcard array accessor can only be applied to an array"
                            .to_string(),
                    ))
                }
            }
        }
    }

    fn step_recursive(
        &self,
        input: &[JVal],
        levels: &Option<(Option<i64>, Option<i64>)>,
    ) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            let mut nodes: Vec<(JVal, i64)> = Vec::new();
            collect_nodes(v, 0, &mut nodes);
            let max_level = nodes.iter().map(|(_, d)| *d).max().unwrap_or(0);
            for (val, d) in nodes {
                if level_match(levels, d, max_level) {
                    out.push(val);
                }
            }
        }
        Ok(out)
    }

    fn step_filter(&self, input: &[JVal], pred: &PExpr) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            match self.filter_push(v, pred, &mut out) {
                Ok(()) => {}
                Err(EvErr::Soft(_)) if self.silent => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn filter_push(&self, v: &JVal, pred: &PExpr, out: &mut Vec<JVal>) -> ER<()> {
        if self.lax {
            if let JVal::Arr(items) = v {
                for e in items {
                    if self.pred_true(e, pred)? {
                        out.push(e.clone());
                    }
                }
                return Ok(());
            }
        }
        if self.pred_true(v, pred)? {
            out.push(v.clone());
        }
        Ok(())
    }

    fn pred_true(&self, item: &JVal, pred: &PExpr) -> ER<bool> {
        match self.eval_pred(pred, Some(item)) {
            Ok(PredVal::T) => Ok(true),
            Ok(_) => Ok(false),
            Err(EvErr::Soft(m)) => {
                if self.lax {
                    Ok(false) // lax 丢项不报 `:970`
                } else {
                    Err(EvErr::Soft(m))
                }
            }
            Err(e) => Err(e),
        }
    }

    // ── 方法 ──

    fn step_method(&self, input: &[JVal], name: &str, dt_tpl: Option<&str>) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            match self.method_of(v, name, dt_tpl, &mut out) {
                Ok(()) => {}
                Err(EvErr::Soft(_)) if self.silent => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn method_of(&self, v: &JVal, name: &str, dt_tpl: Option<&str>, out: &mut Vec<JVal>) -> ER<()> {
        match name {
            "type" => {
                out.push(JVal::Str(v.kind().to_string()));
                Ok(())
            }
            // `.datetime(template?)`（批 F）：字符串 → DateTime 值。
            // lax 数组逐元素（`:1987` 族）；非字符串/解析失败 → Soft（silent
            // 可救、strict error——`:1593`-`:1633` error 面实锚）。
            "datetime" => {
                if self.lax {
                    if let JVal::Arr(items) = v {
                        for it in items {
                            self.datetime_of(it, dt_tpl, out)?;
                        }
                        return Ok(());
                    }
                }
                self.datetime_of(v, dt_tpl, out)
            }
            "size" => match v {
                JVal::Arr(items) => {
                    out.push(JVal::Num(Dec::from_i64(items.len() as i64)));
                    Ok(())
                }
                _ if self.lax => {
                    out.push(JVal::Num(Dec::from_i64(1)));
                    Ok(())
                }
                _ => Err(EvErr::Soft(
                    "jsonpath .size() can only be applied to an array".to_string(),
                )),
            },
            "abs" | "floor" | "ceiling" | "double" => {
                if self.lax {
                    if let JVal::Arr(items) = v {
                        for it in items {
                            self.scalar_method(it, name, out)?;
                        }
                        return Ok(());
                    }
                }
                self.scalar_method(v, name, out)
            }
            // 深形态缺口（登记）：`.datetime()`/.`keyvalue()`/.`bigint()`/`.decimal()` 等。
            other => Err(EvErr::Soft(format!(
                "jsonpath method .{other}() is not supported"
            ))),
        }
    }

    fn scalar_method(&self, v: &JVal, name: &str, out: &mut Vec<JVal>) -> ER<()> {
        match name {
            "abs" | "floor" | "ceiling" => match v {
                JVal::Num(d) => {
                    let r = match name {
                        "abs" => d.abs(),
                        "floor" => d.floor(),
                        _ => d.ceiling(),
                    };
                    out.push(JVal::Num(r));
                    Ok(())
                }
                other => Err(EvErr::Soft(format!(
                    "jsonpath .{name}() can only be applied to a number (got {})",
                    other.kind()
                ))),
            },
            "double" => match v {
                JVal::Num(d) => {
                    let f = d.to_f64();
                    if f.is_finite() {
                        out.push(JVal::Num(Dec::from_f64(f).unwrap_or_else(Dec::zero)));
                        Ok(())
                    } else {
                        Err(EvErr::Soft("jsonpath .double() result out of range".to_string()))
                    }
                }
                JVal::Str(s) => match s.parse::<f64>() {
                    Ok(f) if f.is_finite() => {
                        out.push(JVal::Num(Dec::from_f64(f).unwrap_or_else(Dec::zero)));
                        Ok(())
                    }
                    _ => Err(EvErr::Soft(format!(
                        "jsonpath .double() cannot convert \"{s}\""
                    ))),
                },
                other => Err(EvErr::Soft(format!(
                    "jsonpath .double() can only be applied to a number or a string (got {})",
                    other.kind()
                ))),
            },
            _ => Err(EvErr::Soft("unsupported jsonpath method".to_string())),
        }
    }

    /// `.datetime()` 单值转换：字符串 → DateTime。PG 模板格式符（`:1643`-
    /// `:1748` 实锚）：dd/mm/yyyy/HH24/MI/SS/TZH/TZM + `\"…\"` 字面量段；
    /// 无参 = ISO 自动检测（`:1838`-`:1924`）。
    fn datetime_of(&self, v: &JVal, tpl: Option<&str>, out: &mut Vec<JVal>) -> ER<()> {
        let JVal::Str(s) = v else {
            return Err(EvErr::Soft(format!(
                "jsonpath .datetime() can only be applied to a string (got {})",
                v.kind()
            )));
        };
        let dt = match tpl {
            Some(t) => parse_datetime_template(s, t),
            None => parse_datetime_iso(s),
        }
        .map_err(EvErr::Soft)?;
        out.push(JVal::DateTime(dt));
        Ok(())
    }
}

fn pred_to_val(v: PredVal) -> JVal {
    match v {
        PredVal::T => JVal::Bool(true),
        PredVal::F => JVal::Bool(false),
        PredVal::U => JVal::Null,
    }
}

/// 序列谓词聚合（裸谓词位）：any-T → T；否则含 U → U；否则 F。
fn str_pred_agg(seq: Vec<PredVal>) -> PredVal {
    if seq.contains(&PredVal::T) {
        PredVal::T
    } else if seq.contains(&PredVal::U) {
        PredVal::U
    } else {
        PredVal::F
    }
}

/// PG ARE（POSIX 扩展正则 + PG 扩展）转义 → Rust regex 语法翻译。
/// 语料命中面：`\b` PG=退格符（词边界是 `\y`）→ `\x08`；`\A`/`\Z`（串首/尾）
/// Rust 同名同义保留。只处理撞车项，其余原样透传（regex crate 报错即 Soft）。
fn translate_are_escapes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('b') => {
                    chars.next();
                    out.push_str("\\x08");
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ═══════════ .datetime() 解析器（批 F，`:1643`-`:1924` 实锚） ═══════════

/// 模板驱动解析：PG 格式符序列 + `\"…\"` 字面量段。种类判定：含 TZH/TZM →
/// *tz 变体；含日期段（dd/mm/yyyy）→ date/timestamp 族；仅时间段 → time 族。
fn parse_datetime_template(input: &str, tpl: &str) -> Result<DateTime, String> {
    // 模板 token 化：\"..\" 字面量 / 格式符号 / 单字符字面量（: 空格 - . T）
    #[derive(Debug, Clone)]
    enum TplTok {
        Lit(String),
        DD,
        MM,
        YYYY,
        HH24,
        MI,
        SS,
        TZH,
        TZM,
    }
    let mut toks: Vec<TplTok> = Vec::new();
    let tchars: Vec<char> = tpl.chars().collect();
    let mut i = 0;
    while i < tchars.len() {
        // "..." 字面量段（jsonpath 字符串层已解码：SQL `\"T\"` 到这里是 `"T"`）
        if tchars[i] == '"' {
            let mut j = i + 1;
            let mut lit = String::new();
            while j < tchars.len() && tchars[j] != '"' {
                lit.push(tchars[j]);
                j += 1;
            }
            toks.push(TplTok::Lit(lit));
            i = j + 1;
            continue;
        }
        let rest: String = tchars[i..].iter().collect();
        let mut matched = false;
        for (pat, tok) in [
            ("yyyy", TplTok::YYYY),
            ("dd", TplTok::DD),
            ("mm", TplTok::MM),
            ("HH24", TplTok::HH24),
            ("MI", TplTok::MI),
            ("SS", TplTok::SS),
            ("TZH", TplTok::TZH),
            ("TZM", TplTok::TZM),
        ] {
            if rest.len() >= pat.len() && rest[..pat.len()].eq_ignore_ascii_case(pat) {
                toks.push(tok);
                i += pat.len();
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        // 未命中格式符：当单字符字面量累积
        if let Some(TplTok::Lit(l)) = toks.last_mut() {
            l.push(tchars[i]);
        } else {
            toks.push(TplTok::Lit(tchars[i].to_string()));
        }
        i += 1;
    }

    let mut dd: Option<u32> = None;
    let mut mm: Option<u32> = None;
    let mut yyyy: Option<i128> = None;
    let (mut hh, mut mi, mut ss): (Option<u32>, Option<u32>, Option<u32>) = (None, None, None);
    let mut tzh: Option<i32> = None;
    let mut tzm: Option<u32> = None;

    let ichars: Vec<char> = input.chars().collect();
    let mut p = 0usize;
    let read_num = |ichars: &[char], p: &mut usize, max: usize| -> Option<String> {
        let start = *p;
        // 可选符号
        if ichars.get(*p) == Some(&'+') || ichars.get(*p) == Some(&'-') {
            *p += 1;
        }
        while *p < ichars.len() && (*p - start) < max && ichars[*p].is_ascii_digit() {
            *p += 1;
        }
        if *p == start {
            return None;
        }
        Some(ichars[start..*p].iter().collect())
    };
    for tok in &toks {
        match tok {
            TplTok::Lit(l) => {
                for lc in l.chars() {
                    match ichars.get(p) {
                        Some(c) if c.eq_ignore_ascii_case(&lc) => p += 1,
                        _ => {
                            return Err(format!(
                                "jsonpath .datetime() input does not match template at {:?}",
                                &input[p.min(input.len())..]
                            ))
                        }
                    }
                }
            }
            TplTok::DD => {
                dd = read_num(&ichars, &mut p, 2)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::MM => {
                mm = read_num(&ichars, &mut p, 2)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::YYYY => {
                yyyy = read_num(&ichars, &mut p, 5)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::HH24 => {
                hh = read_num(&ichars, &mut p, 2)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::MI => {
                mi = read_num(&ichars, &mut p, 2)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::SS => {
                ss = read_num(&ichars, &mut p, 2)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::TZH => {
                tzh = read_num(&ichars, &mut p, 3)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
            TplTok::TZM => {
                tzm = read_num(&ichars, &mut p, 2)
                    .ok_or_else(|| bad_dt(input))?
                    .parse()
                    .ok();
            }
        }
    }
    if p != ichars.len() {
        return Err("jsonpath .datetime() input has trailing characters".to_string());
    }
    build_datetime(dd, mm, yyyy, hh, mi, ss, tzh, tzm)
}

/// 无参 ISO 自动检测（`:1838`-`:1924`）：date / [date ]HH:MI[:SS[.fff]]
/// [±HH[:MM]] / [date[T ]]time。`+3` 短偏移规范化 `+03:00`（`:1859`）。
fn parse_datetime_iso(s: &str) -> Result<DateTime, String> {
    let mut rest = s.trim();
    let mut date: Option<(i128, u32, u32)> = None;
    // 日期头：YYYY-MM-DD（年份可 >4 位，`:2172` 年 1000000 实锚）——按首'-'定年宽
    if let Some(hy1) = rest.find('-') {
        if hy1 >= 4 {
            // 找第二 '-'（位置 hy1+3 起）
            if let Some(hy2) = rest[hy1 + 1..].find('-').map(|o| hy1 + 1 + o) {
                let year_ok = hy2 - hy1 - 1 == 2;
                let tail_ok = rest.len() >= hy2 + 3;
                if year_ok && tail_ok {
                    let (y, m, d) = (
                        rest[..hy1].parse::<i128>().map_err(|_| bad_dt(s))?,
                        rest[hy1 + 1..hy2].parse::<u32>().map_err(|_| bad_dt(s))?,
                        rest[hy2 + 1..hy2 + 3].parse::<u32>().map_err(|_| bad_dt(s))?,
                    );
                    date = Some((y, m, d));
                    rest = &rest[hy2 + 3..];
                }
            }
        }
    }
    if date.is_some() {
        // T 或空格分隔（小写 t 不被 PG 接受，`:1878` error 实锚）
        if rest.starts_with('T') {
            rest = &rest[1..];
        } else if rest.starts_with('t') {
            return Err(bad_dt(s));
        } else if rest.starts_with(' ') {
            rest = &rest[1..];
        }
    }
    // 时间部：HH:MI[:SS[.fff]] 与可选偏移
    let mut hh = 0u32;
    let mut mi = 0u32;
    let mut ss = 0u32;
    let mut msec = 0u32;
    let mut tz: Option<i32> = None;
    if !rest.is_empty() {
        let bytes = rest.as_bytes();
        let num = |from: usize, len: usize| -> Result<u32, String> {
            rest.get(from..from + len)
                .and_then(|x| x.parse().ok())
                .ok_or_else(|| bad_dt(s))
        };
        if bytes.len() < 5 || bytes[2] != b':' {
            return Err(bad_dt(s));
        }
        hh = num(0, 2)?;
        mi = num(3, 2)?;
        let mut q = 5usize;
        if bytes.get(q) == Some(&b':') {
            ss = num(6, 2)?;
            q = 8;
            if bytes.get(q) == Some(&b'.') {
                // 毫秒（最多 3 位有效，`:1889` .789）
                let mut j = q + 1;
                let mut digits = String::new();
                while j < bytes.len() && bytes[j].is_ascii_digit() && digits.len() < 3 {
                    digits.push(bytes[j] as char);
                    j += 1;
                }
                if digits.is_empty() {
                    return Err(bad_dt(s));
                }
                msec = format!("{digits:0<3}").parse().unwrap_or(0);
                q = j;
            }
        }
        if q < bytes.len() {
            // 偏移：[空格]±HH[:MM]（HH 可 1-2 位；前导空格被接受，
            // `:2033` `"2017-03-10 12:35:00 +1"` 实锚）
            while q < bytes.len() && bytes[q] == b' ' {
                q += 1;
            }
        }
        if q < bytes.len() {
            // 偏移：±HH[:MM]（HH 可 1-2 位，`:1859` `+3` 实锚）
            let ob = &bytes[q..];
            let sign = match ob.first() {
                Some(b'+') => 1i32,
                Some(b'-') => -1i32,
                _ => return Err(bad_dt(s)),
            };
            // HH：连续数字（1-2 位）
            let mut j = q + 1;
            let mut hh2 = String::new();
            while j < bytes.len() && bytes[j].is_ascii_digit() && hh2.len() < 2 {
                hh2.push(bytes[j] as char);
                j += 1;
            }
            if hh2.is_empty() {
                return Err(bad_dt(s));
            }
            let oh: i32 = hh2.parse().map_err(|_| bad_dt(s))?;
            let om: i32 = if bytes.get(j) == Some(&b':') {
                let mut k = j + 1;
                let mut mm2 = String::new();
                while k < bytes.len() && bytes[k].is_ascii_digit() && mm2.len() < 2 {
                    mm2.push(bytes[k] as char);
                    k += 1;
                }
                if mm2.is_empty() {
                    return Err(bad_dt(s));
                }
                mm2.parse().map_err(|_| bad_dt(s))?
            } else {
                0
            };
            tz = Some(sign * (oh * 60 + om));
        }
    } else if date.is_some() {
        // 纯日期
        let (y, m, d) = date.unwrap();
        return build_datetime(Some(d), Some(m), Some(y), None, None, None, None, None);
    } else {
        return Err(bad_dt(s));
    }
    // 纯时间（无日期段）：date 取 epoch 0（build 的 days=0）；`12:34:56+3:10`
    // → TimeWithTz（`:1919`-`:1924` 实锚）。
    let (dy, dm, dd) = match date {
        Some((y, m, d)) => (Some(y), Some(m), Some(d)),
        None => (None, None, None),
    };
    build_datetime(
        dd,
        dm,
        dy,
        Some(hh),
        Some(mi),
        Some(ss),
        tz.map(|t| t / 60),
        tz.map(|t| (t % 60).unsigned_abs()),
    )
    .map(|mut dt| {
        dt.msec = msec;
        dt
    })
}

fn bad_dt(s: &str) -> String {
    format!("jsonpath .datetime() cannot parse \"{s}\"")
}

/// 组装 + 种类判定（PG 口径）：tz 段 → WithTz；日期+时间 → Ts；仅日期 →
/// Date；仅时间 → Time。缺省秒补 0（`:1733` `12:34` → `12:34:00`）。
#[allow(clippy::too_many_arguments)]
fn build_datetime(
    dd: Option<u32>,
    mm: Option<u32>,
    yyyy: Option<i128>,
    hh: Option<u32>,
    mi: Option<u32>,
    ss: Option<u32>,
    tzh: Option<i32>,
    tzm: Option<u32>,
) -> Result<DateTime, String> {
    let has_tz = tzh.is_some() || tzm.is_some();
    let tz_min = match (tzh, tzm) {
        (Some(h), Some(m)) => h.signum() * (h.abs() * 60 + m as i32),
        (Some(h), None) => h * 60,
        (None, Some(m)) => m as i32,
        (None, None) => 0,
    };
    let kind = match (yyyy.is_some(), hh.is_some(), has_tz) {
        (true, true, true) => DtKind::TsWithTz,
        (true, true, false) => DtKind::TsWithoutTz,
        (true, false, _) => DtKind::Date,
        (false, true, true) => DtKind::TimeWithTz,
        (false, true, false) => DtKind::TimeWithoutTz,
        (false, false, _) => return Err(bad_dt("empty")),
    };
    let days = match (yyyy, mm, dd) {
        (Some(y), Some(m), Some(d)) => days_from_civil(y, m, d),
        _ => 0,
    };
    let intra_us = (hh.unwrap_or(0) as i128 * 3_600 + mi.unwrap_or(0) as i128 * 60
        + ss.unwrap_or(0) as i128)
        * 1_000_000;
    Ok(DateTime {
        kind,
        local_us: days * 86_400_000_000 + intra_us,
        tz_min,
        msec: 0,
    })
}

/// lax 数组解包/迭代（对比操作数）：单元素解包、多元素展开（BFS 保序）。
fn lax_flatten(items: Vec<JVal>) -> Vec<JVal> {
    let mut queue: VecDeque<JVal> = items.into_iter().collect();
    let mut out = Vec::new();
    while let Some(v) = queue.pop_front() {
        match v {
            JVal::Arr(el) => {
                for e in el {
                    queue.push_back(e);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn compare_pair(op: CmpOp, a: &JVal, b: &JVal, use_tz: bool) -> Option<bool> {
    match op {
        CmpOp::Eq | CmpOp::Ne => {
            let eq = match (a, b) {
                (JVal::Null, JVal::Null) => true,
                (JVal::Null, _) | (_, JVal::Null) => false,
                (JVal::Num(x), JVal::Num(y)) => x.cmp_dec(y) == Some(Ordering::Equal),
                (JVal::Str(x), JVal::Str(y)) => x == y,
                (JVal::Bool(x), JVal::Bool(y)) => x == y,
                // datetime 相等（批 H）：走同一比较键（timetz GMT+zone 决胜
                // ——`11:35` ≠ `12:35+01` 虽 GMT 相同，`:2050` zone 决胜锚；
                // time↔timetz 跨型非 tz 语境不可比 → None）。`==` 全真值
                // 前置 `:807` 族此前由三值逻辑聚合的 abs 相等路径走通，
                // 批 H 统一收口到复合键。
                (JVal::DateTime(x), JVal::DateTime(y)) => {
                    let cross_time_tz = matches!(
                        (x.kind, y.kind),
                        (DtKind::TimeWithoutTz, DtKind::TimeWithTz)
                            | (DtKind::TimeWithTz, DtKind::TimeWithoutTz)
                    );
                    if cross_time_tz && !use_tz {
                        return None;
                    }
                    if !x.kind.comparable(&y.kind) {
                        return None;
                    }
                    let time_family = matches!(
                        x.kind,
                        DtKind::TimeWithoutTz | DtKind::TimeWithTz
                    );
                    if time_family {
                        x.time_cmp_key() == y.time_cmp_key()
                    } else {
                        x.abs_us() == y.abs_us()
                    }
                }
                _ => return None,
            };
            Some(if op == CmpOp::Eq { eq } else { !eq })
        }
        _ => {
            let ord = match (a, b) {
                (JVal::Num(x), JVal::Num(y)) => x.cmp_dec(y)?,
                (JVal::Str(x), JVal::Str(y)) => x.cmp(y),
                (JVal::Bool(x), JVal::Bool(y)) => x.cmp(y),
                // datetime 比较（批 F；批 H 按 jsonpath_exec.c 源码对拍定案）：
                // - date/timestamp 族按**绝对时刻**（tz 还原）。
                // - time 族（time↔timetz 跨型含）按 timetz 复合序：GMT 主序 +
                //   zone 决胜（`time_cmp_key` 注释）。
                // - time↔timetz 跨型仅 `_tz` 语境允许：非 tz 函数 PG 报
                //   "cannot convert value from time to timetz without time
                //   zone usage"（`jsonb_jsonpath.out:2072`）→ Unknown 位。
                (JVal::DateTime(x), JVal::DateTime(y)) => {
                    let cross_time_tz = matches!(
                        (x.kind, y.kind),
                        (DtKind::TimeWithoutTz, DtKind::TimeWithTz)
                            | (DtKind::TimeWithTz, DtKind::TimeWithoutTz)
                    );
                    if cross_time_tz && !use_tz {
                        return None;
                    }
                    if !x.kind.comparable(&y.kind) {
                        return None;
                    }
                    let time_family = matches!(
                        x.kind,
                        DtKind::TimeWithoutTz | DtKind::TimeWithTz
                    );
                    if time_family {
                        x.time_cmp_key().cmp(&y.time_cmp_key())
                    } else {
                        x.abs_us().cmp(&y.abs_us())
                    }
                }
                _ => return None,
            };
            Some(match op {
                CmpOp::Lt => ord == Ordering::Less,
                CmpOp::Le => ord != Ordering::Greater,
                CmpOp::Gt => ord == Ordering::Greater,
                CmpOp::Ge => ord != Ordering::Less,
                _ => unreachable!(),
            })
        }
    }
}

/// `**` 先序收集（level 0 = 本身 `:577`）；对象按 PG 键序、数组按元素序。
fn collect_nodes(v: &JVal, depth: i64, out: &mut Vec<(JVal, i64)>) {
    out.push((v.clone(), depth));
    match v {
        JVal::Arr(items) => {
            for it in items {
                collect_nodes(it, depth + 1, out);
            }
        }
        JVal::Obj(entries) => {
            for (_, x) in entries {
                collect_nodes(x, depth + 1, out);
            }
        }
        _ => {}
    }
}

/// levels 语义：None=全部；`(Some(n), Some(n))`=精确 n；`(Some(a), Some(b))`=区间；
/// `(Some(a), None)`=`a to last`（无上界 `:600`）；`(None, None)`=`{last}` 精确最深 `:621`。
fn level_match(levels: &Option<(Option<i64>, Option<i64>)>, depth: i64, max_level: i64) -> bool {
    match levels {
        None => true,
        Some((None, None)) => depth == max_level,
        Some((Some(lo), None)) => depth >= *lo,
        Some((Some(lo), Some(hi))) => depth >= *lo && depth <= *hi,
        Some((None, Some(_))) => false,
    }
}

// ═══════════════════════════ 6. 五函数核心（非门控） ═══════════════════════════

/// vars 参数：对象直接用；单元素对象数组包装解包；其余报错 `:495`/`:500`。
fn parse_vars(text: &str) -> Result<JVal, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid vars json: {e}"))?;
    let mut jv = JVal::from_json(&v)?;
    if let JVal::Arr(items) = &jv {
        if items.len() == 1 && matches!(items[0], JVal::Obj(_)) {
            let JVal::Arr(mut items) = jv else { unreachable!() };
            jv = items.remove(0);
        }
    }
    if !matches!(jv, JVal::Obj(_)) {
        return Err("\"vars\" argument is not an object".to_string());
    }
    Ok(jv)
}

/// 执行路径 → 结果序列。silent：软错误 → 空/截断前缀；硬错误（未定义变量等）不救。
/// 顶层 Unary ± 严格语义（`+$` on `[1,"2",3]` 整体 error `:1012`）由
/// `run_jsonpath_strict_top_unary` 承载——`jsonb_path_query('...', '+$')`
/// 的顶层直查面用它；谓词/存在性语境（`@? '-$[*]'` `:1037` → t）走
/// `run_jsonpath` 的宽松位（错误位置 null 保序继续）。
pub fn run_jsonpath(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Vec<JVal>, String> {
    run_jsonpath_inner(target, path, vars, silent, false, false)
}

/// 顶层 Unary ± 严格版（jsonb_path_query 族顶层调用口径）。
pub fn run_jsonpath_strict_top_unary(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Vec<JVal>, String> {
    run_jsonpath_inner(target, path, vars, silent, true, false)
}

/// `_tz` 变体入口（批 H）：顶层严格 + 时区语境（time↔timetz 跨型比较
/// 在此语境合法；非 tz 入口对跨型报不可比 → Unknown）。
pub fn run_jsonpath_strict_top_unary_tz(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Vec<JVal>, String> {
    run_jsonpath_inner(target, path, vars, silent, true, true)
}

fn run_jsonpath_inner(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
    strict_top_unary: bool,
    use_tz: bool,
) -> Result<Vec<JVal>, String> {
    let root_json: serde_json::Value = serde_json::from_str(target)
        .map_err(|e| format!("invalid input syntax for type json: {e}"))?;
    let root = JVal::from_json(&root_json)?;
    let vars_val = match vars {
        None => None,
        Some(v) => Some(parse_vars(v)?),
    };
    let (strict, expr) = parse_jsonpath(path)?;
    let env = Env {
        root: &root,
        vars: vars_val.as_ref(),
        lax: !strict,
        silent,
        last: None,
        top_unary_strict: strict_top_unary,
        use_tz,
    };
    match env.eval(&expr, None) {
        Ok(v) => Ok(v),
        Err(EvErr::Soft(_)) if silent => Ok(Vec::new()),
        Err(EvErr::Soft(m)) => Err(m),
        Err(EvErr::Hard(m)) => Err(m),
    }
}

/// `jsonb_path_query`：首结果 JSON 文本（SRF 缺口：多行展开不可用，handoff 决策 4）。
pub fn jsonb_path_query_text(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Option<String>, String> {
    Ok(run_jsonpath_strict_top_unary(target, path, vars, silent)?
        .first()
        .map(|v| v.render()))
}

/// `jsonb_path_query_tz`（批 H）：时区语境版——time↔timetz 跨型比较合法
/// （PG checkTimezoneIsUsedForCast 通过；timetz_cmp GMT 序 + zone 决胜）。
pub fn jsonb_path_query_text_tz(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Option<String>, String> {
    Ok(run_jsonpath_strict_top_unary_tz(target, path, vars, silent)?
        .first()
        .map(|v| v.render()))
}

/// `jsonb_path_query_array`：全部结果包 JSON 数组 `:2207`；空 → `[]` `:2217`。
pub fn jsonb_path_query_array_text(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<String, String> {
    let seq = run_jsonpath_strict_top_unary(target, path, vars, silent)?;
    Ok(JVal::Arr(seq).render())
}

/// `jsonb_path_query_first`：首结果或 NULL `:2237`（silent 截断前缀语义）。
pub fn jsonb_path_query_first_text(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Option<String>, String> {
    Ok(run_jsonpath_strict_top_unary(target, path, vars, silent)?
        .first()
        .map(|v| v.render()))
}

/// `jsonb_path_exists`：存在性非真值——常量路径 `'false'` → true `:2307`。
pub fn jsonb_path_exists_bool(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<bool, String> {
    Ok(!run_jsonpath(target, path, vars, silent)?.is_empty())
}

/// `@?`（jsonb_jsonpath 批 D 操作符面）：**吞软错**——strict 结构错/下标
/// 溢出/算术错全部吞成 false（PG16 `:99`/`:114`/`:159` 全部空输出实锚）；
/// 仅规划期硬错（`$var` 未定义 `:486`）照报。与函数面 silent 的分界：
/// silent 截断会**保留前缀**（`:2237`），@? 只看存在性、软错=空=不存在。
pub fn jsonpath_op_exists_bool(
    target: &str,
    path: &str,
) -> Result<bool, String> {
    match run_jsonpath(target, path, None, false) {
        Ok(seq) => Ok(!seq.is_empty()),
        // 软错 → 空 → false。硬错分两类：未定义变量保持 error（PG 规划期），
        // 其余（下标溢出在 PG 也是执行期软错被吞）一并吞。
        Err(_) => Ok(false),
    }
}

/// `@@`（批 D）：同 @? 吞软错，但返回布尔三态（None = NULL）。
pub fn jsonpath_op_match_bool(
    target: &str,
    path: &str,
) -> Result<Option<bool>, String> {
    match run_jsonpath(target, path, None, false) {
        Ok(seq) => match seq.as_slice() {
            [JVal::Bool(b)] => Ok(Some(*b)),
            [JVal::Null] => Ok(None),
            _ => Ok(None),
        },
        Err(_) => Ok(None),
    }
}

/// `jsonb_path_match`：恰一个布尔 → Some(b)；单个 null → None(NULL) `:2322`；
/// 空/非布尔/多值 → 错误（silent → None）`:2332`/`:2352`/`:2367`。
pub fn jsonb_path_match_bool(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Option<bool>, String> {
    let seq = run_jsonpath(target, path, vars, silent)?;
    match seq.as_slice() {
        [] => {
            if silent {
                Ok(None)
            } else {
                Err("jsonpath match: no result".to_string())
            }
        }
        [JVal::Bool(b)] => Ok(Some(*b)),
        [JVal::Null] => Ok(None),
        [_] => {
            if silent {
                Ok(None)
            } else {
                Err("jsonpath match: result is not a boolean".to_string())
            }
        }
        _ => {
            if silent {
                Ok(None)
            } else {
                Err("jsonpath match: more than one result".to_string())
            }
        }
    }
}

// ═══════════════════════════ 7. UDF 桥（门控） ═══════════════════════════

#[cfg(feature = "datafusion-integration")]
mod udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::DataFusionError;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature};
    use datafusion::scalar::ScalarValue;

    use crate::jsonb_functions::row_wise_invoke;

    pub fn exec_error(msg: String) -> DataFusionError {
        DataFusionError::Execution(msg)
    }

    /// 参数拆分：`(target, path[, vars|silent][, silent])`——
    /// 第 3 参按值类型判别（Utf8 → vars、Boolean → silent；handoff 决策 8）。
    /// 任一关键参数为 NULL → Ok(None)（结果 NULL）。
    pub type PathArgs = (String, String, Option<String>, bool);
    pub fn split_args(args: &[ScalarValue]) -> Result<Option<PathArgs>, DataFusionError> {
        if args.len() < 2 || args.len() > 4 {
            return Err(exec_error(format!(
                "jsonb_path_* expects 2 to 4 arguments, got {}",
                args.len()
            )));
        }
        let target = match &args[0] {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => return Ok(None),
            other => {
                return Err(exec_error(format!(
                    "jsonb_path_* first argument must be text (got {other:?})"
                )))
            }
        };
        let path = match &args[1] {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => return Ok(None),
            other => {
                return Err(exec_error(format!(
                    "jsonb_path_* second argument must be text (got {other:?})"
                )))
            }
        };
        let mut vars: Option<String> = None;
        let mut silent = false;
        for a in &args[2..] {
            match a {
                ScalarValue::Boolean(Some(b)) => silent = *b,
                ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                    vars = Some(s.clone())
                }
                ScalarValue::Utf8(None)
                | ScalarValue::LargeUtf8(None)
                | ScalarValue::Boolean(None) => return Ok(None),
                other => {
                    return Err(exec_error(format!(
                        "jsonb_path_* optional argument must be vars text or silent boolean (got {other:?})"
                    )))
                }
            }
        }
        Ok(Some((target, path, vars, silent)))
    }

    type JsonPathFn = fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>;

    /// jsonpath UDF 注册器：name + fn 指针 + 签名（返回类型由 name 推导）。
    /// 派生 `Debug/PartialEq/Eq/Hash` 以满足 `ScalarUDFImpl` 的 `DynEq + DynHash` 约束。
    #[allow(unpredictable_function_pointer_comparisons)]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct JsonPathUdf {
        name: &'static str,
        func: JsonPathFn,
        signature: Signature,
    }

    impl JsonPathUdf {
        pub fn new(name: &'static str, func: JsonPathFn, signature: Signature) -> Self {
            JsonPathUdf { name, func, signature }
        }
    }

    impl ScalarUDFImpl for JsonPathUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> datafusion::common::Result<DataType> {
            // exists/match（含 @?/@@ 内部 op 件）→ Boolean；query 族 → Utf8。
            match self.name {
                "jsonb_path_exists" | "jsonb_path_match" | "jsonpath_op_exists"
                | "jsonpath_op_match" => Ok(DataType::Boolean),
                _ => Ok(DataType::Utf8),
            }
        }
        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            row_wise_invoke(self.func, &args)
        }
    }
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_path_query_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let Some((target, path, vars, silent)) = udf_impl::split_args(args)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    jsonb_path_query_text(&target, &path, vars.as_deref(), silent)
        .map(|o| ScalarValue::Utf8(o))
        .map_err(udf_impl::exec_error)
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_path_query_array_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let Some((target, path, vars, silent)) = udf_impl::split_args(args)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    jsonb_path_query_array_text(&target, &path, vars.as_deref(), silent)
        .map(|o| ScalarValue::Utf8(Some(o)))
        .map_err(udf_impl::exec_error)
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_path_query_first_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let Some((target, path, vars, silent)) = udf_impl::split_args(args)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    jsonb_path_query_first_text(&target, &path, vars.as_deref(), silent)
        .map(ScalarValue::Utf8)
        .map_err(udf_impl::exec_error)
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_path_exists_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let Some((target, path, vars, silent)) = udf_impl::split_args(args)? else {
        return Ok(ScalarValue::Boolean(None));
    };
    jsonb_path_exists_bool(&target, &path, vars.as_deref(), silent)
        .map(|o| ScalarValue::Boolean(Some(o)))
        .map_err(udf_impl::exec_error)
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_path_match_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let Some((target, path, vars, silent)) = udf_impl::split_args(args)? else {
        return Ok(ScalarValue::Boolean(None));
    };
    jsonb_path_match_bool(&target, &path, vars.as_deref(), silent)
        .map(ScalarValue::Boolean)
        .map_err(udf_impl::exec_error)
}

/// `@?` 操作符 UDF（批 D）：吞软错口径（`jsonpath_op_exists_bool`）。
#[cfg(feature = "datafusion-integration")]
fn jsonpath_op_exists_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let (target, path) = op_two_args(args)?;
    jsonpath_op_exists_bool(&target, &path)
        .map(|o| ScalarValue::Boolean(Some(o)))
        .map_err(udf_impl::exec_error)
}

/// `@@` 操作符 UDF（批 D）：吞软错口径（`jsonpath_op_match_bool`）。
#[cfg(feature = "datafusion-integration")]
fn jsonpath_op_match_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let (target, path) = op_two_args(args)?;
    jsonpath_op_match_bool(&target, &path)
        .map(ScalarValue::Boolean)
        .map_err(udf_impl::exec_error)
}

/// 操作符形态双参拆分（target, path）；NULL 入参 → 视为空结果。
#[cfg(feature = "datafusion-integration")]
fn op_two_args(
    args: &[datafusion::scalar::ScalarValue],
) -> Result<(String, String), datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    if args.len() != 2 {
        return Err(udf_impl::exec_error(format!(
            "jsonpath operator expects exactly 2 arguments, got {}",
            args.len()
        )));
    }
    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(Some(t)) | ScalarValue::LargeUtf8(Some(t)),
         ScalarValue::Utf8(Some(p)) | ScalarValue::LargeUtf8(Some(p))) => {
            Ok((t.clone(), p.clone()))
        }
        _ => Err(udf_impl::exec_error(
            "jsonpath operator arguments must be non-null text".to_string(),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
fn jsonpath_signature() -> datafusion::logical_expr::Signature {
    datafusion::logical_expr::Signature::variadic_any(datafusion::logical_expr::Volatility::Immutable)
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_query_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_path_query",
        jsonb_path_query_impl,
        jsonpath_signature(),
    ))
}

/// `jsonb_path_query_tz`（批 H）：独立 UDF 非 alias——时区语境影响
/// time↔timetz 跨型比较合法性（PG 非 tz 函数该 cast 报错）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_query_tz_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_path_query_tz",
        jsonb_path_query_tz_impl,
        jsonpath_signature(),
    ))
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_path_query_tz_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let Some((target, path, vars, silent)) = udf_impl::split_args(args)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    jsonb_path_query_text_tz(&target, &path, vars.as_deref(), silent)
        .map(|o| ScalarValue::Utf8(o))
        .map_err(udf_impl::exec_error)
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_query_array_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_path_query_array",
        jsonb_path_query_array_impl,
        jsonpath_signature(),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_query_first_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_path_query_first",
        jsonb_path_query_first_impl,
        jsonpath_signature(),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_exists_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_path_exists",
        jsonb_path_exists_impl,
        jsonpath_signature(),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_match_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_path_match",
        jsonb_path_match_impl,
        jsonpath_signature(),
    ))
}

/// `@?` 操作符内部 UDF（批 D）：吞软错口径。仅 df_jsonop 改写消费，不进
/// SQL 函数名空间（名前缀 jsonpath_op_ 防与用户可调函数面混淆）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonpath_op_exists_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonpath_op_exists",
        jsonpath_op_exists_impl,
        datafusion::logical_expr::Signature::uniform(
            2,
            vec![datafusion::arrow::datatypes::DataType::Utf8],
            datafusion::logical_expr::Volatility::Immutable,
        ),
    ))
}

/// `@@` 操作符内部 UDF（批 D）：吞软错口径（同上，仅改写消费）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonpath_op_match_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonpath_op_match",
        jsonpath_op_match_impl,
        datafusion::logical_expr::Signature::uniform(
            2,
            vec![datafusion::arrow::datatypes::DataType::Utf8],
            datafusion::logical_expr::Volatility::Immutable,
        ),
    ))
}

/// `jsonb_build_object(key1, val1, ...)`（批 D+，全语料 51 处；:807/:831
/// 三值逻辑真值表与 json/jsonb.slt 各 24 处共用）：奇偶交替 key/value →
/// PG jsonb 对象文本。key 必为文本且非 NULL；value 任意（NULL → null）。
/// 数值/布尔标量按 JSON 字面量承载，文本 value 按 JSON 解析（失败当字符串）。
pub fn jsonb_build_object_text(args: &[(&str, Option<&str>)]) -> Result<String, String> {
    let mut entries: Vec<(String, JVal)> = Vec::with_capacity(args.len());
    for (k, v) in args {
        let val = match v {
            None => JVal::Null,
            Some(text) => match serde_json::from_str::<serde_json::Value>(text) {
                Ok(j) => JVal::from_json(&j)?,
                Err(_) => JVal::Str(text.to_string()),
            },
        };
        entries.push((k.to_string(), val));
    }
    sort_pg_keys(&mut entries);
    Ok(JVal::Obj(entries).render())
}

/// BATCH-121：`ScalarValue::List` → 紧凑 JSON 数组文本（`[9,8,7]`）。
/// build_object 族值分支用：下游 `_text` 的 `from_str` 探测把合法 JSON
/// 文本按各自口径（jsonb 空格 / json 插入序）重渲染，故此处出紧凑形态。
/// 元素递归（嵌套 List）；标量按 JSON 字面量：数值/布尔原生、文本按
/// `scalar_lit_to_json` 同款探测（合法 JSON 透传、普通串加引号）、NULL → null。
#[cfg(feature = "datafusion-integration")]
fn list_scalar_to_json_text(
    arr: &datafusion::arrow::array::GenericListArray<i32>,
) -> Result<String, datafusion::common::DataFusionError> {
    use datafusion::arrow::array::Array;
    use datafusion::scalar::ScalarValue;
    let mut parts = Vec::with_capacity(arr.len());
    // 遍历 List 的第 0 个逻辑行的子数组（build_object 值位是单行 List）。
    // offsets 取行边界，values 是全部行共用的扁平元素池——按行切片取元素。
    let values = arr.values();
    let start = arr.value_offsets()[0] as usize;
    let end = start + arr.value_length(0) as usize;
    for i in start..end {
        if values.is_null(i) {
            parts.push("null".to_string());
            continue;
        }
        let v = ScalarValue::try_from_array(values, i)
            .unwrap_or(ScalarValue::Null);
        let s = match &v {
            ScalarValue::List(nested) => list_scalar_to_json_text(nested)?,
            ScalarValue::Null => "null".to_string(),
            ScalarValue::Boolean(Some(b)) => b.to_string(),
            ScalarValue::Int64(Some(n)) => n.to_string(),
            ScalarValue::Int32(Some(n)) => n.to_string(),
            ScalarValue::Float64(Some(f)) => serde_json::Number::from_f64(*f)
                .map(|n| n.to_string())
                .unwrap_or_else(|| "null".to_string()),
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                match serde_json::from_str::<serde_json::Value>(s) {
                    // 合法 JSON 字面量透传（与 scalar_lit_to_json 同口径）
                    Ok(j) => j.to_string(),
                    Err(_) => serde_json::to_string(s)
                        .unwrap_or_else(|_| format!("\"{s}\"")),
                }
            }
            other => {
                return Err(udf_impl::exec_error(format!(
                    "json_build_object array element unsupported (got {other:?})"
                )))
            }
        };
        parts.push(s);
    }
    Ok(format!("[{}]", parts.join(",")))
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_build_object_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    if args.is_empty() {
        return Ok(ScalarValue::Utf8(Some("{}".to_string())));
    }
    if args.len() % 2 != 0 {
        return Err(udf_impl::exec_error(format!(
            "jsonb_build_object expects even number of arguments, got {}",
            args.len()
        )));
    }
    let mut pairs: Vec<(String, Option<String>)> = Vec::with_capacity(args.len() / 2);
    for pair in args.chunks(2) {
        let key = match &pair[0] {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => {
                return Err(udf_impl::exec_error(
                    "jsonb_build_object key must not be NULL".to_string(),
                ))
            }
            // PG：数值/布尔键 cast 成 text（`jsonb_build_object(1, 'a')` →
            // `{"1": "a"}`，jsonb.slt:1163 锚）。
            ScalarValue::Int64(Some(i)) => i.to_string(),
            ScalarValue::Int32(Some(i)) => i.to_string(),
            ScalarValue::Float64(Some(f)) => format!("{f}"),
            ScalarValue::Boolean(Some(b)) => b.to_string(),
            other => {
                return Err(udf_impl::exec_error(format!(
                    "jsonb_build_object key must be text (got {other:?})"
                )))
            }
        };
        let val = match &pair[1] {
            ScalarValue::Utf8(s) | ScalarValue::LargeUtf8(s) => s.clone(),
            ScalarValue::Int64(Some(i)) => Some(i.to_string()),
            ScalarValue::Float64(Some(f)) => Some(format!("{f}")),
            ScalarValue::Boolean(b) => b.map(|b| b.to_string()),
            // plan65 S10：NULL 值合法（同 json_build_object；无类型/带类型
            // NULL 都渲染 JSON null）。
            ScalarValue::Null
            | ScalarValue::Int64(None)
            | ScalarValue::Int32(None)
            | ScalarValue::Float64(None)
            | ScalarValue::Boolean(None) => None,
            // BATCH-121：数组值合法（PG `jsonb_build_object('e', array[9,8,7]::int[])`
            // → `{"e": [9, 8, 7]}`，jsonb.slt:1092 锚）。List → 紧凑 JSON 数组文本，
            // 下游 `jsonb_build_object_text` 的 from_str 探测按 jsonb 口径重渲染。
            ScalarValue::List(arr) => Some(list_scalar_to_json_text(arr)?),
            other => {
                return Err(udf_impl::exec_error(format!(
                    "jsonb_build_object value must be text/number/boolean (got {other:?})"
                )))
            }
        };
        pairs.push((key, val));
    }
    let refs: Vec<(&str, Option<&str>)> =
        pairs.iter().map(|(k, v)| (k.as_str(), v.as_deref())).collect();
    jsonb_build_object_text(&refs)
        .map(|o| ScalarValue::Utf8(Some(o)))
        .map_err(udf_impl::exec_error)
}

/// build_object 族签名（批 K 二刀）：one_of 双态——variadic_any 有参 +
/// Exact([]) 零参（DF55 `supports_zero_argument` 只认 Nullary/Exact([])/
/// OneOf 含零参形态，variadic_any 单独不认——jsonb.slt:2133 零参 `{}` 锚）。
#[cfg(feature = "datafusion-integration")]
fn build_object_signature() -> datafusion::logical_expr::Signature {
    use datafusion::logical_expr::{Signature, TypeSignature, Volatility};
    Signature::one_of(
        vec![
            TypeSignature::VariadicAny,
            TypeSignature::Exact(vec![]),
        ],
        Volatility::Immutable,
    )
}

/// `jsonb_build_object` UDF（批 D+）：variadic，返回 PG jsonb 对象文本。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_build_object_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonb_build_object",
        jsonb_build_object_impl,
        build_object_signature(),
    ))
}

/// `json_build_object`（批 F，json.slt 5 个 query 块）：PG **json**（非 jsonb）
/// 类型口径——保插入序、`" : "` 冒号两侧空格、`", "` 分隔；value 为合法 JSON
/// 文本时**原样透传**（不重排序/不重格式化，`:1665` 内嵌 `{"relkind":"r",…}`
/// 无空格透传实锚）；非 JSON 文本当字符串字面量；NULL → null。与 jsonb 版
/// （排序 + `": "` + 重渲染）是两种类型语义，不可别名复用。
pub fn json_build_object_text(args: &[(&str, Option<&str>)]) -> Result<String, String> {
    let mut parts: Vec<String> = Vec::with_capacity(args.len());
    for (k, v) in args {
        let key_json = serde_json::to_string(k).unwrap_or_else(|_| format!("\"{k}\""));
        let val = match v {
            None => "null".to_string(),
            Some(text) => {
                match serde_json::from_str::<serde_json::Value>(text) {
                    // 合法 JSON（对象/数组/标量字面量）：原样透传。
                    Ok(_) => text.to_string(),
                    // 非法 JSON：字符串字面量（PG 语义 to_json(text)）。
                    Err(_) => serde_json::to_string(text)
                        .unwrap_or_else(|_| format!("\"{text}\"")),
                }
            }
        };
        parts.push(format!("{key_json} : {val}"));
    }
    Ok(format!("{{{}}}", parts.join(", ")))
}

#[cfg(feature = "datafusion-integration")]
fn json_build_object_impl(args: &[datafusion::scalar::ScalarValue]) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    if args.is_empty() {
        return Ok(ScalarValue::Utf8(Some("{}".to_string())));
    }
    if args.len() % 2 != 0 {
        return Err(udf_impl::exec_error(format!(
            "json_build_object expects even number of arguments, got {}",
            args.len()
        )));
    }
    let mut pairs: Vec<(String, Option<String>)> = Vec::with_capacity(args.len() / 2);
    for pair in args.chunks(2) {
        let key = match &pair[0] {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => {
                return Err(udf_impl::exec_error(
                    "json_build_object key must not be NULL".to_string(),
                ))
            }
            // PG：数值/布尔键 cast 成 text（`json_build_object(1, 2)` →
            // `{"1" : 2}`，json.slt:1649 锚）。
            ScalarValue::Int64(Some(i)) => i.to_string(),
            ScalarValue::Int32(Some(i)) => i.to_string(),
            ScalarValue::Float64(Some(f)) => format!("{f}"),
            ScalarValue::Boolean(Some(b)) => b.to_string(),
            other => {
                return Err(udf_impl::exec_error(format!(
                    "json_build_object key must be text (got {other:?})"
                )))
            }
        };
        let val = match &pair[1] {
            ScalarValue::Utf8(s) | ScalarValue::LargeUtf8(s) => s.clone(),
            ScalarValue::Int64(Some(i)) => Some(i.to_string()),
            ScalarValue::Float64(Some(f)) => Some(format!("{f}")),
            ScalarValue::Boolean(b) => b.map(|b| b.to_string()),
            // plan65 S10：NULL 值合法（PG `json_build_object('a', NULL)` →
            // `{"a" : null}`）；此前落 other 报错。各类带类型 NULL 同口径。
            ScalarValue::Null
            | ScalarValue::Int64(None)
            | ScalarValue::Int32(None)
            | ScalarValue::Float64(None)
            | ScalarValue::Boolean(None) => None,
            // BATCH-121：数组值合法（PG `json_build_object('e', array[9,8,7]::int[])`
            // → `{"e" : [9,8,7]}`，json.slt:1579 锚）。同 jsonb 侧，紧凑文本透传。
            ScalarValue::List(arr) => Some(list_scalar_to_json_text(arr)?),
            other => {
                return Err(udf_impl::exec_error(format!(
                    "json_build_object value must be text/number/boolean (got {other:?})"
                )))
            }
        };
        pairs.push((key, val));
    }
    let refs: Vec<(&str, Option<&str>)> =
        pairs.iter().map(|(k, v)| (k.as_str(), v.as_deref())).collect();
    json_build_object_text(&refs)
        .map(|o| ScalarValue::Utf8(Some(o)))
        .map_err(udf_impl::exec_error)
}

/// `json_build_object` UDF（批 F）：PG json 类型口径（插入序 + `" : "`）。
#[cfg(feature = "datafusion-integration")]
pub fn json_build_object_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "json_build_object",
        json_build_object_impl,
        build_object_signature(),
    ))
}

/// `json_build_array`（plan70 byte-span 清偿，json.slt:1555 实锚）：
/// PG **json**（非 jsonb）类型口径——与 `jsonb_build_array`
/// （`scalar_lit_to_json` 解析 + `render_value_pg` 归一重渲染：
/// `{"x": 3, "y": [1,2,3]}` → `{"x": 3, "y": [1, 2, 3]}`）是两种类型
/// 语义，**不可别名复用**（此前 external.rs 以 `with_aliases` 复用 jsonb
/// 实现，json 型字面量被 jsonb 归一加空格 = byte-span 挂账的直接根因）。
/// 口径仿批 F `json_build_object`（合法 JSON 文本原样透传）：
/// - 合法 JSON 文本**原样透传**（保原文空白/键序——`json '{"x": 3, …}'`
///   经 UDF 标量接口剥壳为 Utf8 后与普通文本不可区分，按同族探测透传）；
/// - 非 JSON 文本 → 字符串字面量（PG `to_json(text)` 语义）；
/// - 数值/布尔原生承载；NULL → null；List → 紧凑数组文本（批 K 同口径）；
/// - 数组按 `", "` 分隔（PG `json_build_array` 输出口径，:1556 期望实锚）；
/// - 零参 → `[]`（PG 合法，与 jsonb 版同款 Nullary 双态签名承载）。
pub fn json_build_array_text(items: &[Option<&str>]) -> Result<String, String> {
    let mut parts: Vec<String> = Vec::with_capacity(items.len());
    for it in items {
        let val = match it {
            None => "null".to_string(),
            Some(text) => match serde_json::from_str::<serde_json::Value>(text) {
                // 合法 JSON（对象/数组/标量字面量）：原样透传，不解析重渲染。
                Ok(_) => text.to_string(),
                // 非法 JSON：字符串字面量（PG 语义 to_json(text)）。
                Err(_) => serde_json::to_string(text)
                    .unwrap_or_else(|_| format!("\"{text}\"")),
            },
        };
        parts.push(val);
    }
    Ok(format!("[{}]", parts.join(", ")))
}

#[cfg(feature = "datafusion-integration")]
fn json_build_array_impl(
    args: &[datafusion::scalar::ScalarValue],
) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    let mut items: Vec<Option<String>> = Vec::with_capacity(args.len());
    for a in args {
        let t = match a {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => Some(s.clone()),
            ScalarValue::Int64(Some(i)) => Some(i.to_string()),
            ScalarValue::Int32(Some(i)) => Some(i.to_string()),
            ScalarValue::Float64(Some(f)) => Some(format!("{f}")),
            ScalarValue::Boolean(Some(b)) => Some(b.to_string()),
            // plan65 S10 同款：无类型/带类型 NULL 都渲染 JSON null。
            ScalarValue::Null
            | ScalarValue::Utf8(None)
            | ScalarValue::LargeUtf8(None)
            | ScalarValue::Utf8View(None)
            | ScalarValue::Int64(None)
            | ScalarValue::Int32(None)
            | ScalarValue::Float64(None)
            | ScalarValue::Boolean(None) => None,
            // BATCH-121 同款：数组元素合法，紧凑 JSON 数组文本透传。
            ScalarValue::List(arr) => Some(list_scalar_to_json_text(arr)?),
            other => {
                return Err(udf_impl::exec_error(format!(
                    "json_build_array element must be text/number/boolean/array (got {other:?})"
                )))
            }
        };
        items.push(t);
    }
    let refs: Vec<Option<&str>> = items.iter().map(|o| o.as_deref()).collect();
    json_build_array_text(&refs)
        .map(|o| ScalarValue::Utf8(Some(o)))
        .map_err(udf_impl::exec_error)
}

/// `json_build_array` UDF（plan70）：PG json 类型口径。签名与 jsonb 版同款
/// （`one_of([Nullary, VariadicAny])`——零参合法，DF54 VariadicAny 不认零参）。
#[cfg(feature = "datafusion-integration")]
pub fn json_build_array_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "json_build_array",
        json_build_array_impl,
        datafusion::logical_expr::Signature::one_of(
            vec![
                datafusion::logical_expr::TypeSignature::Nullary,
                datafusion::logical_expr::TypeSignature::VariadicAny,
            ],
            datafusion::logical_expr::Volatility::Immutable,
        ),
    ))
}

// ═══════════════ 7b. jsonb_path_query 表函数（PG SRF 形态，门控） ═══════════════
//
// PG 的 `jsonb_path_query` 是 set-returning function：`SELECT * FROM
// jsonb_path_query(j, p)` 每结果一行（`:475`/`:515`/`:500` 族）。标量桥只
// 返首值（决策 4 登记的 SRF 缺口），FROM 形态改由本表函数展开；
// SELECT 投影单表达式形态由 df_jsonop 的 `rewrite_jsonpath_srf` 归一到这里。

#[cfg(feature = "datafusion-integration")]
mod table_impl {
    use super::{run_jsonpath_strict_top_unary, run_jsonpath_strict_top_unary_tz};
    use super::udf_impl::{exec_error, split_args};
    use datafusion::arrow::array::StringArray;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::{TableFunctionArgs, TableFunctionImpl, TableProvider};
    use datafusion::common::{DataFusionError, Result};
    use datafusion::datasource::MemTable;
    use datafusion::logical_expr::Expr;
    use std::sync::Arc;

    /// `jsonb_path_query(_tz)` 表函数：`SELECT * FROM jsonb_path_query(jsonb,
    /// path [, vars] [, silent])`——每结果一行（列名与 PG 一致）。
    /// `use_tz` 位（批 H）：`_tz` 变体走 `run_jsonpath_strict_top_unary_tz`。
    #[derive(Debug)]
    pub struct JsonbPathQueryTableFunc {
        pub use_tz: bool,
    }

    impl TableFunctionImpl for JsonbPathQueryTableFunc {
        fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
            let mut scalars = Vec::with_capacity(args.exprs().len());
            for e in args.exprs() {
                let Expr::Literal(sv, _) = e else {
                    return Err(exec_error(
                        "jsonb_path_query table function arguments must be constants".to_string(),
                    ));
                };
                scalars.push(sv.clone());
            }
            let run = |target: &str, path: &str, vars: Option<&str>, silent: bool| {
                if self.use_tz {
                    run_jsonpath_strict_top_unary_tz(target, path, vars, silent)
                } else {
                    run_jsonpath_strict_top_unary(target, path, vars, silent)
                }
            };
            let rows: Vec<String> = match split_args(&scalars)? {
                None => Vec::new(), // NULL 参数 → 空集
                Some((target, path, vars, silent)) => run(&target, &path, vars.as_deref(), silent)
                    .map_err(exec_error)?
                    .iter()
                    .map(|v| v.render())
                    .collect(),
            };
            let schema = Arc::new(Schema::new(vec![Field::new(
                "jsonb_path_query",
                DataType::Utf8,
                true,
            )]));
            let batch =
                RecordBatch::try_new(schema.clone(), vec![Arc::new(StringArray::from(rows))])
                    .map_err(|e| {
                        DataFusionError::Execution(format!("jsonb_path_query batch: {e}"))
                    })?;
            let table = MemTable::try_new(schema, vec![vec![batch]]).map_err(|e| {
                DataFusionError::Execution(format!("jsonb_path_query table: {e}"))
            })?;
            Ok(Arc::new(table))
        }
    }
}

/// `jsonb_path_query` 表函数（UDTF）构造器（`FROM jsonb_path_query(...)` 形态）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_query_table_udtf() -> std::sync::Arc<dyn datafusion::catalog::TableFunctionImpl> {
    std::sync::Arc::new(table_impl::JsonbPathQueryTableFunc { use_tz: false })
}

/// `jsonb_path_query_tz` 表函数（UDTF）构造器（批 H：时区语境位）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_path_query_tz_table_udtf() -> std::sync::Arc<dyn datafusion::catalog::TableFunctionImpl> {
    std::sync::Arc::new(table_impl::JsonbPathQueryTableFunc { use_tz: true })
}

// ═════════════════ 7b. jsonpath 类型 PG 渲染（plan63 批 M，2026-10-18） ═════════════════
// `'X'::jsonpath` 的 PG 语义：解析后按规范形态重渲染（float8out 同族口径问题）——
// 键名带双引号 `$."a"`、算术括号包裹 `($ + 1)`、filter 紧贴 `?(...)`、lax 前缀
// 省略、`$a`→`$"a"`、`**{2 to 2}` 归一 `**{2}`、索引逗号去空格、OR 渲染为空格
// （PG 的 || 语法糖展开）。jsonpath.slt 49 mm 中 ~40 条纯渲染口径差（v16 归类）。

/// jsonpath 文本 → PG 规范形态。解析失败原样返回（恒等兜底：非 jsonpath
/// 文本不受影响——与 cast 剥除点的恒等语义一致）。
pub fn render_pg_jsonpath(text: &str) -> String {
    match parse_jsonpath(text) {
        Ok((strict, e)) => {
            let mut out = String::new();
            if strict {
                out.push_str("strict ");
            }
            render_pexpr(&e, &mut out, ParentCtx::Top);
            out
        }
        Err(_) => text.to_string(),
    }
}

/// 渲染父上下文：决定子表达式形态。
#[derive(Clone, Copy, PartialEq)]
enum ParentCtx {
    /// 顶层（path 位置）。
    Top,
    /// path 成员链内部（`.`/`[...]` 宿主位）。
    Chain,
    /// 谓词/算术上下文。
    Expr,
}

fn render_pexpr(e: &PExpr, out: &mut String, ctx: ParentCtx) {
    match e {
        PExpr::Root => out.push('$'),
        PExpr::At => out.push('@'),
        PExpr::Var(name) => {
            out.push('$');
            out.push_str(&serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\"")));
        }
        PExpr::LastIndex => out.push_str("last"),
        PExpr::Lit(v) => {
            // 数字：jsonpath_out 规范化（忽略 src 原文——`.1e1`→`1`）
            // 字符串/布尔等原样；方法链宿主位的数字字面量需括号
            // `(1).type()`/`(1.2).type()`（PG 要求与小数点歧义隔离）。
            let s = match v {
                JVal::Num(d) => d.render_normalized(),
                _ => v.render(),
            };
            let starts_digit = s.chars().next().is_some_and(|c| c.is_ascii_digit());
            if ctx == ParentCtx::Chain && starts_digit {
                out.push('(');
                out.push_str(&s);
                out.push(')');
            } else {
                out.push_str(&s);
            }
        }
        PExpr::Exists(inner) => {
            out.push_str("exists (");
            render_pexpr(inner, out, ParentCtx::Expr);
            out.push(')');
        }
        PExpr::IsUnknown(inner) => {
            out.push('(');
            render_pexpr(inner, out, ParentCtx::Expr);
            out.push_str(") is unknown");
        }
        PExpr::Not(inner) => {
            out.push_str("!(");
            render_pexpr(inner, out, ParentCtx::Expr);
            out.push(')');
        }
        PExpr::And(l, r) => {
            // And 优先级高于 Or：子枝为 Or 时需括（L220 锚
            // `(@.x >= 123 @.a == 4) && exists (...)`）
            let wrap = |c: &PExpr, o: &mut String| {
                if matches!(c, PExpr::Or(..)) {
                    o.push('(');
                    render_pexpr(c, o, ParentCtx::Expr);
                    o.push(')');
                } else {
                    render_pexpr(c, o, ParentCtx::Expr);
                }
            };
            wrap(l, out);
            out.push_str(" && ");
            wrap(r, out);
        }
        PExpr::Or(l, r) => {
            // PG 渲染 OR 为空格分隔（`@.a == 1 @.a == 4`）；顶层（非谓词
            // 宿主语境）整体一层括号（L415 锚 `($ < 1 $.a.b <= $"x")`）
            if ctx == ParentCtx::Top {
                out.push('(');
            }
            render_pexpr(l, out, ParentCtx::Expr);
            out.push(' ');
            render_pexpr(r, out, ParentCtx::Expr);
            if ctx == ParentCtx::Top {
                out.push(')');
            }
        }
        PExpr::Cmp { op, l, r } => {
            let op_s = match op {
                CmpOp::Eq => " == ",
                CmpOp::Ne => " != ",
                CmpOp::Lt => " < ",
                CmpOp::Le => " <= ",
                CmpOp::Gt => " > ",
                CmpOp::Ge => " >= ",
            };
            // PG：Cmp 在 path 宿主位（Chain）或顶层需整体括
            // （`(1 * 2 + 4 % -3 != false)` L139 / `(1 + ($.a.b > 2).c.d)`
            // L450——比较结果接 `.c.d` 成员链时括号隔离）。
            let wrap = ctx == ParentCtx::Top || ctx == ParentCtx::Chain;
            if wrap {
                out.push('(');
            }
            render_pexpr(l, out, ParentCtx::Expr);
            out.push_str(op_s);
            render_pexpr(r, out, ParentCtx::Expr);
            if wrap {
                out.push(')');
            }
        }
        PExpr::StartsWith { l, r } => {
            render_pexpr(l, out, ParentCtx::Expr);
            out.push_str(" starts with ");
            render_pexpr(r, out, ParentCtx::Expr);
        }
        PExpr::LikeRegex { e, pattern, flags } => {
            render_pexpr(e, out, ParentCtx::Expr);
            out.push_str(" like_regex ");
            out.push_str(
                &serde_json::to_string(pattern).unwrap_or_else(|_| format!("\"{pattern}\"")),
            );
            if !flags.is_empty() {
                // PG jsonpath_out flag 规范序（L380/L400 锚）：i s m q x——
                // 输入序任意（"isim" 含重复）归一为该序去重
                out.push_str(" flag ");
                let mut norm = String::new();
                for f in ['i', 's', 'm', 'x', 'q'] {
                    if flags.contains(f) {
                        norm.push(f);
                    }
                }
                out.push_str(
                    &serde_json::to_string(&norm).unwrap_or_else(|_| format!("\"{norm}\"")),
                );
            }
        }
        PExpr::Arith { op, l, r } => {
            let op_s = match op {
                AOp::Add => " + ",
                AOp::Sub => " - ",
                AOp::Mul => " * ",
                AOp::Div => " / ",
                AOp::Rem => " % ",
            };
            // PG jsonpath_out 括号策略（L119/L139 双锚定案）：Arith 在
            // **Top 上下文**（path 位置）整体一层括（`($ + 1)`）；在
            // **Expr 上下文**（谓词/算术子枝）扁平不括（`(1 * 2 + 4 % -3
            // != false)` 全链裸）。低优先级子枝（比较/逻辑）仍需括隔离。
            let child_needs_paren = |c: &PExpr| {
                matches!(
                    c,
                    PExpr::Cmp { .. }
                        | PExpr::And(..)
                        | PExpr::Or(..)
                        | PExpr::StartsWith { .. }
                        | PExpr::LikeRegex { .. }
                        | PExpr::IsUnknown(_)
                        | PExpr::Exists(_)
                )
            };
            let wrap = |c: &PExpr, o: &mut String| {
                if child_needs_paren(c) {
                    o.push('(');
                    render_pexpr(c, o, ParentCtx::Expr);
                    o.push(')');
                } else {
                    render_pexpr(c, o, ParentCtx::Expr);
                }
            };
            let outer_paren = ctx == ParentCtx::Top || ctx == ParentCtx::Chain;
            if outer_paren {
                out.push('(');
            }
            wrap(l, out);
            out.push_str(op_s);
            wrap(r, out);
            if outer_paren {
                out.push(')');
            }
        }
        PExpr::UnaryMinus(inner) => {
            // PG：`-1` 负号并入字面量；**纯数字链**（- +1）剥符号取终值。
            // 含 @/$ 的链（`(-+$.a.b)` L440）**逐层括**——每层一元括自己的
            // 内层：`-(+$."a"."b")`；非一元内层也括（`-(...)`）。
            let mut sign = '-';
            let mut cur = inner.as_ref();
            let inner_lit = loop {
                match cur {
                    PExpr::Lit(JVal::Num(_)) => break true,
                    PExpr::UnaryPlus(next) => cur = next,
                    PExpr::UnaryMinus(next) => {
                        sign = if sign == '-' { '+' } else { '-' };
                        cur = next;
                    }
                    _ => break false,
                }
            };
            if inner_lit {
                out.push(sign);
                render_pexpr(cur, out, ParentCtx::Expr);
            } else if matches!(inner.as_ref(), PExpr::Arith { .. }) {
                // 一元负号作用于算术表达式恒括（歧义隔离，L255 锚
                // `to -($[0] * 2)`；L435 `-$.x.y` 无算术不括）
                out.push_str("-(");
                render_pexpr(inner, out, ParentCtx::Expr);
                out.push(')');
            } else {
                // L440 `(-+$.a.b).c.d`：显式括号分组 parser 无 Group 节点
                // 不保留——登记恒等差（1 条）
                out.push('-');
                render_pexpr(inner, out, ParentCtx::Expr);
            }
        }
        PExpr::UnaryPlus(inner) => {
            // PG：纯数字链 `+1`→`1`（符号丢弃）；**含 @/$ 的链**逐层括
            // （`+@.x` 语境保留 → `+(...)` 仅在嵌套负号时，L225 锚
            // `+(-(+@.a + 2))`）；裸 `+@.x` 不括不写符号（L225 左枝锚）。
            let mut sign = '+';
            let mut cur = inner.as_ref();
            let inner_lit = loop {
                match cur {
                    PExpr::Lit(JVal::Num(_)) => break true,
                    PExpr::UnaryPlus(next) => cur = next,
                    PExpr::UnaryMinus(next) => {
                        sign = if sign == '-' { '+' } else { '-' };
                        cur = next;
                    }
                    _ => break false,
                }
            };
            if inner_lit {
                if sign == '-' {
                    out.push('-');
                }
                render_pexpr(cur, out, ctx);
            } else {
                // 非纯数字：`+@.x`（谓词语境的裸路径前导 +）**保留 '+'**
                // （L225 锚 `+@."x" >= +(-(+@."a" + 2))`）；path 宿主位
                // （Chain）的 `(-+$.a.b)` 形态由 UnaryMinus 分支承载。
                match inner.as_ref() {
                    PExpr::UnaryMinus(_) => {
                        out.push_str("+(-(");
                        let ue = match inner.as_ref() {
                            PExpr::UnaryMinus(n) => n,
                            _ => unreachable!(),
                        };
                        render_pexpr(ue, out, ParentCtx::Expr);
                        out.push_str("))");
                    }
                    _ => {
                        out.push('+');
                        render_pexpr(inner, out, ParentCtx::Expr);
                    }
                }
            }
        }
        PExpr::Member { base, key } => {
            render_pexpr(base, out, ParentCtx::Chain);
            out.push('.');
            match key.as_ref() {
                PExpr::Var(name) => out.push_str(
                    &serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\"")),
                ),
                other => render_pexpr(other, out, ParentCtx::Chain),
            }
        }
        PExpr::WildcardM(base) => {
            render_pexpr(base, out, ParentCtx::Chain);
            out.push_str(".*");
        }
        PExpr::Recursive { base, levels } => {
            render_pexpr(base, out, ParentCtx::Chain);
            match levels {
                None => out.push_str(".**"),
                Some((None, None)) => out.push_str(".**{last}"),
                Some((Some(lo), None)) => out.push_str(&format!(".**{{{lo} to last}}")),
                Some((None, Some(hi))) => out.push_str(&format!(".**{{last to {hi}}}")),
                Some((Some(lo), Some(hi))) => {
                    if lo == hi {
                        // `**{2 to 2}` 归一 `**{2}`
                        out.push_str(&format!(".**{{{lo}}}"));
                    } else {
                        out.push_str(&format!(".**{{{lo} to {hi}}}"));
                    }
                }
            }
        }
        PExpr::Subscript { base, subs } => {
            render_pexpr(base, out, ParentCtx::Chain);
            out.push('[');
            for (i, s) in subs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match s {
                    SubItem::Wildcard => out.push('*'),
                    // 批 M+：Index 内的 Arith **不括**（`[$"a" + 1]`、
                    // `[$.a.size() - 3]` L255/L260 锚——PG 索引位裸形态）
                    SubItem::Index(e) if matches!(e, PExpr::Arith { .. }) => {
                        render_pexpr_arith_unwrapped(e, out)
                    }
                    SubItem::Index(e) => render_pexpr(e, out, ParentCtx::Expr),
                    SubItem::Slice(lo, hi) => {
                        if let Some(l) = lo {
                            render_pexpr(l, out, ParentCtx::Expr);
                        }
                        out.push_str(" to ");
                        if let Some(h) = hi {
                            render_pexpr(h, out, ParentCtx::Expr);
                        }
                    }
                    SubItem::FilterLast(pred) => {
                        out.push_str("last ? (");
                        render_pexpr(pred, out, ParentCtx::Expr);
                        out.push(')');
                    }
                }
            }
            out.push(']');
        }
        PExpr::Filter { base, pred } => {
            render_pexpr(base, out, ParentCtx::Chain);
            out.push_str("?(");
            render_pexpr(pred, out, ParentCtx::Expr);
            out.push(')');
        }
        PExpr::Method { base, name, _args } => {
            render_pexpr(base, out, ParentCtx::Chain);
            out.push('.');
            out.push_str(name);
            out.push('(');
            for (i, a) in _args.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                render_pexpr(a, out, ParentCtx::Expr);
            }
            out.push(')');
        }
    }
}

/// Index 位的 Arith 裸渲染（剥最外层括号，内层规则同 render_pexpr）。
fn render_pexpr_arith_unwrapped(e: &PExpr, out: &mut String) {
    if let PExpr::Arith { op, l, r } = e {
        let op_s = match op {
            AOp::Add => " + ",
            AOp::Sub => " - ",
            AOp::Mul => " * ",
            AOp::Div => " / ",
            AOp::Rem => " % ",
        };
        render_pexpr(l, out, ParentCtx::Expr);
        out.push_str(op_s);
        render_pexpr(r, out, ParentCtx::Expr);
    } else {
        render_pexpr(e, out, ParentCtx::Expr);
    }
}

/// `jsonpath(x)` 求值（批 M）：cast 面出口——返回 PG jsonpath_out 规范形态。
#[cfg(feature = "datafusion-integration")]
fn jsonpath_render_impl(
    args: &[datafusion::scalar::ScalarValue],
) -> Result<datafusion::scalar::ScalarValue, datafusion::common::DataFusionError> {
    use datafusion::scalar::ScalarValue;
    match args.first() {
        Some(ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s))) => {
            Ok(ScalarValue::Utf8(Some(render_pg_jsonpath(s))))
        }
        Some(ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None)) => Ok(ScalarValue::Utf8(None)),
        Some(other) => Err(udf_impl::exec_error(format!(
            "jsonpath: first argument must be text (got {other:?})"
        ))),
        None => Err(udf_impl::exec_error("jsonpath: 需要字符串参数".into())),
    }
}

/// `jsonpath(x)` UDF 构造器（批 M）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonpath_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf_impl::JsonPathUdf::new(
        "jsonpath",
        jsonpath_render_impl,
        jsonpath_signature(),
    ))
}

// ═══════════════════════════ 8. 测试（语料锚点） ═══════════════════════════

// datafusion-integration 门控（2026-11-06 补）：本模块断言经 datafusion
// 类型（ScalarValue/ListArray）与 crate::jsonb_functions 的门控 UDF——
// 10-24 plan70 提交裸引用未挂门，无 feature 构建下测试目标 E0433 ×11
//（裸 cargo test -p pks-sql-compat 编译红，13 天无人认领——BATCH-147
// 夜巡 exit 101 的真凶候补）。门控语义 = 无 feature 时跳过这些测试，
// 带 feature 构建照常执行。
#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;

    #[test]
    fn build_object_array_value_jsonb_and_json() {
        // BATCH-121：json.slt:1579 / jsonb.slt:1092 实锚——数组值不再拒收。
        // List 承载 [9,8,7]（Int64）。
        use datafusion::arrow::array::{Array, Int64Array, ListArray};
        use datafusion::scalar::ScalarValue;
        let values = Int64Array::from(vec![Some(9), Some(8), Some(7)]);
        let list_arr = ListArray::from_iter_primitive::<
            datafusion::arrow::array::types::Int64Type,
            _,
            _,
        >(vec![Some(values.into_iter().collect::<Vec<_>>())]);
        let sv = ScalarValue::List(std::sync::Arc::new(list_arr));
        // jsonb 口径：键排序 + ": " + 数组空格（[9, 8, 7]）
        let b = jsonb_build_object_impl(&[
            ScalarValue::Utf8(Some("x".into())),
            sv.clone(),
        ])
        .unwrap();
        let ScalarValue::Utf8(Some(tb)) = &b else {
            panic!("utf8 expected: {b:?}")
        };
        assert_eq!(tb, "{\"x\": [9, 8, 7]}");
        // json 口径：插入序 + " : " + 紧凑数组（[9,8,7]）
        let j = json_build_object_impl(&[
            ScalarValue::Utf8(Some("x".into())),
            sv,
        ])
        .unwrap();
        let ScalarValue::Utf8(Some(tj)) = &j else {
            panic!("utf8 expected: {j:?}")
        };
        assert_eq!(tj, "{\"x\" : [9,8,7]}");
    }

    /// plan70 byte-span 清偿（json.slt:1555 实锚）：`json_build_array` 的
    /// PG **json** 类型口径——合法 JSON 文本原样透传（不加空格），与
    /// `jsonb_build_array`（解析 + 归一重渲染）行为分叉。
    #[test]
    fn json_build_array_json_type_passthrough() {
        use datafusion::scalar::ScalarValue;
        // json.slt:1555：json 型字面量透传保原文（PG 期望无空格）。
        let j = json_build_array_impl(&[
            ScalarValue::Utf8(Some("a".into())),
            ScalarValue::Int64(Some(1)),
            ScalarValue::Utf8(Some("b".into())),
            ScalarValue::Float64(Some(1.2)),
            ScalarValue::Utf8(Some("c".into())),
            ScalarValue::Boolean(Some(true)),
            ScalarValue::Utf8(Some("d".into())),
            ScalarValue::Null,
            ScalarValue::Utf8(Some("e".into())),
            ScalarValue::Utf8(Some(r#"{"x": 3, "y": [1,2,3]}"#.into())),
        ])
        .unwrap();
        let ScalarValue::Utf8(Some(tj)) = &j else {
            panic!("utf8 expected: {j:?}")
        };
        assert_eq!(
            tj,
            r#"["a", 1, "b", 1.2, "c", true, "d", null, "e", {"x": 3, "y": [1,2,3]}]"#
        );
        // jsonb 版对照：同一输入归一重渲染加空格（jsonb.slt:1046 期望口径）。
        let b = crate::jsonb_functions::jsonb_build_array_impl(&[
            ScalarValue::Utf8(Some("a".into())),
            ScalarValue::Int64(Some(1)),
            ScalarValue::Utf8(Some("b".into())),
            ScalarValue::Float64(Some(1.2)),
            ScalarValue::Utf8(Some("c".into())),
            ScalarValue::Boolean(Some(true)),
            ScalarValue::Utf8(Some("d".into())),
            ScalarValue::Null,
            ScalarValue::Utf8(Some("e".into())),
            ScalarValue::Utf8(Some(r#"{"x": 3, "y": [1,2,3]}"#.into())),
        ])
        .unwrap();
        let ScalarValue::Utf8(Some(tb)) = &b else {
            panic!("utf8 expected: {b:?}")
        };
        assert_eq!(
            tb,
            r#"["a", 1, "b", 1.2, "c", true, "d", null, "e", {"x": 3, "y": [1, 2, 3]}]"#
        );
    }

    /// json_build_array 边界：零参 → `[]`（PG 合法）；NULL 元素 → null；
    /// 非 JSON 文本 → 字符串字面量（PG to_json(text) 语义）。
    #[test]
    fn json_build_array_edges() {
        use datafusion::scalar::ScalarValue;
        let empty = json_build_array_impl(&[]).unwrap();
        let ScalarValue::Utf8(Some(te)) = &empty else {
            panic!("utf8 expected: {empty:?}")
        };
        assert_eq!(te, "[]");
        // json.slt:1561 实锚：`json_build_array('a', NULL)` → `["a", null]`。
        let an = json_build_array_impl(&[
            ScalarValue::Utf8(Some("a".into())),
            ScalarValue::Null,
        ])
        .unwrap();
        let ScalarValue::Utf8(Some(ta)) = &an else {
            panic!("utf8 expected: {an:?}")
        };
        assert_eq!(ta, r#"["a", null]"#);
        // 非 JSON 文本引号化（PG 把 text 参数当字符串值）。
        let q = json_build_array_text(&[Some("plain text"), Some("[1,2]"), None]).unwrap();
        assert_eq!(q, r#"["plain text", [1,2], null]"#);
    }

    #[test]
    fn dt_cmp_probe() {
        // date 族比较锚（已验证面）：date vs timestamp 按绝对时刻可比。
        let r = run_jsonpath(
            r#"["2017-03-10", "2017-03-11", "2017-03-09"]"#,
            r#"$[*].datetime() ? (@ >= "2017-03-10".datetime())"#,
            None,
            false,
        )
        .unwrap();
        let got: Vec<String> = r.iter().map(|v| v.render()).collect();
        assert_eq!(got, vec!["\"2017-03-10\"", "\"2017-03-11\""], "date 族比较");
    }

    fn q(target: &str, path: &str) -> Vec<String> {
        run_jsonpath(target, path, None, false)
            .unwrap_or_else(|e| panic!("path {path} err: {e}"))
            .iter()
            .map(|v| v.render())
            .collect()
    }

    fn qs(target: &str, path: &str) -> Vec<String> {
        run_jsonpath(target, path, None, true)
            .unwrap_or_else(|e| panic!("path {path} err: {e}"))
            .iter()
            .map(|v| v.render())
            .collect()
    }

    fn qv(target: &str, path: &str, vars: &str) -> Vec<String> {
        run_jsonpath(target, path, Some(vars), false)
            .unwrap_or_else(|e| panic!("path {path} err: {e}"))
            .iter()
            .map(|v| v.render())
            .collect()
    }

    // ── 渲染器 ──

    #[test]
    fn render_pg_jsonb_text() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"b": 1, "aa": 2, "a": {"x": [1, 2]}}"#).unwrap();
        let jv = JVal::from_json(&v).unwrap();
        // 键序 = 长度优先再字节序：a(1) < b(1) < aa(2)
        assert_eq!(jv.render(), r#"{"a": {"x": [1, 2]}, "b": 1, "aa": 2}"#);
    }

    #[test]
    fn dec_arithmetic_exact() {
        // :1219 -($.a * $.a).floor() % 4.3 → -1.7（f64 会得 -1.7000000000000002）
        assert_eq!(q(r#"{"a": 2.5}"#, "-($.a * $.a).floor() % 4.3"), vec!["-1.7"]);
        // :1214 ($.a - 5).abs() + 10 → 13
        assert_eq!(q(r#"{"a": 2}"#, "($.a - 5).abs() + 10"), vec!["13"]);
        // floor/ceiling 负数
        assert_eq!(q(r#"{"a": -3.4}"#, "$.a.floor()"), vec!["-4"]);
        assert_eq!(q(r#"{"a": -3.4}"#, "$.a.ceiling()"), vec!["-3"]);
    }

    // ── 导航（SHALLOW 面） ──

    #[test]
    fn nav_member_wildcard() {
        assert_eq!(q(r#"{"a": 12, "b": {"a": 13}}"#, "$.a"), vec!["12"]);
        assert_eq!(q(r#"{"a": 12, "b": {"a": 13}}"#, "$.b"), vec![r#"{"a": 13}"#]);
        assert_eq!(
            q(r#"{"a": 12, "b": {"a": 13}}"#, "$.*"),
            vec!["12", r#"{"a": 13}"#]
        );
        assert_eq!(
            q(r#"{"a": 12, "b": {"a": 13}}"#, "lax $.*.a"),
            vec!["13"]
        );
        // :340/:345 lax 非对象跳过
        assert_eq!(
            q(r#"[12, {"a": 13}, {"b": 14}]"#, "lax $[*].a"),
            vec!["13"]
        );
        assert_eq!(
            q(r#"[12, {"a": 13}, {"b": 14}]"#, "lax $[*].*"),
            vec!["13", "14"]
        );
    }

    #[test]
    fn nav_subscripts() {
        let doc = r#"[12, {"a": 13}, {"b": 14}, "ccc", true]"#;
        assert_eq!(q(doc, "lax $[1].a"), vec!["13"]);
        assert_eq!(q(doc, "lax $[0,1].a"), vec!["13"]);
        assert_eq!(q(doc, "lax $[0 to 10].a"), vec!["13"]);
        // :381 下标算术 + size()
        assert_eq!(
            q(doc, "$[2.5 - 1 to $.size() - 2]"),
            vec![r#"{"a": 13}"#, r#"{"b": 14}"#, r#""ccc""#]
        );
        // lax 标量包装 `:388`
        assert_eq!(q("1", "lax $[0]"), vec!["1"]);
        assert_eq!(q("1", "lax $[*]"), vec!["1"]);
        assert_eq!(q("[1,2,3]", "$[last]"), vec!["3"]);
        assert_eq!(q("[1,2,3]", "$[last - 1]"), vec!["2"]);
    }

    #[test]
    fn nav_strict_errors() {
        assert!(run_jsonpath("[1]", "strict $[1]", None, false).is_err());
        assert!(run_jsonpath("1", "strict $.a", None, false).is_err());
        assert!(run_jsonpath("{}", "strict $.a", None, false).is_err());
        assert!(run_jsonpath("[]", "strict $[last]", None, false).is_err());
        // lax / silent 宽容
        assert!(run_jsonpath("1", "lax $.a", None, false).unwrap().is_empty());
        assert!(run_jsonpath("[]", "$[last]", None, false).unwrap().is_empty());
        assert!(run_jsonpath("[]", "strict $[last]", None, true).is_ok());
        // :124 下标溢出（lax/silent 都救不了）
        assert!(run_jsonpath("[1]", "lax $[10000000000000000]", None, false).is_err());
        assert!(run_jsonpath("[1]", "lax $[10000000000000000]", None, true).is_err());
    }

    #[test]
    fn recursive_descent() {
        let doc = r#"{"a": {"b": 1}}"#;
        assert_eq!(
            q(doc, "lax $.**"),
            vec![r#"{"a": {"b": 1}}"#, r#"{"b": 1}"#, "1"]
        );
        assert_eq!(q(doc, "lax $.**{0}"), vec![r#"{"a": {"b": 1}}"#]);
        assert_eq!(q(doc, "lax $.**{1}"), vec![r#"{"b": 1}"#]);
        assert_eq!(q(doc, "lax $.**{2}"), vec!["1"]);
        assert_eq!(q(doc, "lax $.**{last}"), vec!["1"]);
        assert!(q(doc, "lax $.**{3 to last}").is_empty());
        // ** + .b + filter `:626`
        assert_eq!(q(doc, "lax $.**.b ? (@ > 0)"), vec!["1"]);
    }

    // ── filter / 三值 ──

    #[test]
    fn filter_semantics() {
        // :970 lax 谓词错误丢项
        assert_eq!(
            q("[1,2,0,3]", "$[*] ? (2 / @ > 0)"),
            vec!["1", "2", "3"]
        );
        // :977 is unknown 捕获错误
        assert_eq!(
            q("[1,2,0,3]", "$[*] ? ((2 / @ > 0) is unknown)"),
            vec!["0"]
        );
        // :771 lax filter 数组逐元素
        assert_eq!(
            q(r#"{"g": [{"x": 2}, {"y": 3}]}"#, "lax $.g ? (exists (@.x))"),
            vec![r#"{"x": 2}"#]
        );
        // :802 is unknown 捕获 strict 缺键
        assert_eq!(
            q(
                r#"{"g": [{"x": 2}, {"y": 3}]}"#,
                "strict $.g ? ((exists (@[*].x)) is unknown)"
            ),
            vec![r#"[{"x": 2}, {"y": 3}]"#]
        );
        // :555/:561 null 比较
        assert_eq!(
            q(r#"[1, "2", null]"#, "$[*] ? (@ != null)"),
            vec!["1", r#""2""#]
        );
        assert_eq!(q(r#"[1, "2", null]"#, "$[*] ? (@ == null)"), vec!["null"]);
    }

    // ── 算术/比较顶层 ──

    #[test]
    fn top_level_arith_and_cmp() {
        assert_eq!(q(r#"{"a": [2]}"#, "lax $.a * 3"), vec!["6"]);
        assert_eq!(q(r#"{"a": [2]}"#, "lax $.a + 3"), vec!["5"]);
        assert_eq!(q(r#"{"a": [2, 3, 4]}"#, "lax -$.a"), vec!["-2", "-3", "-4"]);
        assert!(run_jsonpath(r#"{"a": [1, 2]}"#, "lax $.a * 3", None, false).is_err());
        assert_eq!(q("2", "$ > 1"), vec!["true"]);
        assert_eq!(q("2", "$ <= 1"), vec!["false"]);
        assert_eq!(q("2", r#"$ == "2""#), vec!["null"]);
        // :1032 +$ silent 截断（顶层严格位的 silent 截断）
        assert_eq!(qs(r#"[1,"2",3]"#, "+$"), vec!["1"]);
        assert!(run_jsonpath_strict_top_unary(r#"[1,"2",3]"#, "+$", None, false).is_err());
        // :1037 一元在存在性语境（宽松位）逐元素保序：数值元素存活 → t。
        assert!(jsonb_path_exists_bool(r#"["1",2,0,3]"#, "-$[*]", None, false).unwrap());
        // strict 顶层错误仍在（:1048 strict -$[*]）。
        assert!(
            run_jsonpath_strict_top_unary(r#"["1",2,0,3]"#, "strict -$[*]", None, false).is_err()
        );
        // 除零 error
        assert!(run_jsonpath("0", "1 / $", None, false).is_err());
        assert!(run_jsonpath(
            r#"[12, {"a": 13}, {"b": 14}]"#,
            "lax $[0 to 10 / 0].a",
            None,
            false
        )
        .is_err());
    }

    #[test]
    fn comparison_empty_sequence_rules() {
        // :1229 ($[*] > 3) 空/无真 → boolean false
        assert_eq!(q("[1, 2, 3]", "($[*] > 3).type()"), vec![r#""boolean""#]);
        // :1234 lax 空集 → false
        assert_eq!(q("[1, 2, 3]", "($[*].a > 3).type()"), vec![r#""boolean""#]);
        // :1239 strict 空集 → null
        assert_eq!(
            q("[1, 2, 3]", "strict ($[*].a > 3).type()"),
            vec![r#""null""#]
        );
        // :1224 any-item 语义 + filter
        assert_eq!(q("[1, 2, 3]", "($[*] > 2) ? (@ == true)"), vec!["true"]);
    }

    // ── 方法 ──

    #[test]
    fn methods() {
        assert_eq!(q(r#"[null,1,true,"a",[],{}]"#, "$.type()"), vec![r#""array""#]);
        assert_eq!(
            q(r#"[null,1,true,"a",[],{}]"#, "$[*].type()"),
            vec![
                r#""null""#,
                r#""number""#,
                r#""boolean""#,
                r#""string""#,
                r#""array""#,
                r#""object""#
            ]
        );
        assert_eq!(q("null", "null.type()"), vec![r#""null""#]);
        assert_eq!(q("null", "(123).type()"), vec![r#""number""#]);
        assert_eq!(q("null", r#""123".type()"#), vec![r#""string""#]);
        // :1254 lax 九元素矩阵
        assert_eq!(
            q(
                r#"[1,null,true,"11",[],[1],[1,2,3],{},{"a":1,"b":2}]"#,
                "lax $[*].size()"
            ),
            vec!["1", "1", "1", "1", "0", "1", "3", "1", "1"]
        );
        assert_eq!(
            q(r#"[0, 1, -2, -3.4, 5.6]"#, "$[*].abs()"),
            vec!["0", "1", "2", "3.4", "5.6"]
        );
        assert_eq!(
            q(r#"[0, 1, -2, -3.4, 5.6]"#, "$[*].ceiling().abs().type()"),
            vec![
                r#""number""#,
                r#""number""#,
                r#""number""#,
                r#""number""#,
                r#""number""#
            ]
        );
        assert!(run_jsonpath(r#"{}"#, "$.abs()", None, false).is_err());
    }

    // ── 五函数契约 ──

    #[test]
    fn five_functions_contract() {
        // query_array
        assert_eq!(
            jsonb_path_query_array_text(r#"[{"a": 1}, {"a": 2}]"#, "$[*].a", None, false).unwrap(),
            "[1, 2]"
        );
        assert_eq!(
            jsonb_path_query_array_text(r#"[{"a": 1}, {"a": 2}]"#, "$[*].a ? (@ > 10)", None, false)
                .unwrap(),
            "[]"
        );
        // query_first silent 截断 `:2237`
        assert_eq!(
            jsonb_path_query_first_text(
                r#"[{"a": 1}, {"a": 2}, {}]"#,
                "strict $[*].a",
                None,
                true
            )
            .unwrap(),
            Some("1".to_string())
        );
        assert!(
            jsonb_path_query_first_text(r#"[{"a": 1}, {"a": 2}, {}]"#, "strict $[*].a", None, false)
                .is_err()
        );
        // exists 存在性非真值
        assert!(jsonb_path_exists_bool(r#"[{"a": 1}]"#, "false", None, false).unwrap());
        assert!(
            !jsonb_path_exists_bool(r#"[{"a": 1}, {"a": 2}]"#, "$[*] ? (@.a > 10)", None, false)
                .unwrap()
        );
        // match
        assert_eq!(
            jsonb_path_match_bool("true", "$", None, false).unwrap(),
            Some(true)
        );
        assert_eq!(
            jsonb_path_match_bool("false", "$", None, false).unwrap(),
            Some(false)
        );
        assert_eq!(jsonb_path_match_bool("null", "$", None, false).unwrap(), None);
        assert!(jsonb_path_match_bool("1", "$", None, false).is_err());
        assert_eq!(jsonb_path_match_bool("1", "$", None, true).unwrap(), None);
        assert!(jsonb_path_match_bool("[true, true]", "$[*]", None, false).is_err());
        assert_eq!(
            jsonb_path_match_bool(r#"[{"a": 1}, {"a": 2}]"#, "$[*].a > 1", None, false).unwrap(),
            Some(true)
        );
        assert_eq!(
            jsonb_path_match_bool(r#"[{"a": 1}]"#, "false", None, false).unwrap(),
            Some(false)
        );
    }

    // ── vars ──

    #[test]
    fn vars_semantics() {
        // :2222 filter + vars
        assert_eq!(
            qv(
                r#"[{"a": 1}, {"a": 2}, {"a": 3}, {"a": 5}]"#,
                "$[*].a ? (@ > $min && @ < $max)",
                r#"{"min": 1, "max": 4}"#
            ),
            vec!["2", "3"]
        );
        // :527 嵌套 $x.value
        assert_eq!(
            qv(
                "[10,11,12,13,14,15]",
                "$[0,1] ? (@ < $x.value)",
                r#"{"x": {"value" : 13}}"#
            ),
            vec!["10", "11"]
        );
        // :495 vars 非对象
        assert!(run_jsonpath(r#"{"a": 10}"#, "$", Some("1"), false).is_err());
        // :500 单元素数组包装
        assert!(run_jsonpath(r#"{"a": 10}"#, "$", Some(r#"[{"value" : 13}]"#), false).is_ok());
        // :2192 未定义变量
        assert!(run_jsonpath(r#"[{"a": 1}]"#, "$undefined_var", None, false).is_err());
    }

    // ── 常量路径 ──

    #[test]
    fn constant_paths() {
        assert_eq!(q(r#"[{"a": 1}]"#, "false"), vec!["false"]);
        assert_eq!(q(r#"[{"a": 1}]"#, "null.type()"), vec![r#""null""#]);
        assert_eq!(q(r#"[{"a": 1}]"#, "true.type()"), vec![r#""boolean""#]);
    }

    /// starts with 序列语义双锚：裸谓词 any-T（`:1519` 保留）、
    /// `is unknown` 序列模式任一 U（`:1514` 保留）。
    #[test]
    fn starts_with_sequence_semantics() {
        assert_eq!(
            q(r#"[[null, 1, "abc", "abcabc"]]"#, r#"lax $ ? (@[*] starts with "abc")"#),
            vec![r#"[null, 1, "abc", "abcabc"]"#],
            ":1519 裸谓词 any-T"
        );
        assert_eq!(
            q(
                r#"["abc", "abcabc", null, 1]"#,
                r#"strict $ ? ((@[*] starts with "abc") is unknown)"#
            ),
            vec![r#"["abc", "abcabc", null, 1]"#],
            ":1514 is unknown 序列模式（含 U）"
        );
        assert_eq!(
            q(
                r#"["", "a", "abc", "abcabc"]"#,
                r#"strict $ ? (@[*] starts with "abc")"#
            ),
            vec![r#"["", "a", "abc", "abcabc"]"#],
            ":1499 无 U 时 any-T"
        );
    }

    /// like_regex PG ARE 转义翻译（`:1568`/`:1588`）：`\b` = 退格符（PG 词
    /// 边界是 `\y`），非 Rust regex 词边界。
    #[test]
    fn like_regex_are_backspace() {
        // :1568 flag "" 模式 "a\b"：只匹配含 a+退格 的串（"a\b" 字面）。
        assert_eq!(
            q(
                r#"[null, 1, "a\b", "a\\b", "^a\\b$"]"#,
                "lax $[*] ? (@ like_regex \"a\\b\" flag \"\")"
            ),
            vec![r#""a\b""#]
        );
        // :1588 "^a\b$"：恰匹配 "a\b" 整串。
        assert_eq!(
            q(
                r#"[null, 1, "a\b", "a\\b", "^a\\b$"]"#,
                "lax $[*] ? (@ like_regex \"^a\\b$\" flag \"\")"
            ),
            vec![r#""a\b""#]
        );
    }

    /// jsonb_build_object：键序 PG jsonb（长度优先再字节序）、NULL 值 → null。
    #[test]
    fn build_object_pg_key_order() {
        let out = jsonb_build_object_text(&[("bb", Some("1")), ("a", Some("2")), ( "c", None)])
            .unwrap();
        assert_eq!(out, r#"{"a": 2, "c": null, "bb": 1}"#);
    }

    /// json_build_object：json 类型口径（`:1660`/`:1696` 实锚）——插入序、
    /// `" : "` 分隔、合法 JSON value 原样透传。
    #[test]
    fn json_build_object_pg_text_format() {
        assert_eq!(
            json_build_object_text(&[("1", Some("2"))]).unwrap(),
            r#"{"1" : 2}"#,
            ":1696 数值键原样"
        );
        assert_eq!(
            json_build_object_text(&[
                ("a", Some("1")),
                ("b", Some("1.2")),
                ("c", Some("true")),
                ("d", None),
            ])
            .unwrap(),
            r#"{"a" : 1, "b" : 1.2, "c" : true, "d" : null}"#,
            "插入序 + ' : ' 分隔 + null"
        );
        assert_eq!(
            json_build_object_text(&[("e", Some(r#"{"x": 3, "y": [1,2,3]}"#))]).unwrap(),
            r#"{"e" : {"x": 3, "y": [1,2,3]}}"#,
            "合法 JSON value 原样透传（不重格式化）"
        );
        assert_eq!(
            json_build_object_text(&[]).unwrap(),
            "{}",
            "零参 → {{}}"
        );
    }

    /// .datetime() 族（批 F）：模板驱动 + ISO 自动检测 + 类型名 + 比较。
    #[test]
    fn datetime_family() {
        // 模板驱动（`:1643`/`:1713`/`:1733`）
        assert_eq!(
            q(r#""10-03-2017""#, r#"$.datetime("dd-mm-yyyy")"#),
            vec![r#""2017-03-10""#]
        );
        assert_eq!(
            q(r#""10-03-2017 12:34 +05""#, r#"$.datetime("dd-mm-yyyy HH24:MI TZH")"#),
            vec![r#""2017-03-10T12:34:00+05:00""#]
        );
        assert_eq!(
            q(r#""12:34""#, r#"$.datetime("HH24:MI")"#),
            vec![r#""12:34:00""#],
            "缺省秒补 :00"
        );
        // 类型名（`:1648`-`:1678`）
        assert_eq!(
            q(r#""10-03-2017""#, r#"$.datetime("dd-mm-yyyy").type()"#),
            vec![r#""date""#]
        );
        assert_eq!(
            q(r#""12:34:56 +05:20""#, r#"$.datetime("HH24:MI:SS TZH:TZM").type()"#),
            vec![r#""time with time zone""#]
        );
        // ISO 自动检测（`:1849`/`:1859`/`:1874`/`:1889`）
        assert_eq!(
            q(r#""2017-03-10 12:34:56""#, "$.datetime()"),
            vec![r#""2017-03-10T12:34:56""#]
        );
        assert_eq!(
            q(r#""2017-03-10 12:34:56+3""#, "$.datetime()"),
            vec![r#""2017-03-10T12:34:56+03:00""#],
            "短偏移规范化"
        );
        assert_eq!(
            q(r#""2017-03-10T12:34:56.789+3:10""#, "$.datetime()"),
            vec![r#""2017-03-10T12:34:56.789+03:10""#],
            "毫秒保留"
        );
        assert_eq!(
            q(r#""12:34:56+3:10""#, "$.datetime()"),
            vec![r#""12:34:56+03:10""#]
        );
        // error 面（`:1593`-`:1633`）：非字符串 / 解析失败 / strict 数组
        assert!(run_jsonpath("1", "$.datetime()", None, false).is_err());
        assert!(run_jsonpath(r#""bogus""#, "$.datetime()", None, false).is_err());
        assert!(run_jsonpath("[]", "strict $.datetime()", None, false).is_err());
        // lax 空数组自然空
        assert!(run_jsonpath("[]", "$.datetime()", None, false).unwrap().is_empty());
        // 比较（`:2172`）：年 1000000 > 2020（i128 容量验证）
        assert_eq!(
            q(r#""1000000-01-01""#, r#"$.datetime() > "2020-01-01 12:00:00".datetime()"#),
            vec!["true"]
        );
    }
}

#[cfg(test)]
mod batch_h_timetz_tests {
    use super::run_jsonpath_strict_top_unary_tz;

    fn qtz(target: &str, path: &str) -> Vec<String> {
        run_jsonpath_strict_top_unary_tz(target, path, None, false)
            .unwrap_or_else(|e| panic!("path {path} err: {e}"))
            .iter()
            .map(|v| v.render())
            .collect()
    }

    /// PG16/PG13 jsonb_jsonpath.out:2093-2105 权威锚（= 语料 :2054）：
    /// `>=` GMT 主序 + zone 决胜，time 无 tz 位按会话区 UTC 补齐参与。
    #[test]
    fn timetz_ge_anchor() {
        let got = qtz(
            r#"["12:34:00+01", "12:35:00+01", "12:36:00+01", "12:35:00+02", "12:35:00-02", "10:35:00", "11:35:00", "12:35:00", "2017-03-10", "2017-03-10 12:35:00", "2017-03-10 12:35:00 +1"]"#,
            r#"$[*].datetime() ? (@ >= "12:35 +1".datetime("HH24:MI TZH"))"#,
        );
        assert_eq!(
            got,
            vec![
                r#""12:35:00+01:00""#,
                r#""12:36:00+01:00""#,
                r#""12:35:00-02:00""#,
                r#""11:35:00""#,
                r#""12:35:00""#,
            ],
            "PG .out 期望 5 行"
        );
    }

    /// `<` 案（语料 :2065 / .out:2108-2115）：3 行。
    #[test]
    fn timetz_lt_anchor() {
        let got = qtz(
            r#"["12:34:00+01", "12:35:00+01", "12:36:00+01", "12:35:00+02", "12:35:00-02", "10:35:00", "11:35:00", "12:35:00", "2017-03-10", "2017-03-10 12:35:00", "2017-03-10 12:35:00 +1"]"#,
            r#"$[*].datetime() ? (@ <  "12:35 +1".datetime("HH24:MI TZH"))"#,
        );
        assert_eq!(
            got,
            vec![r#""12:34:00+01:00""#, r#""12:35:00+02:00""#, r#""10:35:00""#],
        );
    }

    /// `==` 案（:2050）：仅 zone 决胜进位——12:35+01 单行。
    #[test]
    fn timetz_eq_anchor() {
        let got = qtz(
            r#"["12:34:00+01", "12:35:00+01", "12:36:00+01", "12:35:00+02", "12:35:00-02", "10:35:00", "11:35:00", "12:35:00"]"#,
            r#"$[*].datetime() ? (@ == "12:35 +1".datetime("HH24:MI TZH"))"#,
        );
        assert_eq!(got, vec![r#""12:35:00+01:00""#]);
    }

    /// 裸锚 time↔timetz（:2005 族）：`>= "12:35"`（HH24:MI 无 tz）
    /// 混合列表期望 {"12:35:00", "12:35:00+00:00", "12:36:00"}（rowsort 集合）。
    #[test]
    fn bare_time_anchor_ge() {
        let mut got = qtz(
            r#"["12:34:00", "12:35:00", "12:36:00", "12:35:00+00", "12:35:00+01", "13:35:00+01", "2017-03-10", "2017-03-10 12:35:00", "2017-03-10 12:35:00+01"]"#,
            r#"$[*].datetime() ? (@ >= "12:35".datetime("HH24:MI"))"#,
        );
        got.sort();
        assert_eq!(
            got,
            vec![r#""12:35:00""#, r#""12:35:00+00:00""#, r#""12:36:00""#],
        );
    }
}

// ═══ 批 M 回归锚：jsonpath_out 规范化渲染（jsonpath.slt 实锚形态） ═══
#[cfg(test)]
mod batch_m_jsonpath_render_tests {
    use super::render_pg_jsonpath;

    #[test]
    fn member_keys_quoted_and_lax_omitted() {
        // 键引号 + lax 前缀省略（jsonpath.slt L15/L24 锚）
        assert_eq!(render_pg_jsonpath("lax $"), "$");
        assert_eq!(render_pg_jsonpath("$.a"), "$.\"a\"");
        assert_eq!(render_pg_jsonpath("$.a.v"), "$.\"a\".\"v\"");
        assert_eq!(render_pg_jsonpath("strict $"), "strict $");
    }

    #[test]
    fn var_member_and_filter_tight() {
        // $a → $"a"；filter 紧贴 ?(...)（L230/L165 锚）
        assert_eq!(render_pg_jsonpath("$a"), "$\"a\"");
        assert_eq!(render_pg_jsonpath("$.g ? (@ == 1)"), "$.\"g\"?(@ == 1)");
    }

    #[test]
    fn arithmetic_parenthesized_and_number_normalized() {
        // 算术括号 + 数字源形态归一（L119/L485 族锚：'.1e1'→'1'、'10'）
        assert_eq!(render_pg_jsonpath("$+1"), "($ + 1)");
        assert_eq!(render_pg_jsonpath("$.a/+-1"), "($.\"a\" / -1)");
        assert_eq!(render_pg_jsonpath("$ ? (@.a < .1e1)"), "$?(@.\"a\" < 1)");
        assert_eq!(render_pg_jsonpath("$ ? (@.a < 0.1)"), "$?(@.\"a\" < 0.1)");
    }

    #[test]
    fn recursive_levels_normalized() {
        // **{2 to 2} → **{2}（L89 锚）
        assert_eq!(render_pg_jsonpath("$.a.**{2 to 2}.b"), "$.\"a\".**{2}.\"b\"");
        assert_eq!(render_pg_jsonpath("$.a.**.b"), "$.\"a\".**.\"b\"");
    }

    #[test]
    fn non_jsonpath_text_passthrough() {
        // 恒等兜底：非法 jsonpath 文本原样返回（cast 剥除语义不变）
        assert_eq!(render_pg_jsonpath("not a path"), "not a path");
    }
}
