/// redb 瀛樺偍鍚庣 - 闆?SQL锛岀函 B-tree 鐩存帴鎿嶄綔
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::protocol::{FilterOp, parse_filter};
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use parking_lot::RwLock;

/// 琛屾暟鎹?#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub key: i64,
    pub values: HashMap<String, Value>,
}

/// 瀛樺偍鍚庣 trait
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

/// redb 瀛樺偍鍚庣瀹炵幇
pub struct RedbBackend {
    db: Arc<RwLock<Option<Database>>>,
}

impl RedbBackend {
    pub fn new() -> Self {
        Self { db: Arc::new(RwLock::new(None)) }
    }

    fn with_db<F, T>(&self, f: F) -> PksResult<T>
    where
        F: FnOnce(&Database) -> PksResult<T>,
    {
        let guard = self.db.read();
        let db = guard.as_ref().ok_or_else(|| PksError::DatabaseError("鏁版嵁搴撴湭鎵撳紑".into()))?;
        f(db)
    }
}

impl StorageBackend for RedbBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        let db = Database::create(path)?;
        *self.db.write() = Some(db);
        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        self.with_db(|db| {
            let txn = db.begin_write()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(&entity.table_name);
            txn.open_table(def)?;
            txn.commit()?;
            crate::entity::register_entity(entity.clone());
            Ok(())
        })
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.with_db(|db| {
            let txn = db.begin_write()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(table);
            let mut tbl = txn.open_table(def)?;
            let value_str = serde_json::to_string(&values)?;
            tbl.insert(key.to_string().as_str(), value_str.as_str())?;
            drop(tbl);
            txn.commit()?;
            Ok(())
        })
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        self.with_db(|db| {
            let txn = db.begin_read()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(table);
            let tbl = txn.open_table(def)?;
            match tbl.get(key.to_string().as_str())? {
                Some(val) => {
                    let json_str: String = val.value().to_string();
                    let values: HashMap<String, Value> = serde_json::from_str(&json_str)?;
                    Ok(Some(Row { key, values }))
                }
                None => Ok(None),
            }
        })
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.with_db(|db| {
            let txn = db.begin_write()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(table);
            let mut tbl = txn.open_table(def)?;

            let mut merged = HashMap::new();
            if let Some(existing) = tbl.get(key.to_string().as_str())? {
                let json_str: String = existing.value().to_string();
                if let Ok(existing_vals) = serde_json::from_str::<HashMap<String, Value>>(&json_str) {
                    merged = existing_vals;
                }
            }
            for (k, v) in values {
                merged.insert(k, v);
            }
            let value_str = serde_json::to_string(&merged)?;
            tbl.insert(key.to_string().as_str(), value_str.as_str())?;
            drop(tbl);
            txn.commit()?;
            Ok(())
        })
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.with_db(|db| {
            let txn = db.begin_write()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(table);
            let mut tbl = txn.open_table(def)?;
            tbl.remove(key.to_string().as_str())?;
            drop(tbl);
            txn.commit()?;
            Ok(())
        })
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.with_db(|db| {
            let txn = db.begin_read()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(table);
            let tbl = txn.open_table(def)?;
            let mut rows = Vec::new();
            for item in tbl.iter()? {
                let (k, v) = item?;
                let key_str: String = k.value().to_string();
                let val_str: String = v.value().to_string();
                if let (Ok(key), Ok(values)) = (key_str.parse::<i64>(), serde_json::from_str(&val_str)) {
                    rows.push(Row { key, values });
                }
            }
            Ok(rows)
        })
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.with_db(|db| {
            let txn = db.begin_read()?;
            let def: TableDefinition<&str, &str> = TableDefinition::new(table);
            let tbl = txn.open_table(def)?;
            Ok(tbl.len()?)
        })
    }
}

/// 鍦ㄥ唴瀛樹腑杩囨护琛屾暟鎹?pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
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

/// 鎶曞奖瀛楁
pub fn project_fields(rows: Vec<Row>, fields: &[String]) -> Vec<Row> {
    if fields.is_empty() { return rows; }
    rows.into_iter()
        .map(|mut row| { row.values = row.values.into_iter().filter(|(k, _)| fields.iter().any(|f| f == k)).collect(); row })
        .collect()
}
