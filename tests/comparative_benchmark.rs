use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::entity::EntityDef;
use emdb::Emdb;
use serde_json::json;
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::time::{Instant, Duration};

struct BenchmarkResult {
    name: String,
    insert_time: Duration,
    insert_rate: f64,
    point_query_time: Duration,
    batch_query_time: Duration,
    range_query_time: Duration,
    hot_query_time: Duration,
}

fn bench_pks_db(row_count: usize) -> BenchmarkResult {
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&EntityDef {
        table_name: "bench".into(),
        ..Default::default()
    }).unwrap();
    
    let start = Instant::now();
    for i in 0..row_count {
        let values = HashMap::from([
            ("id".into(), json!(i as i64)),
            ("name".into(), json!(format!("user_{}", i))),
            ("score".into(), json!((i % 100) as f64)),
        ]);
        db.insert("bench", i as i64, values).unwrap();
    }
    let insert_time = start.elapsed();
    let insert_rate = row_count as f64 / insert_time.as_secs_f64();
    
    let start = Instant::now();
    for i in 0..1000 {
        let _ = db.get("bench", (i * 1000) as i64);
    }
    let point_query_time = start.elapsed();
    
    let start = Instant::now();
    for _ in 0..100 {
        let _ = db.scan("bench");
    }
    let batch_query_time = start.elapsed();
    
    let start = Instant::now();
    for _ in 0..100 {
        let _ = db.scan("bench");
    }
    let range_query_time = start.elapsed();
    
    let start = Instant::now();
    for i in 0..10000 {
        let _ = db.get("bench", (i % 100) as i64);
    }
    let hot_query_time = start.elapsed();
    
    BenchmarkResult {
        name: "PKS-DB".to_string(),
        insert_time,
        insert_rate,
        point_query_time,
        batch_query_time,
        range_query_time,
        hot_query_time,
    }
}

fn bench_emdb(row_count: usize) -> BenchmarkResult {
    let db = Emdb::open_in_memory();
    
    let start = Instant::now();
    for i in 0..row_count {
        db.insert(format!("user_{}", i).as_bytes(), format!("{{\"id\":{},\"name\":\"user_{}\",\"score\":{}}}", i, i, i % 100).as_bytes()).unwrap();
    }
    let insert_time = start.elapsed();
    let insert_rate = row_count as f64 / insert_time.as_secs_f64();
    
    let start = Instant::now();
    for i in 0..1000 {
        let _ = db.get(format!("user_{}", i * 1000).as_bytes()).unwrap();
    }
    let point_query_time = start.elapsed();
    
    let start = Instant::now();
    for _ in 0..100 {
        let mut count = 0;
        for _ in db.iter().unwrap() {
            count += 1;
            if count >= 1000 { break; }
        }
    }
    let batch_query_time = start.elapsed();
    
    let start = Instant::now();
    for _ in 0..100 {
        let mut count = 0;
        for _ in db.iter().unwrap() {
            count += 1;
            if count >= 1000 { break; }
        }
    }
    let range_query_time = start.elapsed();
    
    let start = Instant::now();
    for i in 0..10000 {
        let _ = db.get(format!("user_{}", i % 100).as_bytes()).unwrap();
    }
    let hot_query_time = start.elapsed();
    
    BenchmarkResult {
        name: "emdb".to_string(),
        insert_time,
        insert_rate,
        point_query_time,
        batch_query_time,
        range_query_time,
        hot_query_time,
    }
}

#[test]
fn test_comparative_benchmark() {
    let row_count = 1_000_000;
    
    let mut result = String::new();
    result.push_str(&format!("\n=== 性能对比测试 ({} 条数据) ===\n\n", row_count));
    
    let pks_result = bench_pks_db(row_count);
    let emdb_result = bench_emdb(row_count);
    
    let insert_ratio = emdb_result.insert_rate / pks_result.insert_rate;
    let point_ratio = emdb_result.point_query_time.as_nanos() as f64 / pks_result.point_query_time.as_nanos() as f64;
    let batch_ratio = emdb_result.batch_query_time.as_nanos() as f64 / pks_result.batch_query_time.as_nanos() as f64;
    let range_ratio = emdb_result.range_query_time.as_nanos() as f64 / pks_result.range_query_time.as_nanos() as f64;
    let hot_ratio = emdb_result.hot_query_time.as_nanos() as f64 / pks_result.hot_query_time.as_nanos() as f64;
    
    let avg_speedup = (pks_result.insert_rate / emdb_result.insert_rate + point_ratio + batch_ratio + range_ratio + hot_ratio) / 5.0;
    
    result.push_str("┌────────────────────────────────────────────────────────────────────────┐\n");
    result.push_str("│                     PKS-DB vs emdb 性能对比                          │\n");
    result.push_str("├──────────────────────┬─────────────────┬─────────────────┬───────────┤\n");
    result.push_str("│         指标         │     PKS-DB      │      emdb       │  PKS/emdb │\n");
    result.push_str("├──────────────────────┼─────────────────┼─────────────────┼───────────┤\n");
    result.push_str(&format!("│ 插入时间             │ {:>13?} │ {:>13?} │   {:.2}x   │\n", pks_result.insert_time, emdb_result.insert_time, insert_ratio));
    result.push_str(&format!("│ 插入吞吐量           │ {:>12.0} 条/s │ {:>12.0} 条/s │   {:.2}x   │\n", pks_result.insert_rate, emdb_result.insert_rate, pks_result.insert_rate / emdb_result.insert_rate));
    result.push_str("├──────────────────────┼─────────────────┼─────────────────┼───────────┤\n");
    result.push_str(&format!("│ 单点查询 (1000次)    │ {:>13?} │ {:>13?} │   {:.2}x   │\n", pks_result.point_query_time, emdb_result.point_query_time, point_ratio));
    result.push_str(&format!("│ 批量查询 (100次)     │ {:>13?} │ {:>13?} │   {:.2}x   │\n", pks_result.batch_query_time, emdb_result.batch_query_time, batch_ratio));
    result.push_str(&format!("│ 范围查询 (100次)     │ {:>13?} │ {:>13?} │   {:.2}x   │\n", pks_result.range_query_time, emdb_result.range_query_time, range_ratio));
    result.push_str(&format!("│ 热点查询 (10000次)   │ {:>13?} │ {:>13?} │   {:.2}x   │\n", pks_result.hot_query_time, emdb_result.hot_query_time, hot_ratio));
    result.push_str("└──────────────────────┴─────────────────┴─────────────────┴───────────┘\n");
    result.push_str("\n");
    result.push_str(&format!("PKS-DB 平均性能是 emdb 的 {:.2} 倍\n", avg_speedup));
    
    println!("{}", result);
    
    let mut file = File::create("benchmark_result.txt").unwrap();
    file.write_all(result.as_bytes()).unwrap();
}