use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// 23 字节内联小字符串（栈上存储，零堆分配）
/// 覆盖大多数 name/email 等短字段（≤22 字节）
#[derive(Clone, Debug)]
#[repr(C)]
pub struct SmallStr {
    len: u8,
    buf: [u8; 22],
}

impl SmallStr {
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

    #[inline]
    pub fn as_str(&self) -> &str {
        unsafe { std::str::from_utf8_unchecked(&self.buf[..self.len as usize]) }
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

/// 紧凑值表示 — 替代 serde_json::Value，消除堆分配开销
/// - SmallStr 内联 ≤22 字节字符串
/// - i64/u64/f64 直接存储，无 Number 包装
/// - Array/Object 保留 serde_json::Value（罕见，不值得优化）
#[derive(Clone, Debug)]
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
    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            CompactValue::I64(v) => Some(*v),
            CompactValue::U64(v) => Some(*v as i64),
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
            (CompactValue::I64(a), Value::Number(n)) => n.as_i64().map_or(false, |b| *a == b),
            (CompactValue::U64(a), Value::Number(n)) => n.as_u64().map_or(false, |b| *a == b),
            (CompactValue::F64(a), Value::Number(n)) => n.as_f64().map_or(false, |b| *a == b),
            (CompactValue::SmallStr(a), Value::String(b)) => a.as_str() == b.as_str(),
            (CompactValue::String(a), Value::String(b)) => a == b,
            (CompactValue::Json(a), b) => a == b,
            _ => false,
        }
    }
}

impl PartialEq for CompactValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CompactValue::Null, CompactValue::Null) => true,
            (CompactValue::Bool(a), CompactValue::Bool(b)) => a == b,
            (CompactValue::I64(a), CompactValue::I64(b)) => a == b,
            (CompactValue::U64(a), CompactValue::U64(b)) => a == b,
            (CompactValue::F64(a), CompactValue::F64(b)) => a == b,
            (CompactValue::SmallStr(a), CompactValue::SmallStr(b)) => a == b,
            (CompactValue::String(a), CompactValue::String(b)) => a == b,
            (CompactValue::SmallStr(a), CompactValue::String(b)) => a.as_str() == b.as_str(),
            (CompactValue::String(a), CompactValue::SmallStr(b)) => a.as_str() == b.as_str(),
            (CompactValue::Json(a), CompactValue::Json(b)) => a == b,
            (CompactValue::I64(a), CompactValue::U64(b)) => *a as u64 == *b,
            (CompactValue::U64(a), CompactValue::I64(b)) => *a == *b as u64,
            (CompactValue::I64(a), CompactValue::F64(b)) => (*a as f64) == *b,
            (CompactValue::U64(a), CompactValue::F64(b)) => (*a as f64) == *b,
            (CompactValue::F64(a), CompactValue::I64(b)) => *a == (*b as f64),
            (CompactValue::F64(a), CompactValue::U64(b)) => *a == (*b as f64),
            _ => false,
        }
    }
}
impl Eq for CompactValue {}

impl From<Value> for CompactValue {
    fn from(v: Value) -> Self {
        CompactValue::from_json_value(v)
    }
}

impl From<CompactValue> for Value {
    fn from(v: CompactValue) -> Self {
        v.to_json_value()
    }
}

impl From<i64> for CompactValue {
    fn from(v: i64) -> Self {
        CompactValue::I64(v)
    }
}

impl From<f64> for CompactValue {
    fn from(v: f64) -> Self {
        CompactValue::F64(v)
    }
}

impl From<String> for CompactValue {
    fn from(s: String) -> Self {
        SmallStr::new(&s)
            .map(CompactValue::SmallStr)
            .unwrap_or(CompactValue::String(s))
    }
}

impl From<&str> for CompactValue {
    fn from(s: &str) -> Self {
        SmallStr::new(s)
            .map(CompactValue::SmallStr)
            .unwrap_or(CompactValue::String(s.to_string()))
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

impl Row {
    #[inline]
    pub fn get(&self, field: &str) -> Option<&CompactValue> {
        self.field_names
            .iter()
            .position(|f| f == field)
            .map(|i| &self.values[i])
    }

    #[inline]
    pub fn get_mut(&mut self, field: &str) -> Option<&mut CompactValue> {
        self.field_names
            .iter()
            .position(|f| f == field)
            .map(move |i| &mut self.values[i])
    }

    pub fn set(&mut self, field: &str, value: CompactValue) {
        if let Some(i) = self.field_names.iter().position(|f| f == field) {
            self.values[i] = value;
        } else {
            Arc::make_mut(&mut self.field_names).push(field.to_string());
            self.values.push(value);
        }
    }

    /// 转换为 HashMap<String, Value>（输出边界）
    pub fn into_hashmap(self) -> HashMap<String, Value> {
        match Arc::try_unwrap(self.field_names) {
            Ok(names) => names
                .into_iter()
                .zip(self.values.into_iter().map(|v| v.to_json_value()))
                .collect(),
            Err(arc) => arc
                .iter()
                .cloned()
                .zip(self.values.into_iter().map(|v| v.to_json_value()))
                .collect(),
        }
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&str, &CompactValue)> {
        self.field_names
            .iter()
            .map(|f| f.as_str())
            .zip(self.values.iter())
    }

    pub fn into_iter(self) -> impl Iterator<Item = (String, CompactValue)> {
        match Arc::try_unwrap(self.field_names) {
            Ok(names) => names
                .into_iter()
                .zip(self.values)
                .collect::<Vec<_>>()
                .into_iter(),
            Err(arc) => arc
                .iter()
                .cloned()
                .zip(self.values)
                .collect::<Vec<_>>()
                .into_iter(),
        }
    }

    pub fn from_hashmap(key: i64, map: HashMap<String, Value>, field_names: &[String]) -> Self {
        let values = field_names
            .iter()
            .map(|f| {
                map.get(f.as_str())
                    .cloned()
                    .map(CompactValue::from_json_value)
                    .unwrap_or(CompactValue::Null)
            })
            .collect();
        Row {
            key,
            field_names: Arc::new(field_names.to_vec()),
            values,
        }
    }

    #[inline]
    pub fn with_shared_fields(
        key: i64,
        field_names: Arc<Vec<String>>,
        values: SmallVec<[CompactValue; 8]>,
    ) -> Self {
        Row {
            key,
            field_names,
            values,
        }
    }
}
