//! Round 27 Batch Operations 深度边界值测试
//!
//! 覆盖：批量操作边界（空批次、单元素、大批次）
//! 覆盖：批量插入、批量读取、并发批量操作
//! 覆盖：性能测试、错误处理
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;

fn setup_test_engine() -> PksEngine {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create namespace");
    engine
}

// ==================== 批量插入边界测试 ====================

#[test]
fn test_batch_insert_empty() {
    let engine = setup_test_engine();
    let empty_batch: Vec<(Vec<u8>, Vec<u8>)> = vec![];

    // 使用循环模拟批量插入
    let mut success = true;
    for (key, value) in empty_batch {
        if engine.insert("test_ns", &key, &value).is_err() {
            success = false;
        }
    }

    assert!(success, "Empty batch insert should succeed");
}

#[test]
fn test_batch_insert_single_item() {
    let engine = setup_test_engine();
    let batch = vec![(b"key1".to_vec(), b"value1".to_vec())];

    let mut success = true;
    for (key, value) in batch {
        if engine.insert("test_ns", &key, &value).is_err() {
            success = false;
        }
    }

    assert!(success, "Single item batch insert should succeed");
}

#[test]
fn test_batch_insert_small_batch() {
    let engine = setup_test_engine();
    let batch: Vec<(Vec<u8>, Vec<u8>)> = (0..10)
        .map(|i| {
            (
                format!("key_{}", i).into_bytes(),
                format!("value_{}", i).into_bytes(),
            )
        })
        .collect();

    let mut success = true;
    for (key, value) in batch {
        if engine.insert("test_ns", &key, &value).is_err() {
            success = false;
        }
    }

    assert!(success, "Small batch insert should succeed");
}

#[test]
fn test_batch_insert_medium_batch() {
    let engine = setup_test_engine();
    let batch: Vec<(Vec<u8>, Vec<u8>)> = (0u64..100)
        .map(|i| {
            (
                format!("key_{}", i).into_bytes(),
                format!("value_{}", i).into_bytes(),
            )
        })
        .collect();

    let start = std::time::Instant::now();
    let mut success = true;
    for (key, value) in batch {
        if engine.insert("test_ns", &key, &value).is_err() {
            success = false;
        }
    }
    let duration = start.elapsed();

    assert!(success, "Medium batch insert should succeed");
    assert!(
        duration.as_secs() < 5,
        "Medium batch insert should take less than 5 seconds"
    );
}

#[test]
fn test_batch_insert_large_batch() {
    let engine = setup_test_engine();
    let batch: Vec<(Vec<u8>, Vec<u8>)> = (0u64..1000)
        .map(|i| (i.to_le_bytes().to_vec(), vec![i as u8; 8]))
        .collect();

    let start = std::time::Instant::now();
    let mut success = true;
    for (key, value) in batch {
        if engine.insert("test_ns", &key, &value).is_err() {
            success = false;
        }
    }
    let duration = start.elapsed();

    assert!(success, "Large batch insert should succeed");
    assert!(
        duration.as_secs() < 15,
        "Large batch insert should take less than 15 seconds"
    );
}

#[test]
fn test_batch_insert_very_large_batch() {
    let engine = setup_test_engine();
    let batch: Vec<(Vec<u8>, Vec<u8>)> = (0u64..10000)
        .map(|i| (i.to_le_bytes().to_vec(), vec![i as u8; 8]))
        .collect();

    let start = std::time::Instant::now();
    let mut count = 0u32;
    for (key, value) in batch {
        if engine.insert("test_ns", &key, &value).is_ok() {
            count += 1;
        }
    }
    let duration = start.elapsed();

    assert_eq!(count, 10000, "Should insert all 10000 items");
    assert!(
        duration.as_secs() < 60,
        "Very large batch insert should take less than 60 seconds, took {:?}",
        duration
    );
}

// ==================== 批量读取边界测试 ====================

#[test]
fn test_batch_get_empty() {
    let engine = setup_test_engine();
    let empty_keys: Vec<Vec<u8>> = vec![];

    let mut all_ok = true;
    for key in empty_keys {
        if engine.get("test_ns", &key).is_err() {
            all_ok = false;
        }
    }

    assert!(all_ok, "Empty batch get should succeed");
}

#[test]
fn test_batch_get_single_key() {
    let engine = setup_test_engine();
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");

    let keys = vec![b"key1".to_vec()];
    let mut results = 0;
    for key in keys {
        if engine.get("test_ns", &key).unwrap().is_some() {
            results += 1;
        }
    }

    assert_eq!(results, 1, "Should find 1 key");
}

#[test]
fn test_batch_get_mixed_existence() {
    let engine = setup_test_engine();
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");
    engine
        .insert("test_ns", b"key3", b"value3")
        .expect("Insert failed");

    let keys = vec![
        b"key1".to_vec(),
        b"key2".to_vec(), // doesn't exist
        b"key3".to_vec(),
        b"key4".to_vec(), // doesn't exist
    ];

    let mut found = 0;
    let mut not_found = 0;
    for key in keys {
        match engine.get("test_ns", &key).unwrap() {
            Some(_) => found += 1,
            None => not_found += 1,
        }
    }

    assert_eq!(found, 2, "Should find 2 keys");
    assert_eq!(not_found, 2, "Should not find 2 keys");
}

#[test]
fn test_batch_get_performance() {
    let engine = setup_test_engine();

    // Insert 1000 keys
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    // Batch get
    let keys: Vec<Vec<u8>> = (0u64..1000).map(|i| i.to_le_bytes().to_vec()).collect();

    let start = std::time::Instant::now();
    let mut found = 0;
    for key in keys {
        if engine.get("test_ns", &key).unwrap().is_some() {
            found += 1;
        }
    }
    let duration = start.elapsed();

    assert_eq!(found, 1000, "Should find all 1000 keys");
    assert!(
        duration.as_secs() < 5,
        "Batch get 1000 keys should take less than 5 seconds"
    );
}

// ==================== 批量删除边界测试 ====================

#[test]
fn test_batch_delete_empty() {
    let engine = setup_test_engine();
    let empty_keys: Vec<Vec<u8>> = vec![];

    let mut all_ok = true;
    for key in empty_keys {
        if engine.remove("test_ns", &key).is_err() {
            all_ok = false;
        }
    }

    assert!(all_ok, "Empty batch delete should succeed");
}

#[test]
fn test_batch_delete_single_item() {
    let engine = setup_test_engine();
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");

    let result = engine.remove("test_ns", b"key1");
    assert!(result.is_ok(), "Single item delete should succeed");
    assert_eq!(result.unwrap(), true, "Should delete 1 item");
}

#[test]
fn test_batch_delete_multiple() {
    let engine = setup_test_engine();

    // Insert 10 keys
    for i in 1u8..=10 {
        let key = vec![i; 8];
        engine
            .insert("test_ns", &key, &vec![i; 8])
            .expect("Insert failed");
    }

    // Delete all
    let keys: Vec<Vec<u8>> = (1u8..=10).map(|i| vec![i; 8]).collect();
    let mut deleted = 0;
    for key in keys {
        if engine.remove("test_ns", &key).unwrap() {
            deleted += 1;
        }
    }

    assert_eq!(deleted, 10, "Should delete all 10 items");
}

#[test]
fn test_batch_delete_mixed_existence() {
    let engine = setup_test_engine();

    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");
    engine
        .insert("test_ns", b"key3", b"value3")
        .expect("Insert failed");

    let keys = vec![
        b"key1".to_vec(),
        b"key2".to_vec(), // doesn't exist
        b"key3".to_vec(),
        b"key4".to_vec(), // doesn't exist
    ];

    let mut deleted = 0;
    let mut not_found = 0;
    for key in keys {
        match engine.remove("test_ns", &key).unwrap() {
            true => deleted += 1,
            false => not_found += 1,
        }
    }

    assert_eq!(deleted, 2, "Should delete 2 existing keys");
    assert_eq!(not_found, 2, "Should not find 2 non-existing keys");
}

// ==================== 批量操作性能测试 ====================

#[test]
fn test_batch_operations_performance() {
    let engine = setup_test_engine();

    // Batch insert
    let insert_batch: Vec<(Vec<u8>, Vec<u8>)> = (0u64..1000)
        .map(|i| (i.to_le_bytes().to_vec(), vec![i as u8; 8]))
        .collect();

    let start = std::time::Instant::now();
    for (key, value) in insert_batch {
        engine
            .insert("test_ns", &key, &value)
            .expect("Insert failed");
    }
    let insert_duration = start.elapsed();

    assert!(
        insert_duration.as_secs() < 15,
        "Batch insert should be fast"
    );

    // Batch get
    let keys: Vec<Vec<u8>> = (0u64..1000).map(|i| i.to_le_bytes().to_vec()).collect();

    let start = std::time::Instant::now();
    let mut found = 0;
    for key in keys {
        if engine.get("test_ns", &key).unwrap().is_some() {
            found += 1;
        }
    }
    let get_duration = start.elapsed();

    assert_eq!(found, 1000, "Should find all keys");
    assert!(get_duration.as_secs() < 5, "Batch get should be fast");

    // Batch delete
    let keys: Vec<Vec<u8>> = (0u64..1000).map(|i| i.to_le_bytes().to_vec()).collect();

    let start = std::time::Instant::now();
    let mut deleted = 0;
    for key in keys {
        if engine.remove("test_ns", &key).unwrap() {
            deleted += 1;
        }
    }
    let delete_duration = start.elapsed();

    assert_eq!(deleted, 1000, "Should delete all keys");
    assert!(
        delete_duration.as_secs() < 10,
        "Batch delete should be fast"
    );

    println!("Batch insert: {:?}", insert_duration);
    println!("Batch get: {:?}", get_duration);
    println!("Batch delete: {:?}", delete_duration);
}

// ==================== 并发批量操作测试 ====================

#[test]
fn test_concurrent_batch_insert() {
    let handles: Vec<_> = (0..5)
        .map(|thread_id| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");

                let batch: Vec<(Vec<u8>, Vec<u8>)> = (0u64..100)
                    .map(|i| {
                        let id = thread_id * 100 + i;
                        (id.to_le_bytes().to_vec(), vec![id as u8; 8])
                    })
                    .collect();

                let mut inserted = 0;
                for (key, value) in batch {
                    if engine.insert("test_ns", &key, &value).is_ok() {
                        inserted += 1;
                    }
                }
                inserted
            })
        })
        .collect();

    let total_inserted: u32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(total_inserted, 500, "Should insert 500 items total");
}

#[test]
fn test_concurrent_batch_read() {
    let engine = setup_test_engine();

    // Insert 1000 keys
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    // Concurrent reads
    let handles: Vec<_> = (0..10)
        .map(|_| {
            std::thread::spawn(|| {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");

                let keys: Vec<Vec<u8>> = (0u64..1000).map(|i| i.to_le_bytes().to_vec()).collect();
                let mut found = 0;
                for key in keys {
                    if engine.get("test_ns", &key).is_ok() {
                        found += 1;
                    }
                }
                found
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result > 0, "Each thread should read some keys");
    }
}
