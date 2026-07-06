//! WAL (Write-Ahead Log) 模块测试 - 5轮覆盖率驱动生成
//!
//! 覆盖 WAL 日志的核心功能：写入、读取、操作类型、配置等

use pks_db::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType};
use std::time::Duration;

// ============================================================================
// 第1轮：基础功能测试
// ============================================================================

/// 测试创建 WAL 配置
#[test]
fn test_wal_config_new() {
    let config = WalConfig::new("test_wal");
    assert_eq!(config.max_batch_size, 64);
    assert_eq!(config.max_batch_wait, Duration::from_millis(1));
}

/// 测试创建 WAL 并写入
#[test]
fn test_wal_basic_write() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        0,
        0,
        0,
        0, 0, 0,
        WalOpType::Insert,
        "test_table".to_string(),
        1,
        b"test_data".to_vec(),
    );

    let result = wal.write(entry);
    assert!(result.is_ok());
    assert!(result.unwrap() > 0);
}

/// 测试写入多种操作类型
#[test]
fn test_wal_multiple_op_types() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let op_types = vec![
        WalOpType::Insert,
        WalOpType::Update,
        WalOpType::Delete,
        WalOpType::Commit,
        WalOpType::Checkpoint,
    ];

    for (i, op_type) in op_types.into_iter().enumerate() {
        let entry = WalEntry::new(
            0,
            0,
            0,
            0, 0, 0,
            op_type,
            "test_table".to_string(),
            i as i64,
            format!("data_{}", i).into_bytes(),
        );
        let result = wal.write(entry);
        assert!(result.is_ok());
    }
}

/// 测试获取 LSN
#[test]
fn test_wal_lsn_increment() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Insert,
        "test".to_string(),
        1,
        b"data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Insert,
            "test".to_string(),
            1,
            b"data".to_vec(),
        );

    let lsn1 = wal.write(entry.clone()).unwrap();
    let lsn2 = wal.write(entry).unwrap();
    assert!(lsn2 > lsn1);
}

// ============================================================================
// 第2轮：边界条件测试
// ============================================================================

/// 测试空数据写入
#[test]
fn test_wal_empty_data() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(0, 0, 0, WalOpType::Insert, "test".to_string(), 1, vec![]);
    let entry = WalEntry::new(
            0, 0, 0,
            WalOpType::Insert,
            "test".to_string(),
            1,
            vec![],
        );

    let result = wal.write(entry);
    assert!(result.is_ok());
}

/// 测试超长数据写入
#[test]
fn test_wal_large_data() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let large_data = vec![0u8; 1024 * 1024]; // 1MB
    let entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Insert,
        "test".to_string(),
        1,
        large_data,
    );
            0, 0, 0,
            WalOpType::Insert,
            "test".to_string(),
            1,
            large_data,
        );

    let result = wal.write(entry);
    assert!(result.is_ok());
}

/// 测试超长表名
#[test]
fn test_wal_long_table_name() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let long_table_name = "a".repeat(1000);
    let entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Insert,
        long_table_name,
        1,
        b"data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Insert,
            long_table_name,
            1,
            b"data".to_vec(),
        );

    let result = wal.write(entry);
    assert!(result.is_ok());
}

/// 测试负数 key
#[test]
fn test_wal_negative_key() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Delete,
        "test".to_string(),
        -1,
        b"data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Delete,
            "test".to_string(),
            -1,
            b"data".to_vec(),
        );

    let result = wal.write(entry);
    assert!(result.is_ok());
}

/// 测试零 key
#[test]
fn test_wal_zero_key() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Insert,
        "test".to_string(),
        0,
        b"data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Insert,
            "test".to_string(),
            0,
            b"data".to_vec(),
        );

    let result = wal.write(entry);
    assert!(result.is_ok());
}

// ============================================================================
// 第3轮：异常处理测试
// ============================================================================

/// 测试异步写入
#[test]
fn test_wal_write_async() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Insert,
        "test".to_string(),
        1,
        b"async_data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Insert,
            "test".to_string(),
            1,
            b"async_data".to_vec(),
        );

    let result = wal.write_async(entry);
    assert!(result.is_ok());
}

/// 测试批量写入
#[test]
fn test_wal_batch_write() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    for i in 0..100 {
        let entry = WalEntry::new(
            0,
            0,
            0,
            0, 0, 0,
            WalOpType::Insert,
            format!("table_{}", i % 10),
            i,
            format!("batch_data_{}", i).into_bytes(),
        );
        let result = wal.write(entry);
        assert!(result.is_ok());
    }
}

/// 测试高吞吐配置
#[test]
fn test_wal_high_throughput_config() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::high_throughput(&path);
    assert_eq!(config.max_batch_size, 256);
    assert_eq!(config.flush_bytes_threshold, 16 * 1024);
}

/// 测试嵌入式 eMMC 配置
#[test]
fn test_wal_embedded_emmc_config() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::embedded_emmc(&path);
    assert_eq!(config.max_batch_size, 128);
    assert_eq!(config.flush_bytes_threshold, 4096);
}

// ============================================================================
// 第4轮：并发安全测试
// ============================================================================

/// 测试多线程写入
#[test]
fn test_wal_concurrent_write() {
    use std::sync::Arc;
    use std::thread;

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = Arc::new(GroupCommitWal::new(config).unwrap());

    let mut handles = vec![];

    for i in 0..10 {
        let wal_clone = Arc::clone(&wal);
        let handle = thread::spawn(move || {
            for j in 0..10 {
                let entry = WalEntry::new(
                    0,
                    0,
                    0,
                    0, 0, 0,
                    WalOpType::Insert,
                    format!("table_{}", i),
                    i * 100 + j,
                    format!("thread_{}_data_{}", i, j).into_bytes(),
                );
                let result = wal_clone.write(entry);
                assert!(result.is_ok());
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }
}

/// 测试异步写入并发
#[test]
fn test_wal_concurrent_async_write() {
    use std::sync::Arc;
    use std::thread;

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = Arc::new(GroupCommitWal::new(config).unwrap());

    let mut handles = vec![];

    for i in 0..5 {
        let wal_clone = Arc::clone(&wal);
        let handle = thread::spawn(move || {
            for j in 0..20 {
                let entry = WalEntry::new(
                    0,
                    0,
                    0,
                    0, 0, 0,
                    WalOpType::Insert,
                    "async_test".to_string(),
                    i * 100 + j,
                    format!("async_{}_{}", i, j).into_bytes(),
                );
                let result = wal_clone.write_async(entry);
                assert!(result.is_ok());
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }
}

// ============================================================================
// 第5轮：集成测试
// ============================================================================

/// 测试完整工作流
#[test]
fn test_wal_full_workflow() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    // 模拟事务工作流
    let tx_id = 1i64;

    // BEGIN
    let begin_entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Checkpoint,
        "transaction".to_string(),
        tx_id,
        b"BEGIN".to_vec(),
    );
            0, 0, 0,
            WalOpType::Checkpoint,
            "transaction".to_string(),
            tx_id,
            b"BEGIN".to_vec(),
        );
    wal.write(begin_entry).unwrap();

    // INSERT
    let insert_entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Insert,
        "users".to_string(),
        tx_id,
        b"user_data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Insert,
            "users".to_string(),
            tx_id,
            b"user_data".to_vec(),
        );
    wal.write(insert_entry).unwrap();

    // UPDATE
    let update_entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Update,
        "users".to_string(),
        tx_id,
        b"updated_data".to_vec(),
    );
            0, 0, 0,
            WalOpType::Update,
            "users".to_string(),
            tx_id,
            b"updated_data".to_vec(),
        );
    wal.write(update_entry).unwrap();

    // COMMIT
    let commit_entry = WalEntry::new(
        0,
        0,
        0,
        WalOpType::Commit,
        "transaction".to_string(),
        tx_id,
        b"COMMIT".to_vec(),
    );
            0, 0, 0,
            WalOpType::Commit,
            "transaction".to_string(),
            tx_id,
            b"COMMIT".to_vec(),
        );
    let result = wal.write(commit_entry);
    assert!(result.is_ok());
}

/// 测试多表操作
#[test]
fn test_wal_multi_table_operations() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    let tables = vec!["users", "orders", "products", "inventory"];

    for table in tables {
        for i in 0..10 {
            let entry = WalEntry::new(
                0,
                0,
                0,
                0, 0, 0,
                WalOpType::Insert,
                table.to_string(),
                i,
                format!("{}_data_{}", table, i).into_bytes(),
            );
            wal.write(entry).unwrap();
        }
    }
}

/// 测试大数据量连续写入
#[test]
fn test_wal_continuous_write() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();

    for i in 0..1000 {
        let entry = WalEntry::new(
            0,
            0,
            0,
            if i % 4 == 0 {
                WalOpType::Update
            } else if i % 4 == 1 {
                WalOpType::Delete
            } else if i % 4 == 2 {
                WalOpType::Commit
            } else {
                WalOpType::Insert
            },
        let op = if i % 4 == 0 {
            WalOpType::Update
        } else if i % 4 == 1 {
            WalOpType::Delete
        } else if i % 4 == 2 {
            WalOpType::Commit
        } else {
            WalOpType::Insert
        };
        let entry = WalEntry::new(
            0, 0, 0,
            op,
            "continuous_test".to_string(),
            i,
            format!("continuous_data_{}", i).into_bytes(),
        );
        let result = wal.write(entry);
        assert!(result.is_ok());
    }
}
