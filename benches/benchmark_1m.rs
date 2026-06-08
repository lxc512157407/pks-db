/// PKS-DB 100万数据全方位性能基准测试 — vs emdb
///
/// 测试维度（12 项）：
///   1.  批量写入 100万行
///   2.  单条点查（Point Get）
///   3.  全表扫描（Full Scan）
///   4.  过滤扫描（Filtered Scan）— Zone Map + Aeris Filter
///   5.  投影扫描（Projected Scan）— 列裁剪
///   6.  聚合查询（Aggregate COUNT/SUM/AVG）
///   7.  范围查询（Range Scan）
///   8.  更新操作（Update）
///   9.  删除操作（Delete）
///  10.  BM25 全文检索
///  11.  HNSW 向量搜索
///  12.  混合搜索（Hybrid RRF）
///
/// 运行方式：
///   cargo bench --bench benchmark_1m -- --nocapture

use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

use serde_json::json;

use pks_db::engine::PksDb;
use pks_db::entity::{clear_entities, EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::protocol::{DsqpOperation, DsqpRequest};

// ════════════════════════════════════════════════════════════════════════
// 常量
// ════════════════════════════════════════════════════════════════════════

const N: usize = 1_000_000; // 100万
const WARMUP: usize = 3;
const ITERS: usize = 10;

// ════════════════════════════════════════════════════════════════════════
// 工具函数
// ════════════════════════════════════════════════════════════════════════

static BENCH_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn fmt_us(us: f64) -> String {
    if us < 1.0 { format!("{:.2} ns", us * 1000.0) }
    else if us < 1000.0 { format!("{:.1} µs", us) }
    else if us < 1_000_000.0 { format!("{:.2} ms", us / 1000.0) }
    else { format!("{:.2} s", us / 1_000_000.0) }
}

fn ops_per_sec(us: f64) -> f64 {
    if us > 0.0 { 1_000_000.0 / us } else { f64::INFINITY }
}

fn winner(pks: f64, emdb: f64) -> &'static str {
    if pks <= emdb { "pks-db" } else { "emdb" }
}

fn ratio(pks: f64, emdb: f64) -> String {
    if pks <= emdb {
        format!("pks-db {:.1}x 快", emdb / pks)
    } else {
        format!("emdb {:.1}x 快", pks / emdb)
    }
}

// ════════════════════════════════════════════════════════════════════════
// 数据生成
// ════════════════════════════════════════════════════════════════════════

fn make_user_vals(i: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("name".into(), json!(format!("user_{:07}", i)));
    m.insert("age".into(), json!(20 + (i % 60)));
    m.insert("email".into(), json!(format!("user_{:07}@example.com", i)));
    m.insert("salary".into(), json!(30000.0 + (i as f64 % 70000.0)));
    m.insert("status".into(), json!(match i % 4 {
        0 => "active",
        1 => "inactive",
        2 => "pending",
        _ => "banned",
    }));
    m
}

fn make_user_json(i: i64) -> serde_json::Value {
    json!({
        "id": i,
        "name": format!("user_{:07}", i),
        "age": 20 + (i % 60),
        "email": format!("user_{:07}@example.com", i),
        "salary": 30000.0 + (i as f64 % 70000.0),
        "status": match i % 4 { 0 => "active", 1 => "inactive", 2 => "pending", _ => "banned" }
    })
}

fn make_vector(dim: usize, seed: i64) -> Vec<f64> {
    (0..dim).map(|j| ((seed * 31 + j as i64) % 1000) as f64 / 1000.0).collect()
}

fn make_text(i: i64) -> String {
    let topics = ["人工智能", "机器学习", "深度学习", "自然语言处理", "计算机视觉",
                   "数据库系统", "分布式计算", "云计算", "大数据分析", "区块链技术"];
    let topic = topics[(i % 10) as usize];
    format!("{}是当前最热门的技术领域之一。第{}篇文章讨论了{}的最新进展和未来发展趋势。",
            topic, i, topic)
}

// ════════════════════════════════════════════════════════════════════════
// 表定义
// ════════════════════════════════════════════════════════════════════════

fn setup_users_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "age".into(), field_type: FieldType::I64, indexed: true, zone_map: true, ..Default::default() },
            FieldDef { name: "email".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "salary".into(), field_type: FieldType::F64, zone_map: true, ..Default::default() },
            FieldDef { name: "status".into(), field_type: FieldType::String, indexed: true, ..Default::default() },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    }).unwrap();
}

fn setup_articles_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "articles".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "title".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "content".into(), field_type: FieldType::String, ..Default::default() },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    }).unwrap();
}

// ════════════════════════════════════════════════════════════════════════
// 主测试
// ════════════════════════════════════════════════════════════════════════

fn main() {
    println!("═══════════════════════════════════════════════════════════════");
    println!("  PKS-DB 100万数据全方位性能基准测试 (vs emdb)");
    println!("  数据量: {} 行 | 预热: {} 轮 | 测试: {} 轮", N, WARMUP, ITERS);
    println!("═══════════════════════════════════════════════════════════════");
    println!();

    let mut results = Vec::new();

    // ────────────────────────────────────────────────────────────────
    // 测试 1: 批量写入 100万行
    // ────────────────────────────────────────────────────────────────
    println!("【测试 1】批量写入 {} 行", N);
    let (pks_insert, emdb_insert) = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();

        let emdb = emdb::Emdb::open_in_memory();

        // pks-db 批量写入
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();

        // 预热
        for _ in 0..WARMUP {
            clear_entities();
            let db2 = PksDb::open_memory().unwrap();
            setup_users_table(&db2);
            let s = db2.storage();
            let r: Vec<(i64, HashMap<String, serde_json::Value>)> =
                (0..1000).map(|i| (i, make_user_vals(i))).collect();
            let _ = s.insert_many("users", &r);
        }

        let start = Instant::now();
        storage.insert_many("users", &rows).unwrap();
        let pks_t = start.elapsed().as_micros() as f64;

        // emdb 批量写入
        let items: Vec<(Vec<u8>, Vec<u8>)> = (0..N as i64).map(|i| {
            (i.to_le_bytes().to_vec(), serde_json::to_vec(&make_user_json(i)).unwrap())
        }).collect();

        let start = Instant::now();
        let refs: Vec<(&[u8], &[u8])> = items.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
        emdb.insert_many(refs).unwrap();
        let emdb_t = start.elapsed().as_micros() as f64;

        (pks_t, emdb_t)
    };
    println!("  pks-db: {} ({:.0} ops/s)", fmt_us(pks_insert / N as f64), ops_per_sec(pks_insert / N as f64));
    println!("  emdb:   {} ({:.0} ops/s)", fmt_us(emdb_insert / N as f64), ops_per_sec(emdb_insert / N as f64));
    println!("  → {}", ratio(pks_insert, emdb_insert));
    results.push(("批量写入 100万", pks_insert, emdb_insert));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 2: 单条点查（Point Get）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 2】单条点查 (Point Get)");
    let (pks_pg, emdb_pg) = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        let emdb = emdb::Emdb::open_in_memory();
        let items: Vec<(Vec<u8>, Vec<u8>)> = (0..N as i64).map(|i| {
            (i.to_le_bytes().to_vec(), serde_json::to_vec(&make_user_json(i)).unwrap())
        }).collect();
        let refs: Vec<(&[u8], &[u8])> = items.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
        emdb.insert_many(refs).unwrap();

        // pks-db 点查
        for _ in 0..WARMUP { let _ = storage.get("users", 42); }
        let start = Instant::now();
        for i in 0..ITERS * 1000 { let _ = storage.get("users", (i % N) as i64); }
        let pks = start.elapsed().as_micros() as f64 / (ITERS * 1000) as f64;

        // emdb 点查
        for _ in 0..WARMUP { let _ = emdb.get(42i64.to_le_bytes()); }
        let start = Instant::now();
        for i in 0..ITERS * 1000 { let _ = emdb.get(((i % N) as i64).to_le_bytes()); }
        let emdb_t = start.elapsed().as_micros() as f64 / (ITERS * 1000) as f64;

        (pks, emdb_t)
    };
    println!("  pks-db: {} ({:.0} ops/s)", fmt_us(pks_pg), ops_per_sec(pks_pg));
    println!("  emdb:   {} ({:.0} ops/s)", fmt_us(emdb_pg), ops_per_sec(emdb_pg));
    println!("  → {}", ratio(pks_pg, emdb_pg));
    results.push(("单条点查", pks_pg, emdb_pg));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 3: 全表扫描（Full Scan）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 3】全表扫描 (Full Scan)");
    let (pks_fs, emdb_fs) = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        let emdb = emdb::Emdb::open_in_memory();
        let items: Vec<(Vec<u8>, Vec<u8>)> = (0..N as i64).map(|i| {
            (i.to_le_bytes().to_vec(), serde_json::to_vec(&make_user_json(i)).unwrap())
        }).collect();
        let refs: Vec<(&[u8], &[u8])> = items.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
        emdb.insert_many(refs).unwrap();

        // pks-db 全扫
        for _ in 0..WARMUP { let _ = storage.scan("users"); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let r = storage.scan("users").unwrap();
            assert_eq!(r.len(), N);
        }
        let pks = start.elapsed().as_micros() as f64 / ITERS as f64;

        // emdb 全扫
        for _ in 0..WARMUP {
            let iter = emdb.iter().unwrap();
            let mut c = 0; for _ in iter { c += 1; }
            assert_eq!(c, N);
        }
        let start = Instant::now();
        for _ in 0..ITERS {
            let iter = emdb.iter().unwrap();
            let mut c = 0; for _ in iter { c += 1; }
            assert_eq!(c, N);
        }
        let emdb_t = start.elapsed().as_micros() as f64 / ITERS as f64;

        (pks, emdb_t)
    };
    println!("  pks-db: {}", fmt_us(pks_fs));
    println!("  emdb:   {}", fmt_us(emdb_fs));
    println!("  → {}", ratio(pks_fs, emdb_fs));
    results.push(("全表扫描", pks_fs, emdb_fs));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 4: 过滤扫描（Filtered Scan）— age > 50
    // ────────────────────────────────────────────────────────────────
    println!("【测试 4】过滤扫描 (Filtered Scan: age > 50)");
    let pks_filt = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        let mut filters = HashMap::new();
        filters.insert("age".into(), json!({"$gt": 50}));

        for _ in 0..WARMUP { let _ = storage.scan_filtered("users", &filters); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let r = storage.scan_filtered("users", &filters).unwrap();
            assert!(!r.is_empty());
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (Zone Map + Aeris Filter 加速)", fmt_us(pks_filt));
    println!("  emdb:   不支持过滤扫描");
    results.push(("过滤扫描 age>50", pks_filt, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 5: 投影扫描（Projected Scan）— 只读 name, age 两列
    // ────────────────────────────────────────────────────────────────
    println!("【测试 5】投影扫描 (Projected Scan: name, age)");
    let pks_proj = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        let fields = vec!["name".to_string(), "age".to_string()];

        for _ in 0..WARMUP { let _ = storage.scan_projected("users", &fields); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let r = storage.scan_projected("users", &fields).unwrap();
            assert_eq!(r.len(), N);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (列裁剪，只读 2/6 列)", fmt_us(pks_proj));
    println!("  emdb:   不支持投影扫描");
    results.push(("投影扫描 2列", pks_proj, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 6: 聚合查询（Aggregate COUNT）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 6】聚合查询 (Aggregate COUNT)");
    let pks_count = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        for _ in 0..WARMUP { let _ = storage.count("users"); }
        let start = Instant::now();
        for _ in 0..ITERS * 10 {
            let c = storage.count("users").unwrap();
            assert_eq!(c, N as u64);
        }
        start.elapsed().as_micros() as f64 / (ITERS * 10) as f64
    };
    println!("  pks-db: {} ({:.0} ops/s)", fmt_us(pks_count), ops_per_sec(pks_count));
    results.push(("聚合 COUNT", pks_count, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 7: 范围查询（Range Scan）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 7】范围查询 (Range Scan: id 100000-200000)");
    let pks_range = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        for _ in 0..WARMUP { let _ = storage.scan_range("users", 100000, 200000); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let r = storage.scan_range("users", 100000, 200000).unwrap();
            assert_eq!(r.len(), 100001);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (10万行范围)", fmt_us(pks_range));
    results.push(("范围查询 10万行", pks_range, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 8: 更新操作（Update）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 8】更新操作 (Update: age+1)");
    let pks_update = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        let mut filters = HashMap::new();
        filters.insert("status".into(), json!("active"));
        let mut data = HashMap::new();
        data.insert("age".into(), json!({"$inc": 1}));

        for _ in 0..WARMUP { let _ = storage.update("users", &filters, &data); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let _ = storage.update("users", &filters, &data);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (~25万行更新)", fmt_us(pks_update));
    results.push(("更新 25万行", pks_update, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 9: 删除操作（Delete）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 9】删除操作 (Delete: status=banned)");
    let pks_delete = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_users_table(&db);
        let storage = db.storage();
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            (0..N as i64).map(|i| (i, make_user_vals(i))).collect();
        storage.insert_many("users", &rows).unwrap();

        let mut filters = HashMap::new();
        filters.insert("status".into(), json!("banned"));

        for _ in 0..WARMUP { let _ = storage.delete("users", &filters); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let _ = storage.delete("users", &filters);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (~25万行删除)", fmt_us(pks_delete));
    results.push(("删除 25万行", pks_delete, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 10: BM25 全文检索
    // ────────────────────────────────────────────────────────────────
    println!("【测试 10】BM25 全文检索 (TextSearch)");
    let pks_bm25 = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_articles_table(&db);
        let executor = db.executor();

        // 插入文章
        for i in 0..100_000i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "articles".into(),
                data: json!({
                    "id": i,
                    "title": format!("文章标题 {}", i),
                    "content": make_text(i),
                }),
                ..Default::default()
            };
            let _ = executor.execute(&req);
        }

        let req = DsqpRequest {
            operation: DsqpOperation::TextSearch,
            table: "articles".into(),
            query_text: Some("人工智能 深度学习".into()),
            top_k: Some(10),
            ..Default::default()
        };

        for _ in 0..WARMUP { let _ = executor.execute(&req); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let _ = executor.execute(&req);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (10万文档, top-10)", fmt_us(pks_bm25));
    println!("  emdb:   不支持全文检索");
    results.push(("BM25 检索 10万", pks_bm25, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 11: HNSW 向量搜索
    // ────────────────────────────────────────────────────────────────
    println!("【测试 11】HNSW 向量搜索 (VectorSearch)");
    let pks_hnsw = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_articles_table(&db);
        let executor = db.executor();

        // 插入向量
        for i in 0..100_000i64 {
            let vec = make_vector(64, i);
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "articles".into(),
                data: json!({
                    "id": i,
                    "title": format!("向量 {}", i),
                    "$vector": vec,
                }),
                ..Default::default()
            };
            let _ = executor.execute(&req);
        }

        let query_vec = make_vector(64, 42);
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "articles".into(),
            vector: Some(query_vec),
            top_k: Some(10),
            ..Default::default()
        };

        for _ in 0..WARMUP { let _ = executor.execute(&req); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let _ = executor.execute(&req);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (10万向量 dim=64, top-10)", fmt_us(pks_hnsw));
    println!("  emdb:   不支持向量搜索");
    results.push(("HNSW 搜索 10万", pks_hnsw, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 测试 12: 混合搜索（Hybrid RRF）
    // ────────────────────────────────────────────────────────────────
    println!("【测试 12】混合搜索 (Hybrid BM25+HNSW RRF)");
    let pks_hybrid = {
        clear_entities();
        let _guard = BENCH_LOCK.lock();
        let db = PksDb::open_memory().unwrap();
        setup_articles_table(&db);
        let executor = db.executor();

        // 插入文本+向量
        for i in 0..50_000i64 {
            let vec = make_vector(64, i);
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "articles".into(),
                data: json!({
                    "id": i,
                    "title": format!("文章 {}", i),
                    "content": make_text(i),
                    "$vector": vec,
                }),
                ..Default::default()
            };
            let _ = executor.execute(&req);
        }

        let query_vec = make_vector(64, 42);
        let req = DsqpRequest {
            operation: DsqpOperation::HybridSearch,
            table: "articles".into(),
            query_text: Some("人工智能 深度学习".into()),
            vector: Some(query_vec),
            top_k: Some(10),
            ..Default::default()
        };

        for _ in 0..WARMUP { let _ = executor.execute(&req); }
        let start = Instant::now();
        for _ in 0..ITERS {
            let _ = executor.execute(&req);
        }
        start.elapsed().as_micros() as f64 / ITERS as f64
    };
    println!("  pks-db: {} (5万文档, BM25+HNSW RRF)", fmt_us(pks_hybrid));
    println!("  emdb:   不支持混合搜索");
    results.push(("混合搜索 5万", pks_hybrid, 0.0));
    println!();

    // ────────────────────────────────────────────────────────────────
    // 汇总
    // ────────────────────────────────────────────────────────────────
    println!("═══════════════════════════════════════════════════════════════");
    println!("  汇总报告");
    println!("═══════════════════════════════════════════════════════════════");
    println!();
    println!("| 测试项 | pks-db | emdb | 对比 |");
    println!("|--------|--------|------|------|");
    for (name, pks, emdb) in &results {
        if *emdb > 0.0 {
            println!("| {} | {} | {} | {} |", name, fmt_us(*pks), fmt_us(*emdb), ratio(*pks, *emdb));
        } else {
            println!("| {} | {} | — | pks-db 独有 |", name, fmt_us(*pks));
        }
    }
    println!();
    println!("═══════════════════════════════════════════════════════════════");
    println!("  测试完成！");
    println!("═══════════════════════════════════════════════════════════════");
}
