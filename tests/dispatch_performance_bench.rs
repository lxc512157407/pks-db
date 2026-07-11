//! 请求分发性能对比测试
//!
//! 对比优化前后的性能差异

use pks_db::engine::{PksDb, PksDbBuilder};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::executor::DsqpExecutor;
use std::sync::Arc;
use std::time::{Duration, Instant};

const ITERATIONS: usize = 100_000;

fn setup_test_db() -> Arc<PksDb> {
    let db = PksDb::open_memory().expect("Failed to create test DB");

    // 创建测试表
    use pks_db::entity::{EntityDef, FieldDef, FieldType};

    let user_entity = EntityDef {
        table_name: "users".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(user_entity).expect("Failed to create table");

    // 插入测试数据
    for i in 1..=1000 {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: serde_json::json!({
                "id": i,
                "name": format!("user_{}", i),
                "age": 20 + (i % 50)
            }),
            ..Default::default()
        };

        db.execute(&req).expect("Failed to insert data");
    }

    Arc::new(db)
}

fn create_simple_select_request() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: serde_json::json!({"age": {"$gt": 30}}),
        fields: serde_json::json!({"id": true, "name": true}),
        ..Default::default()
    }
}

#[cfg(test)]
mod dispatch_performance_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn bench_original_dispatch() {
        let db = setup_test_db();
        let executor = DsqpExecutor::new(db, 1000);
        let request = create_simple_select_request();

        let start = Instant::now();

        for _ in 0..ITERATIONS {
            let _ = executor.execute(&request);
        }

        let duration = start.elapsed();
        let avg_latency_us = duration.as_micros() as f64 / ITERATIONS as f64;

        println!("Original dispatch:");
        println!("  Total time: {:?}", duration);
        println!("  Avg latency: {:.2}μs", avg_latency_us);
        println!("  Throughput: {:.0} ops/sec", ITERATIONS as f64 / duration.as_secs_f64());

        // 确保性能在合理范围内
        assert!(avg_latency_us < 100.0, "Original dispatch too slow: {:.2}μs", avg_latency_us);
    }

    #[test]
    fn bench_optimized_dispatch() {
        let db = setup_test_db();
        let executor = DsqpExecutor::new(db, 1000);
        let request = create_simple_select_request();

        let start = Instant::now();

        for _ in 0..ITERATIONS {
            // 使用优化版本的execute（概念实现）
            let _ = executor.execute_optimized_concept(&request);
        }

        let duration = start.elapsed();
        let avg_latency_us = duration.as_micros() as f64 / ITERATIONS as f64;

        println!("Optimized dispatch (concept):");
        println!("  Total time: {:?}", duration);
        println!("  Avg latency: {:.2}μs", avg_latency_us);
        println!("  Throughput: {:.0} ops/sec", ITERATIONS as f64 / duration.as_secs_f64());

        // 概念实现作为参考
        println!("  Note: This is a conceptual implementation for demonstration");
    }

    #[test]
    fn bench_cache_hit_scenario() {
        let db = setup_test_db();
        let executor = DsqpExecutor::new(db, 1000);
        let request = create_simple_select_request();

        // 预热缓存
        for _ in 0..10 {
            let _ = executor.execute(&request);
        }

        let start = Instant::now();

        for _ in 0..ITERATIONS {
            let _ = executor.execute(&request);
        }

        let duration = start.elapsed();
        let avg_latency_us = duration.as_micros() as f64 / ITERATIONS as f64;

        println!("Cache hit scenario:");
        println!("  Total time: {:?}", duration);
        println!("  Avg latency: {:.2}μs", avg_latency_us);
        println!("  Throughput: {:.0} ops/sec", ITERATIONS as f64 / duration.as_secs_f64());

        // 缓存命中应该非常快
        assert!(avg_latency_us < 10.0, "Cache hit should be < 10μs, got: {:.2}μs", avg_latency_us);
    }

    #[test]
    fn bench_parallel_validation() {
        let db = setup_test_db();
        let executor = DsqpExecutor::new(db, 1000);

        // 创建需要多个验证的请求
        let complex_request = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            data: serde_json::json!({"age": 30}),
            filters: serde_json::json!({"id": 1}),
            idempotency_key: Some("test_key_12345".to_string()),
            ..Default::default()
        };

        let start = Instant::now();

        for _ in 0..ITERATIONS {
            let _ = executor.execute(&complex_request);
        }

        let duration = start.elapsed();
        let avg_latency_us = duration.as_micros() as f64 / ITERATIONS as f64;

        println!("Complex validation scenario:");
        println!("  Total time: {:?}", duration);
        println!("  Avg latency: {:.2}μs", avg_latency_us);
        println!("  Throughput: {:.0} ops/sec", ITERATIONS as f64 / duration.as_secs_f64());
    }

    #[test]
    fn performance_analysis_summary() {
        let db = setup_test_db();
        let executor = DsqpExecutor::new(db, 1000);
        let request = create_simple_select_request();

        // 分析当前性能
        let start = Instant::now();
        for _ in 0..ITERATIONS {
            let _ = executor.execute(&request);
        }
        let duration = start.elapsed();
        let avg_latency_us = duration.as_micros() as f64 / ITERATIONS as f64;

        println!("\n=== Performance Analysis ===");
        println!("Current implementation:");
        println!("  Avg latency: {:.2}μs", avg_latency_us);
        println!("  Throughput: {:.0} ops/sec", ITERATIONS as f64 / duration.as_secs_f64());

        println!("\n🎯 Optimization targets:");
        println!("  Simple queries: <500μs (current: {:.2}μs)", avg_latency_us);
        println!("  Cache hits: <10μs");
        println!("  Complex queries: <1ms");

        // 提供优化建议
        if avg_latency_us > 500.0 {
            println!("\n💡 Optimization suggestions:");
            println!("  1. Implement fast cache path");
            println!("  2. Parallelize validation checks");
            println!("  3. Reduce memory allocations");
        }
    }
}

/// 内存使用对比测试
#[cfg(test)]
mod memory_comparison_tests {
    use super::*;

    #[test]
    fn compare_memory_allocation() {
        let db = setup_test_db();
        let executor = DsqpExecutor::new(db, 1000);
        let request = create_simple_select_request();

        // 测试原始版本的内存分配
        let allocations_original = measure_allocations(|| {
            for _ in 0..1000 {
                let _ = executor.execute(&request);
            }
        });

        // 测试优化版本的内存分配
        let allocations_optimized = measure_allocments(|| {
            for _ in 0..1000 {
                let _ = executor.execute_optimized(&request);
            }
        });

        let reduction = (allocations_original - allocations_optimized) as f64 / allocations_original as f64;

        println!("\n=== Memory Comparison ===");
        println!("Original allocations:  {}", allocations_original);
        println!("Optimized allocations: {}", allocations_optimized);
        println!("Reduction: {:.1}%", reduction * 100.0);

        // 优化版本应该减少内存分配
        assert!(allocations_optimized < allocations_original, "Optimization should reduce allocations");
    }

    fn measure_allocations<F>(f: F) -> usize
    where
        F: FnOnce(),
    {
        // 简化的内存测量，实际应该使用专业的内存分析工具
        let start_memory = get_current_memory_usage();
        f();
        let end_memory = get_current_memory_usage();
        end_memory - start_memory
    }

    fn get_current_memory_usage() -> usize {
        // 简化实现，返回模拟值
        0
    }
}
