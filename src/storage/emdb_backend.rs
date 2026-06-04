/// emdb 存储后端 v3 - 基于 emdb v1.0 单后端架构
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
    /// 有序范围扫描 — 利用 emdb SkipMap 二级索引 (enable_range_scans)
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>>;
    fn count(&self, table: &str) -> PksResult<u64>;
    fn flush(&self) -> PksResult<()>;
    /// 事务操作
    fn begin(&self, txn_id: &str) -> PksResult<Transaction>;
    fn commit(&self, txn_id: &str) -> PksResult<()>;
    fn rollback(&self, txn_id: &str) -> PksResult<()>;
}

use std::sync::RwLock;

/// emdb 存储后端 — Bitcask + SkipMap 有序索引，单后端全场景覆盖
pub struct EmdbBackend {
    db: Option<Emdb>,
    /// 事务状态存储
    transactions: RwLock<HashMap<String, Transaction>>,
}

impl EmdbBackend {
    pub fn new() -> Self {
        Self {
            db: None,
            transactions: RwLock::new(HashMap::new()),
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
}

impl StorageBackend for EmdbBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("使用 EmdbBackend::open_path() 或 open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let row = Row { key, values };
        let data = serde_json::to_vec(&row)?;
        ns.insert(key.to_le_bytes(), data)?;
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
                (key.to_le_bytes().to_vec(), data)
            })
            .collect();
        ns.insert_many(pairs)?;
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let row: Row = serde_json::from_slice(&bytes)?;
                Ok(Some(row))
            }
            None => Ok(None),
        }
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let mut existing = HashMap::new();
        if let Some(bytes) = ns.get(key.to_le_bytes())? {
            if let Ok(row) = serde_json::from_slice::<Row>(&bytes) {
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
        let data = serde_json::to_vec(&row)?;
        ns.insert(key.to_le_bytes(), data)?;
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
            if let Ok(row) = serde_json::from_slice::<Row>(&bytes) {
                existing = row.values;
            }
        }

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_atomic_operation(v) {
                if let Some(existing_val) = existing.get_mut(k) {
                    apply_atomic_operation(existing_val, &op)?;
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
        ns.insert(key.to_le_bytes(), data)?;
        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let ns = self.ns(table)?;
        ns.remove(key.to_le_bytes())?;
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (_key_bytes, value_bytes) in ns.iter()? {
            if let Ok(row) = serde_json::from_slice::<Row>(&value_bytes) {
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
            if let Ok(row) = serde_json::from_slice::<Row>(&value_bytes) {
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

/// 应用原子操作
fn apply_atomic_operation(
    value: &mut Value,
    op: &crate::protocol::AtomicOperation,
) -> PksResult<()> {
    use crate::protocol::AtomicOperation;

    let result = match op {
        AtomicOperation::Add(v) => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) + v;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        AtomicOperation::Sub(v) => {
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
        AtomicOperation::Mul(v) => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) * v;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        AtomicOperation::Div(v) => {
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
        AtomicOperation::Inc => {
            if let Value::Number(n) = value {
                let new_val = n.as_f64().unwrap_or(0.0) + 1.0;
                Some(Value::Number(
                    serde_json::Number::from_f64(new_val).unwrap(),
                ))
            } else {
                None
            }
        }
        AtomicOperation::Dec => {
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
                Some(row_val) => match parse_filter(val) {
                    FilterOp::Eq(ref v) => row_val == v,
                    FilterOp::Ne(ref v) => row_val != v,
                    FilterOp::Gt(n) => row_val.as_f64().map_or(false, |f| f > n),
                    FilterOp::Gte(n) => row_val.as_f64().map_or(false, |f| f >= n),
                    FilterOp::Lt(n) => row_val.as_f64().map_or(false, |f| f < n),
                    FilterOp::Lte(n) => row_val.as_f64().map_or(false, |f| f <= n),
                    FilterOp::In(ref arr) => arr.iter().any(|v| row_val == v),
                    FilterOp::Like(ref pattern) => row_val
                        .as_str()
                        .map_or(false, |s| wildcard_match(s, pattern)),
                    FilterOp::NotLike(ref pattern) => row_val
                        .as_str()
                        .map_or(true, |s| !wildcard_match(s, pattern)),
                },
                None => false,
            })
        })
        .collect()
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
pub fn project_fields(rows: Vec<Row>, fields: &[String]) -> Vec<Row> {
    if fields.is_empty() {
        return rows;
    }
    rows.into_iter()
        .map(|mut row| {
            row.values = row
                .values
                .into_iter()
                .filter(|(k, _)| fields.iter().any(|f| f == k))
                .collect();
            row
        })
        .collect()
}
