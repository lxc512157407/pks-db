//! 紧凑值类型（Plan34：自 src/storage/pks_backend/types.rs 下沉）
//!
//! SmallStr / CompactValue / Row 是 storage/executor/datafusion/distributed/hooks
//! 五域共同引用的线上值契约；storage 侧原位 re-export 保持
//! `crate::storage::pks_backend::types::*` 引用零改动。

use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// 23 字节内联小字符串（栈上存储，零堆分配）
/// 覆盖大多数 name/email 等短字段（≤22 字节）
///
/// # 安全性
/// `new()` 和 `from_bytes()` 保证内部缓冲区始终是合法 UTF-8。
/// `as_str()` 使用 `from_utf8_unchecked` 跳过运行时校验以获得最高性能。
/// 如果通过 `#[repr(C)]` 布局从原始字节重建 SmallStr（如 mmap 反序列化），
/// **必须**使用 `from_bytes()` 而非直接内存拷贝，否则可能违反 UTF-8 不变式。
#[derive(Clone, Debug)]
#[repr(C)]
pub struct SmallStr {
    len: u8,
    buf: [u8; 22],
}

impl SmallStr {
    /// 从合法 UTF-8 字符串创建 SmallStr（安全构造器）
    #[inline]
    pub fn new(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        if bytes.len() > 22 {
            return None;
        }
        let mut buf = [0u8; 22];
        // len ≤ 22 已校验，get 双保险消除 panic 家族切片
        if let Some(slice) = buf.get_mut(..bytes.len()) {
            slice.copy_from_slice(bytes);
        }
        Some(SmallStr {
            len: bytes.len() as u8,
            buf,
        })
    }

    /// 从原始字节安全创建 SmallStr（用于反序列化路径）
    ///
    /// 校验 UTF-8 合法性后再构造，避免 `from_utf8_unchecked` UB。
    /// 如果字节不是合法 UTF-8 或超过 22 字节，返回 None。
    #[inline]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > 22 {
            return None;
        }
        // 必须校验 UTF-8 合法性，否则 as_str() 的 from_utf8_unchecked 会 UB
        std::str::from_utf8(bytes).ok()?;
        let mut buf = [0u8; 22];
        // len ≤ 22 已校验，get 双保险消除 panic 家族切片
        if let Some(slice) = buf.get_mut(..bytes.len()) {
            slice.copy_from_slice(bytes);
        }
        Some(SmallStr {
            len: bytes.len() as u8,
            buf,
        })
    }

    /// 返回内部字节切片（不校验 UTF-8，用于二进制序列化）
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        // len ≤ 22 内部不变式保证，get 双保险消除 panic 家族切片
        self.buf.get(..self.len as usize).unwrap_or(&[])
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        // SAFETY: `new()` / `from_bytes()` 已保证 `buf[..len]` 是合法 UTF-8，
        // 故 from_utf8_unchecked 不会违反 UTF-8 不变式（也见结构体 `# 安全性` 文档）。
        unsafe { std::str::from_utf8_unchecked(self.as_bytes()) }
    }
}

impl PartialEq for SmallStr {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}
impl Eq for SmallStr {}

impl std::fmt::Display for SmallStr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// A-69 修复：删除 From<&str>/From<String> for SmallStr 的 panic 实现。
// From trait 是通用接口，调用方可能传入任意长度的字符串，
// 而 SmallStr 只支持 ≤22 字节，expect() 会导致 DoS panic。
// 请使用 SmallStr::new(&s)（返回 Option）或在内部代码中显式 expect 并注明长度保证。

/// 紧凑值表示 — 替代 serde_json::Value，消除堆分配开销
/// - SmallStr 内联 ≤22 字节字符串
/// - i64/u64/f64 直接存储，无 Number 包装
/// - Array/Object 保留 serde_json::Value（罕见，不值得优化）
#[derive(Clone)]
pub enum CompactValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    SmallStr(SmallStr),
    String(String),
    Json(Value),
    /// 定点数（unscaled i128 + scale）。plan28 DSQP 补齐：
    /// 由 scan 物化路径（`typed_get_compact` / `ChunkColumn::get_compact`）产出，
    /// 供过滤/聚合/排序按数值语义消费；buffer 落盘与 gRPC 序列化统一编码为
    /// canonical 字符串（"250.00"），线格式与 Str 完全一致。
    Decimal128(i128, u8),
    /// 定维 f32 向量（batch-3，AI 原生形态）——Box<[f32]> 紧凑承载，
    /// dim 由列 schema（FieldType::Vector）权威表达，值内不冗余
    Vector(Box<[f32]>),
}

impl CompactValue {
    /// W7: 编码后字节预估——用于预分配容量，避免 Vec grow
    #[inline]
    pub fn encoded_size_hint(&self) -> usize {
        match self {
            CompactValue::Null => 1,
            CompactValue::Bool(_) => 2,
            CompactValue::I64(_) => 9,
            CompactValue::U64(_) => 9,
            CompactValue::F64(_) => 9,
            CompactValue::SmallStr(s) => 5 + s.as_str().len(),
            CompactValue::String(s) => 5 + s.len(),
            CompactValue::Json(v) => 5 + v.to_string().len(), // 上界估计
            // 线格式 = canonical 字符串；上界：符号 1 + 整数位 ≤39 + 小数点 1 + scale 位
            CompactValue::Decimal128(_, scale) => 5 + 1 + 40 + *scale as usize,
            CompactValue::Vector(v) => 5 + 4 + v.len() * 4,
        }
    }
}

impl std::fmt::Debug for CompactValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactValue::Null => f.write_str("Null"),
            CompactValue::Bool(v) => f.debug_tuple("Bool").field(v).finish(),
            CompactValue::I64(v) => f.debug_tuple("I64").field(v).finish(),
            CompactValue::U64(v) => f.debug_tuple("U64").field(v).finish(),
            CompactValue::F64(v) => f.debug_tuple("F64").field(v).finish(),
            CompactValue::SmallStr(v) => f.debug_tuple("SmallStr").field(v).finish(),
            CompactValue::String(v) => f.debug_tuple("String").field(v).finish(),
            CompactValue::Json(v) => write!(f, "Json({})", v),
            CompactValue::Decimal128(v, s) => {
                f.debug_tuple("Decimal128").field(v).field(s).finish()
            }
            CompactValue::Vector(v) => f.debug_tuple("Vector").field(v).finish(),
        }
    }
}

impl std::fmt::Display for CompactValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactValue::Null => f.write_str("null"),
            CompactValue::Bool(v) => write!(f, "{}", v),
            CompactValue::I64(v) => write!(f, "{}", v),
            CompactValue::U64(v) => write!(f, "{}", v),
            CompactValue::F64(v) => write!(f, "{}", v),
            CompactValue::SmallStr(v) => f.write_str(v.as_str()),
            CompactValue::String(v) => f.write_str(v),
            CompactValue::Json(v) => write!(f, "{}", v),
            CompactValue::Decimal128(v, scale) => write!(
                f,
                "{}",
                crate::decimal::format_decimal_i128(*v, *scale)
            ),
            // 向量 → JSON 数组文本（存量 JSON 承载/arrow_conv 字符串回退同口径）
            CompactValue::Vector(v) => {
                let items: Vec<String> = v.iter().map(|f| format!("{f}")).collect();
                write!(f, "[{}]", items.join(","))
            }
        }
    }
}

impl CompactValue {
    /// 转换为 serde_json::Value（输出边界才调用）
    #[inline]
    pub fn to_json_value(&self) -> Value {
        match self {
            CompactValue::Null => Value::Null,
            CompactValue::Bool(b) => Value::Bool(*b),
            CompactValue::I64(v) => Value::Number((*v).into()),
            CompactValue::U64(v) => Value::Number((*v).into()),
            CompactValue::F64(v) => match serde_json::Number::from_f64(*v) {
                // 有限值走 Number；±inf/NaN 落 canonical 字符串（"inf"/"-inf"/"NaN"）
                // ——serde_json Number 不承载非有限浮点（折叠成 null 会让
                // DSQP 出口渲染 NULL，2026-09-13 infinity_test 实锤）。字符串
                // 形态与 eq_json 的 F64×String 分支、scalar_to_json 的非有限
                // 降级口径一致，读侧 json_cell/norm 按 f64 文本解析。
                Some(n) => Value::Number(n),
                None => Value::String(format!("{v}")),
            },
            CompactValue::SmallStr(s) => Value::String(s.as_str().to_string()),
            CompactValue::String(s) => Value::String(s.clone()),
            CompactValue::Json(v) => v.clone(),
            // canonical 字符串而非 JSON number：i128 超 f64 尾数会丢精度，
            // 且尾零（"250.00"）承载 scale 语义，序列化为 number 会丢失
            CompactValue::Decimal128(v, scale) => Value::String(
                crate::decimal::format_decimal_i128(*v, *scale),
            ),
            CompactValue::Vector(v) => Value::Array(
                v.iter()
                    .map(|f| {
                        serde_json::Number::from_f64(*f as f64)
                            .map(Value::Number)
                            .unwrap_or(Value::Null)
                    })
                    .collect(),
            ),
        }
    }

    /// 提取 f64 值（聚合/排序/过滤专用，零分配）
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            CompactValue::I64(v) => Some(*v as f64),
            CompactValue::U64(v) => Some(*v as f64),
            CompactValue::F64(v) => Some(*v),
            // scale 感知：裸 unscaled i128 直接转 f64 会放大 10^scale 倍，
            // Gt/Lt/Between 过滤与 SUM/MAX/MIN 聚合会比较错 10^scale 倍的数
            CompactValue::Decimal128(v, scale) => {
                Some(*v as f64 / 10_f64.powi(*scale as i32))
            }
            // DSQP §7.1 类型自动转换：字符串数字 → 数值（AI 高频把数字写成
            // 字符串；字符串化列的数值比较同样受益）。非数字字符串返回 None。
            CompactValue::SmallStr(s) => s.as_str().parse::<f64>().ok(),
            CompactValue::String(s) => s.parse::<f64>().ok(),
            _ => None,
        }
    }

    /// 提取 &str 值
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            CompactValue::SmallStr(s) => Some(s.as_str()),
            CompactValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// 提取 i64 值
    #[inline]
    /// 向量访问器（batch-3）——仅 Vector 变体 Some
    pub fn as_vector(&self) -> Option<Vec<f32>> {
        match self {
            CompactValue::Vector(v) => Some(v.to_vec()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            CompactValue::I64(v) => Some(*v),
            // BUG-2 修复：U64(v) 的 `as i64` 在 v > i64::MAX 时静默 wrapping
            // 到负值（release）或 panic（debug overflow_checks）。
            // 修复：仅当值在 i64 范围内才转换，否则返回 None。
            CompactValue::U64(v) => {
                if *v <= i64::MAX as u64 {
                    Some(*v as i64)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 提取 bool 值
    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            CompactValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// 是否为 null
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, CompactValue::Null)
    }

    /// 从 serde_json::Value 转换（输入边界调用）
    pub fn from_json_value(v: Value) -> Self {
        match v {
            Value::Null => CompactValue::Null,
            Value::Bool(b) => CompactValue::Bool(b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    CompactValue::I64(i)
                } else if let Some(u) = n.as_u64() {
                    CompactValue::U64(u)
                } else if let Some(f) = n.as_f64() {
                    CompactValue::F64(f)
                } else {
                    CompactValue::Null
                }
            }
            Value::String(s) => {
                if let Some(ss) = SmallStr::new(&s) {
                    CompactValue::SmallStr(ss)
                } else {
                    CompactValue::String(s)
                }
            }
            other => CompactValue::Json(other),
        }
    }

    /// 与 serde_json::Value 比较（filter_rows 专用）
    pub fn eq_json(&self, other: &Value) -> bool {
        match (self, other) {
            (CompactValue::Null, Value::Null) => true,
            (CompactValue::Bool(a), Value::Bool(b)) => a == b,
            (CompactValue::I64(a), Value::Number(n)) => n.as_i64() == Some(*a),
            (CompactValue::U64(a), Value::Number(n)) => n.as_u64() == Some(*a),
            (CompactValue::F64(a), Value::Number(n)) => n.as_f64() == Some(*a),
            // 数值列 vs canonical 字符串探针（2026-09-13 infinity_test）：±inf/NaN
            // 无法经 serde_json Number 中转（下推层落 "inf"/"-inf"/"NaN" 字符串），
            // 按 f64 文本解析数值比较（与下方字符串数字分支 §7.1 对称）。
            (CompactValue::F64(a), Value::String(s)) => {
                s.parse::<f64>().is_ok_and(|f| f == *a)
            }
            // 数值列 vs 字符串探针（wire_compare 2026-10-07 F12）：整数列对
            // canonical 数字字符串按数值比较——pgwire 扩展协议文本参数代换产物
            // 是 `'3797'`（带引号 SQL 字面量 → parse 后 JSON String "3797"），
            // INT 列 $eq 若只走 I64-vs-Number 分支会静默零匹配。与 §7.1 的
            // 字符串数字列 vs 数值探针方向对称（双向都按数值，SQL 语义）。
            // 整数精确比较：先 parse i64，超域再落 f64（u64 大值同理）。
            (CompactValue::I64(a), Value::String(s)) => {
                if let Ok(i) = s.parse::<i64>() {
                    i == *a
                } else {
                    s.parse::<f64>().is_ok_and(|f| f == *a as f64)
                }
            }
            (CompactValue::U64(a), Value::String(s)) => {
                if let Ok(u) = s.parse::<u64>() {
                    u == *a
                } else {
                    s.parse::<f64>().is_ok_and(|f| f == *a as f64)
                }
            }
            (CompactValue::SmallStr(a), Value::String(b)) => a.as_str() == b.as_str(),
            (CompactValue::String(a), Value::String(b)) => a == b,
            // DSQP §7.1 类型自动转换：字符串数字列 vs 数值查询探针按数值比较
            // （AI 高频写 "31" 查 31；与 Decimal128 分支的数值等价语义对齐）。
            (CompactValue::SmallStr(a), Value::Number(n)) => {
                a.as_str().parse::<f64>().ok().is_some_and(|f| f == n.as_f64().unwrap_or(f64::NAN))
            }
            (CompactValue::String(a), Value::Number(n)) => {
                a.parse::<f64>().ok().is_some_and(|f| f == n.as_f64().unwrap_or(f64::NAN))
            }
            (CompactValue::Json(a), b) => a == b,
            // 数值等价：查询探针可能是 number（250）也可能是 canonical 字符串
            // （"250.00"），两种都按数值比较（与 SQL 语义一致：250 = 250.00）
            (CompactValue::Decimal128(v, scale), other) => {
                let real = *v as f64 / 10_f64.powi(*scale as i32);
                match other {
                    Value::Number(n) => n.as_f64().is_some_and(|f| f == real),
                    Value::String(s) => crate::decimal::parse_decimal_to_i128(
                        s, *scale,
                    )
                    .is_some_and(|parsed| parsed == *v),
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

/// AI 原生系统向量列前缀：`$vector`（默认字段）与 `$vector_<name>`（多向量字段）。
///
/// 见 `docs/design/vector-durability.md`——向量等系统列经由 `Row::system_values`
/// 通道随行耐久落盘，不进入 schema 位置数组（`field_names`/`values`）。
pub const VECTOR_SYSTEM_PREFIX: &str = "$vector";

/// 判断字段名是否为 AI 原生系统向量列（`$vector` / `$vector_<name>`）。
#[inline]
pub fn is_vector_system_column(name: &str) -> bool {
    name == VECTOR_SYSTEM_PREFIX || name.starts_with("$vector_")
}

/// 从 JSON 文档中抽取 AI 原生系统列（`$vector` 等），转换为 `CompactValue`。
///
/// - 向量列（JSON 数组）被转换为 [`CompactValue::Vector`]（f32 LE），与向量索引 /
///   HNSW 的线格式及 `with_vector` 回读契约保持一致；
/// - 其余系统列按通用 JSON → `CompactValue` 规则转换（`from_json_value`）。
///
/// 这样向量在"随行耐久"后仍可被向量索引与精确回读逐位识别，而非退化为
/// `CompactValue::Json` 数组。
pub fn extract_system_columns(values: &HashMap<String, Value>) -> HashMap<String, CompactValue> {
    let mut out = HashMap::new();
    for (k, v) in values {
        if is_vector_system_column(k) {
            out.insert(k.clone(), json_to_vector_or_json(v));
        }
    }
    out
}

/// `$vector` 列 JSON 数组 → `CompactValue::Vector`；含非数值或空则退回通用转换。
fn json_to_vector_or_json(v: &Value) -> CompactValue {
    if let Value::Array(arr) = v {
        let mut vec: Vec<f32> = Vec::with_capacity(arr.len());
        let mut all_num = true;
        for e in arr {
            match e.as_f64() {
                Some(f) => vec.push(f as f32),
                None => {
                    all_num = false;
                    break;
                }
            }
        }
        if all_num {
            return CompactValue::Vector(vec.into_boxed_slice());
        }
    }
    CompactValue::from_json_value(v.clone())
}

/// 行数据 — SmallVec<CompactValue> + Arc<Vec<String>> 双数组结构
/// 同表所有行共享同一个 Arc<Vec<String>>，scan 时 Arc::clone = 原子递增，零堆分配
/// SmallVec 内联 8 个 CompactValue（≈256B），覆盖绝大多数表结构，零 malloc
#[derive(Debug, Clone)]
pub struct Row {
    pub key: i64,
    /// 字段名列表（与 values 一一对应），同表行共享 Arc 指针
    pub field_names: Arc<Vec<String>>,
    /// 值列表（按 field_names 顺序存储），SmallVec 内联避免堆分配
    pub values: SmallVec<[CompactValue; 8]>,
    /// 系统列通道（AI 原生）：承载 `$vector` / `$vector_*` 等**非 schema** 列。
    /// **不进入** `field_names`/`values` 位置数组，故所有既有的按位置读取/过滤/
    /// SELECT 代码零改动；仅在含向量等系统列时非空。向量随行耐久落盘（A 方案）
    /// 即把 `$vector` 经此通道搭乘行已有的 commit/fsync 持久化，详见
    /// `docs/design/vector-durability.md`。
    pub system_values: HashMap<String, CompactValue>,
}


#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;

// ═══ 深面批（plan41 洼地收敛轮 B）：SmallStr 边界 / CompactValue 转换矩阵 /
// eq_json 跨型语义 / from_json_value 分派 ═══
#[cfg(test)]
mod value_deep_tests {
    use super::*;

    #[test]
    fn small_str_boundary_lengths() {
        assert!(SmallStr::new("a").is_some());
        let s22 = "x".repeat(22);
        assert!(SmallStr::new(&s22).is_some(), "恰 22 字节");
        let s23 = "x".repeat(23);
        assert!(SmallStr::new(&s23).is_none(), "23 字节超限");
        assert!(SmallStr::new("").is_some(), "空串合法");
        let e = SmallStr::new("").unwrap();
        assert_eq!(e.as_str(), "");
    }

    #[test]
    fn small_str_utf8_content_intact() {
        let cjk = "数据库测试"; // 15 字节
        let s = SmallStr::new(cjk).unwrap();
        assert_eq!(s.as_str(), cjk);
        assert_eq!(s.as_bytes().len(), 15);
    }

    #[test]
    fn small_str_from_bytes_validates() {
        assert!(SmallStr::from_bytes(b"abc").is_some());
        assert!(SmallStr::from_bytes(&[0xFF, 0xFE]).is_none(), "非法 UTF-8 拒");
        let long = vec![b'a'; 23];
        assert!(SmallStr::from_bytes(&long).is_none());
    }

    #[test]
    fn small_str_equality_and_display() {
        let a = SmallStr::new("hello").unwrap();
        let b = SmallStr::new("hello").unwrap();
        let c = SmallStr::new("world").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.to_string(), "hello");
    }

    #[test]
    fn compact_to_json_number_family() {
        assert_eq!(CompactValue::I64(-5).to_json_value(), serde_json::json!(-5));
        assert_eq!(CompactValue::U64(u64::MAX).to_json_value().as_u64(), Some(u64::MAX));
        assert_eq!(CompactValue::F64(2.5).to_json_value(), serde_json::json!(2.5));
        assert_eq!(CompactValue::Bool(true).to_json_value(), serde_json::json!(true));
        assert_eq!(CompactValue::Null.to_json_value(), serde_json::Value::Null);
    }

    #[test]
    fn compact_to_json_nonfinite_string_canonical() {
        // ±inf/NaN 落 canonical 字符串（serde_json Number 不承载非有限浮点）
        assert_eq!(CompactValue::F64(f64::INFINITY).to_json_value(), serde_json::json!("inf"));
        assert_eq!(CompactValue::F64(f64::NEG_INFINITY).to_json_value(), serde_json::json!("-inf"));
        assert_eq!(CompactValue::F64(f64::NAN).to_json_value(), serde_json::json!("NaN"));
    }

    #[test]
    fn compact_to_json_decimal_scale_preserved() {
        assert_eq!(
            CompactValue::Decimal128(123456, 2).to_json_value(),
            serde_json::json!("1234.56"),
            "canonical 字符串保尾零与 scale"
        );
        assert_eq!(CompactValue::Decimal128(25000, 2).to_json_value(), serde_json::json!("250.00"));
    }

    #[test]
    fn as_f64_string_number_coercion() {
        // DSQP §7.1：字符串数字 → 数值
        let s = CompactValue::SmallStr(SmallStr::new("31").unwrap());
        assert_eq!(s.as_f64(), Some(31.0));
        let s = CompactValue::String("2.5".into());
        assert_eq!(s.as_f64(), Some(2.5));
        let bad = CompactValue::String("not-num".into());
        assert_eq!(bad.as_f64(), None);
    }

    #[test]
    fn as_f64_decimal_scale_aware() {
        // 裸 unscaled 会放大 10^scale——scale 感知除法
        assert_eq!(CompactValue::Decimal128(123456, 2).as_f64(), Some(1234.56));
    }

    #[test]
    fn as_i64_u64_overflow_none() {
        // BUG-2 回归锚：u64 > i64::MAX 不静默 wrap
        assert_eq!(CompactValue::U64(u64::MAX).as_i64(), None);
        assert_eq!(CompactValue::U64(i64::MAX as u64).as_i64(), Some(i64::MAX));
        assert_eq!(CompactValue::I64(-1).as_i64(), Some(-1));
        assert_eq!(CompactValue::F64(1.5).as_i64(), None, "F64 不走 as_i64");
    }

    #[test]
    fn as_accessors_type_strict() {
        assert_eq!(CompactValue::Bool(true).as_bool(), Some(true));
        assert_eq!(CompactValue::I64(1).as_bool(), None);
        let ss = CompactValue::SmallStr(SmallStr::new("hi").unwrap());
        assert_eq!(ss.as_str(), Some("hi"));
        assert_eq!(CompactValue::I64(1).as_str(), None);
        assert!(CompactValue::Null.is_null());
        assert!(!CompactValue::I64(0).is_null());
    }

    #[test]
    fn from_json_value_dispatch() {
        assert!(matches!(CompactValue::from_json_value(serde_json::json!(null)), CompactValue::Null));
        assert!(matches!(CompactValue::from_json_value(serde_json::json!(true)), CompactValue::Bool(true)));
        assert!(matches!(CompactValue::from_json_value(serde_json::json!(42)), CompactValue::I64(42)));
        // 短串 SmallStr / 长串 String
        assert!(matches!(CompactValue::from_json_value(serde_json::json!("short")), CompactValue::SmallStr(_)));
        let long = "y".repeat(30);
        assert!(matches!(CompactValue::from_json_value(serde_json::json!(long)), CompactValue::String(_)));
        // 数组/对象落 Json
        assert!(matches!(CompactValue::from_json_value(serde_json::json!([1,2])), CompactValue::Json(_)));
        assert!(matches!(CompactValue::from_json_value(serde_json::json!({"a":1})), CompactValue::Json(_)));
    }

    #[test]
    fn eq_json_cross_type_semantics() {
        // 同型
        assert!(CompactValue::I64(5).eq_json(&serde_json::json!(5)));
        assert!(!CompactValue::I64(5).eq_json(&serde_json::json!(6)));
        assert!(CompactValue::Null.eq_json(&serde_json::Value::Null));
        // 字符串数字 vs 数值探针（§7.1）
        let s = CompactValue::SmallStr(SmallStr::new("31").unwrap());
        assert!(s.eq_json(&serde_json::json!(31)), "字符串数字列 vs 数值探针相等");
        // 数值列 vs canonical 字符串探针（inf 路径）
        assert!(CompactValue::F64(f64::INFINITY).eq_json(&serde_json::json!("inf")));
        assert!(!CompactValue::F64(1.0).eq_json(&serde_json::json!("2.0")));
        // 类型不匹配
        assert!(!CompactValue::Bool(true).eq_json(&serde_json::json!(1)));
        assert!(!CompactValue::I64(1).eq_json(&serde_json::json!("x")));
    }

    /// F12（wire_compare 2026-10-07）：数值列 vs 字符串数字探针——pgwire 扩展协议
    /// 文本参数代换产物是带引号字面量（'3797' → JSON String "3797"），INT 列
    /// $eq 必须按数值对齐，否则 pgbench/驱动文本参数静默零匹配。
    #[test]
    fn eq_json_numeric_column_vs_string_probe() {
        // 整数列 vs 数字字符串探针（精确 i64 路径）
        assert!(CompactValue::I64(3797).eq_json(&serde_json::json!("3797")));
        assert!(!CompactValue::I64(3797).eq_json(&serde_json::json!("3798")));
        // 带小数形态的字符串（落 f64 路径）
        assert!(CompactValue::I64(7).eq_json(&serde_json::json!("7.0")));
        // u64 大值（i64 域外）
        assert!(CompactValue::U64(u64::MAX).eq_json(&serde_json::json!("18446744073709551615")));
        // 非数字字符串不匹配（不误报）
        assert!(!CompactValue::I64(5).eq_json(&serde_json::json!("five")));
        assert!(!CompactValue::I64(5).eq_json(&serde_json::json!("")));
    }

    #[test]
    fn json_roundtrip_stability() {
        // from_json → to_json 往返：标量族闭合
        for v in [serde_json::json!(1), serde_json::json!(-2.5), serde_json::json!("txt"), serde_json::json!(true), serde_json::json!(null)] {
            let cv = CompactValue::from_json_value(v.clone());
            assert_eq!(cv.to_json_value(), v, "{v} 往返闭合");
        }
    }

    #[test]
    fn encoded_size_hint_positive() {
        let ss = CompactValue::SmallStr(SmallStr::new("abc").unwrap());
        assert!(ss.encoded_size_hint() > 0);
        assert!(CompactValue::I64(1).encoded_size_hint() > 0);
    }
}
