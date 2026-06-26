#[cfg(test)]
mod tests {
    use crate::storage::bitcask_backend::BitcaskBackend;
    use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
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

        let start = Instant::now();
        let _ = db.query("bench_table", "id >= 50000").unwrap();
        let query_range_time = start.elapsed();

        let start = Instant::now();
        let _ = db.query("bench_table", "score > 50").unwrap();
        let query_filter_time = start.elapsed();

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

    #[test]
    fn test_pks_db_performance_100k() {
        let row_count = 100_000;
        println!("\n=== PKS-DB 性能测试 ({:,} 条数据) ===", row_count);

        let result = bench_pks_db(row_count);

        println!("┌─────────────────────────────────────────────────────────────┐");
        println!("│                     PKS-DB 性能报告                           │");
        println!("├──────────────┬─────────────────────────────────────────────┤");
        println!("│    指标      │                   结果                        │");
        println!("├──────────────┼─────────────────────────────────────────────┤");
        println!(
            "│ 插入时间     │ {:?}                           │",
            result.insert_time
        );
        println!(
            "│ 插入速度     │ {:.2} 条/秒                                 │",
            result.insert_rate
        );
        println!(
            "│ 范围查询     │ {:?}                                  │",
            result.query_range_time
        );
        println!(
            "│ 条件过滤     │ {:?}                                  │",
            result.query_filter_time
        );
        println!(
            "│ 批量查询     │ {:?}                                  │",
            result.batch_query_time
        );
        println!("└──────────────┴─────────────────────────────────────────────┘");
    }
}
