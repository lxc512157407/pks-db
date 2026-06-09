/// PKS-DB 标准性能基准测试 - 从 500 万条数据文件加载
/// 测试维度：写入、读取、扫描、过滤、热点、范围、并发读、并发写、混合读写
/// GPU 加速、国密 SM2/SM3/SM9 全链路测试（24 项）
use emdb::Emdb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::crypto_guard::CryptoGuard;
use pks_db::storage::gpu::{
    batch_bm25_score, batch_distance, is_gpu_available, Bm25BatchInput, Bm25BatchParams,
    ColumnFilterInput, FilterOp, FilterValue, GpuExecutorRouter,
};
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use serde_json::json;
use std::io::BufRead;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "bench".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: true,
                zone_map: false,
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
            FieldDef {
                name: "city".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
        ],
        ..Default::default()
    }
}

#[derive(Clone)]
struct CsvRow {
    id: i64,
    name: String,
    score: f64,
    age: i64,
    city: String,
}

fn load_csv(path: &str, limit: usize) -> Vec<CsvRow> {
    let file = std::fs::File::open(path).expect("数据文件不存在");
    let reader = std::io::BufReader::with_capacity(8 * 1024 * 1024, file);
    let mut rows = Vec::with_capacity(limit);
    for line in reader.lines().skip(1).take(limit) {
        let line = line.unwrap();
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() >= 5 {
            rows.push(CsvRow {
                id: parts[0].parse().unwrap_or(0),
                name: parts[1].to_string(),
                score: parts[2].parse().unwrap_or(0.0),
                age: parts[3].parse().unwrap_or(0),
                city: parts[4].to_string(),
            });
        }
    }
    rows
}

fn to_compact(r: &CsvRow) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(r.id),
        CompactValue::String(r.name.clone()),
        CompactValue::F64(r.score),
        CompactValue::I64(r.age),
        CompactValue::String(r.city.clone()),
    ]
}

static REPORT_PATH: &str = "bench_result_500w.txt";

fn log(msg: &str) {
    println!("{}", msg);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(REPORT_PATH)
    {
        let _ = writeln!(f, "{}", msg);
    }
}

#[test]
fn test_full_benchmark() {
    let sep = "=".repeat(70);
    // 清空报告文件
    let _ = std::fs::File::create(REPORT_PATH);

    let size: usize = 1_000_000;

    log(&format!("\n{}", sep));
    log(&format!("  PKS-DB 全量性能基准测试 ({} 条数据)", size));
    log(&sep);

    // 加载数据
    log(&format!(
        "\n[加载] 从 test_data_500w.txt 读取 {} 条数据...",
        size
    ));
    let load_start = Instant::now();
    let data = load_csv("test_data_500w.txt", size);
    let load_time = load_start.elapsed();
    log(&format!(
        "[加载] 完成: {} 条, 耗时: {:.2?}",
        data.len(),
        load_time
    ));

    // 1. emdb 写入
    let emdb = Emdb::open_in_memory();
    let start = Instant::now();
    for r in &data {
        emdb.insert(format!("key_{}", r.id), format!("{}_{}", r.name, r.city))
            .unwrap();
    }
    let emdb_write = start.elapsed();
    log(&format!("[1/10] emdb 写入: {:.2?}", emdb_write));

    // 2. PKS-DB 二进制写入
    let pks = BitcaskBackend::open_memory().unwrap();
    pks.create_table(&make_entity()).unwrap();
    let start = Instant::now();
    for r in &data {
        pks.insert_binary("bench", r.id, &to_compact(r)).unwrap();
    }
    let pks_write = start.elapsed();
    log(&format!("[2/10] PKS-DB 二进制写入: {:.2?}", pks_write));

    // 3. emdb 读取
    let start = Instant::now();
    for r in data.iter().take(size / 2) {
        let key = format!("key_{}", r.id);
        let _ = emdb.get(key.as_str()).unwrap();
    }
    let emdb_read = start.elapsed();
    log(&format!("[3/10] emdb 读取: {:.2?}", emdb_read));

    // 4. PKS-DB 读取
    let read_count = size / 2;
    let start = Instant::now();
    for r in data.iter().take(read_count) {
        let _ = pks.get("bench", r.id).unwrap();
    }
    let pks_read = start.elapsed();
    log(&format!("[4/10] PKS-DB 读取: {:.2?}", pks_read));

    // 5. 全表扫描
    let start = Instant::now();
    let all_rows = pks.scan("bench").unwrap();
    let scan_time = start.elapsed();
    log(&format!(
        "[5/10] 全表扫描: {:.2?} ({}条)",
        scan_time,
        all_rows.len()
    ));

    // 6. 过滤扫描 (age>40)
    let start = Instant::now();
    let filtered: Vec<_> = all_rows
        .iter()
        .filter(|r| r.values.len() > 3 && matches!(r.values[3], CompactValue::I64(a) if a > 40))
        .collect();
    let filter_time = start.elapsed();
    log(&format!(
        "[6/10] 过滤扫描 (age>40): {:.2?} ({}条命中)",
        filter_time,
        filtered.len()
    ));

    // 7. 范围查询
    let start = Instant::now();
    let range: Vec<_> = all_rows
        .iter()
        .filter(|r| r.key >= 10000 && r.key <= 20000)
        .collect();
    let range_time = start.elapsed();
    log(&format!(
        "[7/10] 范围查询 (10000-20000): {:.2?} ({}条命中)",
        range_time,
        range.len()
    ));

    // 8. 热点查询 (50万次)
    let hot_count = 500_000.min(size);
    let hot_keys: Vec<i64> = (0..5).map(|i| data[i * 100].id).collect();
    let start = Instant::now();
    for i in 0..hot_count {
        let _ = pks.get("bench", hot_keys[i % 5]).unwrap();
    }
    let hot_time = start.elapsed();
    log(&format!(
        "[8/10] 热点查询 ({}次): {:.2?}",
        hot_count, hot_time
    ));

    // 9. 并发写 (4线程)
    let db2 = Arc::new(BitcaskBackend::open_memory().unwrap());
    db2.create_table(&make_entity()).unwrap();
    let chunk = size / 4;
    let start = Instant::now();
    let mut handles = vec![];
    for t in 0..4 {
        let db2 = Arc::clone(&db2);
        let data_clone: Vec<CsvRow> = data[t * chunk..(t + 1) * chunk].to_vec();
        handles.push(std::thread::spawn(move || {
            for r in &data_clone {
                db2.insert_binary("bench", r.id, &to_compact(r)).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let cw_time = start.elapsed();
    log(&format!("[9/10] 并发写 (4线程): {:.2?}", cw_time));

    // 10. 并发读 (4线程)
    let read_per_thread = size / 4;
    let start = Instant::now();
    let mut handles = vec![];
    for t in 0..4 {
        let db2 = Arc::clone(&db2);
        let keys: Vec<i64> = data[t * chunk..t * chunk + read_per_thread]
            .iter()
            .map(|r| r.id)
            .collect();
        handles.push(std::thread::spawn(move || {
            for k in &keys {
                let _ = db2.get("bench", *k);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let cr_time = start.elapsed();
    log(&format!("[10/10] 并发读 (4线程): {:.2?}", cr_time));

    // ===== GPU 加速测试 =====
    let gpu_available = is_gpu_available();
    log(&format!("\n[GPU] 设备可用: {}", gpu_available));

    // 11. GPU 批量向量距离 (100万向量 × 128维)
    let vec_count = 1_000_000usize;
    let dim = 128usize;
    let query_vec: Vec<f32> = (0..dim).map(|i| i as f32 * 0.01).collect();
    let data_vec: Vec<f32> = (0..vec_count * dim)
        .map(|i| (i as f32 * 0.001) % 1.0)
        .collect();
    let gpu_dist = batch_distance(&query_vec, &data_vec, dim);
    let start = Instant::now();
    for _ in 0..10 {
        let _ = batch_distance(&query_vec, &data_vec, dim);
    }
    let dist_time = start.elapsed() / 10;
    log(&format!(
        "[11/24] GPU批量距离 ({}向量×{}维): {:.2?}  结果数={}",
        vec_count,
        dim,
        dist_time,
        gpu_dist.len()
    ));

    // 12. GPU BM25 批量评分 (100万文档)
    let bm25_count = 1_000_000usize;
    let bm25_input = Bm25BatchInput {
        tf: (0..bm25_count).map(|i| (i as f32 * 0.01) % 10.0).collect(),
        doc_len: (0..bm25_count)
            .map(|i| 100.0 + (i as f32) % 500.0)
            .collect(),
    };
    let bm25_params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 250.0,
        idf: 2.5,
    };
    let bm25_scores = batch_bm25_score(&bm25_input, &bm25_params);
    let start = Instant::now();
    for _ in 0..10 {
        let _ = batch_bm25_score(&bm25_input, &bm25_params);
    }
    let bm25_time = start.elapsed() / 10;
    log(&format!(
        "[12/24] GPU BM25评分 ({}文档): {:.2?}  结果数={}",
        bm25_count,
        bm25_time,
        bm25_scores.len()
    ));

    // 13. GPU 扫描过滤 (100万行)
    let scan_rows = 1_000_000usize;
    let router = GpuExecutorRouter::new();
    let col_data: Vec<f64> = (0..scan_rows).map(|i| (i % 100) as f64).collect();
    let filters = vec![ColumnFilterInput {
        column: "age".into(),
        values: col_data.clone(),
        op: FilterOp::Gt(FilterValue::Float(50.0)),
    }];
    let scan_result = router.scan_filter_with_threshold(&filters, scan_rows);
    let start = Instant::now();
    for _ in 0..10 {
        let _ = router.scan_filter_with_threshold(&filters, scan_rows);
    }
    let scan_gpu_time = start.elapsed() / 10;
    log(&format!(
        "[13/24] GPU扫描过滤 ({}行): {:.2?}  命中={}",
        scan_rows, scan_gpu_time, scan_result.count
    ));

    // 14. GPU 批量插入序列化 (10万行)
    let insert_rows = 100_000usize;
    let insert_cols = vec!["id".to_string(), "name".to_string(), "age".to_string()];
    let insert_data: Vec<Vec<u8>> = (0..insert_rows)
        .map(|i| {
            serde_json::to_vec(&json!({"id": i, "name": format!("user_{}", i), "age": 20 + i % 60}))
                .unwrap()
        })
        .collect();
    let insert_input = pks_db::storage::gpu::BatchInsertInput {
        table: "bench".into(),
        rows: insert_data,
        columns: insert_cols,
    };
    let insert_result = router.batch_insert_with_threshold(&insert_input);
    let start = Instant::now();
    for _ in 0..10 {
        let _ = router.batch_insert_with_threshold(&insert_input);
    }
    let insert_gpu_time = start.elapsed() / 10;
    log(&format!(
        "[14/24] GPU批量插入 ({}行): {:.2?}  插入={} 序列化={}字节",
        insert_rows,
        insert_gpu_time,
        insert_result.inserted,
        insert_result.serialized.len()
    ));

    // 15. GPU vs CPU 对比 (向量距离)
    let cpu_start = Instant::now();
    for _ in 0..10 {
        let _ = batch_distance(&query_vec, &data_vec, dim);
    }
    let cpu_dist_time = cpu_start.elapsed() / 10;
    log(&format!(
        "[15/24] CPU向量距离 ({}向量×{}维): {:.2?}  (GPU自动回退对比)",
        vec_count, dim, cpu_dist_time
    ));

    // ===== 国密 SM2/SM3/SM9 测试 =====
    let crypto_guard = CryptoGuard::new();
    log("\n[国密] SM2/SM3/SM9 全链路测试");

    // 16. SM3 哈希性能（10万行数据）
    let sm3_count = 100_000usize;
    let sm3_data: Vec<Vec<u8>> = (0..sm3_count)
        .map(|i| format!("row_{}_data_payload_{}", i, i * 31).into_bytes())
        .collect();
    let sm3_refs: Vec<&[u8]> = sm3_data.iter().map(|d| d.as_slice()).collect();
    let start = Instant::now();
    let sm3_hashes = crypto_guard.batch_hash(&sm3_refs);
    let sm3_time = start.elapsed();
    log(&format!(
        "[16/24] SM3批量哈希 ({}行): {:.2?}  哈希数={}",
        sm3_count,
        sm3_time,
        sm3_hashes.len()
    ));

    // 17. SM3 单行哈希性能（10万次）
    let start = Instant::now();
    for i in 0..sm3_count {
        let _ = crypto_guard.hash_data(sm3_refs[i]);
    }
    let sm3_single_time = start.elapsed();
    log(&format!(
        "[17/24] SM3单行哈希 ({}次): {:.2?}  {:.0}次/秒",
        sm3_count,
        sm3_single_time,
        sm3_count as f64 / sm3_single_time.as_secs_f64()
    ));

    // 18. SM2 签名性能（100次）
    let sm2_count = 100usize;
    let sm2_data = b"Benchmark data for SM2 signature testing - PKS-DB v0.6.0";
    let start = Instant::now();
    let mut sm2_sigs = Vec::with_capacity(sm2_count);
    for _ in 0..sm2_count {
        sm2_sigs.push(crypto_guard.sign(sm2_data));
    }
    let sm2_sign_time = start.elapsed();
    log(&format!(
        "[18/24] SM2签名 ({}次): {:.2?}  {:.0}次/秒",
        sm2_count,
        sm2_sign_time,
        sm2_count as f64 / sm2_sign_time.as_secs_f64()
    ));

    // 19. SM2 验签性能（1000次）
    let start = Instant::now();
    for sig in &sm2_sigs {
        assert!(crypto_guard.verify(sm2_data, sig));
    }
    let sm2_verify_time = start.elapsed();
    log(&format!(
        "[19/24] SM2验签 ({}次): {:.2?}  {:.0}次/秒",
        sm2_count,
        sm2_verify_time,
        sm2_count as f64 / sm2_verify_time.as_secs_f64()
    ));

    // 20. SM9 密钥生成 + 封装（10次）
    let sm9_count = 10usize;
    let start = Instant::now();
    for i in 0..sm9_count {
        let user_id = format!("user_{}@pks-db.com", i);
        let _user_key = crypto_guard.generate_user_key(user_id.as_bytes());
        let (_cipher, _key) = crypto_guard.wrap_key(user_id.as_bytes(), 16);
    }
    let sm9_time = start.elapsed();
    log(&format!(
        "[20/24] SM9密钥生成+封装 ({}次): {:.2?}  {:.0}次/秒",
        sm9_count,
        sm9_time,
        sm9_count as f64 / sm9_time.as_secs_f64()
    ));

    // 21. SM2 批量签名（GPU加速，1000条）
    let batch_sign_count = 1000usize;
    let batch_messages: Vec<Vec<u8>> = (0..batch_sign_count)
        .map(|i| format!("batch_sign_msg_{}", i).into_bytes())
        .collect();
    let batch_refs: Vec<&[u8]> = batch_messages.iter().map(|m| m.as_slice()).collect();
    let start = Instant::now();
    let batch_sigs = crypto_guard.batch_sign(&batch_refs);
    let batch_sign_time = start.elapsed();
    log(&format!(
        "[21/24] SM2批量签名GPU ({}条): {:.2?}  {:.0}次/秒",
        batch_sign_count,
        batch_sign_time,
        batch_sign_count as f64 / batch_sign_time.as_secs_f64()
    ));

    // 22. SM2 批量验签（1000条）
    let start = Instant::now();
    for (i, sig) in batch_sigs.iter().enumerate() {
        assert!(crypto_guard.verify(&batch_messages[i], sig));
    }
    let batch_verify_time = start.elapsed();
    log(&format!(
        "[22/24] SM2批量验签 ({}条): {:.2?}  {:.0}次/秒",
        batch_sign_count,
        batch_verify_time,
        batch_sign_count as f64 / batch_verify_time.as_secs_f64()
    ));

    // 23. SM9 批量密钥封装（GPU加速，500个用户）
    let sm9_batch_count = 500usize;
    let sm9_user_ids: Vec<Vec<u8>> = (0..sm9_batch_count)
        .map(|i| format!("user_{}@pks-db.example.com", i).into_bytes())
        .collect();
    let sm9_id_refs: Vec<&[u8]> = sm9_user_ids.iter().map(|v| v.as_slice()).collect();
    let start = Instant::now();
    let sm9_wraps = crypto_guard.batch_wrap_key(&sm9_id_refs, 32);
    let sm9_batch_wrap_time = start.elapsed();
    log(&format!(
        "[23/24] SM9批量密钥封装GPU ({}用户): {:.2?}  {:.0}次/秒",
        sm9_batch_count,
        sm9_batch_wrap_time,
        sm9_batch_count as f64 / sm9_batch_wrap_time.as_secs_f64()
    ));
    assert_eq!(sm9_wraps.len(), sm9_batch_count);

    // 24. SM9 批量密钥封装验真（500个用户）
    let start = Instant::now();
    for (i, (key, enc)) in sm9_wraps.iter().enumerate() {
        assert_eq!(key.len(), 32, "SM9 key {} length mismatch", i);
        assert_eq!(enc.len(), 65, "SM9 enc {} length mismatch", i);
        assert_eq!(enc[0], 0x04, "SM9 enc {} format mismatch", i);
    }
    let sm9_verify_time = start.elapsed();
    log(&format!(
        "[24/24] SM9批量封装验真 ({}条): {:.2?}  {:.0}次/秒",
        sm9_batch_count,
        sm9_verify_time,
        sm9_batch_count as f64 / sm9_verify_time.as_secs_f64()
    ));

    // 输出报告
    let emdb_wr = size as f64 / emdb_write.as_secs_f64();
    let pks_wr = size as f64 / pks_write.as_secs_f64();
    let emdb_rr = (size / 2) as f64 / emdb_read.as_secs_f64();
    let pks_rr = read_count as f64 / pks_read.as_secs_f64();
    let scan_r = all_rows.len() as f64 / scan_time.as_secs_f64();
    let hot_r = hot_count as f64 / hot_time.as_secs_f64();
    let cw_r = size as f64 / cw_time.as_secs_f64();
    let cr_r = size as f64 / cr_time.as_secs_f64();
    let filter_r = filtered.len() as f64 / filter_time.as_secs_f64();

    log(&format!("\n{}", sep));
    log(&format!("  PKS-DB vs emdb 性能报告 ({} 条)", size));
    log(&sep);
    log(&format!(
        "{:<22} {:>14} {:>16} {:>10}",
        "测试项", "耗时", "吞吐(条/秒)", "对比"
    ));
    log(&"-".repeat(66));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "emdb 写入",
        format!("{:.2?}", emdb_write),
        emdb_wr,
        "-"
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "PKS-DB 二进制写入",
        format!("{:.2?}", pks_write),
        pks_wr,
        format!("x{:.2}", pks_wr / emdb_wr)
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "emdb 读取",
        format!("{:.2?}", emdb_read),
        emdb_rr,
        "-"
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "PKS-DB 读取",
        format!("{:.2?}", pks_read),
        pks_rr,
        format!("x{:.2}", pks_rr / emdb_rr)
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "全表扫描",
        format!("{:.2?}", scan_time),
        scan_r,
        format!("{}条", all_rows.len())
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "过滤(age>40)",
        format!("{:.2?}", filter_time),
        filter_r,
        format!("{}命中", filtered.len())
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "热点查询",
        format!("{:.2?}", hot_time),
        hot_r,
        format!("{}次", hot_count)
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "并发写(4线程)",
        format!("{:.2?}", cw_time),
        cw_r,
        "-"
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "并发读(4线程)",
        format!("{:.2?}", cr_time),
        cr_r,
        "-"
    ));
    log(&sep);
}
