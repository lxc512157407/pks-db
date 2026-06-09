use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use std::sync::Arc;
use std::time::{Instant};

pub fn run_performance_test(row_count: usize) {
    let db = BitcaskBackend::open_memory().unwrap();
    
    // 创建测试表
    db.create_table("test_table").unwrap();
    
    // 准备测试数据
    let field_names = Arc::new(vec!["id".to_string(), "name".to_string(), "score".to_string()]);
    let start = Instant::now();
    
    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
            CompactValue::F64((i % 100) as f64),
        ];
        let row = Row::with_shared_fields(i as i64, field_names.clone(), values);
        db.insert("test_table", row).unwrap();
    }
    
    let insert_time = start.elapsed();
    println!("=== 插入性能 ===");
    println!("插入 {} 条数据: {:?}", row_count, insert_time);
    println!("插入速度: {:.2} 条/秒", row_count as f64 / insert_time.as_secs_f64());
    
    // 测试查询性能
    let queries = vec![
        ("id >= 50000", "范围查询"),
        ("score > 50", "条件过滤"),
        ("id >= 10000 AND id < 20000", "复合条件"),
    ];
    
    for (filter, desc) in queries {
        let start = Instant::now();
        let _result = db.query("test_table", filter).unwrap();
        let query_time = start.elapsed();
        println!("{} ({}) : {:?}", desc, filter, query_time);
    }
    
    // 测试批量查询
    let start = Instant::now();
    for _ in 0..100 {
        let _ = db.query("test_table", "id >= 0 AND id < 100").unwrap();
    }
    let batch_time = start.elapsed();
    println!("批量查询 (100次): {:?}", batch_time);
    
    println!("=== 测试完成 ===");
}