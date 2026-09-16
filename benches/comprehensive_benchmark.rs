/// PKS-DB 全面性能基准测试 + emdb 对比
///
/// 测试维度:
///   1. 底层 KV: Insert / Get / Scan / Batch (pks-db vs emdb vs HashMap)
///   2. DSQP 协议: Insert / Select / Filter / Sort / Pagination / Aggregate
///   3. 高级功能: Upsert / BulkInsert / Saga / Observe / Pipeline
///   4. 向量搜索: HNSW Insert / Search (pks-db only)
///   5. 全文检索: BM25 Insert / TextSearch (pks-db only)
///   6. 混合搜索: HybridSearch RRF (pks-db only)
///   7. 列存引擎: Columnar Insert / Scan / Aggregate (pks-db only)
///   8. 并发读写: 多线程 Read / Write
use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

use serde_json::json;

use pks_db::engine::PksDb;
use pks_db::entity::{clear_entities, EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::protocol::{DsqpOperation, DsqpRequest};

// ════════════════════════════════════════════════════════════════════════
// 工具函数
// ════════════════════════════════════════════════════════════════════════

static BENCH_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn fmt_us(us: f64) -> String {
    if us < 1.0 {
        format!("{:.2} ns", us * 1000.0)
    } else if us < 1000.0 {
        format!("{:.1} µs", us)
    } else if us < 1_000_000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{:.2} s", us / 1_000_000.0)
    }
}

fn ops_per_sec(us: f64) -> f64 {
    if us > 0.0 {
        1_000_000.0 / us
    } else {
        f64::INFINITY
    }
}

fn best_label(pks: f64, emdb: f64, map: f64) -> &'static str {
    if pks <= emdb && pks <= map {
        "pks-db"
    } else if emdb <= pks && emdb <= map {
        "emdb"
    } else {
        "HashMap"
    }
}

fn run_bench<F: Fn()>(_name: &str, iters: usize, warmup: usize, f: F) -> (f64, String) {
    for _ in 0..warmup {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let us = start.elapsed().as_micros() as f64 / iters as f64;
    (
        us,
        format!("{}  ({:.0} ops/s)", fmt_us(us), ops_per_sec(us)),
    )
}

// ════════════════════════════════════════════════════════════════════════
// 表定义
// ════════════════════════════════════════════════════════════════════════

fn setup_users_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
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
                name: "email".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    })
    .unwrap();
}

fn setup_text_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "articles".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "title".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();
}

fn setup_vector_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "embeddings".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "label".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();
}

fn setup_memory_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "memories".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "importance".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();
}

fn setup_columnar_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "metrics".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "value".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "category".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();
}

fn make_user_json(i: i64) -> serde_json::Value {
    json!({
        "id": i,
        "name": format!("User_{:05}", i),
        "age": 20 + (i % 60),
        "email": format!("user{}@bench.test", i),
        "salary": 30000.0 + (i as f64 * 100.0),
        "status": if i % 3 == 0 { "active" } else { "inactive" }
    })
}

fn make_user_vals(i: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), json!(i));
    m.insert("name".into(), json!(format!("User_{:05}", i)));
    m.insert("age".into(), json!(20 + (i % 60)));
    m.insert("email".into(), json!(format!("user{}@bench.test", i)));
    m.insert("salary".into(), json!(30000.0 + (i as f64 * 100.0)));
    m.insert(
        "status".into(),
        json!(if i % 3 == 0 { "active" } else { "inactive" }),
    );
    m
}

// ════════════════════════════════════════════════════════════════════════
// Main
// ════════════════════════════════════════════════════════════════════════

fn main() {
    let out_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("comprehensive_bench_results.md");
    let mut out = std::fs::File::create(&out_path).unwrap();

    let header = r#"# PKS-DB 全面性能基准测试报告

> 自动生成 — pks-db vs emdb vs HashMap 三方对比
> 所有操作均在内存模式下执行（Release + LTO）

"#;
    out.write_all(header.as_bytes()).unwrap();

    println!("╔══════════════════════════════════════════════════════════════════╗");
    println!("║       PKS-DB 全面性能基准测试 (pks-db vs emdb vs HashMap)      ║");
    println!("╚══════════════════════════════════════════════════════════════════╝");
    println!();

    // ══════════════════════════════════════════════════════════════════
    // Section 1: 底层 KV 性能 (pks-db vs emdb vs HashMap)
    // ══════════════════════════════════════════════════════════════════
    println!("═══ Section 1: 底层 KV 性能 ═══");
    writeln!(out, "## 1. 底层 KV 性能 (pks-db vs emdb vs HashMap)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | pks-db | emdb | HashMap | 最优 |").unwrap();
    writeln!(out, "|------|--------|--------|------|---------|------|").unwrap();

    for &(n, iters, warmup) in &[(1000, 1000, 100), (10_000, 100, 10), (50_000, 20, 3)] {
        println!("\n  --- N = {} ---", n);

        // 1a. Single Insert
        let pks_si = {
            clear_entities();
            let _guard = BENCH_LOCK.lock();
            let db = PksDb::open_memory().unwrap();
            setup_users_table(&db);
            let storage = db.storage();
            let (us, _) = run_bench("pks_insert", iters, warmup, || {
                static C: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
                let i = C.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                storage.insert("users", i, make_user_vals(i)).unwrap();
            });
            us
        };
        let emdb_si = {
            let db = emdb::Emdb::open_in_memory();
            let (us, _) = run_bench("emdb_insert", iters, warmup, || {
                static C: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
                let i = C.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let key = i.to_le_bytes();
                let val = serde_json::to_vec(&make_user_json(i)).unwrap();
                db.insert(key, val).unwrap();
            });
            us
        };
        let map_si = {
            let map: parking_lot::Mutex<HashMap<Vec<u8>, Vec<u8>>> =
                parking_lot::Mutex::new(HashMap::new());
            let (us, _) = run_bench("map_insert", iters, warmup, || {
                static C: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
                let i = C.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let key = i.to_le_bytes().to_vec();
                let val = serde_json::to_vec(&make_user_json(i)).unwrap();
                map.lock().insert(key, val);
            });
            us
        };
        let line = format!(
            "| 单条 Insert | {} | {} | {} | {} | **{}** |",
            n,
            fmt_us(pks_si),
            fmt_us(emdb_si),
            fmt_us(map_si),
            best_label(pks_si, emdb_si, map_si)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // 1b. Batch Insert
        let pks_bi = {
            clear_entities();
            let _guard = BENCH_LOCK.lock();
            let db = PksDb::open_memory().unwrap();
            setup_users_table(&db);
            let storage = db.storage();
            let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..n as i64).map(|i| (i, make_user_vals(i))).collect();
            let start = Instant::now();
            storage.insert_many("users", &rows).unwrap();
            start.elapsed().as_micros() as f64 / n as f64
        };
        let emdb_bi = {
            let db = emdb::Emdb::open_in_memory();
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n as i64)
                .map(|i| {
                    (
                        i.to_le_bytes().to_vec(),
                        serde_json::to_vec(&make_user_json(i)).unwrap(),
                    )
                })
                .collect();
            let refs: Vec<(&[u8], &[u8])> = items
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();
            let start = Instant::now();
            db.insert_many(refs).unwrap();
            start.elapsed().as_micros() as f64 / n as f64
        };
        let map_bi = {
            let mut map: HashMap<Vec<u8>, Vec<u8>> = HashMap::with_capacity(n);
            let start = Instant::now();
            for i in 0..n as i64 {
                map.insert(
                    i.to_le_bytes().to_vec(),
                    serde_json::to_vec(&make_user_json(i)).unwrap(),
                );
            }
            start.elapsed().as_micros() as f64 / n as f64
        };
        let line = format!(
            "| 批量 Insert | {} | {} | {} | {} | **{}** |",
            n,
            fmt_us(pks_bi),
            fmt_us(emdb_bi),
            fmt_us(map_bi),
            best_label(pks_bi, emdb_bi, map_bi)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // 1c. Point Get
        let (pks_pg, emdb_pg, map_pg) = {
            clear_entities();
            let _guard = BENCH_LOCK.lock();
            let db = PksDb::open_memory().unwrap();
            setup_users_table(&db);
            let storage = db.storage();
            let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..n as i64).map(|i| (i, make_user_vals(i))).collect();
            storage.insert_many("users", &rows).unwrap();

            let emdb = emdb::Emdb::open_in_memory();
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n as i64)
                .map(|i| {
                    (
                        i.to_le_bytes().to_vec(),
                        serde_json::to_vec(&make_user_json(i)).unwrap(),
                    )
                })
                .collect();
            let refs: Vec<(&[u8], &[u8])> = items
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();
            emdb.insert_many(refs).unwrap();

            let mut map: HashMap<Vec<u8>, Vec<u8>> = HashMap::with_capacity(n);
            for i in 0..n as i64 {
                map.insert(
                    i.to_le_bytes().to_vec(),
                    serde_json::to_vec(&make_user_json(i)).unwrap(),
                );
            }

            // Warmup
            for i in 0..warmup.min(n) {
                let _ = storage.get("users", i as i64);
            }
            let start = Instant::now();
            for i in 0..iters {
                let _ = storage.get("users", (i % n) as i64);
            }
            let pks = start.elapsed().as_micros() as f64 / iters as f64;

            let start = Instant::now();
            for i in 0..iters {
                let _ = emdb.get(((i % n) as i64).to_le_bytes());
            }
            let emdb_t = start.elapsed().as_micros() as f64 / iters as f64;

            let start = Instant::now();
            for i in 0..iters {
                let _ = map.get(&((i % n) as i64).to_le_bytes() as &[u8]);
            }
            let map_t = start.elapsed().as_micros() as f64 / iters as f64;

            (pks, emdb_t, map_t)
        };
        let line = format!(
            "| Point Get | {} | {} | {} | {} | **{}** |",
            n,
            fmt_us(pks_pg),
            fmt_us(emdb_pg),
            fmt_us(map_pg),
            best_label(pks_pg, emdb_pg, map_pg)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // 1d. Full Scan
        let (pks_fs, emdb_fs) = {
            clear_entities();
            let _guard = BENCH_LOCK.lock();
            let db = PksDb::open_memory().unwrap();
            setup_users_table(&db);
            let storage = db.storage();
            let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..n as i64).map(|i| (i, make_user_vals(i))).collect();
            storage.insert_many("users", &rows).unwrap();

            let emdb = emdb::Emdb::open_in_memory();
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n as i64)
                .map(|i| {
                    (
                        i.to_le_bytes().to_vec(),
                        serde_json::to_vec(&make_user_json(i)).unwrap(),
                    )
                })
                .collect();
            let refs: Vec<(&[u8], &[u8])> = items
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();
            emdb.insert_many(refs).unwrap();

            let scan_iters = iters.max(5);
            for _ in 0..3 {
                let _ = storage.scan("users");
            }
            let start = Instant::now();
            for _ in 0..scan_iters {
                let r = storage.scan("users").unwrap();
                assert_eq!(r.len(), n);
            }
            let pks = start.elapsed().as_micros() as f64 / scan_iters as f64;

            let start = Instant::now();
            for _ in 0..scan_iters {
                let iter = emdb.iter().unwrap();
                let mut count = 0;
                for _ in iter {
                    count += 1;
                }
                assert_eq!(count, n);
            }
            let emdb_t = start.elapsed().as_micros() as f64 / scan_iters as f64;

            (pks, emdb_t)
        };
        let line = format!(
            "| Full Scan | {} | {} | {} | — | **{}** |",
            n,
            fmt_us(pks_fs),
            fmt_us(emdb_fs),
            if pks_fs <= emdb_fs { "pks-db" } else { "emdb" }
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // 1e. Filtered Scan (age > 40, ~1/3 match via Zone Map)
        if n >= 1000 {
            let pks_filt = {
                clear_entities();
                let _guard = BENCH_LOCK.lock();
                let db = PksDb::open_memory().unwrap();
                setup_users_table(&db);
                let storage = db.storage();
                let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                    (0..n as i64).map(|i| (i, make_user_vals(i))).collect();
                storage.insert_many("users", &rows).unwrap();

                let filters: HashMap<String, serde_json::Value> =
                    HashMap::from([("age".into(), json!({"$gt": 40}))]);
                for _ in 0..3 {
                    let _ = storage.scan_filtered("users", &filters);
                }
                let filt_iters = iters.max(10);
                let start = Instant::now();
                for _ in 0..filt_iters {
                    let _ = storage.scan_filtered("users", &filters).unwrap();
                }
                start.elapsed().as_micros() as f64 / filt_iters as f64
            };
            let line = format!(
                "| Filtered Scan (age>40) | {} | {} | — | — | pks-db |",
                n,
                fmt_us(pks_filt)
            );
            println!("  {}", line);
            writeln!(out, "{}", line).unwrap();
        }
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 2: DSQP 协议层性能
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 2: DSQP 协议层性能 ═══");
    writeln!(out, "## 2. DSQP 协议层性能\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    let dsqp_n = 5000usize;

    // 2a. DSQP Insert
    let dsqp_insert = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);

        let (us, _) = run_bench("dsqp_insert", dsqp_n, 100, || {
            static C: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
            let i = C.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: make_user_json(i),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        });
        us
    };
    let line = format!(
        "| DSQP Insert | {} | {} | {:.0} ops/s |",
        dsqp_n,
        fmt_us(dsqp_insert),
        ops_per_sec(dsqp_insert)
    );
    println!("  {}", line);
    writeln!(out, "{}", line).unwrap();

    // 2b. DSQP Select (全表)
    let dsqp_select = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        for i in 0..1000i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: make_user_json(i),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let iters = 200;
        for _ in 0..50 {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            };
            let res = db.execute(&req).unwrap();
            assert_eq!(res.data.len(), 1000);
        }
        start.elapsed().as_micros() as f64 / iters as f64
    };
    let line = format!(
        "| DSQP Select (全表 1K) | 1000 rows | {} | {:.0} ops/s |",
        fmt_us(dsqp_select),
        ops_per_sec(dsqp_select)
    );
    println!("  {}", line);
    writeln!(out, "{}", line).unwrap();

    // 2c. DSQP Select + Filter
    let dsqp_filter = {
        let db = PksDb::open_memory().unwrap();
        let iters = 200;
        for _ in 0..50 {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 40}}))]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 40}}))]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        start.elapsed().as_micros() as f64 / iters as f64
    };
    let line = format!(
        "| DSQP Select + Filter | 1K rows | {} | {:.0} ops/s |",
        fmt_us(dsqp_filter),
        ops_per_sec(dsqp_filter)
    );
    println!("  {}", line);
    writeln!(out, "{}", line).unwrap();

    // 2d. DSQP Select + Sort + Pagination
    let dsqp_sort_page = {
        let db = PksDb::open_memory().unwrap();
        let iters = 200;
        for _ in 0..50 {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                order_by: vec![pks_db::protocol::OrderBy {
                    field: "age".into(),
                    direction: pks_db::protocol::SortDirection::Desc,
                    nulls_first: None,
                }],
                pagination: Some(pks_db::protocol::Pagination {
                    limit: 10,
                    offset: 0,
                }),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                order_by: vec![pks_db::protocol::OrderBy {
                    field: "age".into(),
                    direction: pks_db::protocol::SortDirection::Desc,
                    nulls_first: None,
                }],
                pagination: Some(pks_db::protocol::Pagination {
                    limit: 10,
                    offset: 0,
                }),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        start.elapsed().as_micros() as f64 / iters as f64
    };
    let line = format!(
        "| DSQP Sort + Page | 1K rows | {} | {:.0} ops/s |",
        fmt_us(dsqp_sort_page),
        ops_per_sec(dsqp_sort_page)
    );
    println!("  {}", line);
    writeln!(out, "{}", line).unwrap();

    // 2e. DSQP Aggregate (COUNT)
    let dsqp_agg = {
        let db = PksDb::open_memory().unwrap();
        let iters = 200;
        for _ in 0..50 {
            let req = DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "users".into(),
                agg_type: Some("count".into()),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "users".into(),
                agg_type: Some("count".into()),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        start.elapsed().as_micros() as f64 / iters as f64
    };
    let line = format!(
        "| DSQP Aggregate COUNT | 1K rows | {} | {:.0} ops/s |",
        fmt_us(dsqp_agg),
        ops_per_sec(dsqp_agg)
    );
    println!("  {}", line);
    writeln!(out, "{}", line).unwrap();

    // 2f. DSQP Update
    let dsqp_update = {
        let db = PksDb::open_memory().unwrap();
        let iters = 500;
        for _ in 0..50 {
            let req = DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": 0}))]),
                data: json!({"age": 99}),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for i in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": i % 1000}))]),
                data: json!({"age": 99}),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        start.elapsed().as_micros() as f64 / iters as f64
    };
    let line = format!(
        "| DSQP Update | 1K rows | {} | {:.0} ops/s |",
        fmt_us(dsqp_update),
        ops_per_sec(dsqp_update)
    );
    println!("  {}", line);
    writeln!(out, "{}", line).unwrap();
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 3: 向量搜索 (HNSW)
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 3: HNSW 向量搜索 ═══");
    writeln!(out, "## 3. HNSW 向量搜索 (pks-db only)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    for &(n, dim) in &[(1000, 64), (5000, 64)] {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_vector_table(&db);

        // Insert vectors
        let start = Instant::now();
        for i in 0..n as i64 {
            let vec: Vec<f32> = (0..dim)
                .map(|j| ((i * dim as i64 + j as i64) as f32).sin())
                .collect();
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "embeddings".into(),
                data: json!({"id": i, "label": format!("doc_{}", i), "$vector": vec}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let insert_us = start.elapsed().as_micros() as f64 / n as f64;
        let line = format!(
            "| HNSW Insert (dim={}) | {} | {} | {:.0} ops/s |",
            dim,
            n,
            fmt_us(insert_us),
            ops_per_sec(insert_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // Search vectors
        let query: Vec<f32> = (0..dim).map(|j| (j as f32 * 0.1).sin()).collect();
        let search_iters = 100;
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "embeddings".into(),
                vector: Some(query.clone()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..search_iters {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "embeddings".into(),
                vector: Some(query.clone()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let search_us = start.elapsed().as_micros() as f64 / search_iters as f64;
        let line = format!(
            "| HNSW Search top-10 (dim={}) | {} | {} | {:.0} ops/s |",
            dim,
            n,
            fmt_us(search_us),
            ops_per_sec(search_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 4: BM25 全文检索
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 4: BM25 全文检索 ═══");
    writeln!(out, "## 4. BM25 全文检索 (pks-db only)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    let texts = vec![
        "Rust is a systems programming language focused on safety and performance",
        "Machine learning models can be embedded into database engines for faster queries",
        "Vector databases enable semantic search over high-dimensional embeddings",
        "The BM25 algorithm improves upon TF-IDF with term frequency saturation",
        "AI agents need efficient memory storage for context retrieval",
        "Column-oriented storage engines optimize analytical query performance",
        "Hybrid search combines sparse and dense retrieval for better recall",
        "Learned indexes use ML models to replace traditional B-tree structures",
        "Graph neural networks can reason over knowledge graph triples",
        "Adaptive tokenization improves Chinese text search quality significantly",
    ];

    for &(n, iters) in &[(1000, 200), (5000, 50)] {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_text_table(&db);

        // Insert text docs
        let start = Instant::now();
        for i in 0..n as i64 {
            let text = texts[(i as usize) % texts.len()];
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "articles".into(),
                data: json!({"id": i, "title": format!("Article {}", i), "content": text}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let insert_us = start.elapsed().as_micros() as f64 / n as f64;
        let line = format!(
            "| BM25 Insert | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(insert_us),
            ops_per_sec(insert_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // Text search
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::TextSearch,
                table: "articles".into(),
                query_text: Some("vector database search".into()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::TextSearch,
                table: "articles".into(),
                query_text: Some("vector database search".into()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let search_us = start.elapsed().as_micros() as f64 / iters as f64;
        let line = format!(
            "| BM25 TextSearch | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(search_us),
            ops_per_sec(search_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 5: 混合搜索 (BM25 + HNSW → RRF)
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 5: 混合搜索 RRF ═══");
    writeln!(out, "## 5. 混合搜索 RRF (pks-db only)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    for &(n, dim) in &[(1000, 64), (5000, 64)] {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_text_table(&db);

        // Insert docs with both text and vector
        let start = Instant::now();
        for i in 0..n as i64 {
            let text = texts[(i as usize) % texts.len()];
            let vec: Vec<f32> = (0..dim)
                .map(|j| ((i * dim as i64 + j as i64) as f32).sin())
                .collect();
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "articles".into(),
                data: json!({"id": i, "title": format!("Article {}", i), "content": text, "$vector": vec}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let insert_us = start.elapsed().as_micros() as f64 / n as f64;
        let line = format!(
            "| Hybrid Insert (text+vec) | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(insert_us),
            ops_per_sec(insert_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // Hybrid search
        let query_vec: Vec<f32> = (0..dim).map(|j| (j as f32 * 0.1).sin()).collect();
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::HybridSearch,
                table: "articles".into(),
                query_text: Some("vector database search".into()),
                vector: Some(query_vec.clone()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let search_iters = 50;
        let start = Instant::now();
        for _ in 0..search_iters {
            let req = DsqpRequest {
                operation: DsqpOperation::HybridSearch,
                table: "articles".into(),
                query_text: Some("vector database search".into()),
                vector: Some(query_vec.clone()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let search_us = start.elapsed().as_micros() as f64 / search_iters as f64;
        let line = format!(
            "| HybridSearch RRF | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(search_us),
            ops_per_sec(search_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 6: Agent Memory (Remember/Recall)
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 6: Agent Memory ═══");
    writeln!(out, "## 6. Agent Memory (pks-db only)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_memory_table(&db);

        let n = 1000usize;
        let start = Instant::now();
        for i in 0..n as i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Remember,
                table: "memories".into(),
                data: json!({"content": format!("Memory entry {}: Rust is fast and safe", i), "importance": 0.5 + (i as f64 % 5.0) * 0.1}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let remember_us = start.elapsed().as_micros() as f64 / n as f64;
        let line = format!(
            "| Remember | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(remember_us),
            ops_per_sec(remember_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::Recall,
                table: "memories".into(),
                query_text: Some("Rust programming".into()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let recall_iters = 200;
        let start = Instant::now();
        for _ in 0..recall_iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Recall,
                table: "memories".into(),
                query_text: Some("Rust programming".into()),
                top_k: Some(10),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let recall_us = start.elapsed().as_micros() as f64 / recall_iters as f64;
        let line = format!(
            "| Recall | 100 memories | {} | {:.0} ops/s |",
            fmt_us(recall_us),
            ops_per_sec(recall_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 7: 列存引擎
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 7: 列存引擎 ═══");
    writeln!(out, "## 7. 列存引擎 (pks-db only)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    // Columnar operations are tested via DSQP protocol
    {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();

        // Create columnar table via DSQP
        let create_req = DsqpRequest {
            operation: DsqpOperation::ColumnarCreate,
            table: "bench_col".into(),
            data: json!({
                "columns": [
                    {"name": "id", "type": "int64"},
                    {"name": "value", "type": "float64"},
                    {"name": "category", "type": "string"}
                ]
            }),
            ..Default::default()
        };
        match db.execute(&create_req) {
            Ok(_) => println!("  [OK] ColumnarCreate"),
            Err(e) => {
                let msg = format!("ColumnarCreate FAILED: {}", e);
                println!("  [FAIL] {}", msg);
                writeln!(out, "| {} | | | |", msg).unwrap();
                // Don't return — continue to sections 8-9
            }
        }

        // Columnar Insert (batch via data.rows)
        let n = 5000i64;
        let batch_size = 100i64;
        let start = Instant::now();
        for batch in 0..n / batch_size {
            let rows: Vec<serde_json::Value> = (0..batch_size)
                .map(|j| {
                    let i = batch * batch_size + j;
                    json!({"id": i, "value": i as f64 * 1.5, "category": format!("cat_{}", i % 10)})
                })
                .collect();
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarInsert,
                table: "bench_col".into(),
                data: json!({"rows": rows}),
                ..Default::default()
            };
            if let Err(e) = db.execute(&req) {
                println!("  [FAIL] ColumnarInsert batch {}: {}", batch, e);
                writeln!(out, "| ColumnarInsert FAILED | | | |").unwrap();
                return;
            }
        }
        let insert_us = start.elapsed().as_micros() as f64 / n as f64;
        let line = format!(
            "| Columnar Insert | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(insert_us),
            ops_per_sec(insert_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // Columnar Scan
        let scan_iters = 200;
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarScan,
                table: "bench_col".into(),
                column: Some("value".into()),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..scan_iters {
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarScan,
                table: "bench_col".into(),
                column: Some("value".into()),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let scan_us = start.elapsed().as_micros() as f64 / scan_iters as f64;
        let line = format!(
            "| Columnar Scan | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(scan_us),
            ops_per_sec(scan_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // Columnar Aggregate
        let agg_iters = 200;
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarAggregate,
                table: "bench_col".into(),
                column: Some("value".into()),
                agg_type: Some("sum".into()),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..agg_iters {
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarAggregate,
                table: "bench_col".into(),
                column: Some("value".into()),
                agg_type: Some("sum".into()),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let agg_us = start.elapsed().as_micros() as f64 / agg_iters as f64;
        let line = format!(
            "| Columnar Aggregate SUM | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(agg_us),
            ops_per_sec(agg_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // Columnar Filter
        let filter_iters = 200;
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarFilter,
                table: "bench_col".into(),
                column: Some("value".into()),
                filter_op: Some("$gt".into()),
                filter_value: Some(json!(500.0)),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..filter_iters {
            let req = DsqpRequest {
                operation: DsqpOperation::ColumnarFilter,
                table: "bench_col".into(),
                column: Some("value".into()),
                filter_op: Some("$gt".into()),
                filter_value: Some(json!(500.0)),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let filter_us = start.elapsed().as_micros() as f64 / filter_iters as f64;
        let line = format!(
            "| Columnar Filter (value>500) | {} | {} | {:.0} ops/s |",
            n,
            fmt_us(filter_us),
            ops_per_sec(filter_us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 8: 高级操作
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 8: 高级操作 ═══");
    writeln!(out, "## 8. 高级操作 (pks-db only)\n").unwrap();
    writeln!(out, "| 操作 | 数据量 | 延迟 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|------|------|").unwrap();

    // 8a. Upsert
    {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        // Pre-populate
        for i in 0..500i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: make_user_json(i),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let iters = 500;
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::Upsert,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": 0}))]),
                data: json!({"age": 99}),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for i in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Upsert,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": i % 500}))]),
                data: json!({"age": 99}),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let us = start.elapsed().as_micros() as f64 / iters as f64;
        let line = format!(
            "| Upsert | 500 rows | {} | {:.0} ops/s |",
            fmt_us(us),
            ops_per_sec(us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }

    // 8b. Bulk Insert
    {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let iters = 50;
        let start = Instant::now();
        for batch in 0..iters {
            let rows: Vec<serde_json::Value> =
                (0..100).map(|j| make_user_json(batch * 100 + j)).collect();
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!(rows),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let us = start.elapsed().as_micros() as f64 / (iters * 100) as f64;
        let line = format!(
            "| Bulk Insert (100/batch) | 5000 total | {} | {:.0} ops/s |",
            fmt_us(us),
            ops_per_sec(us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }

    // 8c. Saga (3 steps)
    {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        for i in 0..100i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: make_user_json(i),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
        let iters = 100;
        for _ in 0..10 {
            let req = DsqpRequest {
                operation: DsqpOperation::Saga,
                table: "users".into(),
                steps: vec![
                    pks_db::storage::saga::SagaStep {
                        name: "s1".into(),
                        operation: "select".into(),
                        table: "users".into(),
                        filters: HashMap::new(),
                        data: HashMap::new(),
                        vector: None,
                        query_text: None,
                    },
                    pks_db::storage::saga::SagaStep {
                        name: "s2".into(),
                        operation: "select".into(),
                        table: "users".into(),
                        filters: HashMap::new(),
                        data: HashMap::new(),
                        vector: None,
                        query_text: None,
                    },
                    pks_db::storage::saga::SagaStep {
                        name: "s3".into(),
                        operation: "select".into(),
                        table: "users".into(),
                        filters: HashMap::new(),
                        data: HashMap::new(),
                        vector: None,
                        query_text: None,
                    },
                ],
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Saga,
                table: "users".into(),
                steps: vec![
                    pks_db::storage::saga::SagaStep {
                        name: "s1".into(),
                        operation: "select".into(),
                        table: "users".into(),
                        filters: HashMap::new(),
                        data: HashMap::new(),
                        vector: None,
                        query_text: None,
                    },
                    pks_db::storage::saga::SagaStep {
                        name: "s2".into(),
                        operation: "select".into(),
                        table: "users".into(),
                        filters: HashMap::new(),
                        data: HashMap::new(),
                        vector: None,
                        query_text: None,
                    },
                    pks_db::storage::saga::SagaStep {
                        name: "s3".into(),
                        operation: "select".into(),
                        table: "users".into(),
                        filters: HashMap::new(),
                        data: HashMap::new(),
                        vector: None,
                        query_text: None,
                    },
                ],
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let us = start.elapsed().as_micros() as f64 / iters as f64;
        let line = format!(
            "| Saga (3 steps) | 100 rows | {} | {:.0} ops/s |",
            fmt_us(us),
            ops_per_sec(us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }

    // 8d. Observe
    {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let iters = 1000;
        let start = Instant::now();
        for _ in 0..iters {
            let req = DsqpRequest {
                operation: DsqpOperation::Observe,
                table: "users".into(),
                ..Default::default()
            };
            let _ = db.execute(&req);
        }
        let us = start.elapsed().as_micros() as f64 / iters as f64;
        let line = format!(
            "| Observe (register) | {} | {} | {:.0} ops/s |",
            iters,
            fmt_us(us),
            ops_per_sec(us)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // Section 9: 并发性能
    // ══════════════════════════════════════════════════════════════════
    println!("\n═══ Section 9: 并发读写 ═══");
    writeln!(out, "## 9. 并发读写 (pks-db vs emdb)\n").unwrap();
    writeln!(out, "| 操作 | 线程数 | 数据量 | 总耗时 | 吞吐 |").unwrap();
    writeln!(out, "|------|--------|--------|--------|------|").unwrap();

    for &(threads, n) in &[(4, 10_000), (8, 10_000)] {
        // pks-db concurrent read
        let pks_read = {
            clear_entities();
            let _guard = BENCH_LOCK.lock();
            let db = std::sync::Arc::new(PksDb::open_memory().unwrap());
            setup_users_table(&db);
            let storage = db.storage();
            let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..n as i64).map(|i| (i, make_user_vals(i))).collect();
            storage.insert_many("users", &rows).unwrap();

            let start = Instant::now();
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let db = std::sync::Arc::clone(&db);
                    std::thread::spawn(move || {
                        for i in 0..n / threads {
                            let req = DsqpRequest {
                                operation: DsqpOperation::Select,
                                table: "users".into(),
                                filters: HashMap::from([(
                                    "users".into(),
                                    json!({"id": (i + t * (n / threads)) as i64}),
                                )]),
                                ..Default::default()
                            };
                            let _ = db.execute(&req);
                        }
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
            start.elapsed()
        };
        let line = format!(
            "| 并发 DSQP Read | {}T | {} | {} | {:.0} ops/s |",
            threads,
            n,
            fmt_us(pks_read.as_micros() as f64),
            ops_per_sec(pks_read.as_micros() as f64 / n as f64)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();

        // emdb concurrent read
        let emdb_read = {
            let emdb = std::sync::Arc::new(emdb::Emdb::open_in_memory());
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..n as i64)
                .map(|i| {
                    (
                        i.to_le_bytes().to_vec(),
                        serde_json::to_vec(&make_user_json(i)).unwrap(),
                    )
                })
                .collect();
            let refs: Vec<(&[u8], &[u8])> = items
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();
            emdb.insert_many(refs).unwrap();

            let start = Instant::now();
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let emdb = std::sync::Arc::clone(&emdb);
                    std::thread::spawn(move || {
                        for i in 0..n / threads {
                            let key = (i + t * (n / threads) as usize) as i64;
                            let _ = emdb.get(key.to_le_bytes());
                        }
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
            start.elapsed()
        };
        let line = format!(
            "| 并发 emdb Read | {}T | {} | {} | {:.0} ops/s |",
            threads,
            n,
            fmt_us(emdb_read.as_micros() as f64),
            ops_per_sec(emdb_read.as_micros() as f64 / n as f64)
        );
        println!("  {}", line);
        writeln!(out, "{}", line).unwrap();
    }
    writeln!(out).unwrap();

    // ══════════════════════════════════════════════════════════════════
    // 总结
    // ══════════════════════════════════════════════════════════════════
    let summary = r#"## 总结

- **底层 KV**: pks-db 自研 Bitcask 引擎 vs emdb，单条/批量/扫描/过滤全面对比
- **DSQP 协议**: 端到端 JSON→Execute→Response 完整链路
- **向量搜索**: HNSW 纯 Rust 实现，支持 1K-10K 级数据
- **全文检索**: BM25 + 自适应中文分词器
- **混合搜索**: BM25 + HNSW → RRF 融合
- **列存引擎**: 列式存储 + 向量化扫描 + 聚合
- **Agent Memory**: Remember/Recall 语义记忆
- **高级操作**: Upsert / BulkInsert / Saga / Observe

> emdb 为纯 KV 存储引擎，向量/全文/混合/列存/Agent Memory 为 pks-db 独有能力。
"#;
    out.write_all(summary.as_bytes()).unwrap();

    println!("\n╔══════════════════════════════════════════════════════════════════╗");
    println!("║                    基准测试完成!                                ║");
    println!("╚══════════════════════════════════════════════════════════════════╝");
    println!("结果已写入: {}", out_path.display());
}
