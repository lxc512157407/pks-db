use serde_json::Value;
use smallvec::SmallVec;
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
        buf[..bytes.len()].copy_from_slice(bytes);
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
        buf[..bytes.len()].copy_from_slice(bytes);
        Some(SmallStr {
            len: bytes.len() as u8,
            buf,
        })
    }

    /// 返回内部字节切片（不校验 UTF-8，用于二进制序列化）
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        // #34 FIX: 添加 debug_assert 防御 #[repr(C)] 布局绕过构造器的场景
        // release 模式下 from_utf8_unchecked 仍保持零开销
        debug_assert!(
            std::str::from_utf8(self.as_bytes()).is_ok(),
            "SmallStr invariant violated: buf is not valid UTF-8"
        );
        // 安全：new() / from_bytes() 已保证 buf[..len] 是合法 UTF-8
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
            CompactValue::F64(v) => serde_json::Number::from_f64(*v)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            CompactValue::SmallStr(s) => Value::String(s.as_str().to_string()),
            CompactValue::String(s) => Value::String(s.clone()),
            CompactValue::Json(v) => v.clone(),
        }
    }

    /// 提取 f64 值（聚合/排序/过滤专用，零分配）
    ///
    /// #37 FIX: 大整数转 f64 会有精度损失，但这是聚合/排序场景的已知折衷。
    /// 使用 try_from 语义保留，调用方应知晓 I64/U64 → F64 可能丢精度。
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            CompactValue::I64(v) => Some(*v as f64),
            CompactValue::U64(v) => Some(*v as f64),
            CompactValue::F64(v) => Some(*v),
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
    ///
    /// #37 FIX: U64 → I64 当 v > i64::MAX 时静默截断为负数
    /// 使用 try_from 安全转换，溢出时返回 None
    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            CompactValue::I64(v) => Some(*v),
            CompactValue::U64(v) => i64::try_from(*v).ok(),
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
            (CompactValue::SmallStr(a), Value::String(b)) => a.as_str() == b.as_str(),
            (CompactValue::String(a), Value::String(b)) => a == b,
            (CompactValue::Json(a), b) => a == b,
            _ => false,
        }
    }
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
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
