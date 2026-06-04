/// emdb 存储后端 - Bitcask 架构，mmap + hash index，零 SQL
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::protocol::{FilterOp, parse_filter};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use parking_lot::RwLock;

/// 行数据
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub key: i64,
    pub values: HashMap<String, Value>,
}

/// 存储后端 trait（与 redb_backend 相同接口）
pub trait StorageBackend: Send + Sync {
    fn open(&self, path: &Path) -> PksResult<()>;
    fn create_table(&self, entity: &EntityDef) -> PksResult<()>;
    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()>;
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>>;
    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()>;
    fn delete(&self, table: &str, key: i64) -> PksResult<()>;
    fn scan(&self, table: &str) -> PksResult<Vec<Row>>;
    fn count(&self, table: &str) -> PksResult<u64>;
}

/// emdb 存储后端实现
pub struct EmdbBackend {
    db: Arc<RwLock<Option<emdb::Emdb>>>,
}

impl EmdbBackend {
    pub fn new() -> Self {
        Self { db: Arc::new(RwLock::new(None)) }
    }

    /// 打开内存数据库
    pub fn open_memory() -> Self {
        let db = emdb::Emdb::open_in_memory();
        Self { db: Arc::new(RwLock::new(Some(db))) }
    }

    fn table_key(&self, table: &str, id: i64) -> String {
        format!("{}:{}", table, id)
    }

    fn with_db<F, T>(&self, f: F) -> PksResult<T>
    where
        F: FnOnce(&emdb::Emdb) -> PksResult<T>,
    {
        let guard = self.db.read();
        let db = guard.as_ref().ok_or_else(|| PksError::DatabaseError("数据库未打开".into()))?;
        f(db)
    }
}

impl StorageBackend for EmdbBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        let db = emdb::Emdb::open(path)?;
        *self.db.write() = Some(db);
        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        // emdb 无 schema，直接注册到实体图谱
        crate::entity::register_entity(entity.clone());
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.with_db(|db| {
            let row = Row { key, values };
            let data = serde_json::to_vec(&row)?;
            db.insert(self.table_key(table, key).as_str(), data.as_slice())?;
            Ok(())
        })
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        self.with_db(|db| {
            let key_str = self.table_key(table, key);
            match db.get(key_str.as_str())? {
                Some(bytes) => {
                    let row: Row = serde_json::from_slice(&bytes)?;
                    Ok(Some(row))
                }
                None => Ok(None),
            }
        })
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.with_db(|db| {
            let key_str = self.table_key(table, key);
            // 读取现有值
            let mut existing = Row { key, values: HashMap::new() };
            if let Some(bytes) = db.get(key_str.as_str())? {
                if let Ok(row) = serde_json::from_slice::<Row>(&bytes) {
                    existing = row;
                }
            }
            // 合并更新
            for (k, v) in values {
                existing.values.insert(k, v);
            }
            let data = serde_json::to_vec(&existing)?;
            db.insert(key_str.as_str(), data.as_slice())?;
            Ok(())
        })
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.with_db(|db| {
            db.remove(self.table_key(table, key).as_str())?;
            Ok(())
        })
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.with_db(|db| {
            let prefix = format!("{}:", table);
            let mut rows = Vec::new();
            for item in db.iter()? {
                let (key_bytes, value_bytes) = item;
                let key_str = std::str::from_utf8(&key_bytes).unwrap_or("");
                if key_str.starts_with(&prefix) {
                    if let Ok(row) = serde_json::from_slice::<Row>(value_bytes.as_ref()) {
                        rows.push(row);
                    }
                }
            }
            rows.sort_by_key(|r| r.key);
            Ok(rows)
        })
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.with_db(|db| {
            let prefix = format!("{}:", table);
            let mut count = 0u64;
            for item in db.iter()? {
                let (key_bytes, _) = item;
                let key_str = std::str::from_utf8(&key_bytes).unwrap_or("");
                if key_str.starts_with(&prefix) {
                    count += 1;
                }
            }
            Ok(count)
        })
    }
}

/// 在内存中过滤行数据（与 redb_backend 相同）
pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
    if filters.is_empty() { return rows; }
    rows.into_iter()
        .filter(|row| {
            filters.iter().all(|(key, val)| {
                match row.values.get(key) {
                    Some(row_val) => match parse_filter(val) {
                        FilterOp::Eq(ref v) => row_val == v,
                        FilterOp::Ne(ref v) => row_val != v,
                        FilterOp::Gt(n) => row_val.as_f64().map_or(false, |f| f > n),
                        FilterOp::Gte(n) => row_val.as_f64().map_or(false, |f| f >= n),
                        FilterOp::Lt(n) => row_val.as_f64().map_or(false, |f| f < n),
                        FilterOp::Lte(n) => row_val.as_f64().map_or(false, |f| f <= n),
                        FilterOp::In(ref arr) => arr.iter().any(|v| row_val == v),
                        FilterOp::Like(ref pattern) => row_val.as_str().map_or(false, |s| wildcard_match(s, pattern)),
                        FilterOp::NotLike(ref pattern) => row_val.as_str().map_or(true, |s| !wildcard_match(s, pattern)),
                    },
                    None => false,
                }
            })
        })
        .collect()
}

fn wildcard_match(s: &str, pattern: &str) -> bool {
    if !pattern.contains('%') && !pattern.contains('_') { return s == pattern; }
    let mut si = 0;
    let mut pi = 0;
    let s_bytes = s.as_bytes();
    let p_bytes = pattern.as_bytes();
    while si < s_bytes.len() && pi < p_bytes.len() {
        match p_bytes[pi] {
            b'%' => { pi += 1; if pi == p_bytes.len() { return true; } while si < s_bytes.len() { if wildcard_match(&s[si..], &pattern[pi..]) { return true; } si += 1; } return false; }
            b'_' => { si += 1; pi += 1; }
            pc => { if s_bytes[si] != pc { return false; } si += 1; pi += 1; }
        }
    }
    while pi < p_bytes.len() && p_bytes[pi] == b'%' { pi += 1; }
    si == s_bytes.len() && pi == p_bytes.len()
}

/// 投影字段
pub fn project_fields(rows: Vec<Row>, fields: &[String]) -> Vec<Row> {
    if fields.is_empty() { return rows; }
    rows.into_iter()
        .map(|mut row| { row.values = row.values.into_iter().filter(|(k, _)| fields.iter().any(|f| f == k)).collect(); row })
        .collect()
}
