/// 自研 Bitcask 引擎后端 - 实现 StorageBackend trait
///
/// 替代 pks_backend.rs，使用自研 PksEngine
use crate::entity::{self, EntityDef};
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::field_index::{Bitmap, FieldIndex};
use crate::storage::pks_backend::{Row, StorageBackend, Transaction, TransactionStatus};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// 序列化格式标记
const FORMAT_BINCODE: u8 = 0x01;

/// 生成 record cache key: "table:key"
fn record_cache_key(table: &str, key: i64) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(table.len() + 20);
    s.push_str(table);
    s.push(':');
    let _ = write!(s, "{}", key);
    s
}

/// bincode 兼容的 Value 枚举（serde_json::Value 使用 deserialize_any，bincode 不支持）
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) enum BincodeValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    String(String),
    Array(Vec<BincodeValue>),
    Object(Vec<(String, BincodeValue)>),
}

/// bincode 序列化用的 Row 中间表示
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BincodeRow {
    pub(crate) key: i64,
    pub(crate) values: Vec<(String, BincodeValue)>,
}

fn value_to_bincode(v: &Value) -> BincodeValue {
    match v {
        Value::Null => BincodeValue::Null,
        Value::Bool(b) => BincodeValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                BincodeValue::I64(i)
            } else if let Some(u) = n.as_u64() {
                BincodeValue::U64(u)
            } else if let Some(f) = n.as_f64() {
                BincodeValue::F64(f)
            } else {
                BincodeValue::Null
            }
        }
        Value::String(s) => BincodeValue::String(s.clone()),
        Value::Array(arr) => BincodeValue::Array(arr.iter().map(value_to_bincode).collect()),
        Value::Object(map) => BincodeValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), value_to_bincode(v)))
                .collect(),
        ),
    }
}

fn bincode_to_value(v: BincodeValue) -> Value {
    match v {
        BincodeValue::Null => Value::Null,
        BincodeValue::Bool(b) => Value::Bool(b),
        BincodeValue::I64(i) => Value::Number(i.into()),
        BincodeValue::U64(u) => Value::Number(u.into()),
        BincodeValue::F64(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        BincodeValue::String(s) => Value::String(s),
        BincodeValue::Array(arr) => {
            let mut result = Vec::with_capacity(arr.len());
            for item in arr {
                result.push(bincode_to_value(item));
            }
            Value::Array(result)
        }
        BincodeValue::Object(vec) => {
            let mut map = serde_json::Map::with_capacity(vec.len());
            for (k, v) in vec {
                map.insert(k, bincode_to_value(v));
            }
            Value::Object(map)
        }
    }
}

/// 直接将 BincodeValue 的 Object 转为 HashMap（避免中间 clone）
fn bincode_values_to_hashmap(values: Vec<(String, BincodeValue)>) -> HashMap<String, Value> {
    let mut map = HashMap::with_capacity(values.len());
    for (k, v) in values {
        map.insert(k, bincode_to_value(v));
    }
    map
}

fn row_to_bincode(row: &Row) -> BincodeRow {
    BincodeRow {
        key: row.key,
        values: row
            .values
            .iter()
            .map(|(k, v)| (k.clone(), value_to_bincode(v)))
            .collect(),
    }
}

/// 直接从 key + values 引用序列化，零 clone
fn serialize_pair(key: i64, values: &HashMap<String, Value>) -> Vec<u8> {
    let bc = BincodeRow {
        key,
        values: values
            .iter()
            .map(|(k, v)| (k.clone(), value_to_bincode(v)))
            .collect(),
    };
    let encoded = bincode::serialize(&bc).expect("bincode serialize failed");
    let mut data = Vec::with_capacity(1 + encoded.len());
    data.push(FORMAT_BINCODE);
    data.extend_from_slice(&encoded);
    data
}

fn bincode_to_row(bc: BincodeRow) -> Row {
    Row {
        key: bc.key,
        values: bincode_values_to_hashmap(bc.values),
    }
}

/// 序列化 Row（使用 bincode，带格式标记头）
fn serialize_row(row: &Row) -> Vec<u8> {
    let bc = row_to_bincode(row);
    let encoded = bincode::serialize(&bc).expect("bincode serialize failed");
    let mut data = Vec::with_capacity(1 + encoded.len());
    data.push(FORMAT_BINCODE);
    data.extend_from_slice(&encoded);
    data
}

/// 反序列化 Row（兼容旧格式 + 新 bincode 格式）
/// 热路径优化：bincode 直接反序列化，避免 BincodeRow clone
fn deserialize_row(bytes: &[u8]) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    // 新格式：bincode with format tag
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        // 直接 move，无额外 clone
        return Some(Row {
            key: bc.key,
            values: bincode_values_to_hashmap(bc.values),
        });
    }
    // 旧格式：JSON（无标记头，向后兼容）
    serde_json::from_slice(bytes).ok()
}

/// 选择性反序列化 — 只转换需要的字段，跳过其余 BincodeValue→Value 转换
fn deserialize_row_projected(bytes: &[u8], fields: &[String]) -> Option<Row> {
    if bytes.is_empty() || fields.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        let mut map = HashMap::with_capacity(fields.len());
        for (k, v) in bc.values {
            if fields.iter().any(|f| f == &k) {
                map.insert(k, bincode_to_value(v));
            }
        }
        return Some(Row {
            key: bc.key,
            values: map,
        });
    }
    // JSON 回退
    let row: Row = serde_json::from_slice(bytes).ok()?;
    let filtered = row
        .values
        .into_iter()
        .filter(|(k, _)| fields.iter().any(|f| f == k))
        .collect();
    Some(Row {
        key: row.key,
        values: filtered,
    })
}

/// 从原始字节中提取指定字段值（适配 bincode + JSON 双格式）
fn extract_field_from_raw(bytes: &[u8], field: &str) -> Option<Value> {
    if bytes.is_empty() {
        return None;
    }
    // bincode 格式
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        // bincode 无法逐字段跳过，但可以反序列化整个 BincodeRow
        // 然后只取目标字段。比完整 Row 转换更快（跳过 Value 转换）
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        for (k, v) in bc.values {
            if k == field {
                return Some(bincode_to_value(v));
            }
        }
        return None;
    }
    // JSON 格式（向后兼容）
    extract_field_from_json(bytes, field)
}

/// 从 JSON 字节中提取字段（原 extract_field_from_raw 的 JSON 路径）
fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    // 快速路径：搜索 "field": 模式
    let search = format!("\"{}\":", field);
    let search_bytes = search.as_bytes();
    let mut pos = 0;
    while pos + search_bytes.len() <= json_bytes.len() {
        if &json_bytes[pos..pos + search_bytes.len()] == search_bytes {
            let val_start = pos + search_bytes.len();
            // 跳过空格
            let mut vs = val_start;
            while vs < json_bytes.len() && json_bytes[vs] == b' ' {
                vs += 1;
            }
            if vs < json_bytes.len() {
                // 找到值的结束位置（逗号或右花括号）
                let mut depth = 0;
                let mut in_string = false;
                let mut escape = false;
                let mut end = vs;
                for &b in &json_bytes[vs..] {
                    if escape {
                        escape = false;
                        end += 1;
                        continue;
                    }
                    if b == b'\\' {
                        escape = true;
                        end += 1;
                        continue;
                    }
                    if b == b'"' {
                        in_string = !in_string;
                    }
                    if !in_string {
                        if b == b'{' || b == b'[' {
                            depth += 1;
                        } else if b == b'}' || b == b']' {
                            depth -= 1;
                            if depth < 0 {
                                break;
                            }
                        } else if b == b',' && depth == 0 {
                            break;
                        }
                    }
                    end += 1;
                }
                if end > vs {
                    let val_bytes = &json_bytes[vs..end];
                    if let Ok(val) = serde_json::from_slice::<Value>(val_bytes) {
                        return Some(val);
                    }
                }
            }
        }
        pos += 1;
    }
    None
}

/// 检查原始 JSON 字节中的字段是否匹配过滤条件（不反序列化整个 Row）
fn raw_field_matches(json_bytes: &[u8], field: &str, filter_val: &Value) -> bool {
    if let Some(field_val) = extract_field_from_raw(json_bytes, field) {
        let op = parse_filter(field, filter_val);
        crate::storage::pks_backend::eval_filter_op(&field_val, &op)
    } else {
        false
    }
}

/// 把 serde_json 查询条件转为 BincodeValue（只转查询条件，不转数据）
fn filter_value_to_bincode(v: &Value) -> BincodeValue {
    value_to_bincode(v)
}

/// 在 BincodeValue 空间里直接比较（零 Value 转换）
fn bincode_eval_filter(field_val: &BincodeValue, filter_val: &BincodeValue, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(_) => bincode_values_equal(field_val, filter_val),
        FilterOp::Ne(_) => !bincode_values_equal(field_val, filter_val),
        FilterOp::Gt(_) => bincode_value_cmp(field_val, filter_val) == std::cmp::Ordering::Greater,
        FilterOp::Gte(_) => bincode_value_cmp(field_val, filter_val) != std::cmp::Ordering::Less,
        FilterOp::Lt(_) => bincode_value_cmp(field_val, filter_val) == std::cmp::Ordering::Less,
        FilterOp::Lte(_) => bincode_value_cmp(field_val, filter_val) != std::cmp::Ordering::Greater,
        FilterOp::In(list) => list.iter().any(|item| {
            let bc_item = filter_value_to_bincode(item);
            bincode_values_equal(field_val, &bc_item)
        }),
        FilterOp::Like(_) => match (field_val, filter_val) {
            (BincodeValue::String(s), BincodeValue::String(pat)) => s.contains(pat.as_str()),
            _ => false,
        },
        _ => false,
    }
}

fn bincode_values_equal(a: &BincodeValue, b: &BincodeValue) -> bool {
    match (a, b) {
        (BincodeValue::Null, BincodeValue::Null) => true,
        (BincodeValue::Bool(a), BincodeValue::Bool(b)) => a == b,
        (BincodeValue::I64(a), BincodeValue::I64(b)) => a == b,
        (BincodeValue::U64(a), BincodeValue::U64(b)) => a == b,
        (BincodeValue::F64(a), BincodeValue::F64(b)) => a == b,
        (BincodeValue::String(a), BincodeValue::String(b)) => a == b,
        // 跨类型比较：i64 vs u64
        (BincodeValue::I64(a), BincodeValue::U64(b)) => *a >= 0 && (*a as u64) == *b,
        (BincodeValue::U64(a), BincodeValue::I64(b)) => *b >= 0 && *a == (*b as u64),
        _ => false,
    }
}

fn bincode_value_cmp(a: &BincodeValue, b: &BincodeValue) -> std::cmp::Ordering {
    match (a, b) {
        (BincodeValue::I64(a), BincodeValue::I64(b)) => a.cmp(b),
        (BincodeValue::U64(a), BincodeValue::U64(b)) => a.cmp(b),
        (BincodeValue::F64(a), BincodeValue::F64(b)) => {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        }
        (BincodeValue::String(a), BincodeValue::String(b)) => a.cmp(b),
        (BincodeValue::Bool(a), BincodeValue::Bool(b)) => a.cmp(b),
        // 跨类型
        (BincodeValue::I64(a), BincodeValue::U64(b)) => {
            if *a < 0 {
                std::cmp::Ordering::Less
            } else {
                (*a as u64).cmp(b)
            }
        }
        (BincodeValue::U64(a), BincodeValue::I64(b)) => {
            if *b < 0 {
                std::cmp::Ordering::Greater
            } else {
                a.cmp(&(*b as u64))
            }
        }
        _ => std::cmp::Ordering::Equal,
    }
}

/// 读取 bincode varint（LEB128 编码的 u64），返回 (value, bytes_consumed)
/// bincode v1 使用 LEB128 编码整数
fn read_bincode_varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        if shift >= 64 {
            return None; // overflow
        }
        result |= ((byte & 0x7F) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some((result, i + 1));
        }
        shift += 7;
    }
    None // incomplete
}

/// 跳过一个 BincodeValue 在字节流中的字节数（不反序列化）
/// 返回跳过的字节数，失败返回 None
fn skip_bincode_value(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    // BincodeValue 是一个 enum，bincode 编码为 [variant_index: u64][fields...]
    let (variant, varint_size) = read_bincode_varint(bytes)?;
    let mut consumed = varint_size;
    match variant {
        0 => {}                     // Null: 无额外数据
        1 => consumed += 1,         // Bool: 1 byte
        2 | 3 | 4 => consumed += 8, // I64/U64/F64: 8 bytes
        5 => {
            // String: [len: u64][bytes]
            let (len, varint_len) = read_bincode_varint(&bytes[consumed..])?;
            consumed += varint_len + len as usize;
        }
        6 => {
            // Array: [len: u64][items...]
            let (len, varint_len) = read_bincode_varint(&bytes[consumed..])?;
            consumed += varint_len;
            for _ in 0..len {
                let item_size = skip_bincode_value(&bytes[consumed..])?;
                consumed += item_size;
            }
        }
        7 => {
            // Object: [len: u64][entries...]
            let (len, varint_len) = read_bincode_varint(&bytes[consumed..])?;
            consumed += varint_len;
            for _ in 0..len {
                // key: String
                let (key_len, varint_len) = read_bincode_varint(&bytes[consumed..])?;
                consumed += varint_len + key_len as usize;
                // value: BincodeValue
                let val_size = skip_bincode_value(&bytes[consumed..])?;
                consumed += val_size;
            }
        }
        _ => return None,
    }
    Some(consumed)
}

/// 从原始 bincode 字节中直接扫描字段名，只反序列化目标字段的值（源码级优化）
/// 不反序列化 key，不反序列化其他字段的值，只做字节跳过
fn raw_field_matches_bincode(
    bytes: &[u8],
    field: &str,
    filter_bc: &BincodeValue,
    op: &FilterOp,
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    // bincode 格式
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let data = &bytes[1..];
        // 跳过 key (i64, bincode varint 编码为 8 字节 little-endian)
        if data.len() < 8 {
            return false;
        }
        let mut pos = 8; // i64 in bincode = 8 bytes LE

        // 读取 Vec<(String, BincodeValue)> 的长度
        let (vec_len, varint_size) = match read_bincode_varint(&data[pos..]) {
            Some(v) => v,
            None => return false,
        };
        pos += varint_size;

        // 扫描每个条目，只反序列化目标字段
        for _ in 0..vec_len {
            // 读取字段名
            let (name_len, varint_size) = match read_bincode_varint(&data[pos..]) {
                Some(v) => v,
                None => return false,
            };
            pos += varint_size;
            if pos + name_len as usize > data.len() {
                return false;
            }
            let name_bytes = &data[pos..pos + name_len as usize];
            pos += name_len as usize;

            if name_bytes == field.as_bytes() {
                // 命中目标字段！只反序列化这一个 BincodeValue
                let field_val: BincodeValue = match bincode::deserialize(&data[pos..]) {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                return bincode_eval_filter(&field_val, filter_bc, op);
            } else {
                // 不是目标字段，跳过这个 BincodeValue 的字节
                match skip_bincode_value(&data[pos..]) {
                    Some(size) => pos += size,
                    None => return false,
                }
            }
        }
        return false;
    }
    // JSON 格式（向后兼容）：退化为旧路径
    if let Some(field_val) = extract_field_from_json(bytes, field) {
        let filter_val = bincode_to_value(filter_bc.clone());
        let op_val = parse_filter(field, &filter_val);
        crate::storage::pks_backend::eval_filter_op(&field_val, &op_val)
    } else {
        false
    }
}

/// 自研 Bitcask 存储后端
pub struct BitcaskBackend {
    engine: PksEngine,
    transactions: RwLock<HashMap<String, Transaction>>,
    /// Per-table Field Index for indexed fields (in-memory)
    indexes: RwLock<HashMap<String, FieldIndex>>,
    /// L2: 热点缓存 — RwLock<HashMap> + Arc 指针，标准库最轻方案
    record_cache: RwLock<HashMap<String, Arc<Vec<u8>>>>,
}

impl BitcaskBackend {
    /// 打开内存数据库
    pub fn open_memory() -> PksResult<Self> {
        let engine = PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: RwLock::new(HashMap::new()),
        })
    }

    /// 打开持久化数据库
    pub fn open_path(path: &Path) -> PksResult<Self> {
        let engine = PksEngine::open(path).map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: RwLock::new(HashMap::new()),
        })
    }

    /// 确保命名空间存在，并为 i64 主键表启用直接数组索引
    fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            // 如果有 entity 定义带 indexed fields，用带索引的版本创建
            let indexed: Vec<String> = entity::get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter(|f| f.indexed)
                        .map(|f| f.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            if indexed.is_empty() {
                self.engine
                    .create_namespace(table)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            } else {
                self.engine
                    .create_namespace_with_index(table, &indexed)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            }

            // L 优化：为 i64 主键表启用直接数组索引
            if let Some(ent) = entity::get_entity(table) {
                if let Some(pk) = ent.primary_key() {
                    if pk.field_type == entity::FieldType::I64 {
                        let cap = 65536; // 初始容量，后续动态扩容
                        let _ = self.engine.enable_direct_index(table, cap);
                    }
                }
            }
        }
        Ok(())
    }

    /// 保存到事务快照
    fn save_to_snapshot(&self, table: &str, key: i64, old_bytes: &[u8]) -> PksResult<()> {
        let snapshot_key = format!("{}:{}", table, key);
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

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot
                    .insert(snapshot_key.clone(), old_bytes.to_vec());
            }
        }
        Ok(())
    }

    /// Update field index for a single record
    fn update_index(&self, table: &str, key: i64, values: &HashMap<String, Value>) {
        // Check which fields are indexed
        let indexed_fields: Vec<String> = if let Some(entity) = entity::get_entity(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| FieldIndex::new(0));

        for field_name in &indexed_fields {
            if let Some(val) = values.get(field_name) {
                let val_str = match val {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => "null".to_string(),
                    _ => serde_json::to_string(val).unwrap_or_default(),
                };
                idx.add_record(field_name, &val_str, key as u32);
            }
        }
    }

    /// Batch update field index for multiple records (single lock acquisition)
    fn update_index_batch(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) {
        let indexed_fields: Vec<String> = if let Some(entity) = entity::get_entity(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| FieldIndex::new(0));

        for (key, values) in rows {
            for field_name in &indexed_fields {
                if let Some(val) = values.get(field_name) {
                    let val_str = match val {
                        Value::Number(n) => n.to_string(),
                        Value::String(s) => s.clone(),
                        Value::Bool(b) => b.to_string(),
                        Value::Null => "null".to_string(),
                        _ => serde_json::to_string(val).unwrap_or_default(),
                    };
                    idx.add_record(field_name, &val_str, *key as u32);
                }
            }
        }
    }

    /// Use field index to look up matching keys for equality filters.
    /// Returns None if no indexed field can be used.
    fn index_lookup(&self, table: &str, filters: &HashMap<String, Value>) -> Option<Vec<i64>> {
        let indexes = self.indexes.read().ok()?;
        let idx = indexes.get(table)?;

        // Try to find eq filters on indexed fields
        let mut result_bitmap: Option<Bitmap> = None;
        let mut used_index = false;

        for (field, val) in filters {
            // Only use for simple eq: val is a primitive (not an operator object)
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                continue;
            }

            // Check if this field is indexed
            if idx.indexed_fields().is_empty() || !idx.indexed_fields().contains(&field.as_str()) {
                continue;
            }

            let val_str = match val {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Null => "null".to_string(),
                _ => continue,
            };

            if let Some(bm) = idx.get_eq(field, &val_str) {
                used_index = true;
                result_bitmap = Some(match result_bitmap {
                    Some(existing) => existing.and(bm),
                    None => bm.clone(),
                });
            } else {
                // Value not in index → no matches
                used_index = true;
                result_bitmap = Some(Bitmap::new());
            }
        }

        if !used_index {
            return None;
        }

        let bm = result_bitmap?;
        Some(bm.iter_set().map(|pos| pos as i64).collect())
    }
}

impl StorageBackend for BitcaskBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("使用 BitcaskBackend::open_path() 或 open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        self.ensure_namespace(&entity.table_name)?;
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let data = serialize_pair(key, &values);
        let key_bytes = key.to_le_bytes();
        let offset = self
            .engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // L 优化：同步更新直接数组索引
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                di.set(key, offset);
            }
        }
        // 失效 L2 缓存
        self.record_cache
            .write()
            .unwrap()
            .remove(&record_cache_key(table, key));
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        // 小批量串行 / 大批量并行（线程开销 vs CPU 密集序列化的平衡点）
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = if rows.len() <= 1024 {
            rows.iter()
                .map(|(key, values)| {
                    let data = serialize_pair(*key, values);
                    (key.to_le_bytes().to_vec(), data)
                })
                .collect()
        } else {
            let num_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(rows.len());
            let chunk_size = (rows.len() + num_threads - 1) / num_threads;
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(num_threads);
                for chunk in rows.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for (key, values) in chunk {
                            let data = serialize_pair(*key, values);
                            local.push((key.to_le_bytes().to_vec(), data));
                        }
                        local
                    }));
                }
                let mut result = Vec::with_capacity(rows.len());
                for h in handles {
                    result.extend(h.join().unwrap());
                }
                result
            })
        };

        // 批量写入存储（engine 内部已更新 field index，无需重复）
        let offsets = self
            .engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // L 优化：批量同步直接数组索引
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                for (i, &off) in offsets.iter().enumerate() {
                    di.set(rows[i].0, off);
                }
            }
        }
        // 批量失效 L2 缓存
        {
            let mut cache = self.record_cache.write().unwrap();
            for (key, _) in rows {
                cache.remove(&record_cache_key(table, *key));
            }
        }
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        let ck = record_cache_key(table, key);
        // L2 缓存命中：从缓存字节反序列化（省掉磁盘 IO）
        if let Some(bytes) = self.record_cache.read().unwrap().get(&ck).cloned() {
            let row = deserialize_row(&bytes)
                .ok_or_else(|| PksError::StorageError("反序列化 Row 失败".into()))?;
            return Ok(Some(row));
        }
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => {
                let row = deserialize_row(&bytes)
                    .ok_or_else(|| PksError::StorageError("反序列化 Row 失败".into()))?;
                self.record_cache
                    .write()
                    .unwrap()
                    .insert(ck, Arc::new(bytes));
                Ok(Some(row))
            }
            None => Ok(None),
        }
    }

    /// 零反序列化取原始字节（Arc 指针，热点命中零拷贝）
    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let ck = record_cache_key(table, key);
        // L2 缓存命中：直接返回 Arc 指针（RwLock read 极快）
        if let Some(bytes) = self.record_cache.read().unwrap().get(&ck).cloned() {
            return Ok(Some(bytes));
        }
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => {
                let arc = Arc::new(bytes);
                self.record_cache.write().unwrap().insert(ck, arc.clone());
                Ok(Some(arc))
            }
            None => Ok(None),
        }
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 获取旧值并保存到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut existing = HashMap::new();
        if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            if let Some(row) = deserialize_row(&bytes) {
                existing = row.values;
            }
        }

        for (k, v) in values {
            existing.insert(k, v);
        }

        let row = Row {
            key,
            values: existing,
        };
        let data = serialize_row(&row);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 获取旧值并保存到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut existing = HashMap::new();
        if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            if let Some(row) = deserialize_row(&bytes) {
                existing = row.values;
            }
        }

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = existing.get_mut(k) {
                    crate::storage::pks_backend::apply_update_operation_to_value(
                        existing_val,
                        &op,
                    )?;
                }
            } else {
                existing.insert(k.clone(), v.clone());
            }
        }

        let row = Row {
            key,
            values: existing,
        };
        let data = serialize_row(&row);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let key_bytes = key.to_le_bytes();

        // 保存旧值到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        self.engine
            .remove(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // 失效 L2 缓存
        self.record_cache
            .write()
            .unwrap()
            .remove(&record_cache_key(table, key));
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let mut rows: Vec<Row> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                if let Some(row) = deserialize_row(value_bytes) {
                    rows.push(row);
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    /// 投影扫描 — 只反序列化指定字段，跳过其余 BincodeValue→Value 转换
    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        if fields.is_empty() {
            return self.scan(table);
        }
        let mut rows: Vec<Row> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                if let Some(row) = deserialize_row_projected(value_bytes, fields) {
                    rows.push(row);
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    /// 原始字节扫描 — 零反序列化开销，性能与 emdb 对标
    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                // 只提取 key (前 8 字节 after format tag)，不反序列化 values
                if !value_bytes.is_empty()
                    && value_bytes[0] == FORMAT_BINCODE
                    && value_bytes.len() > 9
                {
                    // bincode 格式：跳过 format tag(1字节)，key 是 i64 (8字节 bincode 编码)
                    if let Ok(key) = bincode::deserialize::<i64>(&value_bytes[1..9]) {
                        let raw = value_bytes[9..].to_vec(); // 只取 values 部分
                        result.push((key, raw));
                    }
                } else if !value_bytes.is_empty() {
                    // JSON 格式：提取 key 字段
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(value_bytes) {
                        if let Some(key) = val.get("key").and_then(|k| k.as_i64()) {
                            result.push((key, value_bytes.to_vec()));
                        }
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        result.sort_unstable_by_key(|(k, _)| *k);
        Ok(result)
    }

    /// 排序索引二分范围查找（返回 record_ptr 列表）
    fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.engine.find_range_sorted(field, low, high)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan(table);
        }

        // Extract single-table filters (v0.5 multi-table format)
        let single_filters: HashMap<String, Value> = match filters.get(table) {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => {
                // Try using filters directly (single-table format)
                filters.clone()
            }
        };

        if single_filters.is_empty() {
            return self.scan(table);
        }

        // 用 engine 的 field index 直接定位（比 backend 的 key 中转更快）
        // 找出第一个等值过滤条件用于索引查找
        let indexed_field = single_filters.iter().find(|(field, val)| {
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                return false;
            }
            if let Some(entity) = entity::get_entity(table) {
                entity.fields.iter().any(|f| f.indexed && f.name == **field)
            } else {
                false
            }
        });

        if let Some((idx_field, idx_val)) = indexed_field {
            // 预计算非索引过滤条件（用于原始字节过滤）
            let remaining_filters: Vec<(String, BincodeValue, FilterOp)> = single_filters
                .iter()
                .filter(|(field, val)| {
                    // 跳过已走索引的字段
                    if let Some(entity) = entity::get_entity(table) {
                        !entity.fields.iter().any(|f| f.indexed && f.name == **field)
                    } else {
                        true
                    }
                })
                .map(|(field, val)| {
                    let bc_val = filter_value_to_bincode(val);
                    let op = parse_filter(field, val);
                    (field.clone(), bc_val, op)
                })
                .collect();

            // engine 直接通过 field index 定位 → 返回 (key, value) 对
            let entries = self
                .engine
                .query_by_field(table, idx_field, idx_val)
                .map_err(|e| PksError::StorageError(e.to_string()))?;

            // P0 优化：先在原始字节上过滤，再反序列化（省掉不匹配记录的反序列化开销）
            let mut rows: Vec<Row> = if remaining_filters.is_empty() {
                // 没有额外过滤条件，直接反序列化所有索引命中记录
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| deserialize_row(&value_bytes))
                    .collect()
            } else {
                // 有额外过滤条件：先在原始字节上检查，只反序列化通过的记录
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        let passes = remaining_filters.iter().all(|(field, bc_val, op)| {
                            raw_field_matches_bincode(&value_bytes, field, bc_val, op)
                        });
                        if passes {
                            deserialize_row(&value_bytes)
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            rows.sort_by_key(|r| r.key);
            return Ok(rows);
        }

        // No index available: 核心优化路径 — 在 bincode 空间匹配，不转换为 Value
        // 1. 把查询条件转为 BincodeValue（只做一次）
        let bincode_filters: Vec<(String, BincodeValue, FilterOp)> = single_filters
            .iter()
            .map(|(field, val)| {
                let bc_val = filter_value_to_bincode(val);
                let op = parse_filter(field, val);
                (field.clone(), bc_val, op)
            })
            .collect();

        // 2. Zone Map 裁剪：找出可能匹配的 Region，跳过不匹配的
        let zone_candidates = single_filters.iter().find_map(|(field, val)| {
            // 只对 zone_map 字段且数值条件有效
            let num = val.as_f64()?;
            if let Some(entity) = entity::get_entity(table) {
                if entity.fields.iter().any(|f| f.zone_map && f.name == *field) {
                    let c = self.engine.zone_map_candidates(field, num);
                    if c.len() < self.engine.region_count() {
                        return Some(c); // 有裁剪效果
                    }
                }
            }
            None
        });

        // 3. 在原始字节里匹配（零 Value 转换）
        let mut rows: Vec<Row> = Vec::new();
        if let Some(ref candidates) = zone_candidates {
            self.engine
                .for_each_value_in_regions(table, candidates, |value_bytes| {
                    let passes = bincode_filters.iter().all(|(field, bc_val, op)| {
                        raw_field_matches_bincode(value_bytes, field, bc_val, op)
                    });
                    if passes {
                        if let Some(row) = deserialize_row(value_bytes) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        } else {
            self.engine
                .for_each_value(table, |value_bytes| {
                    let passes = bincode_filters.iter().all(|(field, bc_val, op)| {
                        raw_field_matches_bincode(value_bytes, field, bc_val, op)
                    });
                    if passes {
                        if let Some(row) = deserialize_row(value_bytes) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let values = self
            .engine
            .iter_values_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = i64::from_le_bytes(key.try_into().unwrap());
                key >= start && key < end
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // P0 优化：iter_values_where 已经按 key 范围过滤，这里直接反序列化
        let mut rows: Vec<Row> = Vec::with_capacity(values.len());
        for value_bytes in &values {
            if let Some(row) = deserialize_row(value_bytes) {
                rows.push(row);
            }
        }
        rows.sort_unstable_by_key(|row| row.key);
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.engine
            .count(table)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn flush(&self) -> PksResult<()> {
        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))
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

        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))?;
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
            let parts: Vec<&str> = key.split(':').collect();
            if parts.len() >= 2 {
                if let Ok(key_val) = parts[1].parse::<i64>() {
                    let table = parts[0];
                    self.engine
                        .insert(table, &key_val.to_le_bytes(), bytes)
                        .map_err(|e| PksError::StorageError(e.to_string()))?;
                }
            }
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_get_after_insert() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();
        backend
            .insert("items", 42, HashMap::from([("value".into(), json!(42))]))
            .unwrap();
        let row = backend.get("items", 42).unwrap();
        assert!(row.is_some(), "get should return the inserted row");
        assert_eq!(row.unwrap().key, 42);
    }

    #[test]
    fn test_scan_range_uses_key_filter() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();

        for key in -5..5 {
            backend
                .insert("items", key, HashMap::from([("value".into(), json!(key))]))
                .unwrap();
        }

        let rows = backend.scan_range("items", -2, 3).unwrap();
        let keys: Vec<i64> = rows.into_iter().map(|row| row.key).collect();
        assert_eq!(keys, vec![-2, -1, 0, 1, 2]);
    }
}
