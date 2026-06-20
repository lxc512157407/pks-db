/// emdb 瀛樺偍鍚庣 v3 - 鍩轰簬 emdb v1.0 鍗曞悗绔灦鏋?///
/// 鍐崇瓥璁板綍: 鍒犻櫎 redb 鍚庣锛宔mdb 寮€鍚?enable_range_scans(true) 鍚告敹 redb 鏈夊簭鏌ヨ鑳藉姏
/// - emdb SkipMap (crossbeam_skiplist) = 鏃犻攣骞跺彂鏈夊簭绱㈠紩锛岀瓑浠蜂簬 redb B-tree 鐨勮兘鍔?/// - Bitcask 鏋侀€熻鍐?+ SkipMap 鏈夊簭杩唬 = 涓€涓悗绔鐩栧叏閮ㄥ満鏅?/// - 闆剁淮鎶ゆ垚鏈? 鍗曞悗绔€佸崟渚濊禆銆佸崟浠ｇ爜璺緞
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use emdb::{Emdb, EmdbBuilder, Namespace};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// 琛屾暟鎹?#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub key: i64,
    pub values: HashMap<String, Value>,
}

/// 浜嬪姟鐘舵€?#[derive(Debug, Clone, PartialEq)]
pub enum TransactionStatus {
    Active,
    Committed,
    RolledBack,
}

/// 浜嬪姟涓婁笅鏂?#[derive(Debug, Clone)]
pub struct Transaction {
    pub txn_id: String,
    pub status: TransactionStatus,
    pub snapshot: HashMap<String, Vec<u8>>,
}

/// 瀛樺偍鍚庣 trait 鈥?鍗曞悗绔?emdb 瀹炵幇
pub trait StorageBackend: Send + Sync {
    fn open(&self, path: &Path) -> PksResult<()>;
    fn create_table(&self, entity: &EntityDef) -> PksResult<()>;
    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()>;
    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()>;
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>>;
    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()>;
    /// 鍘熷瓙鏇存柊锛堜簨鍔′腑浣跨敤锛?    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()>;
    fn delete(&self, table: &str, key: i64) -> PksResult<()>;
    fn scan(&self, table: &str) -> PksResult<Vec<Row>>;
    /// 鏈夊簭鑼冨洿鎵弿 鈥?鍒╃敤 emdb SkipMap 浜岀骇绱㈠紩 (enable_range_scans)
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>>;
    fn count(&self, table: &str) -> PksResult<u64>;
    fn flush(&self) -> PksResult<()>;
    /// 浜嬪姟鎿嶄綔
    fn begin(&self, txn_id: &str) -> PksResult<Transaction>;
    fn commit(&self, txn_id: &str) -> PksResult<()>;
    fn rollback(&self, txn_id: &str) -> PksResult<()>;
}

use std::sync::RwLock;

/// emdb 瀛樺偍鍚庣 鈥?Bitcask + SkipMap 鏈夊簭绱㈠紩锛屽崟鍚庣鍏ㄥ満鏅鐩?pub struct EmdbBackend {
    db: Option<Emdb>,
    /// 浜嬪姟鐘舵€佸瓨鍌?    transactions: RwLock<HashMap<String, Transaction>>,
}

impl EmdbBackend {
    pub fn new() -> Self {
        Self {
            db: None,
            transactions: RwLock::new(HashMap::new()),
        }
    }

    /// 鎵撳紑鍐呭瓨鏁版嵁搴擄紙enable_range_scans 寮€鍚?SkipMap 鏈夊簭绱㈠紩锛?    pub fn open_memory() -> Self {
        let db = EmdbBuilder::new()
            .enable_range_scans(true)
            .build()
            .expect("emdb 鍐呭瓨鏁版嵁搴撳垱寤哄け璐?);
        Self {
            db: Some(db),
            transactions: RwLock::new(HashMap::new()),
        }
    }

    /// 鎵撳紑鎸佷箙鍖栨暟鎹簱锛坋nable_range_scans + group commit锛?    pub fn open_path(path: &Path) -> PksResult<Self> {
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
            .ok_or_else(|| PksError::DatabaseError("鏁版嵁搴撴湭鎵撳紑".into()))
    }

    /// 鑾峰彇琛ㄧ殑 Namespace锛坋mdb v1.0 Focus - Arc 鍏变韩锛孋lone 寤変环锛?    fn ns(&self, table: &str) -> PksResult<Namespace> {
        Ok(self.db()?.namespace(table)?)
    }

    /// 灏嗗綋鍓嶈鏁版嵁淇濆瓨鍒版椿璺冧簨鍔＄殑蹇収涓紙鐢ㄤ簬鍥炴粴锛?    fn save_to_snapshot(&self, table: &str, key: i64, ns: &Namespace) -> PksResult<()> {
        let snapshot_key = format!("{}:{}", table, key);

        // 鍏堟鏌ユ槸鍚︽湁娲昏穬浜嬪姟涓斿揩鐓т腑涓嶅瓨鍦ㄨ key
        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            })
        };

        if !has_active {
            return Ok(());
        }

        // 鑾峰彇褰撳墠鍊?        let old_bytes = match ns.get(key.to_le_bytes())? {
            Some(bytes) => bytes,
            None => return Ok(()),
        };

        // 鐢ㄥ啓閿佷繚瀛樺埌蹇収
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key.clone(), old_bytes.clone());
            }
        }
        Ok(())
    }
}

impl StorageBackend for EmdbBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("浣跨敤 EmdbBackend::open_path() 鎴?open_memory()")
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
        ns.insert(key.to_le_bytes(), compressed)?;
        Ok(())
    }

    /// 鎵归噺鎻掑叆 - emdb insert_many 鍗曟 writer-lock + 鍗曟 pwrite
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
                (key.to_le_bytes().to_vec(), compressed)
            })
            .collect();
        ns.insert_many(pairs)?;
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let decompressed = crate::storage::value_compress::decompress(&bytes);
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
            let decompressed = crate::storage::value_compress::decompress(&bytes);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
                existing = row.values;
            }
        }

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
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
        ns.insert(key.to_le_bytes(), compressed)?;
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
            let decompressed = crate::storage::value_compress::decompress(&bytes);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
                existing = row.values;
            }
        }

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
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
        ns.insert(key.to_le_bytes(), compressed)?;
        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
        self.save_to_snapshot(table, key, &ns)?;

        ns.remove(key.to_le_bytes())?;
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (_key_bytes, value_bytes) in ns.iter()? {
            let decompressed = crate::storage::value_compress::decompress(&value_bytes);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
                rows.push(row);
            }
        }
        rows.sort_by_key(|r| r.key);
        Ok(rows)
    }

    /// 鏈夊簭鑼冨洿鎵弿 鈥?鍒╃敤 emdb SkipMap 浜岀骇绱㈠紩锛屽ぉ鐒舵湁搴忥紝鏃犻渶棰濆鎺掑簭
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let range = start.to_le_bytes().to_vec()..end.to_le_bytes().to_vec();
        let mut rows = Vec::new();
        for (_key_bytes, value_bytes) in ns.range_iter(range)? {
            let decompressed = crate::storage::value_compress::decompress(&value_bytes);
            if let Ok(row) = serde_json::from_slice::<Row>(&decompressed) {
                rows.push(row);
            }
        }
        // SkipMap 宸叉寜 key 鏈夊簭杩斿洖锛屾棤闇€棰濆鎺掑簭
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
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 宸插瓨鍦?,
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
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("浜嬪姟 {} 涓嶅瓨鍦?, txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 鐘舵€佹棤鏁?,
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
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("浜嬪姟 {} 涓嶅瓨鍦?, txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 鐘舵€佹棤鏁?,
                txn_id
            )));
        }

        // 鎭㈠蹇収鏁版嵁
        for (key, bytes) in &txn.snapshot {
            let (table, key_val) = parse_snapshot_key(key);
            let ns = self.ns(table)?;
            ns.insert(key_val.to_le_bytes(), bytes.clone())?;
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}

/// 搴旂敤鏇存柊鎿嶄綔锛堝叕鍏卞嚱鏁帮紝渚?bitcask_backend 澶嶇敤锛?pub fn apply_update_operation_to_value(
    value: &mut Value,
    op: &crate::protocol::UpdateOperation,
) -> PksResult<()> {
    use crate::protocol::UpdateOperation;

    let result = match op {
        UpdateOperation::Set(v) => Some(v.clone()),
        UpdateOperation::Unset => {
            // Unset 鏃犳硶鍦ㄦ澶勭洿鎺ュ垹闄?key锛岃繑鍥?Null 鏍囪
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
                    return Err(PksError::ValidationError("鏁板€间笉鑳戒负璐?.into()));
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
                return Err(PksError::ValidationError("闄ゆ暟涓嶈兘涓洪浂".into()));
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
                    return Err(PksError::ValidationError("鏁板€间笉鑳戒负璐?.into()));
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
        Err(PksError::ValidationError("涓嶆敮鎸佺殑鍘熷瓙鎿嶄綔绫诲瀷".into()))
    }
}

/// 瑙ｆ瀽蹇収閿?fn parse_snapshot_key(key: &str) -> (&str, i64) {
    let parts: Vec<&str> = key.split(':').collect();
    if parts.len() >= 2 {
        if let Ok(k) = parts[1].parse::<i64>() {
            return (parts[0], k);
        }
    }
    ("", 0)
}

/// 鍦ㄥ唴瀛樹腑杩囨护琛屾暟鎹?pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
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
                    // 瀛楁涓嶅瓨鍦ㄦ椂锛屼粎 IsNull(true) 杩斿洖 true
                    matches!(parse_filter(key, val), FilterOp::IsNull(true))
                }
            })
        })
        .collect()
}

/// Evaluate a single filter op against a value. Used by Or/And/Not compound operators.
fn eval_filter_op(v: &Value, op: &FilterOp) -> bool {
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

/// 鎶曞奖瀛楁
pub fn project_fields(
    rows: Vec<Row>,
    fields: &HashMap<String, Vec<String>>,
    table: &str,
) -> Vec<Row> {
    // 鑾峰彇鎸囧畾琛ㄧ殑瀛楁鍒楄〃
    let field_list = match fields.get(table) {
        Some(f) if !f.is_empty() => f,
        _ => return rows, // 鏃犳寚瀹氬瓧娈靛垯杩斿洖鍏ㄩ儴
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
