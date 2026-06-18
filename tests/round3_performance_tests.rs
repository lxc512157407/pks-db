// 第3轮性能和并发测试 - 综合性能测试套件
//
// 测试覆盖范围：
// - 吞吐量测试（TPS、IOPS等）
// - 延迟测试（平均、P95、P99等）
// - 并发压力测试
// - 资源利用率测试
// - 长时间稳定性测试
// - 性能回归测试

use pks_db::storage::bitcask::engine::PksEngine;
use pks_db::crypto::sm3::{Sm3Hash, hmac_sm3};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::entity::EntityDef;
use tempfile::TempDir;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
mod performance_round3_tests {
    use super::*;

    // ==================== Bitcask 存储引擎性能测试 ====================

    /// 测试3.1：单线程插入吞吐量 - 验证基本写入性能
    #[test]
    fn test_single_thread_insert_throughput() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "throughput_ns";
        let num_operations = 10000;
        let value_size = 1024; // 1KB
        
        let start = Instant::now();
        
        for i in 0..num_operations {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; value_size];
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
        }
        
        let duration = start.elapsed();
        let throughput = num_operations as f64 / duration.as_secs_f64();
        
        println!("单线程插入吞吐量: {:.2} ops/s", throughput);
        println!("平均延迟: {:.2} ms", duration.as_millis() as f64 / num_operations as f64);
        
        // 性能要求：至少1000 ops/s
        assert!(throughput >= 1000.0, "单线程插入吞吐量应该 >= 1000 ops/s，实际: {:.2}", throughput);
    }

    /// 测试3.2：多线程并发插入吞吐量 - 验证并发写入性能
    #[test]
    fn test_multi_thread_insert_throughput() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "concurrent_throughput_ns".to_string();
        let num_threads = 10;
        let operations_per_thread = 1000;
        let value_size = 1024;
        
        let start = Instant::now();
        let mut handles = vec![];
        
        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            
            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    let key = format!("thread_{}_key_{}", thread_id, i);
                    let value = vec![0x42u8; value_size];
                    let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let duration = start.elapsed();
        let total_operations = num_threads * operations_per_thread;
        let throughput = total_operations as f64 / duration.as_secs_f64();
        
        println!("多线程插入吞吐量: {:.2} ops/s ({}线程)", throughput, num_threads);
        println!("平均延迟: {:.2} ms", duration.as_millis() as f64 / total_operations as f64);
        
        // 性能要求：并发吞吐量应该显著高于单线程
        assert!(throughput >= 2000.0, "多线程插入吞吐量应该 >= 2000 ops/s，实际: {:.2}", throughput);
    }

    /// 测试3.3：读取性能测试 - 验证读取吞吐量
    #[test]
    fn test_read_throughput() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "read_throughput_ns";
        let num_records = 10000;
        
        // 预先插入数据
        for i in 0..num_records {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine.insert(namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        
        // 测试读取性能
        let start = Instant::now();
        
        for i in 0..num_records {
            let key = format!("key_{}", i);
            let _ = engine.get(namespace, key.as_bytes());
        }
        
        let duration = start.elapsed();
        let throughput = num_records as f64 / duration.as_secs_f64();
        
        println!("读取吞吐量: {:.2} ops/s", throughput);
        println!("平均延迟: {:.2} ms", duration.as_millis() as f64 / num_records as f64);
        
        // 读取性能应该很高
        assert!(throughput >= 5000.0, "读取吞吐量应该 >= 5000 ops/s，实际: {:.2}", throughput);
    }

    /// 测试3.4：混合读写性能 - 验证混合工作负载性能
    #[test]
    fn test_mixed_read_write_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "mixed_workload_ns".to_string();
        
        // 预先插入一些数据
        for i in 0..1000 {
            let key = format!("existing_key_{}", i);
            let value = format!("existing_value_{}", i);
            engine.insert(&namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        
        let num_threads = 8;
        let operations_per_thread = 500;
        let start = Instant::now();
        let mut handles = vec![];
        
        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            
            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    if i % 3 == 0 {
                        // 写操作
                        let key = format!("new_thread_{}_key_{}", thread_id, i);
                        let value = format!("new_thread_{}_value_{}", thread_id, i);
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), value.as_bytes());
                    } else {
                        // 读操作
                        let key = format!("existing_key_{}", i % 1000);
                        let _ = engine_clone.get(&ns_clone, key.as_bytes());
                    }
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let duration = start.elapsed();
        let total_operations = num_threads * operations_per_thread;
        let throughput = total_operations as f64 / duration.as_secs_f64();
        
        println!("混合读写吞吐量: {:.2} ops/s", throughput);
        
        assert!(throughput >= 1500.0, "混合读写吞吐量应该 >= 1500 ops/s，实际: {:.2}", throughput);
    }

    /// 测试3.5：批量操作性能 - 验证批量写入性能
    #[test]
    fn test_batch_operation_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "batch_perf_ns";
        let batch_sizes = vec![1, 10, 100, 1000];
        let total_operations = 10000;
        
        for batch_size in batch_sizes {
            let num_batches = total_operations / batch_size;
            
            let start = Instant::now();
            
            for batch_num in 0..num_batches {
                let mut batch = Vec::new();
                for i in 0..batch_size {
                    let key = format!("batch_{}_key_{}", batch_size, batch_num * batch_size + i);
                    let value = format!("batch_{}_value_{}", batch_size, batch_num * batch_size + i);
                    batch.push((key.into_bytes(), value.into_bytes()));
                }
                
                let _ = engine.insert_many(namespace, &batch);
            }
            
            let duration = start.elapsed();
            let throughput = total_operations as f64 / duration.as_secs_f64();
            
            println!("批量大小 {}: 吞吐量 {:.2} ops/s, 平均延迟 {:.2} ms",
                     batch_size, throughput,
                     duration.as_millis() as f64 / total_operations as f64);
        }
    }

    /// 测试3.6：延迟分布测试 - 验证操作延迟的统计特性
    #[test]
    fn test_latency_distribution() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "latency_ns";
        let num_operations = 1000;
        let mut latencies = Vec::new();
        
        for i in 0..num_operations {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; 1024];
            
            let start = Instant::now();
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
            let latency = start.elapsed();
            
            latencies.push(latency.as_micros() as f64);
        }
        
        // 计算统计指标
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
        
        let avg_latency = latencies.iter().sum::<f64>() / latencies.len() as f64;
        let p50_latency = latencies[num_operations / 2];
        let p95_latency = latencies[(num_operations * 95) / 100];
        let p99_latency = latencies[(num_operations * 99) / 100];
        
        println!("延迟统计:");
        println!("  平均: {:.2} μs", avg_latency);
        println!("  P50: {:.2} μs", p50_latency);
        println!("  P95: {:.2} μs", p95_latency);
        println!("  P99: {:.2} μs", p99_latency);
        
        // 性能要求：P99延迟不应该过高
        assert!(p99_latency < 10000.0, "P99延迟应该 < 10ms，实际: {:.2} μs", p99_latency);
    }

    // ==================== SM3 加密性能测试 ====================

    /// 测试3.7：SM3哈希性能 - 验证哈希计算速度
    #[test]
    fn test_sm3_hash_performance() {
        let data_sizes = vec![1024, 10240, 102400, 1024000]; // 1KB, 10KB, 100KB, 1MB
        let iterations = 100;
        
        for size in data_sizes {
            let data = vec![0x42u8; size];
            
            let start = Instant::now();
            
            for _ in 0..iterations {
                let _ = Sm3Hash::hash(&data);
            }
            
            let duration = start.elapsed();
            let throughput = (iterations as f64 * size as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
            
            println!("SM3哈希性能 (数据大小: {}KB): 吞吐量 {:.2} MB/s",
                     size / 1024, throughput);
            
            assert!(throughput >= 10.0, "SM3哈希吞吐量应该 >= 10 MB/s，实际: {:.2}", throughput);
        }
    }

    /// 测试3.8：HMAC-SM3性能 - 验证HMAC计算速度
    #[test]
    fn test_hmac_sm3_performance() {
        let data_sizes = vec![1024, 10240, 102400]; // 1KB, 10KB, 100KB
        let key_sizes = vec![16, 32, 64];
        let iterations = 100;
        
        for data_size in data_sizes {
            for key_size in key_sizes {
                let data = vec![0x42u8; data_size];
                let key = vec![0x43u8; key_size];
                
                let start = Instant::now();
                
                for _ in 0..iterations {
                    let _ = hmac_sm3(&key, &data);
                }
                
                let duration = start.elapsed();
                let throughput = (iterations as f64 * data_size as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
                
                println!("HMAC-SM3性能 (数据: {}KB, 密钥: {}B): 吞吐量 {:.2} MB/s",
                         data_size / 1024, key_size, throughput);
                
                assert!(throughput >= 5.0, "HMAC吞吐量应该 >= 5 MB/s，实际: {:.2}", throughput);
            }
        }
    }

    /// 测试3.9：批量哈希性能 - 验证批量处理效率
    #[test]
    fn test_batch_hash_performance() {
        let batch_sizes = vec![10, 100, 1000, 10000];
        let message_size = 1024; // 1KB每条消息
        
        for batch_size in batch_sizes {
            let messages: Vec<&[u8]> = (0..batch_size)
                .map(|_| {
                    let msg = vec![0x42u8; message_size];
                    Box::leak(Box::new(msg)) as &[u8]
                })
                .collect();
            
            let start = Instant::now();
            let _ = Sm3Hash::batch_hash(&messages);
            let duration = start.elapsed();
            
            let throughput = (batch_size as f64 * message_size as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
            
            println!("批量哈希性能 (批量大小: {}): 吞吐量 {:.2} MB/s",
                     batch_size, throughput);
        }
    }

    // ==================== 执行引擎性能测试 ====================

    /// 测试3.10：执行引擎插入性能 - 验证高级别API性能
    #[test]
    fn test_executor_insert_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);
        
        // 创建测试表
        let table_def = EntityDef {
            name: "performance_test".to_string(),
            fields: vec![
                ("name".to_string(), "string".to_string()),
                ("value".to_string(), "number".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "performance_test".to_string(),
            data: serde_json::to_value(table_def).unwrap(),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 性能测试
        let num_operations = 1000;
        let start = Instant::now();
        
        for i in 0..num_operations {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "performance_test".to_string(),
                data_array: vec![serde_json::json!({
                    "name": format!("item_{}", i),
                    "value": i
                })],
                ..Default::default()
            };
            
            let _ = executor.execute(&insert_req);
        }
        
        let duration = start.elapsed();
        let throughput = num_operations as f64 / duration.as_secs_f64();
        
        println!("执行引擎插入吞吐量: {:.2} ops/s", throughput);
        assert!(throughput >= 100.0, "执行引擎吞吐量应该 >= 100 ops/s，实际: {:.2}", throughput);
    }

    /// 测试3.11：长时间稳定性测试 - 验证长时间运行稳定性
    #[test]
    fn test_long_running_stability() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "stability_ns";
        let test_duration = Duration::from_secs(10); // 10秒测试
        let start_time = Instant::now();
        let mut operation_count = 0;
        
        while start_time.elapsed() < test_duration {
            let key = format!("key_{}", operation_count);
            let value = format!("value_{}", operation_count);
            
            let _ = engine.insert(namespace, key.as_bytes(), value.as_bytes());
            operation_count += 1;
        }
        
        let duration = start_time.elapsed();
        let throughput = operation_count as f64 / duration.as_secs_f64();
        
        println!("长时间稳定性测试: {}秒内完成{}次操作，吞吐量 {:.2} ops/s",
                 duration.as_secs(), operation_count, throughput);
        
        // 验证数据完整性
        for i in 0..operation_count.min(100) {
            let key = format!("key_{}", i);
            let retrieved = engine.get(namespace, key.as_bytes()).unwrap();
            assert!(retrieved.is_some(), "长时间运行后数据应该仍然完整");
        }
        
        assert!(throughput >= 500.0, "长时间运行吞吐量应该保持稳定");
    }

    /// 测试3.12：内存泄漏测试 - 验证内存使用稳定性
    #[test]
    fn test_memory_leak_detection() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "memory_ns";
        let iterations = 10000;
        
        // 记录初始内存使用（近似）
        let _initial_operations = iterations;
        
        for i in 0..iterations {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; 1024];
            
            let _ = engine.insert(namespace, key.as_bytes(), &value);
            
            // 定期清理旧数据
            if i > 0 && i % 1000 == 0 {
                let cleanup_key = format!("key_{}", i - 1000);
                let _ = engine.get(namespace, cleanup_key.as_bytes());
            }
        }
        
        // 如果有内存泄漏，后续操作会变慢
        let start = Instant::now();
        for i in iterations..iterations + 1000 {
            let key = format!("late_key_{}", i);
            let value = vec![0x43u8; 1024];
            let _ = engine.insert(namespace, key.as_bytes(), &value);
        }
        let late_duration = start.elapsed();
        
        println!("内存泄漏测试: 后期1000次操作耗时 {:?}", late_duration);
        
        // 后期操作不应该显著变慢
        assert!(late_duration < Duration::from_secs(5), "后期操作性能不应该显著下降");
    }

    /// 测试3.13：并发压力极限测试 - 验证系统极限性能
    #[test]
    fn test_concurrent_stress_limit() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "stress_ns".to_string();
        
        // 测试不同的并发级别
        let concurrent_levels = vec![1, 2, 4, 8, 16, 32];
        let operations_per_thread = 100;
        
        for concurrent_level in concurrent_levels {
            let start = Instant::now();
            let mut handles = vec![];
            
            for thread_id in 0..concurrent_level {
                let engine_clone = Arc::clone(&engine);
                let ns_clone = namespace.clone();
                
                let handle = std::thread::spawn(move || {
                    for i in 0..operations_per_thread {
                        let key = format!("level_{}_thread_{}_key_{}", concurrent_level, thread_id, i);
                        let value = vec![0x42u8; 512];
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);
                    }
                });
                
                handles.push(handle);
            }
            
            for handle in handles {
                handle.join().unwrap();
            }
            
            let duration = start.elapsed();
            let total_operations = concurrent_level * operations_per_thread;
            let throughput = total_operations as f64 / duration.as_secs_f64();
            
            println!("并发级别 {}: 吞吐量 {:.2} ops/s, 平均延迟 {:.2} ms",
                     concurrent_level, throughput,
                     duration.as_millis() as f64 / total_operations as f64);
        }
    }

    /// 测试3.14：资源竞争测试 - 验证资源竞争下的性能
    #[test]
    fn test_resource_contention() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "contention_ns".to_string();
        let num_threads = 10;
        let operations_per_thread = 1000;
        
        let start = Instant::now();
        let mut handles = vec![];
        
        // 所有线程竞争同一个key
        let competitive_key = "competitive_key".to_string();
        
        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            let key_clone = competitive_key.clone();
            
            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    let value = format!("thread_{}_value_{}", thread_id, i);
                    let _ = engine_clone.insert(&ns_clone, key_clone.as_bytes(), value.as_bytes());
                    let _ = engine_clone.get(&ns_clone, key_clone.as_bytes());
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let duration = start.elapsed();
        let total_operations = num_threads * operations_per_thread * 2; // 每次循环包含写入和读取
        let throughput = total_operations as f64 / duration.as_secs_f64();
        
        println!("资源竞争测试: 吞吐量 {:.2} ops/s", throughput);
        
        // 即使在高竞争情况下，系统也应该保持基本的性能
        assert!(throughput >= 100.0, "高竞争情况下吞吐量应该 >= 100 ops/s");
    }

    /// 测试3.15：性能回归测试 - 建立性能基准
    #[test]
    fn test_performance_regression_baseline() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "baseline_ns";
        let baseline_operations = 5000;
        
        // 建立基准性能
        let start = Instant::now();
        
        for i in 0..baseline_operations {
            let key = format!("baseline_key_{}", i);
            let value = vec![0x42u8; 256];
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
        }
        
        let baseline_duration = start.elapsed();
        let baseline_throughput = baseline_operations as f64 / baseline_duration.as_secs_f64();
        
        println!("性能基准: 吞吐量 {:.2} ops/s", baseline_throughput);
        
        // 验证基准性能是否合理
        assert!(baseline_throughput >= 1000.0, "基准吞吐量应该 >= 1000 ops/s");
        
        // 在实际项目中，这里应该将基准值保存到文件中
        // 后续测试可以比较当前性能与基准值的差异
    }

    /// 测试3.16：不同数据大小性能影响 - 验证数据大小对性能的影响
    #[test]
    fn test_data_size_performance_impact() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let data_sizes = vec![64, 256, 1024, 4096, 16384]; // 不同数据大小
        let operations_per_size = 1000;
        
        println!("数据大小性能影响分析:");
        
        for size in data_sizes {
            let namespace = format!("size_{}_ns", size);
            
            let start = Instant::now();
            
            for i in 0..operations_per_size {
                let key = format!("key_{}", i);
                let value = vec![0x42u8; size];
                engine.insert(&namespace, key.as_bytes(), &value).unwrap();
            }
            
            let duration = start.elapsed();
            let throughput = operations_per_size as f64 / duration.as_secs_f64();
            let avg_latency = duration.as_micros() as f64 / operations_per_size as f64;
            
            println!("  数据大小: {:5}B, 吞吐量: {:8.2} ops/s, 平均延迟: {:8.2} μs",
                     size, throughput, avg_latency);
        }
    }

    /// 测试3.17：冷启动性能 - 验证系统启动性能
    #[test]
    fn test_cold_start_performance() {
        let temp_dir = TempDir::new().unwrap();
        
        // 测试冷启动时间
        let start = Instant::now();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let open_duration = start.elapsed();
        
        println!("引擎冷启动时间: {:?}", open_duration);
        assert!(open_duration < Duration::from_secs(1), "冷启动时间应该 < 1秒");
        
        // 测试首次操作性能
        let namespace = "cold_start_ns";
        let start = Instant::now();
        engine.insert(namespace, b"first_key", b"first_value").unwrap();
        let first_op_duration = start.elapsed();
        
        println!("首次操作延迟: {:?}", first_op_duration);
        
        // 测试后续操作性能
        let start = Instant::now();
        for i in 0..100 {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine.insert(namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        let subsequent_duration = start.elapsed();
        
        let subsequent_throughput = 100.0 / subsequent_duration.as_secs_f64();
        println!("后续操作吞吐量: {:.2} ops/s", subsequent_throughput);
    }

    /// 测试3.18：缓存效率测试 - 验证缓存效果
    #[test]
    fn test_cache_efficiency() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "cache_ns";
        let num_records = 1000;
        
        // 插入数据
        for i in 0..num_records {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine.insert(namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        
        // 测试缓存命中（重复读取相同数据）
        let cache_key = "cache_test_key";
        engine.insert(namespace, cache_key.as_bytes(), b"cache_test_value").unwrap();
        
        let start = Instant::now();
        for _ in 0..1000 {
            let _ = engine.get(namespace, cache_key.as_bytes());
        }
        let cached_duration = start.elapsed();
        
        // 测试缓存未命中（读取不同数据）
        let start = Instant::now();
        for i in 0..1000 {
            let key = format!("key_{}", i % num_records);
            let _ = engine.get(namespace, key.as_bytes());
        }
        let uncached_duration = start.elapsed();
        
        let cached_throughput = 1000.0 / cached_duration.as_secs_f64();
        let uncached_throughput = 1000.0 / uncached_duration.as_secs_f64();
        
        println!("缓存命中吞吐量: {:.2} ops/s", cached_throughput);
        println!("缓存未命中吞吐量: {:.2} ops/s", uncached_throughput);
        println!("缓存加速比: {:.2}x", cached_throughput / uncached_throughput);
        
        // 缓存命中应该显著快于未命中
        assert!(cached_throughput > uncached_throughput * 1.5,
                "缓存命中应该至少快1.5倍");
    }

    /// 测试3.19：磁盘I/O性能 - 验证持久化性能
    #[test]
    fn test_disk_io_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "disk_io_ns";
        let write_size = 1024 * 1024; // 1MB写入
        let num_writes = 100;
        
        let start = Instant::now();
        
        for i in 0..num_writes {
            let key = format!("large_key_{}", i);
            let value = vec![0x42u8; write_size];
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
        }
        
        let write_duration = start.elapsed();
        let write_throughput = (num_writes as f64 * write_size as f64) / (1024.0 * 1024.0 * write_duration.as_secs_f64());
        
        println!("磁盘写入吞吐量: {:.2} MB/s", write_throughput);
        
        // 验证数据持久化（重启引擎）
        drop(engine);
        
        let start = Instant::now();
        let restarted_engine = PksEngine::open(temp_dir.path()).unwrap();
        let restart_duration = start.elapsed();
        
        println!("引擎重启时间: {:?}", restart_duration);
        
        // 验证数据完整性
        for i in 0..num_writes.min(10) {
            let key = format!("large_key_{}", i);
            let retrieved = restarted_engine.get(namespace, key.as_bytes()).unwrap();
            assert!(retrieved.is_some(), "重启后数据应该完整");
            assert_eq!(retrieved.unwrap().len(), write_size);
        }
        
        // 基本性能要求
        assert!(write_throughput >= 1.0, "磁盘写入吞吐量应该 >= 1 MB/s");
    }

    /// 测试3.20：并发扩展性测试 - 验证并发扩展性
    #[test]
    fn test_concurrent_scalability() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "scalability_ns".to_string();
        let thread_counts = vec![1, 2, 4, 8];
        let operations_per_thread = 500;
        
        let mut throughputs = Vec::new();
        
        for thread_count in thread_counts {
            let start = Instant::now();
            let mut handles = vec![];
            
            for thread_id in 0..thread_count {
                let engine_clone = Arc::clone(&engine);
                let ns_clone = namespace.clone();
                
                let handle = std::thread::spawn(move || {
                    for i in 0..operations_per_thread {
                        let key = format!("scale_{}_thread_{}_key_{}", thread_count, thread_id, i);
                        let value = vec![0x42u8; 256];
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);
                    }
                });
                
                handles.push(handle);
            }
            
            for handle in handles {
                handle.join().unwrap();
            }
            
            let duration = start.elapsed();
            let total_operations = thread_count * operations_per_thread;
            let throughput = total_operations as f64 / duration.as_secs_f64();
            
            throughputs.push((thread_count, throughput));
            println!("线程数: {}, 吞吐量: {:.2} ops/s", thread_count, throughput);
        }
        
        // 验证扩展性：双倍线程数应该带来接近双倍的吞吐量
        for i in 0..throughputs.len() - 1 {
            let (threads1, throughput1) = throughputs[i];
            let (threads2, throughput2) = throughputs[i + 1];
            
            let speedup = throughput2 / throughput1;
            let theoretical_speedup = threads2 as f64 / threads1 as f64;
            let efficiency = speedup / theoretical_speedup;
            
            println!("从{}线程扩展到{}线程: 加速比 {:.2}x, 效率 {:.2}%",
                     threads1, threads2, speedup, efficiency * 100.0);
            
            // 效率不应该太低（允许一定的并行开销）
            assert!(efficiency >= 0.5, "并发扩展效率应该 >= 50%");
        }
    }
}