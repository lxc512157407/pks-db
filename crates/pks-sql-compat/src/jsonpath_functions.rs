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
        let (neg, rest) = match t.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, t),
        };
        let rest = rest.strip_prefix('+').unwrap_or(rest);
        let (mantissa_part, exp_part) = match rest.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e)),
            None => (rest, None),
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
        }
    }

    fn from_json(v: &serde_json::Value) -> Result<JVal, String> {
        match v {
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
                out.push(Tok::Dot);
                i += 1;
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
                let mut j = i;
                while j < cs.len() && (cs[j].is_ascii_digit() || cs[j] == '.') {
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
            }
            c if c.is_alphabetic() || c == '_' => {
                let mut j = i;
                while j < cs.len() && (cs[j].is_alphanumeric() || cs[j] == '_') {
                    j += 1;
                }
                out.push(Tok::Ident(cs[i..j].iter().collect()));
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
            PExpr::Method { base, name, .. } => {
                let seq = self.eval(base, at)?;
                self.step_method(&seq, name)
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
        if lv.is_empty() || rv.is_empty() {
            return Ok(if self.lax { PredVal::F } else { PredVal::U });
        }
        let (lv, rv) = if self.lax {
            (lax_flatten(lv), lax_flatten(rv))
        } else {
            (lv, rv)
        };
        if lv.is_empty() || rv.is_empty() {
            return Ok(if self.lax { PredVal::F } else { PredVal::U });
        }
        let mut any_unknown = false;
        for a in &lv {
            for b in &rv {
                match compare_pair(op, a, b) {
                    Some(true) => return Ok(PredVal::T),
                    Some(false) => {}
                    None => any_unknown = true,
                }
            }
        }
        Ok(if any_unknown { PredVal::U } else { PredVal::F })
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
            pattern.to_string()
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

    /// 一元 +/-：逐元素映射（lax 数组展开）；silent 截断保留前缀 `:1032`。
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
                        return Ok(out); // 截断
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

    fn step_method(&self, input: &[JVal], name: &str) -> ER<Vec<JVal>> {
        let mut out = Vec::new();
        for v in input {
            match self.method_of(v, name, &mut out) {
                Ok(()) => {}
                Err(EvErr::Soft(_)) if self.silent => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn method_of(&self, v: &JVal, name: &str, out: &mut Vec<JVal>) -> ER<()> {
        match name {
            "type" => {
                out.push(JVal::Str(v.kind().to_string()));
                Ok(())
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

fn compare_pair(op: CmpOp, a: &JVal, b: &JVal) -> Option<bool> {
    match op {
        CmpOp::Eq | CmpOp::Ne => {
            let eq = match (a, b) {
                (JVal::Null, JVal::Null) => true,
                (JVal::Null, _) | (_, JVal::Null) => false,
                (JVal::Num(x), JVal::Num(y)) => x.cmp_dec(y) == Some(Ordering::Equal),
                (JVal::Str(x), JVal::Str(y)) => x == y,
                (JVal::Bool(x), JVal::Bool(y)) => x == y,
                _ => return None,
            };
            Some(if op == CmpOp::Eq { eq } else { !eq })
        }
        _ => {
            let ord = match (a, b) {
                (JVal::Num(x), JVal::Num(y)) => x.cmp_dec(y)?,
                (JVal::Str(x), JVal::Str(y)) => x.cmp(y),
                (JVal::Bool(x), JVal::Bool(y)) => x.cmp(y),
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
pub fn run_jsonpath(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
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
    Ok(run_jsonpath(target, path, vars, silent)?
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
    let seq = run_jsonpath(target, path, vars, silent)?;
    Ok(JVal::Arr(seq).render())
}

/// `jsonb_path_query_first`：首结果或 NULL `:2237`（silent 截断前缀语义）。
pub fn jsonb_path_query_first_text(
    target: &str,
    path: &str,
    vars: Option<&str>,
    silent: bool,
) -> Result<Option<String>, String> {
    Ok(run_jsonpath(target, path, vars, silent)?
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

    fn to_scalar_value(col_val: &ColumnarValue) -> Result<ScalarValue, DataFusionError> {
        match col_val {
            ColumnarValue::Scalar(s) => Ok(s.clone()),
            ColumnarValue::Array(a) => {
                if a.len() == 1 {
                    ScalarValue::try_from_array(a, 0).map_err(|e| {
                        DataFusionError::Execution(format!(
                            "Cannot convert array to scalar: {e}"
                        ))
                    })
                } else {
                    Err(DataFusionError::Execution(
                        "Cannot convert array with more than one element to scalar".to_string(),
                    ))
                }
            }
        }
    }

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
            // exists/match → Boolean；query 族 → Utf8（JSON 文本）。
            if self.name == "jsonb_path_exists" || self.name == "jsonb_path_match" {
                Ok(DataType::Boolean)
            } else {
                Ok(DataType::Utf8)
            }
        }
        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            let scalars: Vec<ScalarValue> = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>, DataFusionError>>()?;
            (self.func)(&scalars).map(ColumnarValue::Scalar)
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

// ═══════════════ 7b. jsonb_path_query 表函数（PG SRF 形态，门控） ═══════════════
//
// PG 的 `jsonb_path_query` 是 set-returning function：`SELECT * FROM
// jsonb_path_query(j, p)` 每结果一行（`:475`/`:515`/`:500` 族）。标量桥只
// 返首值（决策 4 登记的 SRF 缺口），FROM 形态改由本表函数展开；
// SELECT 投影单表达式形态由 df_jsonop 的 `rewrite_jsonpath_srf` 归一到这里。

#[cfg(feature = "datafusion-integration")]
mod table_impl {
    use super::run_jsonpath;
    use super::udf_impl::{exec_error, split_args};
    use datafusion::arrow::array::StringArray;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::{TableFunctionArgs, TableFunctionImpl, TableProvider};
    use datafusion::common::{DataFusionError, Result};
    use datafusion::datasource::MemTable;
    use datafusion::logical_expr::Expr;
    use std::sync::Arc;

    /// `jsonb_path_query` 表函数：`SELECT * FROM jsonb_path_query(jsonb,
    /// path [, vars] [, silent])`——每结果一行（列名与 PG 一致）。
    #[derive(Debug)]
    pub struct JsonbPathQueryTableFunc;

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
            let rows: Vec<String> = match split_args(&scalars)? {
                None => Vec::new(), // NULL 参数 → 空集
                Some((target, path, vars, silent)) => {
                    run_jsonpath(&target, &path, vars.as_deref(), silent)
                        .map_err(exec_error)?
                        .iter()
                        .map(|v| v.render())
                        .collect()
                }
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
    std::sync::Arc::new(table_impl::JsonbPathQueryTableFunc)
}

// ═══════════════════════════ 8. 测试（语料锚点） ═══════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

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
        // :1032 +$ silent 截断
        assert_eq!(qs(r#"[1,"2",3]"#, "+$"), vec!["1"]);
        assert!(run_jsonpath(r#"[1,"2",3]"#, "+$", None, false).is_err());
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
}
