// Bitcask 并发安全深度测试 - 寻找真实的并发bug
use crate::storage::bitcask::core::BitcaskCore;
use crate::storage::core::StorageCore;
use std::sync::Arc;
use std::thread;

/// 测试并发写入同一key的数据一致性
/// 预期：最后一个写入的值应该被保留
#[test]
fn test_concurrent_write_same_key_data_consistency() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let key = b"concurrent_key";
    let num_threads = 10;
    let writes_per_thread = 100;

    let mut handles = vec![];

    // 启动多个线程并发写入同一key
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..writes_per_thread {
                let value = format!("thread_{}_write_{}", thread_id, i);
                let result = core_clone.put_raw(key, value.as_bytes());
                if result.is_err() {
                    panic!("Thread {} write {} failed: {:?}", thread_id, i, result);
                }
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    // 验证最终值是某个线程最后一次写入的值
    let final_value = core
        .get_raw(key)
        .expect("get should succeed")
        .expect("value should exist");
    let final_str = String::from_utf8(final_value).expect("should be valid UTF-8");

    // 验证值格式正确（应该是某个线程的最后一次写入）
    assert!(
        final_str.starts_with("thread_") && final_str.contains("_write_"),
        "Final value should be from some thread's last write, got: {}",
        final_str
    );

    // 验证值是某个线程的最后一次写入（writes_per_thread - 1）
    assert!(
        final_str.ends_with(&format!("_{}", writes_per_thread - 1)),
        "Final value should be the last write from some thread, got: {}",
        final_str
    );
}

/// 测试并发读写的数据一致性
/// 预期：读取应该总是返回有效的值，不会返回损坏的数据
#[test]
fn test_concurrent_read_write_data_integrity() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let num_keys = 100;
    let num_write_threads = 4;
    let num_read_threads = 4;
    let writes_per_thread = 50;

    // 预填充一些数据
    for i in 0..num_keys {
        let key = format!("key_{}", i);
        let value = format!("initial_value_{}", i);
        core.put_raw(key.as_bytes(), value.as_bytes())
            .expect("initial put should succeed");
    }

    let mut handles = vec![];

    // 启动写入线程
    for thread_id in 0..num_write_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                for j in 0..writes_per_thread {
                    let key = format!("key_{}", i);
                    let value = format!("thread_{}_key_{}_write_{}", thread_id, i, j);
                    let result = core_clone.put_raw(key.as_bytes(), value.as_bytes());
                    assert!(result.is_ok(), "Write should succeed: {:?}", result);
                }
            }
        });
        handles.push(handle);
    }

    // 启动读取线程
    for thread_id in 0..num_read_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                for _ in 0..writes_per_thread {
                    let key = format!("key_{}", i);
                    let result = core_clone.get_raw(key.as_bytes());

                    // 读取应该总是成功
                    match result {
                        Ok(Some(value)) => {
                            let value_str = String::from_utf8(value.clone());
                            match value_str {
                                Ok(s) => {
                                    // 验证值不是空的
                                    assert!(
                                        !s.is_empty(),
                                        "Value should not be empty for key {}",
                                        key
                                    );
                                    // 验证值包含有效的前缀
                                    assert!(
                                        s.starts_with("initial_value_") || s.starts_with("thread_"),
                                        "Value should have valid prefix for key {}, got: {}",
                                        key,
                                        s
                                    );
                                }
                                Err(e) => {
                                    panic!(
                                        "Invalid UTF-8 in value for key {}: {:?}, raw bytes: {:?}",
                                        key, e, value
                                    );
                                }
                            }
                        }
                        Ok(None) => {
                            panic!("Key {} should exist", key);
                        }
                        Err(e) => {
                            panic!("Read failed for key {}: {:?}", key, e);
                        }
                    }
                }
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }
}

/// 测试并发删除的数据一致性
/// 预期：删除后key应该不存在，不会出现悬空引用
#[test]
fn test_concurrent_delete_consistency() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let num_keys = 50;
    let num_threads = 4;

    // 预填充数据
    for i in 0..num_keys {
        let key = format!("delete_key_{}", i);
        let value = format!("delete_value_{}", i);
        core.put_raw(key.as_bytes(), value.as_bytes())
            .expect("initial put should succeed");
    }

    let mut handles = vec![];

    // 启动删除线程
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                let key = format!("delete_key_{}", i);
                let result = core_clone.delete_raw(key.as_bytes());
                // 删除应该总是成功（即使key已经被其他线程删除）
                assert!(
                    result.is_ok(),
                    "Thread {} delete failed for key {}: {:?}",
                    thread_id,
                    key,
                    result
                );
            }
        });
        handles.push(handle);
    }

    // 启动读取线程（在删除过程中读取）
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                let key = format!("delete_key_{}", i);
                let result = core_clone.get_raw(key.as_bytes());
                // 读取应该成功，但值可能不存在（如果已经被删除）
                assert!(
                    result.is_ok(),
                    "Thread {} read failed for key {}: {:?}",
                    thread_id,
                    key,
                    result
                );
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    // 验证所有key都被删除了
    for i in 0..num_keys {
        let key = format!("delete_key_{}", i);
        let result = core.get_raw(key.as_bytes()).expect("get should succeed");
        assert!(result.is_none(), "Key {} should be deleted", key);
    }
}

/// 测试并发exists和put的一致性
/// 预期：exists返回true时，get应该返回值
#[test]
fn test_concurrent_exists_put_consistency() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let num_keys = 100;
    let num_threads = 4;

    let mut handles = vec![];

    // 启动写入线程
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                let key = format!("exists_key_{}", i);
                let value = format!("exists_value_{}_{}", thread_id, i);
                let result = core_clone.put_raw(key.as_bytes(), value.as_bytes());
                assert!(
                    result.is_ok(),
                    "Thread {} put failed for key {}: {:?}",
                    thread_id,
                    key,
                    result
                );
            }
        });
        handles.push(handle);
    }

    // 启动exists检查线程
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                let key = format!("exists_key_{}", i);

                // 检查exists
                let exists_result = core_clone.exists_raw(key.as_bytes());
                assert!(
                    exists_result.is_ok(),
                    "Thread {} exists failed for key {}: {:?}",
                    thread_id,
                    key,
                    exists_result
                );

                // 如果exists返回true，get应该返回值
                if exists_result.unwrap() {
                    let get_result = core_clone.get_raw(key.as_bytes());
                    match get_result {
                        Ok(Some(_)) => {
                            // 正确：exists返回true，get返回值
                        }
                        Ok(None) => {
                            // 这是一个bug！exists返回true但get返回None
                            panic!(
                                "BUG: exists returned true but get returned None for key {}",
                                key
                            );
                        }
                        Err(e) => {
                            panic!("Thread {} get failed for key {}: {:?}", thread_id, key, e);
                        }
                    }
                }
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }
}

/// 测试并发flush的一致性
/// 预期：flush不会导致数据丢失
#[test]
fn test_concurrent_flush_consistency() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let num_keys = 100;
    let num_threads = 4;

    let mut handles = vec![];

    // 启动写入线程
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                let key = format!("flush_key_{}_{}", thread_id, i);
                let value = format!("flush_value_{}_{}", thread_id, i);
                let result = core_clone.put_raw(key.as_bytes(), value.as_bytes());
                assert!(
                    result.is_ok(),
                    "Thread {} put failed: {:?}",
                    thread_id,
                    result
                );

                // 每10次写入后flush
                if i % 10 == 0 {
                    let flush_result = core_clone.flush();
                    assert!(
                        flush_result.is_ok(),
                        "Thread {} flush failed: {:?}",
                        thread_id,
                        flush_result
                    );
                }
            }
        });
        handles.push(handle);
    }

    // 启动读取线程
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..num_keys {
                let key = format!("flush_key_{}_{}", thread_id, i);
                let result = core_clone.get_raw(key.as_bytes());
                // 读取应该成功（如果key存在）
                assert!(
                    result.is_ok(),
                    "Thread {} get failed: {:?}",
                    thread_id,
                    result
                );
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    // 验证所有写入的数据都存在
    for thread_id in 0..num_threads {
        for i in 0..num_keys {
            let key = format!("flush_key_{}_{}", thread_id, i);
            let expected_value = format!("flush_value_{}_{}", thread_id, i);
            let result = core.get_raw(key.as_bytes()).expect("get should succeed");
            assert!(result.is_some(), "Key {} should exist", key);
            assert_eq!(
                result.unwrap(),
                expected_value.as_bytes(),
                "Value mismatch for key {}",
                key
            );
        }
    }
}

/// 测试并发大数据写入的一致性
/// 预期：大数据写入不会导致数据损坏
#[test]
fn test_concurrent_large_data_write_consistency() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let num_threads = 4;
    let writes_per_thread = 20;

    // 创建大value（超过SEPARATION_THRESHOLD 4096字节）
    let large_value_size = 8192;
    let large_value = vec![b'X'; large_value_size];

    let mut handles = vec![];

    // 启动写入线程
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let value_clone = large_value.clone();
        let handle = thread::spawn(move || {
            for i in 0..writes_per_thread {
                let key = format!("large_key_{}_{}", thread_id, i);
                let result = core_clone.put_raw(key.as_bytes(), &value_clone);
                assert!(
                    result.is_ok(),
                    "Thread {} put failed for key {}: {:?}",
                    thread_id,
                    key,
                    result
                );
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    // 验证所有写入的大数据都存在且完整
    for thread_id in 0..num_threads {
        for i in 0..writes_per_thread {
            let key = format!("large_key_{}_{}", thread_id, i);
            let result = core.get_raw(key.as_bytes()).expect("get should succeed");
            assert!(result.is_some(), "Key {} should exist", key);

            let retrieved_value = result.unwrap();
            assert_eq!(
                retrieved_value.len(),
                large_value_size,
                "Value size mismatch for key {}",
                key
            );
            assert_eq!(
                retrieved_value, large_value,
                "Value content mismatch for key {}",
                key
            );
        }
    }
}

/// 测试并发边界条件：空key和空value
/// 预期：边界条件处理应该一致
#[test]
fn test_concurrent_boundary_conditions() {
    let core = Arc::new(BitcaskCore::open_memory().expect("Failed to create BitcaskCore"));
    let num_threads = 4;
    let iterations = 50;

    let mut handles = vec![];

    // 启动线程处理空key
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..iterations {
                let key = b"";
                let value = format!("empty_key_value_{}_{}", thread_id, i);
                let result = core_clone.put_raw(key, value.as_bytes());
                // 空key应该被允许或拒绝，但应该一致
                if result.is_ok() {
                    let get_result = core_clone.get_raw(key);
                    assert!(
                        get_result.is_ok(),
                        "Thread {} get failed for empty key: {:?}",
                        thread_id,
                        get_result
                    );
                }
            }
        });
        handles.push(handle);
    }

    // 启动线程处理空value
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..iterations {
                let key = format!("empty_value_key_{}_{}", thread_id, i);
                let value = b"";
                let result = core_clone.put_raw(key.as_bytes(), value);
                // 空value应该被允许
                assert!(
                    result.is_ok(),
                    "Thread {} put failed for empty value: {:?}",
                    thread_id,
                    result
                );

                let get_result = core_clone.get_raw(key.as_bytes());
                assert!(
                    get_result.is_ok(),
                    "Thread {} get failed for empty value: {:?}",
                    thread_id,
                    get_result
                );

                if let Ok(Some(retrieved)) = get_result {
                    assert_eq!(retrieved, value, "Empty value mismatch for key {}", key);
                }
            }
        });
        handles.push(handle);
    }

    // 启动线程处理特殊字符key
    for thread_id in 0..num_threads {
        let core_clone = Arc::clone(&core);
        let handle = thread::spawn(move || {
            for i in 0..iterations {
                let key = format!("special_key_{}_\0\n\t_{}", thread_id, i);
                let value = format!("special_value_{}_{}", thread_id, i);
                let result = core_clone.put_raw(key.as_bytes(), value.as_bytes());
                // 特殊字符key应该被允许
                assert!(
                    result.is_ok(),
                    "Thread {} put failed for special key: {:?}",
                    thread_id,
                    result
                );

                let get_result = core_clone.get_raw(key.as_bytes());
                assert!(
                    get_result.is_ok(),
                    "Thread {} get failed for special key: {:?}",
                    thread_id,
                    get_result
                );

                if let Ok(Some(retrieved)) = get_result {
                    assert_eq!(
                        retrieved,
                        value.as_bytes(),
                        "Special value mismatch for key {}",
                        key
                    );
                }
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }
}
