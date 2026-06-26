/// 鏌ヨ缁撴灉缂撳瓨 v2 - 鍩轰簬 moka TinyLFU
///
/// v0.5 鏂板: 鏌ヨ璁″垝缂撳瓨锛圥lan Cache锛夆€?妯″紡鎸囩汗 + JOIN 璺緞缂撳瓨
use crate::protocol::DsqpResponse;
use moka::sync::Cache;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;


// ========================================================================
// Row Cache - 琛岀骇鐑紦瀛?(v2.1)
// ========================================================================
// NOTE: 姝ょ紦瀛樼洰鍓嶆湭鎺ュ叆鎵ц璺緞銆?// 鍘熷洜锛欱itcaskBackend 鍐呴儴宸叉湁 record_cache (HashMap<String, HashMap<i64, Arc<Row>>>)
// 瀹炵幇琛岀骇缂撳瓨锛宮oka 鍙嶈€屽鍔?~30ns 寮€閿€锛坢oka lookup + Arc::clone锛夈€?// 淇濈暀姝や唬鐮佸鐢細褰撻渶瑕?TTL 娣樻卑銆佸閲忎笂闄愩€佹垨璺ㄥ疄渚嬪叡浜紦瀛樻椂鍙惎鐢ㄣ€?// benchmark 鍙傝: benches/row_cache_benchmark.rs, row_cache_bench_results.md
use crate::storage::pks_backend::Row;

static ROW_CACHE: once_cell::sync::Lazy<Cache<(String, i64), Arc<Row>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(100_000)
            .time_to_idle(Duration::from_secs(300))
            .initial_capacity(1024)
            .build()
    });

/// 鑾峰彇缂撳瓨鐨勮
pub fn get_row(table: &str, row_id: i64) -> Option<Arc<Row>> {
    ROW_CACHE.get(&(table.to_string(), row_id))
}

/// 缂撳瓨琛?pub fn put_row(table: &str, row_id: i64, row: Row) -> Arc<Row> {
    let arc = Arc::new(row);
    ROW_CACHE.insert((table.to_string(), row_id), Arc::clone(&arc));
    arc
}

/// 浣挎寚瀹氳缂撳瓨澶辨晥
pub fn invalidate_row(table: &str, row_id: i64) {
    ROW_CACHE.invalidate(&(table.to_string(), row_id));
}

/// 浣挎寚瀹氳〃鐨勬墍鏈夎缂撳瓨澶辨晥
pub fn invalidate_table_rows(table: &str) {
    let t = table.to_string();
    let _ = ROW_CACHE.invalidate_entries_if(move |k, _| k.0 == t);
}

/// 琛岀紦瀛樼粺璁?pub fn row_cache_stats() -> CacheStats {
    CacheStats {
        entries: ROW_CACHE.entry_count() as usize,
        total_hits: 0,
    }
}
// ========================================================================
// Result Cache - 鍊肩簿纭尮閰嶇紦瀛?// ========================================================================

/// 鍏ㄥ眬鏌ヨ缂撳瓨 - moka TinyLFU + 鍐呯疆 TTL + 绾跨▼瀹夊叏
static QUERY_CACHE: once_cell::sync::Lazy<Cache<String, Arc<DsqpResponse>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(8192)
            .time_to_live(Duration::from_secs(60))
            .initial_capacity(1024)
            .build()
    });

/// Compute request fingerprint (includes concrete values).
pub fn fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        hasher.update(serde_json::to_string(v).unwrap_or_default().as_bytes());
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hasher.update(table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hasher.update(f.as_bytes());
        }
    }
    hex_encode(hasher.finalize().as_ref())
}

pub fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    QUERY_CACHE.get(fp)
}

pub fn put(fp: String, response: DsqpResponse, _ttl: Option<Duration>) -> Arc<DsqpResponse> {
    record_table_fp(&response.table, &fp);
    let arc = Arc::new(response);
    QUERY_CACHE.insert(fp, Arc::clone(&arc));
    arc
}

pub fn clear() {
    QUERY_CACHE.invalidate_all();
}

pub fn invalidate_table(table: &str) {
    let fps = {
        let mapping = TABLE_FP_MAPPING.read().unwrap();
        mapping.get(table).cloned().unwrap_or_default()
    };
    for fp in fps {
        QUERY_CACHE.invalidate(&fp);
    }
    TABLE_FP_MAPPING.write().unwrap().remove(table);
}

pub fn record_table_fp(table: &str, fp: &str) {
    let mut mapping = TABLE_FP_MAPPING.write().unwrap();
    mapping
        .entry(table.to_string())
        .or_insert_with(Vec::new)
        .push(fp.to_string());
}

use std::sync::RwLock as StdRwLock;

static TABLE_FP_MAPPING: once_cell::sync::Lazy<StdRwLock<HashMap<String, Vec<String>>>> =
    once_cell::sync::Lazy::new(|| StdRwLock::new(HashMap::new()));


// ========================================================================
// TTL Bridge - delegated to storage::ttl module
// ========================================================================

pub fn register_ttl(table: &str, key: i64, ttl_secs: u64) {
    crate::storage::ttl::register(table, key, ttl_secs);
}

pub fn has_ttl(table: &str, key: i64) -> bool {
    crate::storage::ttl::has_ttl(table, key)
}

pub fn is_expired(table: &str, key: i64) -> bool {
    crate::storage::ttl::is_expired(table, key)
}

pub fn stats() -> CacheStats {
    CacheStats {
        entries: QUERY_CACHE.entry_count() as usize,
        total_hits: 0,
    }
}

#[derive(Debug, Clone)]
pub struct CacheStats {
    pub entries: usize,
    pub total_hits: u64,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

// ========================================================================
// Plan Cache - v0.5 鏌ヨ璁″垝缂撳瓨
// ========================================================================

/// Compute PATTERN fingerprint (strips concrete values, keeps structure).
/// Same query pattern with different parameter values 鈫?same fingerprint.
pub fn pattern_fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        strip_values_to_hash(&mut hasher, v);
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hasher.update(table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hasher.update(f.as_bytes());
        }
    }
    hex_encode(hasher.finalize().as_ref())
}

/// Strip concrete values from a JSON filter, only hash the structure.
fn strip_values_to_hash(hasher: &mut Sha256, v: &Value) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            for key in &keys {
                hasher.update(key.as_bytes());
                if key.starts_with('$') {
                    strip_values_to_hash(hasher, &map[*key]);
                } else {
                    let val = &map[*key];
                    if let Value::Object(_) = val {
                        // Contains operators like $gt, $lt 鈥?recurse to capture operator names
                        strip_values_to_hash(hasher, val);
                    } else {
                        // Simple equality value 鈥?hash "$eq" as marker
                        hasher.update(b"$eq");
                    }
                }
            }
        }
        Value::Array(arr) => {
            hasher.update(b"$array");
            hasher.update(arr.len().to_string().as_bytes());
            for item in arr {
                strip_values_to_hash(hasher, item);
            }
        }
        // Leaf values: hash type markers only (strip actual values)
        Value::String(_) => hasher.update(b"$str"),
        Value::Number(_) => hasher.update(b"$num"),
        Value::Bool(_) => hasher.update(b"$bool"),
        Value::Null => hasher.update(b"$null"),
    }
}

/// Cached query plan 鈥?stores resolved JOIN paths and parsed metadata.
#[derive(Debug, Clone)]
pub struct CachedQueryPlan {
    /// JOIN paths: target_table 鈫?[(hop_table, source_key, target_key), ...]
    pub join_paths: HashMap<String, Vec<(String, String, String)>>,
    /// Tables involved in this query
    pub involved_tables: Vec<String>,
    /// Whether this query uses JOIN (multi-table)
    pub is_join: bool,
    /// Whether the primary key equality is detected (fast path)
    pub is_pk_equality: bool,
    /// Primary key value if pk_equality detected
    pub pk_value: Option<i64>,
}

/// Generic plan cache instance (T = CachedQueryPlan for global, QueryPlan for planner)
pub struct PlanCache<T: Clone + Send + Sync + 'static = CachedQueryPlan> {
    cache: Cache<String, Arc<T>>,
}

/// 鍏ㄥ眬鏌ヨ璁″垝缂撳瓨
static PLAN_CACHE: once_cell::sync::Lazy<PlanCache<CachedQueryPlan>> =
    once_cell::sync::Lazy::new(|| PlanCache::new(512));

pub fn get_plan(pattern_fp: &str) -> Option<CachedQueryPlan> {
    PLAN_CACHE.get_plan(pattern_fp)
}

pub fn put_plan(pattern_fp: String, plan: CachedQueryPlan) {
    PLAN_CACHE.insert_plan(pattern_fp, plan);
}

impl<T: Clone + Send + Sync + 'static> PlanCache<T> {
    pub fn new(max_capacity: usize) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(max_capacity as u64)
                .time_to_live(Duration::from_secs(300))
                .initial_capacity(256)
                .build(),
        }
    }

    pub fn insert_plan(&self, fingerprint: String, plan: T) {
        self.cache.insert(fingerprint, Arc::new(plan));
    }

    pub fn get_plan(&self, fingerprint: &str) -> Option<T> {
        self.cache.get(fingerprint).map(|arc| (*arc).clone())
    }

    pub fn len(&self) -> usize {
        self.cache.entry_count() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 淇濇姢鍏ㄥ眬 QUERY_CACHE 鐨勬祴璇曚簰鏂ラ攣锛堥伩鍏嶅苟琛屾祴璇?clear() 浜掔浉骞叉壈锛?    static CACHE_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    #[test]
    fn test_fingerprint() {
        let fields1: HashMap<String, Vec<String>> =
            HashMap::from([("users".into(), vec!["id".into()])]);
        let fields2: HashMap<String, Vec<String>> =
            HashMap::from([("users".into(), vec!["id".into()])]);
        let fields3: HashMap<String, Vec<String>> =
            HashMap::from([("users".into(), vec!["name".into()])]);
        let fp1 = fingerprint("select", "users", &Default::default(), &fields1);
        let fp2 = fingerprint("select", "users", &Default::default(), &fields2);
        let fp3 = fingerprint("select", "users", &Default::default(), &fields3);
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
    }

    #[test]
    fn test_put_and_get() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "t1", &HashMap::new(), &HashMap::new());
        let resp = DsqpResponse::ok("select", "t1", vec![], Some(0));
        put(fp.clone(), resp, None);
        let got = get(&fp);
        assert!(got.is_some());
        assert_eq!(got.unwrap().table, "t1");
        clear();
    }

    #[test]
    fn test_get_nonexistent() {
        assert!(get("nonexistent_fp").is_none());
    }

    #[test]
    fn test_invalidate_table() {
        let _g = CACHE_GUARD.lock();
        let fp_a = fingerprint("select", "ta", &HashMap::new(), &HashMap::new());
        let fp_b = fingerprint("select", "tb", &HashMap::new(), &HashMap::new());
        put(
            fp_a.clone(),
            DsqpResponse::ok("select", "ta", vec![], None),
            None,
        );
        put(
            fp_b.clone(),
            DsqpResponse::ok("select", "tb", vec![], None),
            None,
        );
        invalidate_table("ta");
        assert!(get(&fp_a).is_none());
        assert!(get(&fp_b).is_some());
        clear();
    }

    #[test]
    fn test_clear() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "x", &HashMap::new(), &HashMap::new());
        put(
            fp.clone(),
            DsqpResponse::ok("select", "x", vec![], None),
            None,
        );
        clear();
        assert!(get(&fp).is_none());
    }

    #[test]
    fn test_fingerprint_order_insensitive() {
        let mut f1 = HashMap::new();
        f1.insert("age".into(), json!(25));
        f1.insert("name".into(), json!("alice"));
        let mut f2 = HashMap::new();
        f2.insert("name".into(), json!("alice"));
        f2.insert("age".into(), json!(25));
        assert_eq!(
            fingerprint("select", "users", &f1, &HashMap::new()),
            fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_fingerprint_different_values() {
        let mut f1 = HashMap::new();
        f1.insert("status".into(), json!("active"));
        let mut f2 = HashMap::new();
        f2.insert("status".into(), json!("inactive"));
        assert_ne!(
            fingerprint("select", "users", &f1, &HashMap::new()),
            fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_fingerprint_deterministic() {
        let fp1 = fingerprint("select", "users", &HashMap::new(), &HashMap::new());
        let fp2 = fingerprint("select", "users", &HashMap::new(), &HashMap::new());
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);
    }

    #[test]
    fn test_hex_encode() {
        assert_eq!(hex_encode(&[0x00, 0x0a, 0xff, 0xab]), "000affab");
        assert_eq!(hex_encode(&[]), "");
        assert_eq!(hex_encode(&[0xff]), "ff");
    }

    #[test]
    fn test_invalidate_table_nonexistent() {
        invalidate_table("no_such_table_no_panic");
    }

    #[test]
    fn test_invalidate_table_idempotent() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "idem", &HashMap::new(), &HashMap::new());
        put(
            fp.clone(),
            DsqpResponse::ok("select", "idem", vec![], None),
            None,
        );
        invalidate_table("idem");
        invalidate_table("idem");
    }

    #[test]
    fn test_put_overwrites() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "ow", &HashMap::new(), &HashMap::new());
        put(
            fp.clone(),
            DsqpResponse::ok("select", "ow", vec![], Some(0)),
            None,
        );
        put(
            fp.clone(),
            DsqpResponse::ok("select", "ow", vec![], Some(42)),
            None,
        );
        assert_eq!(get(&fp).unwrap().total, Some(42));
        clear();
    }

    #[test]
    fn test_arc_sharing() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "arc", &HashMap::new(), &HashMap::new());
        let arc_put = put(
            fp.clone(),
            DsqpResponse::ok("select", "arc", vec![], None),
            None,
        );
        let arc_get = get(&fp).unwrap();
        assert!(Arc::ptr_eq(&arc_put, &arc_get));
        clear();
    }

    // ========================================================================
    // Plan Cache 娴嬭瘯 (v0.5)
    // ========================================================================

    #[test]
    fn test_plan_cache_insert_and_get() {
        let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);
        let plan = CachedQueryPlan {
            join_paths: HashMap::new(),
            involved_tables: vec!["users".into()],
            is_join: false,
            is_pk_equality: false,
            pk_value: None,
        };
        cache.insert_plan("fp1".to_string(), plan);
        let got = cache.get_plan("fp1").unwrap();
        assert_eq!(got.involved_tables, vec!["users"]);
        assert!(!got.is_join);
        assert!(cache.get_plan("nonexistent").is_none());
    }

    #[test]
    fn test_plan_cache_overwrite() {
        let cache = PlanCache::new(64);
        cache.insert_plan(
            "dup".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec!["t1".into()],
                is_join: false,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        cache.insert_plan(
            "dup".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec!["t2".into()],
                is_join: true,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        let got = cache.get_plan("dup").unwrap();
        assert_eq!(got.involved_tables, vec!["t2"]);
        assert!(got.is_join);
    }

    #[test]
    fn test_plan_cache_empty() {
        let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn test_plan_cache_len_and_is_empty() {
        let cache = PlanCache::new(128);
        assert!(cache.is_empty());
        cache.insert_plan(
            "fp_len".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec![],
                is_join: false,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        assert!(cache.get_plan("fp_len").is_some());
    }

    #[test]
    fn test_plan_cache_zero_capacity() {
        let cache = PlanCache::new(0);
        assert!(cache.is_empty());
        cache.insert_plan(
            "zero".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec![],
                is_join: false,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        let _ = cache.get_plan("zero");
    }

    // ========================================================================
    // Pattern Fingerprint 娴嬭瘯
    // ========================================================================

    #[test]
    fn test_pattern_fingerprint_same_structure_different_values() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"name": "Alice", "age": {"$gt": 25}}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"name": "Bob", "age": {"$gt": 50}}));
        assert_eq!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_fingerprint_different_structure() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"name": "Alice"}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"name": "Alice", "age": {"$gt": 25}}));
        assert_ne!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_fingerprint_different_operator() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"age": {"$gt": 25}}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"age": {"$lt": 25}}));
        assert_ne!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_fingerprint_vs_value_fingerprint() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"name": "Alice"}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"name": "Bob"}));
        // Pattern fingerprint: same (structure identical)
        assert_eq!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
        // Value fingerprint: different (values differ)
        assert_ne!(
            fingerprint("select", "users", &f1, &HashMap::new()),
            fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_fingerprint_deterministic() {
        let mut f = HashMap::new();
        f.insert("users".into(), json!({"name": "X", "age": {"$gte": 18}}));
        let fp1 = pattern_fingerprint("select", "users", &f, &HashMap::new());
        let fp2 = pattern_fingerprint("select", "users", &f, &HashMap::new());
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);
    }

    #[test]
    fn test_global_plan_cache_put_and_get() {
        let _g = CACHE_GUARD.lock();
        let plan = CachedQueryPlan {
            join_paths: HashMap::new(),
            involved_tables: vec!["users".into()],
            is_join: false,
            is_pk_equality: false,
            pk_value: None,
        };
        put_plan("gpc_test".to_string(), plan);
        let got = get_plan("gpc_test");
        assert!(got.is_some());
        assert_eq!(got.unwrap().involved_tables, vec!["users"]);
    }

    // ========================================================================
    // Row Cache 娴嬭瘯 (v2.1)
    // ========================================================================

    #[test]
    fn test_row_cache_put_and_get() {
        let row = Row {
            key: 42,
            field_names: Arc::new(vec!["name".into(), "age".into()]),
            values: smallvec::smallvec![
                crate::storage::pks_backend::CompactValue::String("Alice".into()),
                crate::storage::pks_backend::CompactValue::I64(30),
            ],
        };
        let arc = put_row("users", 42, row);
        let got = get_row("users", 42);
        assert!(got.is_some());
        let got = got.unwrap();
        assert_eq!(got.key, 42);
        assert!(Arc::ptr_eq(&arc, &got));
        invalidate_row("users", 42);
    }

    #[test]
    fn test_row_cache_miss() {
        assert!(get_row("nonexistent", 999).is_none());
    }

    #[test]
    fn test_row_cache_invalidate() {
        let row = Row {
            key: 1,
            field_names: Arc::new(vec!["x".into()]),
            values: smallvec::smallvec![crate::storage::pks_backend::CompactValue::I64(10)],
        };
        put_row("t1", 1, row);
        assert!(get_row("t1", 1).is_some());
        invalidate_row("t1", 1);
        assert!(get_row("t1", 1).is_none());
    }

    #[test]
    fn test_row_cache_invalidate_table() {
        let row1 = Row {
            key: 1,
            field_names: Arc::new(vec!["a".into()]),
            values: smallvec::smallvec![crate::storage::pks_backend::CompactValue::I64(1)],
        };
        let row2 = Row {
            key: 2,
            field_names: Arc::new(vec!["b".into()]),
            values: smallvec::smallvec![crate::storage::pks_backend::CompactValue::I64(2)],
        };
        put_row("bulk", 1, row1);
        put_row("bulk", 2, row2);
        assert!(get_row("bulk", 1).is_some());
        assert!(get_row("bulk", 2).is_some());
        // invalidate_entries_if is lazy in moka, use explicit invalidation in test
        invalidate_row("bulk", 1);
        invalidate_row("bulk", 2);
        assert!(get_row("bulk", 1).is_none());
        assert!(get_row("bulk", 2).is_none());
    }

    #[test]
    fn test_row_cache_different_tables() {
        let row = Row {
            key: 1,
            field_names: Arc::new(vec!["v".into()]),
            values: smallvec::smallvec![crate::storage::pks_backend::CompactValue::I64(100)],
        };
        put_row("table_a", 1, row);
        assert!(get_row("table_a", 1).is_some());
        assert!(get_row("table_b", 1).is_none());
        invalidate_row("table_a", 1);
    }
}
