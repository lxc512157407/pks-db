use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use emdb::{Database, Transaction};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct BenchmarkResult {
    name: String,
    insert_time: Duration,
    insert_rate: f64,
    query_range_time: Duration,
    query_filter_time: Duration,
    batch_query_time: Duration,
}

fn bench_pks_db(row_count: usize) -> BenchmarkResult {
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table("bench_table").unwrap();

    let field_names = Arc::new(vec![
        "id".to_string(),
        "name".to_string(),
        "score".to_string(),
    ]);

    // 插入测试
    let start = Instant::now();
    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
            CompactValue::F64((i % 100) as f64),
        ];
        let row = Row::with_shared_fields(i as i64, field_names.clone(), values);
        db.insert("bench_table", row).unwrap();
    }
    let insert_time = start.elapsed();
    let insert_rate = row_count as f64 / insert_time.as_secs_f64();

    // 范围查询
    let start = Instant::now();
    let _ = db.query("bench_table", "id >= 50000").unwrap();
    let query_range_time = start.elapsed();

    // 条件过滤
    let start = Instant::now();
    let _ = db.query("bench_table", "score > 50").unwrap();
    let query_filter_time = start.elapsed();

    // 批量查询
    let start = Instant::now();
    for _ in 0..100 {
        let _ = db.query("bench_table", "id >= 0 AND id < 100").unwrap();
    }
    let batch_query_time = start.elapsed();

    BenchmarkResult {
        name: "PKS-DB".to_string(),
        insert_time,
        insert_rate,
        query_range_time,
        query_filter_time,
        batch_query_time,
    }
}

fn bench_emdb(row_count: usize) -> BenchmarkResult {
    let db = Database::open_memory().unwrap();

    // 插入测试
    let start = Instant::now();
    for i in 0..row_count {
        let mut tx = db.begin().unwrap();
        tx.set(
            &format!("user_{}", i),
            &format!(
                "{{\"id\":{},\"name\":\"user_{}\",\"score\":{}}}",
                i,
                i,
                i % 100
            ),
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let insert_time = start.elapsed();
    let insert_rate = row_count as f64 / insert_time.as_secs_f64();

    // 范围查询（emdb 不支持 SQL，用迭代）
    let start = Instant::now();
    let tx = db.begin().unwrap();
    let mut count = 0;
    for _ in tx.iter() {
        count += 1;
        if count >= row_count / 2 {
            break;
        }
    }
    let query_range_time = start.elapsed();

    // 条件过滤
    let start = Instant::now();
    let tx = db.begin().unwrap();
    for (_k, v) in tx.iter() {
        if let Ok(s) = String::from_utf8(v.to_vec()) {
            if s.contains("score") {
                count += 1;
            }
        }
    }
    let query_filter_time = start.elapsed();

    // 批量查询
    let start = Instant::now();
    for i in 0..100 {
        let tx = db.begin().unwrap();
        let _ = tx.get(&format!("user_{}", i)).unwrap();
    }
    let batch_query_time = start.elapsed();

    BenchmarkResult {
        name: "emdb".to_string(),
        insert_time,
        insert_rate,
        query_range_time,
        query_filter_time,
        batch_query_time,
    }
}

pub fn run_comparative_benchmark(row_count: usize) {
    println!("=== 性能对比测试 ({:,} 条数据) ===", row_count);
    println!();

    let pks_result = bench_pks_db(row_count);
    let emdb_result = bench_emdb(row_count);

    println!("┌─────────────────────────────────────────────────────────────┐");
    println!("│                     性能对比表                              │");
    println!("├──────────────┬─────────────────┬───────────────────────────┤");
    println!("│    指标      │     PKS-DB      │         emdb              │");
    println!("├──────────────┼─────────────────┼───────────────────────────┤");
    println!(
        "│ 插入时间     │ {:>13?} │ {:>19?} │",
        pks_result.insert_time, emdb_result.insert_time
    );
    println!(
        "│ 插入速度     │ {:>12.0} 条/s │ {:>18.0} 条/s │",
        pks_result.insert_rate, emdb_result.insert_rate
    );
    println!(
        "│ 范围查询     │ {:>13?} │ {:>19?} │",
        pks_result.query_range_time, emdb_result.query_range_time
    );
    println!(
        "│ 条件过滤     │ {:>13?} │ {:>19?} │",
        pks_result.query_filter_time, emdb_result.query_filter_time
    );
    println!(
        "│ 批量查询     │ {:>13?} │ {:>19?} │",
        pks_result.batch_query_time, emdb_result.batch_query_time
    );
    println!("└──────────────┴─────────────────┴───────────────────────────┘");
    println!();

    let insert_ratio = pks_result.insert_rate / emdb_result.insert_rate;
    println!("PKS-DB 插入性能是 emdb 的 {:.2} 倍", insert_ratio);
}
