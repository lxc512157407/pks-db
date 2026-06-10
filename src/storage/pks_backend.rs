/// PKS-DB 存储后端（内部使用 emdb 引擎） v3 - 基于 emdb v1.0 单后端架构
///
/// 决策记录: 删除 redb 后端，emdb 开启 enable_range_scans(true) 吸收 redb 有序查询能力
/// - emdb SkipMap (crossbeam_skiplist) = 无锁并发有序索引，等价于 redb B-tree 的能力
/// - Bitcask 极速读写 + SkipMap 有序迭代 = 一个后端覆盖全部场景
/// - 零维护成本: 单后端、单依赖、单代码路径
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use emdb::{Emdb, EmdbBuilder, Namespace};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::path::Path;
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
/// - SmallStr 内联 ≤22 字节字符串（覆盖 name/email 等常见字段）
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
    /// 嵌套类型保留 serde_json::Value（Array/Object 使用频率低）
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
            // 跨数值类型比较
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

/// JSON 反序列化兼容层 — 支持新旧两种 Row 格式
/// 旧格式: {"key":1,"values":{"field":value,...}}
/// 新格式: {"key":1,"field_names":["field",...],"values":[value,...]}
pub fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
    // 先尝试新格式
    #[derive(serde::Deserialize)]
    struct JsonRow {
        key: i64,
        #[serde(default)]
        field_names: Option<Vec<String>>,
        values: serde_json::Value,
    }
    let jr: JsonRow = serde_json::from_slice(bytes).ok()?;

    match (jr.field_names, jr.values) {
        (Some(field_names), Value::Array(arr)) => {
            // 新格式: {key, field_names, values: [...]}
            let values = arr.into_iter().map(CompactValue::from_json_value).collect();
            Some(Row {
                key: jr.key,
                field_names: Arc::new(field_names),
                values,
            })
        }
        (None, Value::Object(map)) => {
            // 旧格式: {key, values: {field: value, ...}}
            let field_names: Vec<String> = map.keys().cloned().collect();
            let values = field_names
                .iter()
                .map(|k| {
                    map.get(k)
                        .cloned()
                        .map(CompactValue::from_json_value)
                        .unwrap_or(CompactValue::Null)
                })
                .collect();
            Some(Row {
                key: jr.key,
                field_names: Arc::new(field_names),
                values,
            })
        }
        _ => None,
    }
}

/// 将 Row 序列化为 JSON 字节（新格式）
pub fn row_to_json_bytes(row: &Row) -> Vec<u8> {
    let values: Vec<Value> = row.values.iter().map(|cv| cv.to_json_value()).collect();
    let obj = serde_json::json!({
        "key": row.key,
        "field_names": &*row.field_names,
        "values": values,
    });
    serde_json::to_vec(&obj).unwrap_or_default()
}

/// 事务状态
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionStatus {
    Active,
    Committed,
    RolledBack,
}

/// 事务上下文
#[derive(Debug, Clone)]
pub struct Transaction {
    pub txn_id: String,
    pub status: TransactionStatus,
    pub snapshot: HashMap<String, Vec<u8>>,
}

/// 存储后端 trait — 单后端 emdb 实现
///
/// 设计原则：二进制优先
/// - 所有 JSON 操作默认调用二进制版本（通过自动转换）
/// - 后端只需实现二进制接口，JSON 接口自动工作
/// - 后端可选择性覆盖 JSON 接口以优化特定场景
pub trait StorageBackend: Send + Sync {
    fn open(&self, path: &Path) -> PksResult<()>;
    fn create_table(&self, entity: &EntityDef) -> PksResult<()>;

    /// 全二进制写入（核心接口）
    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()>;

    /// 批量全二进制写入（核心接口）
    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        for (key, values) in rows {
            self.insert_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// JSON 兼容写入 — 默认转换为二进制写入
    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| values.keys().cloned().collect());
        let compact_values = values_to_compact(&values, &field_names);
        self.insert_binary(table, key, &compact_values)
    }

    /// 批量 JSON 写入 — 默认转换为批量二进制写入
    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| rows[0].1.keys().cloned().collect());

        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();

        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();

        self.insert_many_binary(table, &ptr_rows)
    }

    /// 全二进制读取（核心接口，零反序列化）
    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>>;

    /// JSON 兼容读取 — 默认转换为二进制读取 + 反序列化
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let raw = self.get_raw(table, key)?;
        if let Some(data) = raw {
            let row = deserialize_row_from_bytes(key, &data);
            Ok(Some(Arc::new(row)))
        } else {
            Ok(None)
        }
    }

    /// 全二进制更新（核心接口）
    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()>;

    /// JSON 兼容更新 — 默认转换为二进制更新
    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| values.keys().cloned().collect());
        let compact_values = values_to_compact(&values, &field_names);
        self.update_binary(table, key, &compact_values)
    }

    /// 原子更新（事务中使用）
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()>;

    /// 全二进制删除（核心接口）
    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()>;

    /// JSON 兼容删除 — 默认调用二进制删除
    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_binary(table, key)
    }

    /// 原始字节扫描（核心接口）
    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>>;

    /// JSON 兼容扫描 — 默认转换为二进制扫描 + 反序列化
    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let raw_rows = self.scan_raw(table)?;
        Ok(raw_rows
            .into_iter()
            .map(|(key, data)| deserialize_row_from_bytes(key, &data))
            .collect())
    }

    /// 投影扫描 — 只反序列化需要的字段，跳过其余字段
    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        if fields.is_empty() {
            return Ok(rows);
        }
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut new_field_names = Vec::new();
                let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
                for (fname, fval) in row.into_iter() {
                    if fields.iter().any(|f| f == &fname) {
                        new_field_names.push(fname);
                        new_values.push(fval);
                    }
                }
                Row {
                    key,
                    field_names: Arc::new(new_field_names),
                    values: new_values,
                }
            })
            .collect())
    }

    /// 带过滤下推的扫描 — 利用 Field Index / Zone Map 优化
    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        Ok(filter_rows(rows, filters))
    }

    /// 有序范围扫描 — 利用 emdb SkipMap 二级索引 (enable_range_scans)
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>>;

    /// 排序索引二分范围查找（返回 record_ptr 列表）
    fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new() // 默认不实现
    }
    fn count(&self, table: &str) -> PksResult<u64>;
    fn flush(&self) -> PksResult<()>;
    /// 事务操作
    fn begin(&self, txn_id: &str) -> PksResult<Transaction>;
    fn commit(&self, txn_id: &str) -> PksResult<()>;
    fn rollback(&self, txn_id: &str) -> PksResult<()>;
}

/// 将 HashMap<String, Value> 转换为 CompactValue 数组
fn values_to_compact(values: &HashMap<String, Value>, field_names: &[String]) -> Vec<CompactValue> {
    field_names
        .iter()
        .map(|name| {
            values
                .get(name)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null)
        })
        .collect()
}

/// 从二进制字节反序列化为 Row
fn deserialize_row_from_bytes(key: i64, data: &[u8]) -> Row {
    let field_names = vec![]; // 实际实现需要存储字段名或从 schema 获取
    let values: SmallVec<[CompactValue; 8]> =
        match crate::storage::binary_codec::decode_value_from_bytes(data) {
            Some((val, _)) => {
                if let CompactValue::Json(Value::Array(arr)) = val {
                    arr.into_iter()
                        .map(|v| CompactValue::from_json_value(v))
                        .collect()
                } else {
                    SmallVec::new()
                }
            }
            None => SmallVec::new(),
        };
    Row {
        key,
        field_names: Arc::new(field_names),
        values,
    }
}

use std::sync::RwLock;

use crate::storage::sm4_encrypt::Sm4Cipher;

/// PKS-DB 存储后端（内部使用 emdb 引擎） — Bitcask + SkipMap 有序索引，单后端全场景覆盖
pub struct PksBackend {
    db: Option<Emdb>,
    /// 事务状态存储
    transactions: RwLock<HashMap<String, Transaction>>,
    /// SM4-GCM 信创加密器（环境变量 PKSDB_SM4_KEY 启用）
    cipher: Option<Sm4Cipher>,
}

impl PksBackend {
    pub fn new() -> Self {
        Self {
            db: None,
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        }
    }

    /// 打开内存数据库（enable_range_scans 开启 SkipMap 有序索引）
    pub fn open_memory() -> Self {
        let db = EmdbBuilder::new()
            .enable_range_scans(true)
            .build()
            .expect("emdb 内存数据库创建失败");
        Self {
            db: Some(db),
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        }
    }

    /// 打开持久化数据库（enable_range_scans + group commit）
    pub fn open_path(path: &Path) -> PksResult<Self> {
        let db = EmdbBuilder::new()
            .path(path)
            .enable_range_scans(true)
            .build()?;
        Ok(Self {
            db: Some(db),
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        })
    }

    /// 从二进制字节反序列化为 Row
    fn deserialize_row_binary(&self, key: i64, data: &[u8]) -> PksResult<Row> {
        let field_names = vec![]; // 通过 key 获取表名需要额外的索引，这里简化处理
        
        let mut values: SmallVec<[CompactValue; 8]> = SmallVec::new();
        let mut pos = 0;
        
        while pos < data.len() {
            match crate::storage::binary_codec::decode_value_from_bytes(&data[pos..]) {
                Some((val, sz)) => {
                    values.push(val);
                    pos += sz;
                }
                None => break,
            }
        }
        
        Ok(Row {
            key,
            field_names: Arc::new(field_names),
            values,
        })
    }

    fn db(&self) -> PksResult<&Emdb> {
        self.db
            .as_ref()
            .ok_or_else(|| PksError::DatabaseError("数据库未打开".into()))
    }

    /// 获取表的 Namespace（emdb v1.0 Focus - Arc 共享，Clone 廉价）
    fn ns(&self, table: &str) -> PksResult<Namespace> {
        Ok(self.db()?.namespace(table)?)
    }

    /// 透明加密（有 cipher 时加密，无 cipher 时透传）
    fn maybe_encrypt(&self, data: Vec<u8>) -> Vec<u8> {
        match &self.cipher {
            Some(c) => c.encrypt(&data),
            None => data,
        }
    }

    /// 透明解密（有 cipher 时解密，无 cipher 时透传）
    fn maybe_decrypt(&self, data: Vec<u8>) -> Vec<u8> {
        match &self.cipher {
            Some(c) => c.decrypt(&data).unwrap_or(data),
            None => data,
        }
    }

    /// 将当前行数据保存到活跃事务的快照中（用于回滚）
    fn save_to_snapshot(&self, table: &str, key: i64, ns: &Namespace) -> PksResult<()> {
        let snapshot_key = format!("{}:{}", table, key);

        // 先检查是否有活跃事务且快照中不存在该 key
        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            })
        };

        if !has_active {
            return Ok(());
        }

        // 获取当前值
        let old_bytes = match ns.get(key.to_le_bytes())? {
            Some(bytes) => bytes,
            None => return Ok(()),
        };

        // 用写锁保存到快照
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key.clone(), old_bytes.clone());
            }
        }
        Ok(())
    }
}

impl StorageBackend for PksBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("使用 PksBackend::open_path() 或 open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        Ok(())
    }

    // insert 和 insert_many 使用 trait 默认实现（自动调用二进制版本）

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 真正的二进制写入：直接编码 CompactValue，跳过 JSON 转换
        let mut buf = Vec::with_capacity(values.len() * 16);
        for val in values {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = crate::storage::value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let decrypted = self.maybe_decrypt(bytes);
                let decompressed = crate::storage::value_compress::decompress(&decrypted);
                Ok(Some(Arc::new(decompressed)))
            }
            None => Ok(None),
        }
    }

    /// 优化的 get 实现：直接反序列化，不走默认的 get_raw 路径
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let decrypted = self.maybe_decrypt(bytes);
                let decompressed = crate::storage::value_compress::decompress(&decrypted);
                let row = self.deserialize_row_binary(key, &decompressed)?;
                Ok(Some(Arc::new(row)))
            }
            None => Ok(None),
        }
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        // 直接写入更新后的二进制数据
        let mut buf = Vec::with_capacity(updates.len() * 16);
        for val in updates {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = crate::storage::value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// 优化的 update 实现：直接更新，不走默认的 update_binary 路径（需要合并操作）
    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let shared_fn = Arc::new(field_names);

        // 获取现有行或创建新行
        let mut row = if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            self.deserialize_row_binary(key, &decompressed)?
        } else {
            Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            }
        };

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        // 更新字段
        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        // 二进制编码写入
        let mut buf = Vec::with_capacity(row.values.len() * 16);
        for val in row.values.iter() {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = crate::storage::value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        let ns = self.ns(table)?;
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let shared_fn = Arc::new(field_names);
        
        // 使用二进制反序列化
        let mut row = if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            self.deserialize_row_binary(key, &decompressed).unwrap_or_else(|_| Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            }
        };

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    apply_update_operation_to_value(existing_val, &op)?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        // 使用二进制编码写入
        let mut buf = Vec::with_capacity(row.values.len() * 16);
        for val in row.values.iter() {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }
        
        let compressed = crate::storage::value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        ns.remove(key.to_le_bytes())?;
        Ok(())
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.iter()? {
            let key = i64::from_le_bytes(key_bytes.try_into().unwrap_or_default());
            let decrypted = self.maybe_decrypt(value_bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            rows.push((key, decompressed));
        }
        rows.sort_by_key(|(k, _)| *k);
        Ok(rows)
    }

    /// 优化的 scan 实现：直接反序列化，不走默认的 scan_raw 路径
    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.iter()? {
            let key = i64::from_le_bytes(key_bytes.try_into().unwrap_or_default());
            let decrypted = self.maybe_decrypt(value_bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            if let Ok(row) = self.deserialize_row_binary(key, &decompressed) {
                rows.push(row);
            }
        }
        rows.sort_by_key(|r| r.key);
        Ok(rows)
    }

    /// 有序范围扫描 — 利用 emdb SkipMap 二级索引，天然有序，无需额外排序
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let range = start.to_le_bytes().to_vec()..end.to_le_bytes().to_vec();
        let mut rows = Vec::new();
        for (_key_bytes, value_bytes) in ns.range_iter(range)? {
            let decrypted = self.maybe_decrypt(value_bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            if let Some(row) = deserialize_row_json(&decompressed) {
                rows.push(row);
            }
        }
        // SkipMap 已按 key 有序返回，无需额外排序
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        let ns = self.ns(table)?;
        Ok(ns.iter()?.count() as u64)
    }

    fn flush(&self) -> PksResult<()> {
        self.db()?.flush()?;
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "事务 {} 已存在",
                txn_id
            )));
        }

        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: TransactionStatus::Active,
            snapshot: HashMap::new(),
        };

        txns.insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        self.db()?.flush()?;
        txn.status = TransactionStatus::Committed;
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        // 恢复快照数据
        for (key, bytes) in &txn.snapshot {
            let (table, key_val) = parse_snapshot_key(key);
            let ns = self.ns(table)?;
            ns.insert(key_val.to_le_bytes(), bytes.clone())?;
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}

/// 应用更新操作（公共函数，供 bitcask_backend 复用）
pub fn apply_update_operation_to_value(
    value: &mut CompactValue,
    op: &crate::protocol::UpdateOperation,
) -> PksResult<()> {
    use crate::protocol::UpdateOperation;

    let result = match op {
        UpdateOperation::Set(v) => Some(CompactValue::from_json_value(v.clone())),
        UpdateOperation::Unset => Some(CompactValue::Null),
        UpdateOperation::Add(v) => value.as_f64().map(|f| CompactValue::F64(f + v)),
        UpdateOperation::Sub(v) => value.as_f64().and_then(|f| {
            let new_val = f - v;
            if new_val < 0.0 {
                None
            } else {
                Some(CompactValue::F64(new_val))
            }
        }),
        UpdateOperation::Mul(v) => value.as_f64().map(|f| CompactValue::F64(f * v)),
        UpdateOperation::Div(v) => {
            if *v == 0.0 {
                return Err(PksError::ValidationError("除数不能为零".into()));
            }
            value.as_f64().map(|f| CompactValue::F64(f / v))
        }
        UpdateOperation::Inc => value.as_f64().map(|f| CompactValue::F64(f + 1.0)),
        UpdateOperation::Dec => value.as_f64().and_then(|f| {
            let new_val = f - 1.0;
            if new_val < 0.0 {
                None
            } else {
                Some(CompactValue::F64(new_val))
            }
        }),
    };

    if let Some(new_value) = result {
        *value = new_value;
        Ok(())
    } else {
        Err(PksError::ValidationError("不支持的原子操作类型".into()))
    }
}

/// 解析快照键
fn parse_snapshot_key(key: &str) -> (&str, i64) {
    let parts: Vec<&str> = key.split(':').collect();
    if parts.len() >= 2 {
        if let Ok(k) = parts[1].parse::<i64>() {
            return (parts[0], k);
        }
    }
    ("", 0)
}

/// 在内存中过滤行数据
pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
    if filters.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|row| {
            filters.iter().all(|(key, val)| match row.get(key) {
                Some(row_val) => match parse_filter(key, val) {
                    FilterOp::Eq(ref v) => row_val.eq_json(v),
                    FilterOp::Ne(ref v) => !row_val.eq_json(v),
                    FilterOp::Gt(n) => row_val.as_f64().map_or(false, |f| f > n),
                    FilterOp::Gte(n) => row_val.as_f64().map_or(false, |f| f >= n),
                    FilterOp::Lt(n) => row_val.as_f64().map_or(false, |f| f < n),
                    FilterOp::Lte(n) => row_val.as_f64().map_or(false, |f| f <= n),
                    FilterOp::In(ref arr) => arr.iter().any(|v| row_val.eq_json(v)),
                    FilterOp::Nin(ref arr) => !arr.iter().any(|v| row_val.eq_json(v)),
                    FilterOp::Like(ref pattern) => row_val
                        .as_str()
                        .map_or(false, |s| wildcard_match(s, pattern)),
                    FilterOp::NotLike(ref pattern) => row_val
                        .as_str()
                        .map_or(true, |s| !wildcard_match(s, pattern)),
                    FilterOp::IsNull(is_null) => {
                        if is_null {
                            row_val.is_null()
                        } else {
                            !row_val.is_null()
                        }
                    }
                    FilterOp::Exists(exists) => {
                        if exists {
                            true
                        } else {
                            row_val.is_null()
                        }
                    }
                    FilterOp::Regex(ref pattern) => row_val.as_str().map_or(false, |s| {
                        regex::Regex::new(pattern).map_or(false, |re| re.is_match(s))
                    }),
                    FilterOp::Between(lo, hi) => {
                        row_val.as_f64().map_or(false, |v| v >= lo && v <= hi)
                    }
                    FilterOp::Not(conditions) => !conditions
                        .iter()
                        .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op))),
                    FilterOp::Or(condition_groups) => condition_groups.iter().any(|conditions| {
                        conditions
                            .iter()
                            .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op)))
                    }),
                    FilterOp::And(condition_groups) => condition_groups.iter().all(|conditions| {
                        conditions
                            .iter()
                            .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op)))
                    }),
                },
                None => {
                    // 字段不存在时，仅 IsNull(true) 返回 true
                    matches!(parse_filter(key, val), FilterOp::IsNull(true))
                }
            })
        })
        .collect()
}

/// Evaluate a single filter op against a CompactValue. Used by Or/And/Not compound operators.
pub fn eval_filter_op(v: &CompactValue, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(ref ev) => v.eq_json(ev),
        FilterOp::Ne(ref ev) => !v.eq_json(ev),
        FilterOp::Gt(n) => v.as_f64().map_or(false, |f| f > *n),
        FilterOp::Gte(n) => v.as_f64().map_or(false, |f| f >= *n),
        FilterOp::Lt(n) => v.as_f64().map_or(false, |f| f < *n),
        FilterOp::Lte(n) => v.as_f64().map_or(false, |f| f <= *n),
        FilterOp::In(ref arr) => arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Nin(ref arr) => !arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Like(ref pattern) => v.as_str().map_or(false, |s| wildcard_match(s, pattern)),
        FilterOp::NotLike(ref pattern) => v.as_str().map_or(true, |s| !wildcard_match(s, pattern)),
        FilterOp::IsNull(is_null) => {
            if *is_null {
                v.is_null()
            } else {
                !v.is_null()
            }
        }
        FilterOp::Exists(exists) => {
            if *exists {
                true
            } else {
                v.is_null()
            }
        }
        FilterOp::Regex(ref pattern) => v.as_str().map_or(false, |s| {
            regex::Regex::new(pattern).map_or(false, |re| re.is_match(s))
        }),
        FilterOp::Between(lo, hi) => v.as_f64().map_or(false, |n| n >= *lo && n <= *hi),
        // Compound operators should not appear nested inside Or/And/Not
        FilterOp::Not(_) | FilterOp::Or(_) | FilterOp::And(_) => false,
    }
}

fn wildcard_match(s: &str, pattern: &str) -> bool {
    if !pattern.contains('%') && !pattern.contains('_') {
        return s == pattern;
    }
    let mut si = 0;
    let mut pi = 0;
    let s_bytes = s.as_bytes();
    let p_bytes = pattern.as_bytes();
    while si < s_bytes.len() && pi < p_bytes.len() {
        match p_bytes[pi] {
            b'%' => {
                pi += 1;
                if pi == p_bytes.len() {
                    return true;
                }
                while si < s_bytes.len() {
                    if wildcard_match(&s[si..], &pattern[pi..]) {
                        return true;
                    }
                    si += 1;
                }
                return false;
            }
            b'_' => {
                si += 1;
                pi += 1;
            }
            pc => {
                if s_bytes[si] != pc {
                    return false;
                }
                si += 1;
                pi += 1;
            }
        }
    }
    while pi < p_bytes.len() && p_bytes[pi] == b'%' {
        pi += 1;
    }
    si == s_bytes.len() && pi == p_bytes.len()
}

/// 投影字段
pub fn project_fields(
    rows: Vec<Row>,
    fields: &HashMap<String, Vec<String>>,
    table: &str,
) -> Vec<Row> {
    // 获取指定表的字段列表
    let field_list = match fields.get(table) {
        Some(f) if !f.is_empty() => f,
        _ => return rows, // 无指定字段则返回全部
    };
    rows.into_iter()
        .map(|row| {
            let key = row.key;
            let mut new_field_names = Vec::new();
            let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
            for (fname, fval) in row.into_iter() {
                if field_list.iter().any(|f| f == &fname) {
                    new_field_names.push(fname);
                    new_values.push(fval);
                }
            }
            Row {
                key,
                field_names: Arc::new(new_field_names),
                values: new_values,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ====================================================================
    // SmallStr 测试
    // ====================================================================

    #[test]
    fn test_small_str_create_and_as_str() {
        let s = SmallStr::new("hello").unwrap();
        assert_eq!(s.as_str(), "hello");
    }

    #[test]
    fn test_small_str_max_length() {
        let input = "abcdefghijklmnopqrstuv"; // 22 bytes
        let s = SmallStr::new(input).unwrap();
        assert_eq!(s.as_str(), input);
    }

    #[test]
    fn test_small_str_too_long_returns_none() {
        let input = "abcdefghijklmnopqrstuvwxyz"; // 26 bytes > 22
        assert!(SmallStr::new(input).is_none());
    }

    #[test]
    fn test_small_str_empty() {
        let s = SmallStr::new("").unwrap();
        assert_eq!(s.as_str(), "");
    }

    #[test]
    fn test_small_str_display() {
        let s = SmallStr::new("world").unwrap();
        assert_eq!(format!("{}", s), "world");
    }

    #[test]
    fn test_small_str_eq() {
        let a = SmallStr::new("abc").unwrap();
        let b = SmallStr::new("abc").unwrap();
        let c = SmallStr::new("xyz").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    // ====================================================================
    // CompactValue 测试
    // ====================================================================

    #[test]
    fn test_compact_value_null() {
        let v = CompactValue::Null;
        assert!(v.is_null());
        assert_eq!(v.to_json_value(), Value::Null);
    }

    #[test]
    fn test_compact_value_bool() {
        let v = CompactValue::Bool(true);
        assert_eq!(v.as_bool(), Some(true));
        assert_eq!(v.to_json_value(), json!(true));

        let v2 = CompactValue::Bool(false);
        assert_eq!(v2.as_bool(), Some(false));
    }

    #[test]
    fn test_compact_value_numeric_extraction() {
        let i = CompactValue::I64(42);
        assert_eq!(i.as_i64(), Some(42));
        assert_eq!(i.as_f64(), Some(42.0));

        let u = CompactValue::U64(100);
        assert_eq!(u.as_i64(), Some(100));
        assert_eq!(u.as_f64(), Some(100.0));

        let f = CompactValue::F64(3.14);
        assert_eq!(f.as_f64(), Some(3.14));
        assert_eq!(f.as_i64(), None);
    }

    #[test]
    fn test_compact_value_str_extraction() {
        let small = CompactValue::SmallStr(SmallStr::new("hi").unwrap());
        assert_eq!(small.as_str(), Some("hi"));

        let big = CompactValue::String("long string".to_string());
        assert_eq!(big.as_str(), Some("long string"));

        let null = CompactValue::Null;
        assert_eq!(null.as_str(), None);
    }

    #[test]
    fn test_compact_value_from_json_value() {
        // Null
        assert!(CompactValue::from_json_value(json!(null)).is_null());
        // Bool
        assert_eq!(
            CompactValue::from_json_value(json!(true)),
            CompactValue::Bool(true)
        );
        // Number → I64
        match CompactValue::from_json_value(json!(42)) {
            CompactValue::I64(v) => assert_eq!(v, 42),
            other => panic!("expected I64, got {:?}", other),
        }
        // Float → F64
        match CompactValue::from_json_value(json!(3.14)) {
            CompactValue::F64(v) => assert!((v - 3.14).abs() < f64::EPSILON),
            other => panic!("expected F64, got {:?}", other),
        }
        // Short string → SmallStr
        match CompactValue::from_json_value(json!("hello")) {
            CompactValue::SmallStr(s) => assert_eq!(s.as_str(), "hello"),
            other => panic!("expected SmallStr, got {:?}", other),
        }
        // Long string → String
        let long = "a".repeat(30);
        match CompactValue::from_json_value(json!(long.clone())) {
            CompactValue::String(s) => assert_eq!(s, long),
            other => panic!("expected String, got {:?}", other),
        }
        // Array → Json
        match CompactValue::from_json_value(json!([1, 2, 3])) {
            CompactValue::Json(v) => assert_eq!(v, json!([1, 2, 3])),
            other => panic!("expected Json, got {:?}", other),
        }
        // Object → Json
        match CompactValue::from_json_value(json!({"a": 1})) {
            CompactValue::Json(v) => assert_eq!(v, json!({"a": 1})),
            other => panic!("expected Json, got {:?}", other),
        }
    }

    #[test]
    fn test_compact_value_to_json_roundtrip() {
        let values = vec![
            json!(null),
            json!(true),
            json!(42),
            json!(3.14),
            json!("hello"),
            json!([1, 2]),
            json!({"key": "val"}),
        ];
        for v in values {
            let cv = CompactValue::from_json_value(v.clone());
            let back = cv.to_json_value();
            // F64 roundtrip may differ slightly, compare loosely
            if let (Value::Number(a), Value::Number(b)) = (&v, &back) {
                let a_f = a.as_f64().unwrap_or(0.0);
                let b_f = b.as_f64().unwrap_or(0.0);
                assert!(
                    (a_f - b_f).abs() < f64::EPSILON,
                    "f64 mismatch: {} vs {}",
                    a_f,
                    b_f
                );
            } else {
                assert_eq!(v, back, "roundtrip mismatch for {:?}", cv);
            }
        }
    }

    #[test]
    fn test_compact_value_eq_json() {
        let cv = CompactValue::I64(10);
        assert!(cv.eq_json(&json!(10)));
        assert!(!cv.eq_json(&json!(20)));

        let cs = CompactValue::SmallStr(SmallStr::new("abc").unwrap());
        assert!(cs.eq_json(&json!("abc")));
        assert!(!cs.eq_json(&json!("xyz")));

        let cn = CompactValue::Null;
        assert!(cn.eq_json(&json!(null)));
        assert!(!cn.eq_json(&json!(0)));
    }

    #[test]
    fn test_compact_value_partial_eq_cross_type() {
        // SmallStr == String
        assert_eq!(
            CompactValue::SmallStr(SmallStr::new("abc").unwrap()),
            CompactValue::String("abc".to_string())
        );
        // I64 == U64
        assert_eq!(CompactValue::I64(10), CompactValue::U64(10));
        // I64 == F64
        assert_eq!(CompactValue::I64(5), CompactValue::F64(5.0));
    }

    #[test]
    fn test_compact_value_from_impls() {
        let v: CompactValue = 42i64.into();
        assert_eq!(v, CompactValue::I64(42));

        let v: CompactValue = 3.14f64.into();
        assert_eq!(v, CompactValue::F64(3.14));

        let v: CompactValue = "short".into();
        assert!(matches!(v, CompactValue::SmallStr(_)));

        let v: CompactValue = "a".repeat(30).into();
        assert!(matches!(v, CompactValue::String(_)));

        let v: CompactValue = Value::Null.into();
        assert!(v.is_null());
    }

    // ====================================================================
    // Row 测试
    // ====================================================================

    fn make_test_row() -> Row {
        let field_names = Arc::new(vec!["name".to_string(), "age".to_string()]);
        Row {
            key: 1,
            field_names,
            values: vec![
                CompactValue::SmallStr(SmallStr::new("Alice").unwrap()),
                CompactValue::I64(30),
            ]
            .into(),
        }
    }

    #[test]
    fn test_row_get() {
        let row = make_test_row();
        assert_eq!(
            row.get("name"),
            Some(&CompactValue::SmallStr(SmallStr::new("Alice").unwrap()))
        );
        assert_eq!(row.get("age"), Some(&CompactValue::I64(30)));
        assert!(row.get("missing").is_none());
    }

    #[test]
    fn test_row_get_mut_and_set() {
        let mut row = make_test_row();
        // get_mut existing field
        if let Some(age) = row.get_mut("age") {
            *age = CompactValue::I64(31);
        }
        assert_eq!(row.get("age"), Some(&CompactValue::I64(31)));

        // set new field (triggers Arc::make_mut)
        row.set(
            "email",
            CompactValue::SmallStr(SmallStr::new("a@b.com").unwrap()),
        );
        assert_eq!(
            row.get("email"),
            Some(&CompactValue::SmallStr(SmallStr::new("a@b.com").unwrap()))
        );
        assert_eq!(row.field_names.len(), 3);
    }

    #[test]
    fn test_row_into_hashmap() {
        let row = make_test_row();
        let map = row.into_hashmap();
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("name").unwrap(), &json!("Alice"));
        assert_eq!(map.get("age").unwrap(), &json!(30));
    }

    #[test]
    fn test_row_iter() {
        let row = make_test_row();
        let collected: Vec<(&str, &CompactValue)> = row.iter().collect();
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].0, "name");
        assert_eq!(collected[1].0, "age");
    }

    #[test]
    fn test_row_from_hashmap() {
        let mut map = HashMap::new();
        map.insert("name".to_string(), json!("Bob"));
        map.insert("age".to_string(), json!(25));
        let field_names = vec!["name".to_string(), "age".to_string()];
        let row = Row::from_hashmap(99, map, &field_names);
        assert_eq!(row.key, 99);
        assert_eq!(
            row.get("name"),
            Some(&CompactValue::SmallStr(SmallStr::new("Bob").unwrap()))
        );
        assert_eq!(row.get("age"), Some(&CompactValue::I64(25)));
    }

    #[test]
    fn test_row_from_hashmap_missing_field_gets_null() {
        let map = HashMap::new(); // empty map
        let field_names = vec!["name".to_string()];
        let row = Row::from_hashmap(1, map, &field_names);
        assert!(row.get("name").unwrap().is_null());
    }

    // ====================================================================
    // deserialize_row_json 测试
    // ====================================================================

    #[test]
    fn test_deserialize_row_json_new_format() {
        let json = r#"{"key":1,"field_names":["name","age"],"values":["Alice",30]}"#;
        let row = deserialize_row_json(json.as_bytes()).unwrap();
        assert_eq!(row.key, 1);
        assert_eq!(
            row.get("name"),
            Some(&CompactValue::SmallStr(SmallStr::new("Alice").unwrap()))
        );
        assert_eq!(row.get("age"), Some(&CompactValue::I64(30)));
    }

    #[test]
    fn test_deserialize_row_json_old_format() {
        let json = r#"{"key":2,"values":{"name":"Bob","age":25}}"#;
        let row = deserialize_row_json(json.as_bytes()).unwrap();
        assert_eq!(row.key, 2);
        assert_eq!(
            row.get("name"),
            Some(&CompactValue::SmallStr(SmallStr::new("Bob").unwrap()))
        );
    }

    // ====================================================================
    // wildcard_match 测试
    // ====================================================================

    #[test]
    fn test_wildcard_match_exact() {
        assert!(wildcard_match("hello", "hello"));
        assert!(!wildcard_match("hello", "world"));
    }

    #[test]
    fn test_wildcard_match_percent() {
        assert!(wildcard_match("hello", "%"));
        assert!(wildcard_match("hello", "hel%"));
        assert!(wildcard_match("hello", "%llo"));
        assert!(wildcard_match("hello", "h%o"));
        assert!(!wildcard_match("hello", "h%x"));
    }

    #[test]
    fn test_wildcard_match_underscore() {
        assert!(wildcard_match("abc", "a_c"));
        assert!(!wildcard_match("abcd", "a_c"));
        assert!(wildcard_match("hello", "h_llo"));
    }

    #[test]
    fn test_wildcard_match_combined() {
        assert!(wildcard_match("test123", "%1_3"));
        assert!(wildcard_match("abc", "%_%"));
    }

    // ====================================================================
    // filter_rows 测试
    // ====================================================================

    fn make_filter_row(key: i64, name: &str, age: i64) -> Row {
        let field_names = Arc::new(vec!["name".to_string(), "age".to_string()]);
        Row {
            key,
            field_names,
            values: vec![
                CompactValue::SmallStr(SmallStr::new(name).unwrap()),
                CompactValue::I64(age),
            ]
            .into(),
        }
    }

    #[test]
    fn test_filter_rows_eq() {
        let rows = vec![
            make_filter_row(1, "Alice", 30),
            make_filter_row(2, "Bob", 25),
        ];
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));
        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].key, 1);
    }

    #[test]
    fn test_filter_rows_gt() {
        let rows = vec![
            make_filter_row(1, "Alice", 30),
            make_filter_row(2, "Bob", 25),
            make_filter_row(3, "Charlie", 35),
        ];
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({"$gt": 28}));
        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 2);
        assert!(result
            .iter()
            .all(|r| r.get("age").unwrap().as_i64().unwrap() > 28));
    }

    #[test]
    fn test_filter_rows_empty_filters() {
        let rows = vec![make_filter_row(1, "Alice", 30)];
        let filters = HashMap::new();
        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn test_filter_rows_in() {
        let rows = vec![
            make_filter_row(1, "Alice", 30),
            make_filter_row(2, "Bob", 25),
            make_filter_row(3, "Charlie", 35),
        ];
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!({"$in": ["Alice", "Charlie"]}));
        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_filter_rows_like() {
        let rows = vec![
            make_filter_row(1, "Alice", 30),
            make_filter_row(2, "Bob", 25),
        ];
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!({"$like": "Al%"}));
        let result = filter_rows(rows, &filters);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].key, 1);
    }

    // ====================================================================
    // project_fields 测试
    // ====================================================================

    #[test]
    fn test_project_fields_basic() {
        let rows = vec![make_filter_row(1, "Alice", 30)];
        let mut fields = HashMap::new();
        fields.insert("users".to_string(), vec!["name".to_string()]);
        let result = project_fields(rows, &fields, "users");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].field_names.len(), 1);
        assert_eq!(result[0].field_names[0], "name");
    }

    #[test]
    fn test_project_fields_empty_returns_all() {
        let rows = vec![make_filter_row(1, "Alice", 30)];
        let fields = HashMap::new();
        let result = project_fields(rows, &fields, "users");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].field_names.len(), 2);
    }

    // ====================================================================
    // apply_update_operation_to_value 测试
    // ====================================================================

    #[test]
    fn test_apply_update_set() {
        let mut val = CompactValue::I64(10);
        apply_update_operation_to_value(
            &mut val,
            &crate::protocol::UpdateOperation::Set(json!("new")),
        )
        .unwrap();
        assert_eq!(val, CompactValue::SmallStr(SmallStr::new("new").unwrap()));
    }

    #[test]
    fn test_apply_update_unset() {
        let mut val = CompactValue::I64(10);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Unset)
            .unwrap();
        assert!(val.is_null());
    }

    #[test]
    fn test_apply_update_add() {
        let mut val = CompactValue::I64(10);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Add(5.0))
            .unwrap();
        assert_eq!(val, CompactValue::F64(15.0));
    }

    #[test]
    fn test_apply_update_sub() {
        let mut val = CompactValue::F64(20.0);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Sub(8.0))
            .unwrap();
        assert_eq!(val, CompactValue::F64(12.0));
    }

    #[test]
    fn test_apply_update_sub_negative_fails() {
        let mut val = CompactValue::I64(5);
        let result =
            apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Sub(10.0));
        assert!(result.is_err());
    }

    #[test]
    fn test_apply_update_mul() {
        let mut val = CompactValue::I64(6);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Mul(3.0))
            .unwrap();
        assert_eq!(val, CompactValue::F64(18.0));
    }

    #[test]
    fn test_apply_update_div() {
        let mut val = CompactValue::F64(20.0);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Div(4.0))
            .unwrap();
        assert_eq!(val, CompactValue::F64(5.0));
    }

    #[test]
    fn test_apply_update_div_zero() {
        let mut val = CompactValue::F64(10.0);
        let result =
            apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Div(0.0));
        assert!(result.is_err());
    }

    #[test]
    fn test_apply_update_inc() {
        let mut val = CompactValue::I64(99);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Inc).unwrap();
        assert_eq!(val, CompactValue::F64(100.0));
    }

    #[test]
    fn test_apply_update_dec() {
        let mut val = CompactValue::F64(5.0);
        apply_update_operation_to_value(&mut val, &crate::protocol::UpdateOperation::Dec).unwrap();
        assert_eq!(val, CompactValue::F64(4.0));
    }

    // ====================================================================
    // parse_snapshot_key 测试
    // ====================================================================

    #[test]
    fn test_parse_snapshot_key() {
        let (table, key) = parse_snapshot_key("users:42");
        assert_eq!(table, "users");
        assert_eq!(key, 42);
    }

    #[test]
    fn test_parse_snapshot_key_invalid() {
        let (table, key) = parse_snapshot_key("invalid");
        assert_eq!(table, "");
        assert_eq!(key, 0);
    }

    // ====================================================================
    // PksBackend put/get/delete 测试
    // ====================================================================

    fn setup_backend() -> (PksBackend, String) {
        let backend = PksBackend::open_memory();
        let table = format!("test_table_{}", std::process::id());
        let entity = crate::entity::EntityDef {
            table_name: table.clone(),
            fields: vec![
                crate::entity::FieldDef {
                    name: "name".to_string(),
                    field_type: crate::entity::FieldType::String,
                    primary_key: false,
                    nullable: true,
                    sensitive: false,
                    default: None,
                    indexed: false,
                    zone_map: false,
                },
                crate::entity::FieldDef {
                    name: "age".to_string(),
                    field_type: crate::entity::FieldType::I64,
                    primary_key: false,
                    nullable: true,
                    sensitive: false,
                    default: None,
                    indexed: false,
                    zone_map: false,
                },
            ],
            relations: HashMap::new(),
            mode: Default::default(),
        };
        backend.create_table(&entity).unwrap();
        (backend, table)
    }

    #[test]
    fn test_pks_backend_insert_get_delete() {
        let (backend, table) = setup_backend();

        // Insert
        let mut values = HashMap::new();
        values.insert("name".to_string(), json!("Alice"));
        values.insert("age".to_string(), json!(30));
        backend.insert(&table, 1, values).unwrap();

        // Get
        let row = backend.get(&table, 1).unwrap().unwrap();
        assert_eq!(row.key, 1);

        // Delete
        backend.delete(&table, 1).unwrap();
        let result = backend.get(&table, 1).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_pks_backend_scan() {
        let (backend, table) = setup_backend();

        for i in 0..3 {
            let mut values = HashMap::new();
            values.insert("name".to_string(), json!(format!("user_{}", i)));
            values.insert("age".to_string(), json!(20 + i));
            backend.insert(&table, i, values).unwrap();
        }

        let rows = backend.scan(&table).unwrap();
        assert_eq!(rows.len(), 3);
        // Should be sorted by key
        assert_eq!(rows[0].key, 0);
        assert_eq!(rows[1].key, 1);
        assert_eq!(rows[2].key, 2);
    }

    #[test]
    fn test_pks_backend_count() {
        let (backend, table) = setup_backend();

        assert_eq!(backend.count(&table).unwrap(), 0);

        let mut values = HashMap::new();
        values.insert("name".to_string(), json!("Alice"));
        backend.insert(&table, 1, values).unwrap();

        assert_eq!(backend.count(&table).unwrap(), 1);
    }

    #[test]
    fn test_pks_backend_insert_many() {
        let (backend, table) = setup_backend();

        let rows: Vec<(i64, HashMap<String, Value>)> = (0..5)
            .map(|i| {
                let mut m = HashMap::new();
                m.insert("name".to_string(), json!(format!("bulk_{}", i)));
                m.insert("age".to_string(), json!(i * 10));
                (i, m)
            })
            .collect();

        backend.insert_many(&table, &rows).unwrap();
        assert_eq!(backend.count(&table).unwrap(), 5);
    }

    #[test]
    fn test_pks_backend_update() {
        let (backend, table) = setup_backend();

        let mut values = HashMap::new();
        values.insert("name".to_string(), json!("Alice"));
        values.insert("age".to_string(), json!(30));
        backend.insert(&table, 1, values).unwrap();

        // Update age
        let mut update = HashMap::new();
        update.insert("age".to_string(), json!(31));
        backend.update(&table, 1, update).unwrap();

        let row = backend.get(&table, 1).unwrap().unwrap();
        let age_val = row.get("age").unwrap();
        assert_eq!(age_val, &CompactValue::I64(31));
    }

    #[test]
    fn test_pks_backend_get_nonexistent() {
        let (backend, table) = setup_backend();
        let result = backend.get(&table, 9999).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_pks_backend_scan_range() {
        let (backend, table) = setup_backend();

        for i in 0..10 {
            let mut values = HashMap::new();
            values.insert("name".to_string(), json!(format!("user_{}", i)));
            values.insert("age".to_string(), json!(20 + i));
            backend.insert(&table, i, values).unwrap();
        }

        // Range [3, 7) — emdb range_iter is exclusive on end
        let rows = backend.scan_range(&table, 3, 7).unwrap();
        assert!(!rows.is_empty());
        for row in &rows {
            assert!(row.key >= 3 && row.key < 7);
        }
    }

    // ====================================================================
    // Transaction 事务测试
    // ====================================================================

    #[test]
    fn test_transaction_begin_commit() {
        let (backend, _table) = setup_backend();

        let txn = backend.begin("txn_1").unwrap();
        assert_eq!(txn.status, TransactionStatus::Active);
        assert_eq!(txn.txn_id, "txn_1");

        backend.commit("txn_1").unwrap();
    }

    #[test]
    fn test_transaction_begin_rollback() {
        let (backend, table) = setup_backend();

        // Insert initial data
        let mut values = HashMap::new();
        values.insert("name".to_string(), json!("Alice"));
        values.insert("age".to_string(), json!(30));
        backend.insert(&table, 1, values).unwrap();

        // Begin transaction and update
        backend.begin("txn_2").unwrap();
        let mut update = HashMap::new();
        update.insert("age".to_string(), json!(99));
        backend.update(&table, 1, update).unwrap();

        // Verify update took effect
        let row = backend.get(&table, 1).unwrap().unwrap();
        assert_eq!(row.get("age").unwrap(), &CompactValue::I64(99));

        // Rollback — should restore original value
        backend.rollback("txn_2").unwrap();
        let row = backend.get(&table, 1).unwrap().unwrap();
        assert_eq!(row.get("age").unwrap(), &CompactValue::I64(30));
    }

    #[test]
    fn test_transaction_duplicate_begin_fails() {
        let (backend, _table) = setup_backend();
        backend.begin("txn_dup").unwrap();
        let result = backend.begin("txn_dup");
        assert!(result.is_err());
    }

    #[test]
    fn test_transaction_commit_nonexistent_fails() {
        let (backend, _table) = setup_backend();
        let result = backend.commit("no_such_txn");
        assert!(result.is_err());
    }

    #[test]
    fn test_row_to_json_bytes_roundtrip() {
        let row = make_test_row();
        let bytes = row_to_json_bytes(&row);
        let deserialized = deserialize_row_json(&bytes).unwrap();
        assert_eq!(deserialized.key, row.key);
        assert_eq!(deserialized.get("name"), row.get("name"));
        assert_eq!(deserialized.get("age"), row.get("age"));
    }
}
