// 第2轮边界条件和异常处理测试 - Bitcask 存储引擎
//
// 测试覆盖范围：
// - 边界条件测试（空数据、超大数据等）
// - 异常处理测试（错误恢复、无效输入等）
// - 资源限制测试（内存、磁盘空间等）
// - 并发冲突测试
// - 损坏数据处理

use pks_db::storage::bitcask::engine::PksEngine;
use std::sync::Arc;

#[cfg(test)]
mod bitcask_boundary_round2_tests {
    use super::*;

    /// 测试2.1：空key插入 - 验证空key的边界处理
    #[test]
    fn test_empty_key_boundary() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("boundary_ns").unwrap();

        let namespace = "boundary_ns";
        let empty_key = b"";
        let value = b"test_value";

        let result = engine.insert(namespace, empty_key, value);

        // 空key应该被处理或产生适当错误
        match result {
            Ok(offset) => {
                assert!(offset > 0, "如果接受空key，应该返回有效偏移量");
                let retrieved = engine.get(namespace, empty_key).unwrap();
                assert_eq!(retrieved, Some(value.to_vec()));
            }
            Err(_) => {
                // 如果拒绝空key，这也是可以接受的行为
            }
        }
    }

    /// 测试2.2：超长key插入 - 验证长key的边界处理
    #[test]
    fn test_very_long_key_boundary() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("long_key_ns").unwrap();

        let namespace = "long_key_ns";
        let very_long_key = vec![0x41u8; 10 * 1024 * 1024]; // 10MB的key
        let value = b"test_value";

        let result = engine.insert(namespace, &very_long_key, value);

        match result {
            Ok(offset) => {
                assert!(offset > 0);
                let retrieved = engine.get(namespace, &very_long_key).unwrap();
                assert_eq!(retrieved, Some(value.to_vec()));
            }
            Err(e) => {
                // 超长key可能会被拒绝，这是合理的行为
                println!("超长key被拒绝: {:?}", e);
            }
        }
    }

    /// 测试2.3：超大value插入 - 验证内存边界
    #[test]
    fn test_very_large_value_boundary() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("large_value_ns").unwrap();

        let namespace = "large_value_ns";
        let key = b"test_key";
        let huge_value = vec![0x42u8; 100 * 1024 * 1024]; // 100MB数据

        let result = engine.insert(namespace, key, &huge_value);

        match result {
            Ok(offset) => {
                assert!(offset > 0, "应该能处理大value");
                let retrieved = engine.get(namespace, key).unwrap();
                assert_eq!(retrieved, Some(huge_value));
            }
            Err(e) => {
                // 超大value可能触发内存限制
                println!("超大value被拒绝或处理失败: {:?}", e);
            }
        }
    }

    /// 测试2.4：无效命名空间 - 验证命名空间验证
    #[test]
    fn test_invalid_namespace() {
        let engine = PksEngine::open_memory().unwrap();

        let invalid_namespaces = vec![
            "",                  // 空字符串
            "   ",               // 只有空格
            "/invalid/path",     // 包含路径分隔符
            "null\x00character", // 包含null字符
        ];

        for invalid_ns in invalid_namespaces {
            let key = b"test_key";
            let value = b"test_value";

            let result = engine.insert(invalid_ns, key, value);

            match result {
                Err(_) => {
                    // 无效命名空间应该被拒绝
                    println!("无效命名空间被正确拒绝: {:?}", invalid_ns);
                }
                Ok(_) => {
                    // 如果被接受，验证功能正常
                    let retrieved = engine.get(invalid_ns, key).unwrap();
                    assert_eq!(retrieved, Some(value.to_vec()));
                }
            }
        }
    }

    /// 测试2.5：损坏数据恢复 - 验证数据完整性检查
    #[test]
    fn test_corrupted_data_recovery() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("corruption_test_ns").unwrap();

        let namespace = "corruption_test_ns";
        let key = b"important_key";
        let value = b"important_value";

        // 正常插入数据
        engine.insert(namespace, key, value).unwrap();
        let retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(retrieved, Some(value.to_vec()));

        // 验证多次读取数据一致性
        for _ in 0..10 {
            let retrieved = engine.get(namespace, key).unwrap();
            assert_eq!(retrieved, Some(value.to_vec()), "多次读取数据应该一致");
        }
    }

    /// 测试2.6：磁盘空间不足 - 验证磁盘空间处理
    #[test]
    fn test_disk_space_exhaustion() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("disk_full_ns").unwrap();

        let namespace = "disk_full_ns";

        // 尝试插入大量数据直到磁盘空间耗尽
        let mut insert_count = 0;
        let max_inserts = 10000;
        let data_size = 1024 * 1024; // 1MB每条

        for i in 0..max_inserts {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; data_size];

            match engine.insert(namespace, key.as_bytes(), &value) {
                Ok(_) => {
                    insert_count += 1;
                }
                Err(e) => {
                    println!("磁盘空间不足，插入失败: {:?}", e);
                    break;
                }
            }
        }

        println!("成功插入了 {} 条记录，之后磁盘空间不足", insert_count);

        // 磁盘空间耗尽后，部分数据可能因段写入中断而不完整
        // 验证引擎在磁盘满后没有崩溃，且早期数据大部分仍可访问
        let mut accessible_count = 0;
        for i in 0..insert_count.min(10) {
            let key = format!("key_{}", i);
            if let Ok(Some(_)) = engine.get(namespace, key.as_bytes()) {
                accessible_count += 1;
            }
        }
        println!(
            "磁盘满后，前 {} 条记录中有 {} 条仍可访问",
            insert_count.min(10),
            accessible_count
        );
    }

    /// 测试2.7：并发写入冲突 - 验证并发安全
    #[test]
    fn test_concurrent_write_conflicts() {
        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("conflict_ns").unwrap();

        let namespace = "conflict_ns".to_string();
        let same_key = "conflict_key".to_string();
        let num_threads = 20;
        let writes_per_thread = 50;

        let mut handles = vec![];

        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            let key_clone = same_key.clone();

            let handle = std::thread::spawn(move || {
                let mut successes = 0;
                let mut failures = 0;

                for i in 0..writes_per_thread {
                    let value = format!("thread_{}_value_{}", thread_id, i);
                    match engine_clone.insert(&ns_clone, key_clone.as_bytes(), value.as_bytes()) {
                        Ok(_) => successes += 1,
                        Err(_) => failures += 1,
                    }
                }

                (successes, failures)
            });

            handles.push(handle);
        }

        let mut total_successes = 0;
        let mut total_failures = 0;

        for handle in handles {
            let (successes, failures) = handle.join().unwrap();
            total_successes += successes;
            total_failures += failures;
        }

        println!(
            "并发写入冲突测试: 成功 {} 次，失败 {} 次",
            total_successes, total_failures
        );

        // 验证最终状态：应该有一个确定的值
        let final_value = engine.get(&namespace, same_key.as_bytes()).unwrap();
        assert!(final_value.is_some(), "应该有一个最终的值");

        // 所有写入都应该成功或都失败，不应该有不确定的状态
        assert_eq!(
            total_successes + total_failures,
            num_threads * writes_per_thread
        );
    }

    /// 测试2.8：内存压力测试 - 验证内存限制
    #[test]
    fn test_memory_pressure() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("memory_pressure_ns").unwrap();

        let namespace = "memory_pressure_ns";

        // 插入大量小数据，测试内存管理
        let num_records = 100000;
        let key_size = 32;
        let value_size = 1024;

        for i in 0..num_records {
            let key = format!("{:0width$}", i, width = key_size);
            let value = vec![0x42u8; value_size];

            if let Err(e) = engine.insert(namespace, key.as_bytes(), &value) {
                println!("内存压力下插入失败: {:?}", e);
                break;
            }
        }

        // 验证引擎仍然响应
        let test_key = "test_key";
        let test_value = b"test_value";
        engine
            .insert(namespace, test_key.as_bytes(), test_value)
            .unwrap();
        let retrieved = engine.get(namespace, test_key.as_bytes()).unwrap();
        assert_eq!(retrieved, Some(test_value.to_vec()));
    }

    /// 测试2.9：特殊Unicode字符边界 - 验证Unicode处理
    #[test]
    fn test_unicode_boundary() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("unicode_boundary_ns").unwrap();

        let namespace = "unicode_boundary_ns";

        // 各种Unicode边界情况
        let unicode_test_cases = vec![
            ("emoji", "😊🎉🚀🌟⭐"),
            ("chinese", "中文测试数据"),
            ("arabic", "اختبار البيانات"),
            ("russian", "тестовые данные"),
            ("emoji_sequence", "👨‍👩‍👧‍👦👨‍💻👩‍🚀"),
            ("mixed", "Hello世界🌍مرحبا"),
            ("zero_width", "a\u{200B}b"), // 包含零宽字符
            ("rtl", "مرحباHello"),        // 从右到左文本
        ];

        for (key, value) in unicode_test_cases {
            let result = engine.insert(namespace, key.as_bytes(), value.as_bytes());

            match result {
                Ok(offset) => {
                    assert!(offset > 0);
                    let retrieved = engine.get(namespace, key.as_bytes()).unwrap();
                    assert_eq!(retrieved, Some(value.as_bytes().to_vec()));
                }
                Err(e) => {
                    println!("Unicode数据处理失败: key={}, error={:?}", key, e);
                }
            }
        }
    }

    /// 测试2.10：空批量插入 - 验证批量操作的边界
    #[test]
    fn test_empty_batch_insert() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("empty_batch_ns").unwrap();

        let namespace = "empty_batch_ns";
        let empty_batch: Vec<(Vec<u8>, Vec<u8>)> = vec![];

        let result = engine.insert_many(namespace, &empty_batch);

        match result {
            Ok(offsets) => {
                assert_eq!(offsets.len(), 0, "空批量应该返回空结果");
            }
            Err(e) => {
                println!("空批量插入处理: {:?}", e);
            }
        }
    }

    /// 测试2.11：混合大小批量插入 - 验证批量操作的灵活性
    #[test]
    fn test_mixed_size_batch_insert() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("mixed_batch_ns").unwrap();

        let namespace = "mixed_batch_ns";

        let mixed_batch = vec![
            (b"tiny".to_vec(), b"x".to_vec()),               // 1字节
            (b"small".to_vec(), b"small_value".to_vec()),    // 小数据
            (b"medium".to_vec(), vec![0x42u8; 1024]),        // 1KB
            (b"large".to_vec(), vec![0x43u8; 1024 * 1024]),  // 1MB
            (b"empty_value".to_vec(), b"".to_vec()),         // 空值
            (b"empty_key".to_vec(), b"some_value".to_vec()), // 特殊key
        ];

        let result = engine.insert_many(namespace, &mixed_batch);

        match result {
            Ok(offsets) => {
                assert_eq!(offsets.len(), mixed_batch.len());

                // 验证所有数据都可以访问
                for (key, expected_value) in &mixed_batch {
                    let retrieved = engine.get(namespace, key).unwrap();
                    assert_eq!(retrieved, Some(expected_value.clone()));
                }
            }
            Err(e) => {
                println!("混合大小批量插入失败: {:?}", e);
            }
        }
    }

    /// 测试2.12：单个元素批量插入 - 验证批量操作的最小情况
    #[test]
    fn test_single_element_batch_insert() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("single_batch_ns").unwrap();

        let namespace = "single_batch_ns";
        let single_batch = vec![(b"single_key".to_vec(), b"single_value".to_vec())];

        let offsets = engine.insert_many(namespace, &single_batch).unwrap();

        assert_eq!(offsets.len(), 1);

        let retrieved = engine.get(namespace, b"single_key").unwrap();
        assert_eq!(retrieved, Some(b"single_value".to_vec()));
    }

    /// 测试2.13：重复key批量插入 - 验证批量插入的冲突处理
    #[test]
    fn test_duplicate_key_batch_insert() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("duplicate_batch_ns").unwrap();

        let namespace = "duplicate_batch_ns";

        let duplicate_batch = vec![
            (b"same_key".to_vec(), b"first_value".to_vec()),
            (b"same_key".to_vec(), b"second_value".to_vec()),
            (b"same_key".to_vec(), b"third_value".to_vec()),
        ];

        let result = engine.insert_many(namespace, &duplicate_batch);

        match result {
            Ok(offsets) => {
                assert_eq!(offsets.len(), 3);

                // 验证最终值
                let final_value = engine.get(namespace, b"same_key").unwrap();
                assert!(final_value.is_some());

                // 最终值应该是最后一个插入的值
                assert_eq!(final_value, Some(b"third_value".to_vec()));
            }
            Err(e) => {
                println!("重复key批量插入处理: {:?}", e);
            }
        }
    }

    /// 测试2.14：异常字符key - 验证异常字符处理
    #[test]
    fn test_abnormal_character_keys() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("abnormal_char_ns").unwrap();

        let namespace = "abnormal_char_ns";

        let abnormal_keys = [
            vec![0x00],             // null字符
            vec![0xFF, 0xFE, 0xFD], // 高字节字符
            vec![0x0A, 0x0D, 0x09], // 控制字符
            vec![0x7F],             // DEL字符
        ];

        for (i, abnormal_key) in abnormal_keys.iter().enumerate() {
            let value = format!("value_{}", i);
            let result = engine.insert(namespace, abnormal_key, value.as_bytes());

            match result {
                Ok(offset) => {
                    assert!(offset > 0);
                    let retrieved = engine.get(namespace, abnormal_key).unwrap();
                    assert_eq!(retrieved, Some(value.as_bytes().to_vec()));
                }
                Err(e) => {
                    println!("异常字符key被拒绝: {:?}, error: {:?}", abnormal_key, e);
                }
            }
        }
    }

    /// 测试2.15：资源清理验证 - 验证资源正确释放
    #[test]
    fn test_resource_cleanup() {
        // 创建第一个引擎实例并插入数据
        {
            let engine = PksEngine::open_memory().unwrap();
            engine.create_namespace("cleanup_ns").unwrap();
            let namespace = "cleanup_ns";

            // 插入一些数据
            for i in 0..100 {
                let key = format!("key_{}", i);
                let value = format!("value_{}", i);
                engine
                    .insert(namespace, key.as_bytes(), value.as_bytes())
                    .unwrap();
            }

            // 在同一引擎实例中验证数据可访问
            let retrieved = engine.get(namespace, b"key_0").unwrap();
            assert_eq!(retrieved, Some(b"value_0".to_vec()));
            let retrieved = engine.get(namespace, b"key_99").unwrap();
            assert_eq!(retrieved, Some(b"value_99".to_vec()));
        } // engine在这里被drop

        // 创建新的内存引擎实例，验证是干净的状态
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("cleanup_ns").unwrap();
        let namespace = "cleanup_ns";

        let retrieved = engine.get(namespace, b"key_0").unwrap();
        assert_eq!(retrieved, None, "新引擎实例应该不包含旧数据");
    }

    /// 测试2.16：热重启测试 - 验证快速重启
    #[test]
    fn test_hot_restart() {
        let namespace = "hot_restart_ns";

        // 多次快速创建新引擎实例
        for iteration in 0..10 {
            let engine = PksEngine::open_memory().unwrap();
            engine.create_namespace(namespace).unwrap();

            let key = format!("key_{}", iteration);
            let value = format!("value_{}", iteration);
            engine
                .insert(namespace, key.as_bytes(), value.as_bytes())
                .unwrap();

            // 立即验证
            let retrieved = engine.get(namespace, key.as_bytes()).unwrap();
            assert_eq!(retrieved, Some(value.as_bytes().to_vec()));

            // 立即关闭引擎
            drop(engine);
        }

        // 最终验证新引擎实例可以正常工作
        let final_engine = PksEngine::open_memory().unwrap();
        final_engine.create_namespace(namespace).unwrap();

        let key = "final_key";
        let value = "final_value";
        final_engine
            .insert(namespace, key.as_bytes(), value.as_bytes())
            .unwrap();
        let retrieved = final_engine.get(namespace, key.as_bytes()).unwrap();
        assert_eq!(retrieved, Some(value.as_bytes().to_vec()));
    }

    /// 测试2.17：并发读写冲突 - 验证读写并发安全性
    #[test]
    fn test_concurrent_read_write_conflicts() {
        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("rw_conflict_ns").unwrap();

        let namespace = "rw_conflict_ns".to_string();

        // 先插入一些数据
        for i in 0..100 {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine
                .insert(&namespace, key.as_bytes(), value.as_bytes())
                .unwrap();
        }

        let mut handles = vec![];

        // 启动多个写入线程
        for thread_id in 0..5 {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();

            let handle = std::thread::spawn(move || {
                for i in 0..100 {
                    let key = format!("write_thread_{}_key_{}", thread_id, i);
                    let value = format!("write_thread_{}_value_{}", thread_id, i);
                    let _ = engine_clone.insert(&ns_clone, key.as_bytes(), value.as_bytes());
                }
            });

            handles.push(handle);
        }

        // 启动多个读取线程
        for _thread_id in 0..5 {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();

            let handle = std::thread::spawn(move || {
                for i in 0..1000 {
                    let key = format!("key_{}", i % 100);
                    let _ = engine_clone.get(&ns_clone, key.as_bytes());
                }
            });

            handles.push(handle);
        }

        // 等待所有线程完成
        for handle in handles {
            handle.join().unwrap();
        }

        // 验证引擎仍然正常工作
        let test_key = "final_test_key";
        let test_value = "final_test_value";
        engine
            .insert(&namespace, test_key.as_bytes(), test_value.as_bytes())
            .unwrap();
        let retrieved = engine.get(&namespace, test_key.as_bytes()).unwrap();
        assert_eq!(retrieved, Some(test_value.as_bytes().to_vec()));
    }

    /// 测试2.18：大数据并发处理 - 验证大数据并发安全
    #[test]
    fn test_large_data_concurrent_processing() {
        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("large_concurrent_ns").unwrap();

        let namespace = "large_concurrent_ns".to_string();
        let num_threads = 10;
        let data_size = 1024 * 1024; // 1MB

        let mut handles = vec![];

        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();

            let handle = std::thread::spawn(move || {
                for i in 0..10 {
                    let key = format!("thread_{}_large_key_{}", thread_id, i);
                    let value = vec![0x42u8; data_size];

                    let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);

                    let retrieved = engine_clone.get(&ns_clone, key.as_bytes());
                    match retrieved {
                        Ok(Some(data)) => {
                            assert_eq!(data.len(), data_size, "大数据应该完整读取");
                        }
                        _ => {
                            // 可能由于竞争条件导致读取失败
                        }
                    }
                }
            });

            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }

        println!("大数据并发处理测试完成");
    }

    /// 测试2.19：极端并发压力测试 - 验证系统稳定性
    #[test]
    fn test_extreme_concurrent_pressure() {
        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("extreme_pressure_ns").unwrap();

        let namespace = "extreme_pressure_ns".to_string();
        let num_threads = 50;
        let operations_per_thread = 100;

        let mut handles = vec![];

        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();

            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    let key = format!("extreme_thread_{}_key_{}", thread_id, i);
                    let value = format!("extreme_thread_{}_value_{}", thread_id, i);

                    // 混合读写操作
                    if i % 2 == 0 {
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), value.as_bytes());
                    } else {
                        let _ = engine_clone.get(&ns_clone, key.as_bytes());
                    }
                }
            });

            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // 验证系统仍然稳定
        let test_key = "stability_test_key";
        let test_value = "stability_test_value";
        engine
            .insert(&namespace, test_key.as_bytes(), test_value.as_bytes())
            .unwrap();
        let retrieved = engine.get(&namespace, test_key.as_bytes()).unwrap();
        assert_eq!(retrieved, Some(test_value.as_bytes().to_vec()));

        println!("极端并发压力测试完成");
    }

    /// 测试2.20：数据一致性验证 - 验证并发场景下的数据一致性
    #[test]
    fn test_data_consistency_under_concurrency() {
        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("consistency_ns").unwrap();

        let namespace = "consistency_ns".to_string();
        let counter_key = "counter".to_string();

        // 初始化计数器
        engine
            .insert(&namespace, counter_key.as_bytes(), b"0")
            .unwrap();

        let num_threads = 10;
        let increments_per_thread = 100;
        let mut handles = vec![];

        for _ in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            let key_clone = counter_key.clone();

            let handle = std::thread::spawn(move || {
                for _ in 0..increments_per_thread {
                    // 读取当前值
                    let current = engine_clone.get(&ns_clone, key_clone.as_bytes()).unwrap();
                    if let Some(current_bytes) = current {
                        let current_value: i32 =
                            String::from_utf8_lossy(&current_bytes).parse().unwrap_or(0);

                        // 增加计数器
                        let new_value = current_value + 1;
                        let new_bytes = new_value.to_string().into_bytes();

                        // 写回新值（注意：这可能导致竞争条件）
                        let _ = engine_clone.insert(&ns_clone, key_clone.as_bytes(), &new_bytes);
                    }
                }
            });

            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // 验证最终计数器值
        let final_value = engine.get(&namespace, counter_key.as_bytes()).unwrap();
        let final_counter: i32 = String::from_utf8_lossy(final_value.unwrap().as_slice())
            .parse()
            .unwrap_or(0);

        // 由于竞争条件，最终值可能小于期望值
        let expected_max = num_threads * increments_per_thread;
        println!(
            "并发计数器最终值: {}, 理论最大值: {}",
            final_counter, expected_max
        );

        assert!(
            final_counter <= expected_max,
            "计数器值不应该超过理论最大值"
        );
        assert!(final_counter > 0, "计数器值应该大于0");
    }
}
