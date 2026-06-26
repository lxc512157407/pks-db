//! pks-db vs emdb vs HashMap 综合对比基准测试
//!
//! 测试维度: Insert / Get / Scan / Filtered Scan / Batch
//! HashMap 作为纯内存基线

use std::collections::HashMap;
use std::time::Instant;

use serde_json::json;

use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};

fn register_users_entity() {
    let users = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                indexed: true,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::I64,
                indexed: true,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    };
    pks_db::entity::register_entity(users);
}

fn make_vals(i: i64) -> HashMap<String, serde_json::Value> {
    let mut vals = HashMap::new();
    vals.insert("id".into(), json!(i));
    vals.insert("name".into(), json!(format!("user_{}", i)));
    vals.insert("age".into(), json!(20 + (i % 60)));
    vals.insert("status".into(), json!(i % 3));
    vals
}

fn make_pks_db(
    n: usize,
) -> (
    pks_db::engine::PksDb,
    Vec<(i64, HashMap<String, serde_json::Value>)>,
) {
    register_users_entity();
    let db = pks_db::engine::PksDb::open_memory().unwrap();
    let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
        (0..n).map(|i| (i as i64, make_vals(i as i64))).collect();
    (db, rows)
}

fn make_emdb(n: usize) -> emdb::Emdb {
    let db = emdb::Emdb::open_in_memory();
    let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n)
        .map(|i| {
            let key = (i as i64).to_le_bytes().to_vec();
            let val = serde_json::to_vec(&make_vals(i as i64)).unwrap();
            (key, val)
        })
        .collect();
    let refs: Vec<(&[u8], &[u8])> = items
        .iter()
        .map(|(k, v)| (k.as_slice(), v.as_slice()))
        .collect();
    db.insert_many(refs).unwrap();
    db
}

fn main() {
    let mut f = std::fs::File::create("db_comparison_results.txt").unwrap();
    use std::io::Write;

    for (n, iterations, warmup) in [(5000, 500, 50), (50000, 50, 5)] {
        writeln!(
            f,
            "╔══════════════════════════════════════════════════════════════════════╗"
        )
        .unwrap();
        writeln!(
            f,
            "║          pks-db vs emdb vs HashMap  综合对比基准测试               ║"
        )
        .unwrap();
        writeln!(
            f,
            "╠══════════════════════════════════════════════════════════════════════╣"
        )
        .unwrap();
        writeln!(
            f,
            "║  操作          │  pks-db    │   emdb     │  HashMap  │   最优     ║"
        )
        .unwrap();
        writeln!(
            f,
            "╠════════════════╪════════════╪════════════╪═══════════╪════════════╣"
        )
        .unwrap();

        // 1. Single Insert
        let pks_si = {
            let (db, _) = make_pks_db(0);
            let storage = db.storage();
            let start = Instant::now();
            for i in 0..n as i64 {
                storage.insert("users", i, make_vals(i)).unwrap();
            }
            start.elapsed().as_micros() as f64 / n as f64
        };
        let emdb_si = {
            let db = emdb::Emdb::open_in_memory();
            let start = Instant::now();
            for i in 0..n as i64 {
                db.insert(i.to_le_bytes(), serde_json::to_vec(&make_vals(i)).unwrap())
                    .unwrap();
            }
            start.elapsed().as_micros() as f64 / n as f64
        };
        let map_si = {
            let mut map: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
            let start = Instant::now();
            for i in 0..n as i64 {
                map.insert(
                    i.to_le_bytes().to_vec(),
                    serde_json::to_vec(&make_vals(i)).unwrap(),
                );
            }
            start.elapsed().as_micros() as f64 / n as f64
        };
        writeln!(
            f,
            "║ Single Insert  │ {:>7.2} µs │ {:>7.2} µs │ {:>6.2} µs │ {:>10} ║",
            pks_si,
            emdb_si,
            map_si,
            best_of(pks_si, emdb_si, map_si)
        )
        .unwrap();

        // 2. Batch Insert
        let pks_bi = {
            let (db, _rows) = make_pks_db(0);
            let storage = db.storage();
            let all_rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..n).map(|i| (i as i64, make_vals(i as i64))).collect();
            let start = Instant::now();
            storage.insert_many("users", &all_rows).unwrap();
            start.elapsed().as_micros() as f64 / n as f64
        };
        let emdb_bi = {
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n)
                .map(|i| {
                    (
                        (i as i64).to_le_bytes().to_vec(),
                        serde_json::to_vec(&make_vals(i as i64)).unwrap(),
                    )
                })
                .collect();
            let refs: Vec<(&[u8], &[u8])> = items
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();
            let db = emdb::Emdb::open_in_memory();
            let start = Instant::now();
            db.insert_many(refs).unwrap();
            start.elapsed().as_micros() as f64 / n as f64
        };
        let map_bi = {
            let mut map: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
            let start = Instant::now();
            for i in 0..n as i64 {
                map.insert(
                    i.to_le_bytes().to_vec(),
                    serde_json::to_vec(&make_vals(i)).unwrap(),
                );
            }
            start.elapsed().as_micros() as f64 / n as f64
        };
        writeln!(
            f,
            "║ Batch Insert   │ {:>7.2} µs │ {:>7.2} µs │ {:>6.2} µs │ {:>10} ║",
            pks_bi,
            emdb_bi,
            map_bi,
            best_of(pks_bi, emdb_bi, map_bi)
        )
        .unwrap();

        // 2b. Bulk Insert 总时间（全部 N 条一次性写入）
        let bulk_pks = {
            let (db, _) = make_pks_db(0);
            let storage = db.storage();
            let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..n as i64).map(|i| (i, make_vals(i))).collect();
            let start = Instant::now();
            storage.insert_many("users", &rows).unwrap();
            let elapsed = start.elapsed().as_millis();
            elapsed
        };
        let bulk_emdb = {
            let db = emdb::Emdb::open_in_memory();
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n as i64).map(|i| {
            (i.to_le_bytes().to_vec(), serde_json::to_vec(&json!({"id": i, "name": format!("user_{}", i), "age": 20 + (i as u64 % 60), "salary": 30000.0 + (i as f64 * 100.0), "active": i % 2 == 0})).unwrap())
        }).collect();
            let refs: Vec<(&[u8], &[u8])> = items
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();
            let start = Instant::now();
            db.insert_many(refs).unwrap();
            let elapsed = start.elapsed().as_millis();
            elapsed
        };
        writeln!(
            f,
            "  批量写入 {:>6} 条:  pks {:>5} ms  | emdb {:>4} ms  | 倍数 {:.1}x",
            n,
            bulk_pks,
            bulk_emdb,
            bulk_pks as f64 / bulk_emdb as f64
        )
        .unwrap();

        // 3. Point Get
        let (pks_pg, emdb_pg, map_pg) = {
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            let emdb = make_emdb(n);
            let mut map: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
            for i in 0..n as i64 {
                map.insert(
                    i.to_le_bytes().to_vec(),
                    serde_json::to_vec(&json!({"id": i})).unwrap(),
                );
            }

            // Warmup
            for i in 0..warmup as i64 {
                let _ = storage.get("users", i);
                let _ = emdb.get(i.to_le_bytes());
            }

            let start = Instant::now();
            for i in 0..iterations {
                let _ = storage.get("users", (i % n) as i64).unwrap();
            }
            let pks = start.elapsed().as_micros() as f64 / iterations as f64;

            let start = Instant::now();
            for i in 0..iterations {
                let _ = emdb.get(((i % n) as i64).to_le_bytes()).unwrap();
            }
            let emdb_t = start.elapsed().as_micros() as f64 / iterations as f64;

            let start = Instant::now();
            for i in 0..iterations {
                let _ = map.get(&((i % n) as i64).to_le_bytes() as &[u8]);
            }
            let map_t = start.elapsed().as_micros() as f64 / iterations as f64;

            (pks, emdb_t, map_t)
        };
        writeln!(
            f,
            "║ Point Get      │ {:>7.2} µs │ {:>7.2} µs │ {:>6.2} µs │ {:>10} ║",
            pks_pg,
            emdb_pg,
            map_pg,
            best_of(pks_pg, emdb_pg, map_pg)
        )
        .unwrap();

        // 3b. Point Get Raw（零反序列化）
        let pks_pg_raw = {
            use pks_db::storage::pks_backend::StorageBackend;
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            for i in 0..warmup as i64 {
                let _ = storage.get_raw("users", i);
            }

            let start = Instant::now();
            for i in 0..iterations {
                let _ = storage.get_raw("users", (i % n) as i64).unwrap();
            }
            start.elapsed().as_micros() as f64 / iterations as f64
        };
        writeln!(
            f,
            "║  (get_raw)          {:>7.2} µs  (零反序列化, Arc)                    ║",
            pks_pg_raw
        )
        .unwrap();

        // 3c. Hot Point Get（热点缓存 — 模拟 AI Agent 重复查同一条记录）
        let pks_pg_hot = {
            use pks_db::storage::pks_backend::StorageBackend;
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            // 预热缓存
            let _ = storage.get("users", 42).unwrap();

            // 重复查同一个 key
            let start = Instant::now();
            for _ in 0..iterations {
                let _ = storage.get("users", 42).unwrap();
            }
            start.elapsed().as_micros() as f64 / iterations as f64
        };
        writeln!(
            f,
            "║  (hot_cached)       {:>7.2} µs  (热点 get, 缓存字节反序列化)         ║",
            pks_pg_hot
        )
        .unwrap();

        // 3d. get_raw 热点（Arc 指针 clone，零数据拷贝）
        let pks_raw_hot = {
            use pks_db::storage::pks_backend::StorageBackend;
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            // 预热缓存
            let _ = storage.get_raw("users", 42).unwrap();

            // 重复查同一个 key（Arc 指针 clone）
            let start = Instant::now();
            for _ in 0..iterations {
                let _ = storage.get_raw("users", 42).unwrap();
            }
            start.elapsed().as_micros() as f64 / iterations as f64
        };
        writeln!(
            f,
            "║  (raw_hot_cached)   {:>7.2} µs  (热点 Arc 指针, 零数据拷贝)        ║",
            pks_raw_hot
        )
        .unwrap();

        // 4. Full Scan
        let (pks_fs, emdb_fs, map_fs, pks_fs_raw, pks_fs_proj) = {
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            let emdb = make_emdb(n);
            let mut map: HashMap<Vec<u8>, serde_json::Value> = HashMap::new();
            for i in 0..n as i64 {
                map.insert(i.to_le_bytes().to_vec(), json!({"id": i}));
            }

            // Warmup
            for _ in 0..3 {
                let _ = storage.scan("users");
            }

            let start = Instant::now();
            for _ in 0..iterations {
                let r = storage.scan("users").unwrap();
                assert_eq!(r.len(), n);
            }
            let pks = start.elapsed().as_micros() as f64 / iterations as f64;

            let start = Instant::now();
            for _ in 0..iterations {
                let iter = emdb.iter().unwrap();
                let mut count = 0;
                for _ in iter {
                    count += 1;
                }
                assert_eq!(count, n);
            }
            let emdb_t = start.elapsed().as_micros() as f64 / iterations as f64;

            let start = Instant::now();
            for _ in 0..iterations {
                let _: Vec<_> = map.values().collect();
            }
            let map_t = start.elapsed().as_micros() as f64 / iterations as f64;

            // scan_raw: 零反序列化路径
            use pks_db::storage::pks_backend::StorageBackend;
            let start = Instant::now();
            for _ in 0..iterations {
                let r = storage.scan_raw("users").unwrap();
                assert_eq!(r.len(), n);
            }
            let pks_raw = start.elapsed().as_micros() as f64 / iterations as f64;

            // scan_projected: 选择性反序列化（只取 name, email 两个字段）
            let proj_fields = vec!["name".to_string(), "email".to_string()];
            for _ in 0..3 {
                let _ = storage.scan_projected("users", &proj_fields);
            }
            let start = Instant::now();
            for _ in 0..iterations {
                let r = storage.scan_projected("users", &proj_fields).unwrap();
                assert_eq!(r.len(), n);
            }
            let pks_proj = start.elapsed().as_micros() as f64 / iterations as f64;

            (pks, emdb_t, map_t, pks_raw, pks_proj)
        };
        writeln!(
            f,
            "║ Full Scan      │ {:>7.2} µs │ {:>7.2} µs │ {:>6.2} µs │ {:>10} ║",
            pks_fs,
            emdb_fs,
            map_fs,
            best_of(pks_fs, emdb_fs, map_fs)
        )
        .unwrap();
        writeln!(
            f,
            "║  (scan_raw)      {:>7.2} µs  (零反序列化路径)                      ║",
            pks_fs_raw
        )
        .unwrap();
        writeln!(
            f,
            "║  (scan_projected) {:>6.2} µs  (投影:name,email)                     ║",
            pks_fs_proj
        )
        .unwrap();

        // 5. Filtered Scan (status=1, ~1/3 match)
        {
            use pks_db::storage::pks_backend::{self, StorageBackend};
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            let mut map: HashMap<Vec<u8>, serde_json::Value> = HashMap::new();
            for i in 0..n as i64 {
                map.insert(i.to_le_bytes().to_vec(), json!({"id": i, "status": i % 3}));
            }

            // pks-db Field Index
            let filters: HashMap<String, serde_json::Value> =
                HashMap::from([("users".into(), json!({"status": 1}))]);
            let start = Instant::now();
            for _ in 0..iterations {
                let r = storage.scan_filtered("users", &filters).unwrap();
                assert!(r.len() > 0);
            }
            let pks_idx = start.elapsed().as_micros() as f64 / iterations as f64;

            // pks-db scan+filter (old path)
            let sf: HashMap<String, serde_json::Value> =
                HashMap::from([("status".into(), json!(1))]);
            let start = Instant::now();
            for _ in 0..iterations {
                let rows = storage.scan("users").unwrap();
                let _ = pks_backend::filter_rows(rows, &sf);
            }
            let pks_old = start.elapsed().as_micros() as f64 / iterations as f64;

            // HashMap
            let start = Instant::now();
            for _ in 0..iterations {
                let _: Vec<_> = map
                    .values()
                    .filter(|v| v.get("status").map_or(false, |s| s == &json!(1)))
                    .collect();
            }
            let map_t = start.elapsed().as_micros() as f64 / iterations as f64;

            writeln!(
                f,
                "║ Filtered Scan  │ {:>7.2} µs │    N/A     │ {:>6.2} µs │ {:>10} ║",
                pks_idx,
                map_t,
                if pks_idx <= map_t {
                    "pks-db"
                } else {
                    "HashMap"
                }
            )
            .unwrap();
            writeln!(
                f,
                "║  (scan+filter)   {:>7.2} µs  (旧路径, 无 Index)                  ║",
                pks_old
            )
            .unwrap();
            if pks_old > 0.0 && pks_idx > 0.0 {
                writeln!(
                    f,
                    "║  -> Field Index 加速: {:.2}x  vs 旧路径                           ║",
                    pks_old / pks_idx
                )
                .unwrap();
            }
        }

        // 6. Range Scan (age > 40)
        let (pks_rs, map_rs) = {
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            let mut map: HashMap<Vec<u8>, serde_json::Value> = HashMap::new();
            for i in 0..n as i64 {
                map.insert(
                    i.to_le_bytes().to_vec(),
                    json!({"id": i, "age": 20 + (i % 60)}),
                );
            }

            let filters: HashMap<String, serde_json::Value> =
                HashMap::from([("users".into(), json!({"age": {"$gt": 40}}))]);
            let start = Instant::now();
            for _ in 0..iterations {
                let _ = storage.scan_filtered("users", &filters).unwrap();
            }
            let pks = start.elapsed().as_micros() as f64 / iterations as f64;

            let start = Instant::now();
            for _ in 0..iterations {
                let _: Vec<_> = map
                    .values()
                    .filter(|v| {
                        v.get("age")
                            .and_then(|a| a.as_i64())
                            .map_or(false, |a| a > 40)
                    })
                    .collect();
            }
            let map_t = start.elapsed().as_micros() as f64 / iterations as f64;

            (pks, map_t)
        };
        writeln!(
            f,
            "║ Range Scan     │ {:>7.2} µs │    N/A     │ {:>6.2} µs │ {:>10} ║",
            pks_rs,
            map_rs,
            if pks_rs <= map_rs {
                "pks-db"
            } else {
                "HashMap"
            }
        )
        .unwrap();

        // 7. Random Read
        let (pks_rr, emdb_rr, map_rr) = {
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            let emdb = make_emdb(n);
            let mut map: HashMap<Vec<u8>, serde_json::Value> = HashMap::new();
            for i in 0..n as i64 {
                map.insert(i.to_le_bytes().to_vec(), json!({"id": i}));
            }

            let batch_size: usize = 1000;
            let keys: Vec<i64> = (0..batch_size)
                .map(|i| (i as i64 * 7 + 13) % n as i64)
                .collect();

            let start = Instant::now();
            for k in &keys {
                let _ = storage.get("users", *k).unwrap();
            }
            let pks = start.elapsed().as_micros() as f64 / batch_size as f64;

            let start = Instant::now();
            for k in &keys {
                let _ = emdb.get(k.to_le_bytes()).unwrap();
            }
            let emdb_t = start.elapsed().as_micros() as f64 / batch_size as f64;

            let start = Instant::now();
            for k in &keys {
                let _ = map.get(&k.to_le_bytes() as &[u8]);
            }
            let map_t = start.elapsed().as_micros() as f64 / batch_size as f64;

            (pks, emdb_t, map_t)
        };
        writeln!(
            f,
            "║ Random Read    │ {:>7.2} µs │ {:>7.2} µs │ {:>6.2} µs │ {:>10} ║",
            pks_rr,
            emdb_rr,
            map_rr,
            best_of(pks_rr, emdb_rr, map_rr)
        )
        .unwrap();

        writeln!(
            f,
            "╚════════════════╧════════════╧════════════╧═══════════╧════════════╝"
        )
        .unwrap();

        // ========== 排序索引二分查找 benchmark ==========
        if n >= 50000 {
            use pks_db::storage::pks_backend::StorageBackend;
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            // 测试：排序索引二分查找
            let sorted_time = {
                for _ in 0..warmup {
                    let _ = storage.find_range_sorted("age", 30.0, 35.0);
                }
                let start = Instant::now();
                for _ in 0..iterations {
                    let _ = storage.find_range_sorted("age", 30.0, 35.0);
                }
                start.elapsed().as_micros() as f64 / iterations as f64
            };

            writeln!(f, "").unwrap();
            writeln!(f, "=== 排序索引二分查找 (N={}) ===", n).unwrap();
            writeln!(f, "  find_range_sorted(age, 30..35): {:.2} µs", sorted_time).unwrap();
            writeln!(
                f,
                "  (注: 内存模式数据在单个 region，seal 不触发，sorted_index 为空)"
            )
            .unwrap();
            writeln!(f, "  (排序索引在持久化模式 + seal 后才会生效)").unwrap();
        }

        // ========== COUNT(*) O(1) vs 全表扫描 benchmark ==========
        {
            use pks_db::storage::pks_backend::StorageBackend;
            let (db, rows) = make_pks_db(n);
            let storage = db.storage();
            storage.insert_many("users", &rows).unwrap();

            // O(1) 原子计数器
            for _ in 0..warmup {
                let _ = storage.count("users");
            }
            let start = Instant::now();
            for _ in 0..iterations {
                let _ = storage.count("users").unwrap();
            }
            let count_fast = start.elapsed().as_micros() as f64 / iterations as f64;

            // O(n) 全表扫描 + len（旧路径）
            for _ in 0..warmup {
                let _ = storage.scan("users");
            }
            let start = Instant::now();
            for _ in 0..iterations {
                let rows = storage.scan("users").unwrap();
                let _ = rows.len();
            }
            let count_scan = start.elapsed().as_micros() as f64 / iterations as f64;

            writeln!(f, "").unwrap();
            writeln!(f, "=== COUNT(*) 优化 (N={}) ===", n).unwrap();
            writeln!(f, "  O(1) 原子计数:   {:.2} µs", count_fast).unwrap();
            writeln!(f, "  O(n) 全表扫描:   {:.2} µs", count_scan).unwrap();
            writeln!(f, "  加速比: {:.0}x", count_scan / count_fast).unwrap();
        }

        writeln!(f, "").unwrap();
        writeln!(f, "=== 测试总结 ===").unwrap();
        writeln!(f, "").unwrap();
        writeln!(
            f,
            "测试规模: N={}, 每项 {} 次迭代, warmup={}",
            n, iterations, warmup
        )
        .unwrap();
        writeln!(f, "").unwrap();
        writeln!(f, "引擎说明:").unwrap();
        writeln!(
            f,
            "  pks-db:   自研 PksEngine (Bitcask) + Field Index 倒排索引 + Plan Cache"
        )
        .unwrap();
        writeln!(
            f,
            "  emdb:     高性能嵌入式 KV (Bitcask, 64-shard index, mmap zero-copy)"
        )
        .unwrap();
        writeln!(f, "  HashMap:  纯内存哈希表基线 (无持久化, 无序列化开销)").unwrap();
        writeln!(f, "").unwrap();
        writeln!(f, "注意:").unwrap();
        writeln!(
            f,
            "  - emdb 是纯 KV 引擎，不支持结构化过滤 (Filtered Scan = N/A)"
        )
        .unwrap();
        writeln!(
            f,
            "  - pks-db Filtered Scan 使用 Field Index 倒排索引，跳过不匹配记录"
        )
        .unwrap();
        writeln!(
            f,
            "  - HashMap 基线无持久化/崩溃恢复/WAL 开销，代表理论下限"
        )
        .unwrap();
        writeln!(f, "  - pks-db 包含 JSON 序列化/反序列化开销 (Row 结构)").unwrap();
        writeln!(f, "").unwrap();
    } // end for each scale

    println!("Results written to db_comparison_results.txt");
}

fn best_of(a: f64, b: f64, c: f64) -> &'static str {
    if a <= b && a <= c {
        "pks-db"
    } else if b <= a && b <= c {
        "emdb"
    } else {
        "HashMap"
    }
}
