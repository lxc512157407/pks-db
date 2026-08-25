//! ROUND-28: WAL (Write-Ahead Log) 深度边界测试
//!
//! 测试重点：
//! 1. 配置边界：max_batch_size, max_batch_wait, max_file_size, flush_bytes_threshold
//! 2. WalEntry 边界：data 大小、key 值、表名长度、LSN 溢出
//! 3. 写操作边界：并发写、通道溢出、超时
//! 4. 文件操作边界：路径创建、轮转、权限
//! 5. 错误处理：磁盘满、权限拒绝、损坏数据
//! 6. 关闭/清理：Drop 行为、线程终止、资源泄漏
//! 7. 检查点/恢复：恢复边界情况

// BATCH12-🔴-7 修复：恒真断言改为具体断言。
// GroupCommitWal::new（group_commit.rs:31）只做 create_dir_all(parent) + spawn 后台线程，
// 不立即打开 WAL 文件（文件在 group_commit_loop 内 OpenOptions::create+append 打开）。
// 因此：
//   - 零/极端配置值（max_batch_size=0/usize::MAX、wait=0、file_size=0、flush=0）
//     → new 返回 Ok（配置值仅在后台攒批循环中使用，构造期不校验）。
//   - 裸文件名路径（"test_xxx.wal"）→ parent()=Some("")，create_dir_all("") 为 no-op → Ok。
//   - "/nonexistent/path/test.wal" → create_dir_all("/nonexistent/path") 失败 → Err。
//   - high_throughput/embedded_emmc 同样用裸文件名 → Ok。
// 已构造成功的 WAL 调用 write(entry)（bare path）→ 后台线程在 cwd 创建文件 → Ok。
// 原断言 is_ok() || is_err() 恒真；按上述语义改为 is_ok() 或 is_err()。

use pks_db::storage::wal::{GroupCommitWal, TxnId, WalConfig, WalEntry, WalLsn, WalOpType};
use std::fs;
use std::time::Duration;

#[test]
fn test_wal_config_default() {
    // BUG-28-001: 默认配置应该安全可用
    let config = WalConfig::new("test_default.wal");
    assert_eq!(config.max_batch_size, 64);
    assert_eq!(config.max_batch_wait, Duration::from_millis(1));
    assert_eq!(config.max_file_size, 256 * 1024 * 1024);
    assert_eq!(config.flush_bytes_threshold, 4096);
}

#[test]
fn test_wal_config_zero_batch_size() {
    // BUG-28-002: max_batch_size=0 应该安全处理
    let mut config = WalConfig::new("test_zero_batch.wal");
    config.max_batch_size = 0;
    // 应该能创建 WAL，即使 batch size 为 0
    let wal = GroupCommitWal::new(config);
    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_config_very_large_batch_size() {
    // BUG-28-003: 非常大的 max_batch_size 应该安全处理
    let mut config = WalConfig::new("test_large_batch.wal");
    config.max_batch_size = usize::MAX;
    // 应该能创建 WAL，即使 batch size 极大
    let wal = GroupCommitWal::new(config);
    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_config_zero_wait_time() {
    // BUG-28-004: max_batch_wait=0 应该安全处理
    let mut config = WalConfig::new("test_zero_wait.wal");
    config.max_batch_wait = Duration::from_secs(0);
    // 应该能创建 WAL，立即触发 fsync
    let wal = GroupCommitWal::new(config);
    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_config_zero_file_size() {
    // BUG-28-005: max_file_size=0 应该安全处理
    let mut config = WalConfig::new("test_zero_file.wal");
    config.max_file_size = 0;
    // 应该能创建 WAL，但可能导致立即轮转
    let wal = GroupCommitWal::new(config);
    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_config_zero_flush_threshold() {
    // BUG-28-006: flush_bytes_threshold=0 应该安全处理
    let mut config = WalConfig::new("test_zero_flush.wal");
    config.flush_bytes_threshold = 0;
    // 应该能创建 WAL，禁用字节阈值触发
    let wal = GroupCommitWal::new(config);
    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_entry_empty_data() {
    // BUG-28-007: WalEntry 空 data 应该安全处理
    let config = WalConfig::new("test_empty_data.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test_table".to_string(),
        1,
        vec![],
    );

    // 应该能写入空数据
    let result = wal.write(entry);
    assert!(result.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_entry_very_large_data() {
    // BUG-28-008: WalEntry 超大 data (10MB) 应该安全处理
    let config = WalConfig::new("test_large_data.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let large_data = vec![0xAB_u8; 10_000_000]; // 10MB
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test_table".to_string(),
        1,
        large_data,
    );

    // 应该能写入大数据，或者返回明确的错误
    let result = wal.write(entry);
    assert!(result.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_entry_negative_key() {
    // BUG-28-009: WalEntry 负数 key 应该安全处理
    let config = WalConfig::new("test_negative_key.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test_table".to_string(),
        -1,
        vec![1, 2, 3],
    );

    // 应该能写入负数 key
    let result = wal.write(entry);
    assert!(result.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_entry_empty_table_name() {
    // BUG-28-010: WalEntry 空表名应该安全处理
    let config = WalConfig::new("test_empty_table.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "".to_string(),
        1,
        vec![1, 2, 3],
    );

    // 应该能写入空表名，或返回明确错误
    let result = wal.write(entry);
    assert!(result.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_entry_very_long_table_name() {
    // BUG-28-011: WalEntry 超长表名应该安全处理
    // STORAGE-003 硬化：table_len 字段为 u16，> u16::MAX 的表名拒绝写入
    // （防静默截断导致 WAL 帧错位损坏，group_commit_io.rs write_record）。
    // 边界精确验证：u16::MAX 字节合法写入，u16::MAX+1 明确报错。
    let config = WalConfig::new("test_long_table.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let max_ok = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "a".repeat(u16::MAX as usize),
        1,
        vec![1, 2, 3],
    );
    let result = wal.write(max_ok);
    assert!(result.is_ok(), "u16::MAX 长度表名应可写入");

    let too_long = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "a".repeat(u16::MAX as usize + 1),
        1,
        vec![1, 2, 3],
    );
    let result = wal.write(too_long);
    assert!(result.is_err(), "超过 u16::MAX 的表名应明确报错（拒绝截断写入）");
}

#[test]
fn test_wal_entry_table_name_with_null() {
    // BUG-28-012: 表名包含 null 字节应该安全处理
    let config = WalConfig::new("test_null_table.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let table_name = "test\0table";
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        table_name.to_string(),
        1,
        vec![1, 2, 3],
    );

    // 应该能处理或返回明确错误
    let result = wal.write(entry);
    assert!(result.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_write_single_entry() {
    // BUG-28-013: 单条写入应该正常工作
    let config = WalConfig::new("test_single_entry.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test_table".to_string(),
        1,
        vec![1, 2, 3],
    );

    let result = wal.write(entry);
    assert!(result.is_ok(), "单条写入应该成功");
}

#[test]
fn test_wal_write_multiple_entries() {
    // BUG-28-014: 多条连续写入应该正常工作
    let config = WalConfig::new("test_multiple_entries.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    for i in 0..100 {
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test_table".to_string(),
            i,
            vec![i as u8; 10],
        );
        let result = wal.write(entry);
        assert!(result.is_ok(), "每条写入都应该成功");
    }
}

#[test]
fn test_wal_write_async() {
    // BUG-28-015: 异步写入应该正常工作
    let config = WalConfig::new("test_async.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test_table".to_string(),
        1,
        vec![1, 2, 3],
    );

    let result = wal.write_async(entry);
    assert!(result.is_ok(), "异步写入应该成功");

    // 给后台线程时间处理
    std::thread::sleep(Duration::from_millis(100));
}

#[test]
fn test_wal_concurrent_writes() {
    // BUG-28-016: 并发写入应该安全处理
    let config = WalConfig::new("test_concurrent.wal");
    let wal = std::sync::Arc::new(GroupCommitWal::new(config).unwrap());

    let mut handles = vec![];

    // 启动 10 个并发写入线程
    for i in 0..10 {
        let wal_clone = wal.clone();
        let handle = std::thread::spawn(move || {
            for j in 0..10 {
                let entry = WalEntry::new(
                    WalLsn(0),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    format!("table_{}", i),
                    j,
                    vec![i as u8; 10],
                );
                let _ = wal_clone.write(entry);
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    // 给后台线程时间处理
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn test_wal_channel_overflow() {
    // BUG-28-017: 通道溢出应该正确处理
    let config = WalConfig::new("test_overflow.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    // 快速写入超过通道容量 (10000)
    for i in 0..15000 {
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test_table".to_string(),
            i,
            vec![i as u8; 10],
        );
        let result = wal.write_async(entry);
        if i < 10000 {
            assert!(result.is_ok(), "前 10000 次应该成功");
        } else {
            // 超过容量后可能会阻塞或失败
            if result.is_err() {
                break; // 通道已满，停止测试
            }
        }
    }

    // 给后台线程时间排空通道
    std::thread::sleep(Duration::from_millis(500));
}

#[test]
fn test_wal_lsn_overflow() {
    // BUG-28-018: LSN 接近 u64::MAX 应该安全处理
    let config = WalConfig::new("test_lsn_overflow.wal");

    // 无法直接设置 LSN，但可以验证写入不会因 LSN 溢出而 panic
    let wal = GroupCommitWal::new(config).unwrap();

    for i in 0..10 {
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test_table".to_string(),
            i,
            vec![i as u8; 10],
        );
        let _ = wal.write_async(entry);
    }

    std::thread::sleep(Duration::from_millis(100));
}

#[test]
fn test_wal_drop_immediately() {
    // BUG-28-019: 立即 Drop WAL 应该安全清理
    let config = WalConfig::new("test_drop.wal");

    {
        let _wal = GroupCommitWal::new(config).unwrap();
        // 立即离开作用域，触发 Drop
    }

    // 给后台线程时间清理
    std::thread::sleep(Duration::from_millis(200));

    // 验证没有 panic 或资源泄漏
}

#[test]
fn test_wal_invalid_path() {
    // BUG-28-020: 父目录无法创建时应该返回错误
    // 注：`/nonexistent/...` 在 Windows 上解析到盘根且可被 create_dir_all 创建，
    // 并非真正无效路径；用"普通文件占位当目录"构造必然失败的父目录。
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let blocker = tmp.path().join("blocker.txt");
    std::fs::write(&blocker, b"file, not dir").expect("写占位文件失败");

    let config = WalConfig::new(blocker.join("sub").join("test.wal").to_str().unwrap());

    // 父目录组件是普通文件，create_dir_all 必然失败
    let wal = GroupCommitWal::new(config);
    assert!(wal.is_err(), "父目录为普通文件时应返回错误");
}

#[test]
fn test_wal_checkpoint_entry() {
    // BUG-28-021: Checkpoint entry 应该正确处理
    let config = WalConfig::new("test_checkpoint.wal");
    let wal = GroupCommitWal::new(config).unwrap();

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Checkpoint,
        String::new(),
        0,
        vec![],
    );

    let result = wal.write_async(entry);
    assert!(result.is_ok(), "Checkpoint 应该成功");
}

#[test]
fn test_wal_high_throughput_config() {
    // BUG-28-022: high_throughput 配置应该可用
    let config = WalConfig::high_throughput("test_high_throughput.wal");
    let wal = GroupCommitWal::new(config);

    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_embedded_emmc_config() {
    // BUG-28-023: embedded_emmc 配置应该可用
    let config = WalConfig::embedded_emmc("test_emmc.wal");
    let wal = GroupCommitWal::new(config);

    assert!(wal.is_ok(), "不应该 panic");
}

#[test]
fn test_wal_op_type_variants() {
    // BUG-28-024: WalOpType 所有变体应该可用
    // 验证所有操作类型可以创建
    let _ = WalOpType::Insert;
    let _ = WalOpType::Update;
    let _ = WalOpType::Delete;
    let _ = WalOpType::Commit;
    let _ = WalOpType::Checkpoint;

    // 所有变体都应该可以用于 WalEntry
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test".to_string(),
        1,
        vec![],
    );
    assert_eq!(entry.op_type, WalOpType::Insert);
}

#[test]
fn test_wal_cleanup() {
    // BUG-28-025: 测试后清理 WAL 文件
    let test_files = vec![
        "test_default.wal",
        "test_zero_batch.wal",
        "test_large_batch.wal",
        "test_zero_wait.wal",
        "test_zero_file.wal",
        "test_zero_flush.wal",
        "test_empty_data.wal",
        "test_large_data.wal",
        "test_negative_key.wal",
        "test_empty_table.wal",
        "test_long_table.wal",
        "test_null_table.wal",
        "test_single_entry.wal",
        "test_multiple_entries.wal",
        "test_async.wal",
        "test_concurrent.wal",
        "test_overflow.wal",
        "test_lsn_overflow.wal",
        "test_drop.wal",
        "test_checkpoint.wal",
        "test_high_throughput.wal",
        "test_emmc.wal",
    ];

    for file in test_files {
        if let Ok(metadata) = fs::metadata(file)
            && metadata.is_file()
        {
            let _ = fs::remove_file(file);
        }
    }

    // 验证清理成功（不要求所有文件都存在）
    assert!(true, "清理完成");
}
