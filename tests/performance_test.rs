use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::entity::EntityDef;
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;

fn bench_pks_db_insert(row_count: usize) -> (std::time::Duration, f64) {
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
    let duration = start.elapsed();
    let rate = row_count as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_query(row_count: usize) -> (std::time::Duration, std::time::Duration) {
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&EntityDef {
        table_name: "bench".into(),
        ..Default::default()
    }).unwrap();
    
    for i in 0..row_count {
        let values = HashMap::from([
            ("id".into(), json!(i as i64)),
            ("name".into(), json!(format!("user_{}", i))),
            ("score".into(), json!((i % 100) as f64)),
        ]);
        db.insert("bench", i as i64, values).unwrap();
    }
    
    let start = Instant::now();
    for _ in 0..1000 {
        let _ = db.get("bench", 500);
    }
    let query_point = start.elapsed();
    
    let start = Instant::now();
    let _ = db.scan("bench");
    let query_scan = start.elapsed();
    
    (query_point, query_scan)
}

#[test]
fn test_pks_db_performance_1k() {
    let row_count = 1_000;
    
    println!("\n=== PKS-DB 性能测试 (1,000 条数据) ===");
    
    let (insert_time, insert_rate) = bench_pks_db_insert(row_count);
    let (query_point, query_scan) = bench_pks_db_query(row_count);
    
    println!("");
    println!("========================================");
    println!("       PKS-DB 全流程二进制性能报告     ");
    println!("========================================");
    println!("");
    println!("[ 插入性能 ]");
    println!("  数据量  : {:>10} 条", row_count);
    println!("  耗时    : {:?}", insert_time);
    println!("  吞吐量  : {:.2} 条/秒", insert_rate);
    println!("");
    println!("[ 查询性能 ]");
    println!("  点查询   : {:?} (1000次)", query_point);
    println!("  全表扫描 : {:?}", query_scan);
    println!("");
    println!("========================================");
    
    assert!(insert_rate > 0.0);
}