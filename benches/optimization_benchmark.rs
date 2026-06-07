/// PKS-DB Phase 5-7 优化基准测试
///
/// 测试项：
/// 1. Snappy 值压缩（各大小 JSON 文档）
/// 2. SM4-GCM 信创加密（各大小数据）
/// 3. Field Index 倒排索引 vs 全表扫描
/// 4. Zone Map 剪枝 vs 无剪枝
/// 5. Plan Cache 命中 vs 未命中
/// 6. 自适应存储策略检测
/// 7. 端到端 DSQP 综合性能
use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::sm4_encrypt::Sm4Cipher;
use pks_db::storage::value_compress;
use serde_json::json;

// ─────────────────────── 工具函数 ───────────────────────

struct BenchResult {
    name: String,
    iters: usize,
    us_per_op: f64,
}

fn run_bench<F: FnMut()>(name: &str, iters: usize, warmup: usize, mut f: F) -> BenchResult {
    for _ in 0..warmup {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let us = start.elapsed().as_micros() as f64 / iters as f64;
    BenchResult {
        name: name.to_string(),
        iters,
        us_per_op: us,
    }
}

fn print_result(f: &mut std::fs::File, r: &BenchResult) {
    let ops = if r.us_per_op > 0.0 {
        1_000_000.0 / r.us_per_op
    } else {
        f64::INFINITY
    };
    writeln!(
        f,
        "  {:<30} {:>10.2} µs/op  {:>12.0} ops/s  ({} iters)",
        r.name, r.us_per_op, ops, r.iters
    )
    .unwrap();
}

fn make_json_doc(size_hint: usize) -> serde_json::Value {
    let name = "Alice".repeat(size_hint / 10 + 1);
    json!({
        "id": 42,
        "name": &name[..name.len().min(size_hint)],
        "email": "alice@example.com",
        "age": 30,
        "status": "active",
        "score": 95.5,
        "tags": ["ai", "agent", "memory"],
        "metadata": {
            "created_at": "2025-01-15T10:30:00Z",
            "updated_at": "2025-06-01T08:00:00Z",
            "version": 7,
            "source": "benchmark"
        }
    })
}

fn setup_db_with_data(n: usize) -> PksDb {
    let db = PksDb::open_memory().unwrap();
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
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                zone_map: true,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    };
    db.create_table(users).unwrap();

    let cities = ["Beijing", "Shanghai", "Shenzhen", "Guangzhou"];
    let statuses = [0, 1, 2]; // 0=inactive, 1=active, 2=pending
    for i in 0..n {
        let city = cities[i % 4];
        let status = statuses[i % 3];
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: HashMap::from([
                ("id".into(), json!(i as i64 + 1)),
                ("name".into(), json!(format!("user_{:06}", i))),
                ("age".into(), json!(20 + (i % 60))),
                ("status".into(), json!(status)),
                ("score".into(), json!(50.0 + (i as f64 % 50.0))),
                ("city".into(), json!(city)),
            ]),
            ..Default::default()
        };
        db.execute(&req).unwrap();
    }
    db
}

// ─────────────────────── 主函数 ───────────────────────

fn main() {
    let out_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bench_results.txt");
    let mut f = std::fs::File::create(&out_path).unwrap();

    let header = r#"╔══════════════════════════════════════════════════════════════════════════════╗
║           PKS-DB Phase 5-7 优化基准测试                                      ║
║           测试日期: 2025-06-05                                                ║
╚══════════════════════════════════════════════════════════════════════════════╝"#;
    writeln!(f, "{}", header).unwrap();
    writeln!(f).unwrap();

    // ====================================================================
    // 1. Snappy 值压缩
    // ====================================================================
    writeln!(f, "━━━ 1. Snappy 值压缩 ━━━").unwrap();
    writeln!(f, "  测试不同大小 JSON 文档的压缩/解压性能和压缩比").unwrap();
    writeln!(f).unwrap();

    let sizes = [100, 500, 1024, 4096, 16384, 65536];
    for &sz in &sizes {
        let doc = make_json_doc(sz);
        let raw = serde_json::to_vec(&doc).unwrap();
        let raw_len = raw.len();

        // 压缩
        let compressed = value_compress::compress(&raw);
        let comp_len = compressed.len();
        let ratio = if raw_len > 0 {
            comp_len as f64 / raw_len as f64
        } else {
            1.0
        };

        // 压缩性能
        let raw_clone = raw.clone();
        let r_comp = run_bench(&format!("compress_{}b", raw_len), 10000, 100, || {
            let _ = value_compress::compress(&raw_clone);
        });

        // 解压性能
        let comp_clone = compressed.clone();
        let r_decomp = run_bench(&format!("decompress_{}b", raw_len), 10000, 100, || {
            let _ = value_compress::decompress(&comp_clone);
        });

        writeln!(
            f,
            "  原始: {}B → 压缩: {}B (ratio: {:.1}%)",
            raw_len,
            comp_len,
            ratio * 100.0
        )
        .unwrap();
        print_result(&mut f, &r_comp);
        print_result(&mut f, &r_decomp);
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 2. SM4-GCM 信创加密
    // ====================================================================
    writeln!(f, "━━━ 2. SM4-GCM 信创加密 ━━━").unwrap();
    writeln!(f, "  测试不同大小数据的加密/解密性能和开销").unwrap();
    writeln!(f).unwrap();

    let key = [0x42u8; 16];
    let cipher = Sm4Cipher::new(&key);

    for &sz in &[64, 256, 1024, 4096, 16384, 65536] {
        let plaintext = vec![0xABu8; sz];
        let encrypted = cipher.encrypt(&plaintext);
        let overhead = encrypted.len() - sz;

        let r_enc = run_bench(&format!("sm4_encrypt_{}b", sz), 10000, 100, || {
            let _ = cipher.encrypt(&plaintext);
        });

        let enc_clone = encrypted.clone();
        let r_dec = run_bench(&format!("sm4_decrypt_{}b", sz), 10000, 100, || {
            let _ = cipher.decrypt(&enc_clone);
        });

        writeln!(
            f,
            "  明文: {}B → 密文: {}B (overhead: {}B = nonce12 + tag16)",
            sz,
            encrypted.len(),
            overhead
        )
        .unwrap();
        print_result(&mut f, &r_enc);
        print_result(&mut f, &r_dec);
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 3. Field Index 倒排索引 vs 全表扫描
    // ====================================================================
    writeln!(f, "━━━ 3. Field Index vs 全表扫描 ━━━").unwrap();
    writeln!(f, "  等值查询: status=1 (1/3 数据命中)").unwrap();
    writeln!(f, "  直接测试 storage.scan_filtered()，绕过 Plan Cache").unwrap();
    writeln!(f).unwrap();

    use pks_db::storage::pks_backend::{self, StorageBackend};

    for &n in &[100, 500, 2000] {
        let db = setup_db_with_data(n);
        let storage: &dyn StorageBackend = &*db.storage();

        // 全表扫描（无 filter）
        let r_scan = run_bench(&format!("full_scan_n={}", n), 1000, 50, || {
            let _ = storage.scan("users");
        });

        // 等值过滤 via scan_filtered（status=1，使用 Field Index）
        let filters = HashMap::from([("users".into(), json!({"status": 1}))]);
        let r_index = run_bench(&format!("indexed_eq_n={}", n), 1000, 50, || {
            let _ = storage.scan_filtered("users", &filters);
        });

        // 全表扫描 + 内存过滤（模拟无 Index 的旧路径）
        let single_filters: HashMap<String, serde_json::Value> =
            HashMap::from([("status".into(), json!(1))]);
        let r_scan_filter = run_bench(&format!("scan_filter_n={}", n), 1000, 50, || {
            let rows = storage.scan("users").unwrap();
            let _ = pks_backend::filter_rows(rows, &single_filters);
        });

        // 多条件 AND（status=1 AND age>40）
        let multi_filters: HashMap<String, serde_json::Value> =
            HashMap::from([("users".into(), json!({"status": 1, "age": {"$gt": 40}}))]);
        let r_multi = run_bench(&format!("indexed_and_n={}", n), 1000, 50, || {
            let _ = storage.scan_filtered("users", &multi_filters);
        });

        print_result(&mut f, &r_scan);
        print_result(&mut f, &r_scan_filter);
        print_result(&mut f, &r_index);
        print_result(&mut f, &r_multi);

        // 计算加速比
        if r_index.us_per_op > 0.0 && r_scan_filter.us_per_op > 0.0 {
            let speedup = r_scan_filter.us_per_op / r_index.us_per_op;
            writeln!(f, "  → Field Index vs 全表扫描+过滤: {:.2}x", speedup).unwrap();
        }
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 4. Zone Map 剪枝
    // ====================================================================
    writeln!(f, "━━━ 4. Zone Map 剪枝 ━━━").unwrap();
    writeln!(f, "  范围查询: age > N (不同选择性)").unwrap();
    writeln!(f, "  直接测试 storage.scan_filtered()，绕过 Plan Cache").unwrap();
    writeln!(f).unwrap();

    for &n in &[500, 2000] {
        let db = setup_db_with_data(n);
        let storage: &dyn StorageBackend = &*db.storage();

        // age > 20 (几乎全命中，无法剪枝)
        let filters_wide = HashMap::from([("users".into(), json!({"age": {"$gt": 20}}))]);
        let r_wide = run_bench(&format!("range_wide_n={}", n), 1000, 50, || {
            let _ = storage.scan_filtered("users", &filters_wide);
        });

        // age > 60 (约 1/3 命中，Zone Map 可剪枝)
        let filters_mid = HashMap::from([("users".into(), json!({"age": {"$gt": 60}}))]);
        let r_mid = run_bench(&format!("range_mid_n={}", n), 1000, 50, || {
            let _ = storage.scan_filtered("users", &filters_mid);
        });

        // age > 75 (约 1/6 命中，更多 Region 被剪枝)
        let filters_narrow = HashMap::from([("users".into(), json!({"age": {"$gt": 75}}))]);
        let r_narrow = run_bench(&format!("range_narrow_n={}", n), 1000, 50, || {
            let _ = storage.scan_filtered("users", &filters_narrow);
        });

        // 对比：全表扫描 + 内存过滤
        let single_wide: HashMap<String, serde_json::Value> =
            HashMap::from([("age".into(), json!({"$gt": 20}))]);
        let r_scan_wide = run_bench(&format!("scan_filter_wide_n={}", n), 1000, 50, || {
            let rows = storage.scan("users").unwrap();
            let _ = pks_backend::filter_rows(rows, &single_wide);
        });

        print_result(&mut f, &r_scan_wide);
        print_result(&mut f, &r_wide);
        print_result(&mut f, &r_mid);
        print_result(&mut f, &r_narrow);

        if r_narrow.us_per_op > 0.0 && r_wide.us_per_op > 0.0 {
            let speedup = r_wide.us_per_op / r_narrow.us_per_op;
            writeln!(f, "  → 窄范围 vs 宽范围加速比: {:.2}x", speedup).unwrap();
        }
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 5. Plan Cache 命中 vs 未命中
    // ====================================================================
    writeln!(f, "━━━ 5. Plan Cache ━━━").unwrap();
    writeln!(f, "  重复查询模式: 首次规划 vs 缓存命中").unwrap();
    writeln!(f).unwrap();

    {
        let db = setup_db_with_data(1000);

        // 清空缓存
        db.clear_cache();

        // 首次查询（冷缓存）
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([
                ("status".into(), json!(1)),
                ("age".into(), json!({"$gt": 30})),
            ]),
            ..Default::default()
        };
        let _ = db.execute(&req); // 预热

        let r_first = run_bench("plan_cache_miss", 5000, 0, || {
            db.clear_cache(); // 每次清空 → 强制 miss
            let _ = db.execute(&req);
        });

        // 缓存命中
        db.clear_cache();
        let _ = db.execute(&req); // 预热

        let r_cached = run_bench("plan_cache_hit", 5000, 0, || {
            let _ = db.execute(&req);
        });

        print_result(&mut f, &r_first);
        print_result(&mut f, &r_cached);

        if r_cached.us_per_op > 0.0 && r_first.us_per_op > 0.0 {
            let speedup = r_first.us_per_op / r_cached.us_per_op;
            writeln!(f, "  → 缓存命中加速比: {:.2}x", speedup).unwrap();
        }

        let stats = db.cache_stats();
        writeln!(
            f,
            "  缓存统计: entries={}, total_hits={}",
            stats.entries, stats.total_hits,
        )
        .unwrap();
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 6. 自适应存储策略检测
    // ====================================================================
    writeln!(f, "━━━ 6. 自适应存储策略 ━━━").unwrap();
    writeln!(f, "  当前设备检测结果和配置").unwrap();
    writeln!(f).unwrap();

    {
        use pks_db::storage::storage_strategy;
        let config = storage_strategy::global_config();
        writeln!(f, "  Profile: {:?}", config.profile).unwrap();
        writeln!(f, "  Region capacity: {} records", config.region_capacity).unwrap();
        writeln!(f, "  Stripe size: {} records", config.stripe_size).unwrap();
        writeln!(
            f,
            "  GC threshold: {:.1}%",
            config.gc_dead_ratio_threshold * 100.0
        )
        .unwrap();
        writeln!(f, "  GC background: {}", config.gc_background_thread).unwrap();
        writeln!(f, "  GC interval: {}s", config.gc_interval_secs).unwrap();
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 7. 端到端 DSQP 综合性能
    // ====================================================================
    writeln!(f, "━━━ 7. 端到端 DSQP 综合性能 ━━━").unwrap();
    writeln!(f, "  含压缩+可能加密的完整读写路径").unwrap();
    writeln!(f).unwrap();

    {
        let db = setup_db_with_data(1000);

        // 单条插入
        let mut counter = 0u64;
        let r_insert = run_bench("e2e_insert", 5000, 100, || {
            let i = counter;
            counter += 1;
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: HashMap::from([
                    ("name".into(), json!(format!("bench_{}", i))),
                    ("age".into(), json!(25)),
                    ("status".into(), json!(1)),
                    ("score".into(), json!(88.5)),
                    ("city".into(), json!("Beijing")),
                ]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        // 全表扫描
        let r_scan_all = run_bench("e2e_scan_all", 1000, 50, || {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        // 带过滤查询
        let r_filter = run_bench("e2e_select_filtered", 2000, 50, || {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("status".into(), json!(1))]),
                fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        // 范围查询
        let r_range = run_bench("e2e_select_range", 2000, 50, || {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("age".into(), json!({"$gt": 40, "$lt": 60}))]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        // 更新（通过 id filter）
        let mut update_counter = 0u64;
        let r_update = run_bench("e2e_update", 3000, 50, || {
            let i = update_counter % 1000;
            update_counter += 1;
            let req = DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": i as i64 + 1}))]),
                data: HashMap::from([("score".into(), json!(99.9))]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        // 删除（通过 id filter）
        let mut delete_counter = 1000i64;
        let r_delete = run_bench("e2e_delete", 2000, 50, || {
            delete_counter += 1;
            let req = DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": delete_counter}))]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        print_result(&mut f, &r_insert);
        print_result(&mut f, &r_scan_all);
        print_result(&mut f, &r_filter);
        print_result(&mut f, &r_range);
        print_result(&mut f, &r_update);
        print_result(&mut f, &r_delete);
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 8. 点查性能（get by key）— record_cache 优化
    // ====================================================================
    writeln!(f, "━━━ 8. 点查性能（get by key）━━━").unwrap();
    writeln!(f, "  测试主键点查: record_cache 缓存反序列化 Row").unwrap();
    writeln!(f).unwrap();

    {
        let db = setup_db_with_data(1000);
        let storage: &dyn StorageBackend = &*db.storage();

        // 冷缓存点查（每次 cache miss → 反序列化）
        let r_cold = run_bench("get_cold_cache", 5000, 100, || {
            // 每次查不同 key，确保 cache miss
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let k = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1000 + 1;
            let _ = storage.get("users", k as i64);
        });

        // 热缓存点查（重复查同一 key → cache hit → 零反序列化）
        let r_hot = run_bench("get_hot_cache", 10000, 100, || {
            let _ = storage.get("users", 42);
        });

        // DSQP 协议点查（完整路径: executor + 投影 + 过滤）
        let req_pk = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"id": 500i64}))]),
            fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
            ..Default::default()
        };
        let r_dsqp = run_bench("e2e_get_by_pk", 5000, 100, || {
            let _ = db.execute(&req_pk);
        });

        // emdb 对比: 全表扫描找到同一条记录
        let r_scan_compare = run_bench("scan_for_1_of_1000", 1000, 50, || {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": 500i64}))]),
                ..Default::default()
            };
            let _ = db.execute(&req);
        });

        print_result(&mut f, &r_cold);
        print_result(&mut f, &r_hot);
        print_result(&mut f, &r_dsqp);
        print_result(&mut f, &r_scan_compare);

        if r_cold.us_per_op > 0.0 && r_hot.us_per_op > 0.0 {
            let speedup = r_cold.us_per_op / r_hot.us_per_op;
            writeln!(f, "  → 热缓存 vs 冷缓存加速比: {:.2}x", speedup).unwrap();
        }
        writeln!(f).unwrap();
    }

    // ====================================================================
    // 汇总
    // ====================================================================
    writeln!(f, "━━━ 汇总 ━━━").unwrap();
    writeln!(f, "  本次测试覆盖 Phase 5-7 全部优化项:").unwrap();
    writeln!(f, "  ✅ Snappy 值压缩 (透明压缩/解压)").unwrap();
    writeln!(f, "  ✅ SM4-GCM 信创加密 (国密标准)").unwrap();
    writeln!(f, "  ✅ Field Index 倒排索引 (Bitmap AND)").unwrap();
    writeln!(f, "  ✅ Zone Map 剪枝 (Region 级 min/max)").unwrap();
    writeln!(f, "  ✅ Plan Cache (moka TinyLFU)").unwrap();
    writeln!(f, "  ✅ 自适应存储策略 (Embedded/Standard/Server)").unwrap();
    writeln!(f, "  ✅ 端到端 DSQP 完整路径").unwrap();
    writeln!(f, "  ✅ 点查优化 (record_cache 缓存反序列化 Row)").unwrap();
    writeln!(f).unwrap();

    f.flush().unwrap();
    eprintln!("DONE - results written to bench_results.txt");
}
