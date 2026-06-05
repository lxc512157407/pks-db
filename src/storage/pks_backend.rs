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
use std::collections::HashMap;
use std::sync::Arc;
use std::path::Path;

/// 行数据
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub key: i64,
    pub values: HashMap<String, Value>,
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
pub trait StorageBackend: Send + Sync {
    fn open(&self, path: &Path) -> PksResult<()>;
    fn create_table(&self, entity: &EntityDef) -> PksResult<()>;
    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()>;
    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()>;
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>>;
    /// 零反序列化取原始字节（Arc 指针，热点命中零拷贝）
    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        Ok(None) // 默认不实现
    }
    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()>;
    /// 原子更新（事务中使用）
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()>;
    fn delete(&self, table: &str, key: i64) -> PksResult<()>;
    fn scan(&self, table: &str) -> PksResult<Vec<Row>>;
    /// 投影扫描 — 只反序列化需要的字段，跳过其余字段
    /// fields 为空时等同于 scan（返回全部字段）
    fn scan_projected(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        if fields.is_empty() {
            return Ok(rows);
        }
        Ok(rows
            .into_iter()
            .map(|mut row| {
                row.values.retain(|k, _| fields.iter().any(|f| f == k));
                row
            })
            .collect())
    }
    /// 带过滤下推的扫描 — 利用 Field Index / Zone Map 优化
    /// 默认回退到全表扫描 + filter_rows
    fn scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        Ok(filter_rows(rows, filters))
    }
    /// 原始字节扫描 — 跳过反序列化，直接返回 (key, raw_bytes) 对
    /// 性能与 emdb 对标，适合不需要结构化字段访问的场景
    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        // 默认实现：退化为 scan + 重新序列化（仅作兼容）
        let rows = self.scan(table)?;
        Ok(rows.into_iter().map(|r| {
            let bytes = serde_json::to_vec(&r.values).unwrap_or_default();
            (r.key, bytes)
        }).collect())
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

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let row = Row { key, values };
        let data = serde_json::to_vec(&row)?;
        let compressed = crate::storage::value_compress::compress(&data);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// 批量插入 - emdb insert_many 单次 writer-lock + 单次 pwrite
    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        let ns = self.ns(table)?;
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let row = Row {
                    key: *key,
                    values: values.clone(),
                };
                let data = serde_json::to_vec(&row).unwrap();
                let compressed = crate::storage::value_compress::compress(&data);
                let stored = self.maybe_encrypt(compressed);
                (key.to_le_bytes().to_vec(), stored)
            })
            .collect();
        ns.insert_many(pairs)?;
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let decrypted = self.maybe_decrypt(bytes);
                let decompressed = crate::storage::value_compress::decompress(&decrypted);
                let row: Row = serde_json::from_slice(&decompressed)?;
                Ok(Some(row))
            }
            None => Ok(None),
        }
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let mut existing = HashMap::new();
        if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
                existing = row.values;
            }
        }

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        for (k, v) in values {
            existing.insert(k, v);
        }
        let row = Row {
            key,
            values: existing,
        };
        let data = serde_json::to_vec(&row)?;
        let compressed = crate::storage::value_compress::compress(&data);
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
        let mut existing = HashMap::new();
        if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
                existing = row.values;
            }
        }

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = existing.get_mut(k) {
                    apply_update_operation_to_value(existing_val, &op)?;
                }
            } else {
                existing.insert(k.clone(), v.clone());
            }
        }

        let row = Row {
            key,
            values: existing,
        };
        let data = serde_json::to_vec(&row)?;
        let compressed = crate::storage::value_compress::compress(&data);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        ns.remove(key.to_le_bytes())?;
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (_key_bytes, value_bytes) in ns.iter()? {
            let decrypted = self.maybe_decrypt(value_bytes);
            let decompressed = crate::storage::value_compress::decompress(&decrypted);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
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
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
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
    value: &mut Value,
    op: &crate::protocol::UpdateOperation,
) -> PksResult<()> {
    use crate::protocol::UpdateOperation;

    let result = match op {
        UpdateOperation::Set(v) => Some(v.clone()),
        UpdateOperation::Unset => {
            // Unset 无法在此处直接删除 key，返回 Null 标记
            Some(Value::Null)
        }
        UpdateOperation::Add(v) => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) + v;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        UpdateOperation::Sub(v) => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) - v;
                if new_val < 0.0 {
                    return Err(PksError::ValidationError("数值不能为负".into()));
                }
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        UpdateOperation::Mul(v) => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) * v;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        UpdateOperation::Div(v) => {
            if *v == 0.0 {
                return Err(PksError::ValidationError("除数不能为零".into()));
            }
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) / v;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        UpdateOperation::Inc => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) + 1.0;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        UpdateOperation::Dec => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) - 1.0;
                if new_val < 0.0 {
                    return Err(PksError::ValidationError("数值不能为负".into()));
                }
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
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
            filters.iter().all(|(key, val)| match row.values.get(key) {
                Some(row_val) => match parse_filter(key, val) {
                    FilterOp::Eq(ref v) => row_val == v,
                    FilterOp::Ne(ref v) => row_val != v,
                    FilterOp::Gt(n) => row_val.as_f64().map_or(false, |f| f > n),
                    FilterOp::Gte(n) => row_val.as_f64().map_or(false, |f| f >= n),
                    FilterOp::Lt(n) => row_val.as_f64().map_or(false, |f| f < n),
                    FilterOp::Lte(n) => row_val.as_f64().map_or(false, |f| f <= n),
                    FilterOp::In(ref arr) => arr.iter().any(|v| row_val == v),
                    FilterOp::Nin(ref arr) => !arr.iter().any(|v| row_val == v),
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
                    FilterOp::Regex(ref pattern) => {
                        // Simple regex: delegate to wildcard-like matching for common patterns
                        // Full regex support requires the `regex` crate (optional)
                        row_val.as_str().map_or(false, |s| {
                            // Basic check: if pattern starts with ^ and ends with $, do contains match
                            let p = pattern.trim_start_matches('^').trim_end_matches('$');
                            s.contains(p) || s.starts_with(p) || s.ends_with(p)
                        })
                    }
                    FilterOp::Not(conditions) => !conditions
                        .iter()
                        .all(|(k, op)| row.values.get(k).map_or(false, |v| eval_filter_op(v, op))),
                    FilterOp::Or(condition_groups) => condition_groups.iter().any(|conditions| {
                        conditions.iter().all(|(k, op)| {
                            row.values.get(k).map_or(false, |v| eval_filter_op(v, op))
                        })
                    }),
                    FilterOp::And(condition_groups) => condition_groups.iter().all(|conditions| {
                        conditions.iter().all(|(k, op)| {
                            row.values.get(k).map_or(false, |v| eval_filter_op(v, op))
                        })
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

/// Evaluate a single filter op against a value. Used by Or/And/Not compound operators.
pub fn eval_filter_op(v: &Value, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(ref ev) => v == ev,
        FilterOp::Ne(ref ev) => v != ev,
        FilterOp::Gt(n) => v.as_f64().map_or(false, |f| f > *n),
        FilterOp::Gte(n) => v.as_f64().map_or(false, |f| f >= *n),
        FilterOp::Lt(n) => v.as_f64().map_or(false, |f| f < *n),
        FilterOp::Lte(n) => v.as_f64().map_or(false, |f| f <= *n),
        FilterOp::In(ref arr) => arr.iter().any(|av| v == av),
        FilterOp::Nin(ref arr) => !arr.iter().any(|av| v == av),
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
        FilterOp::Regex(ref pattern) => {
            let p = pattern.trim_start_matches('^').trim_end_matches('$');
            v.as_str().map_or(false, |s| s.contains(p))
        }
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
        .map(|mut row| {
            row.values = row
                .values
                .into_iter()
                .filter(|(k, _)| field_list.iter().any(|f| f == k))
                .collect();
            row
        })
        .collect()
}
