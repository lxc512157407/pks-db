//! ROUND-22: WAL 深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 测试覆盖：
//! 1. 空 WAL 文件处理
//! 2. 损坏 WAL 数据恢复
//! 3. 超大 WAL 条目
//! 4. CRC 校验失败边界
//! 5. WAL 读取器边界（截断、格式错误）
//! 6. 并发写入边界
//! 7. 超时处理
//! 8. LSN 边界

use crate::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType};
use std::sync::Arc;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

// ============================================================
// Helper Functions
// ============================================================

fn create_test_wal_path() -> PathBuf {
    let temp_dir = std::env::temp_dir().join("pks-wal-test");
    std::fs::create_dir_all(&temp_dir).unwrap();
    temp_dir.join(format!("wal-{}.log", std::process::id()))
}

fn create_test_entry(lsn: u64, op_type: WalOpType, table: &str, key: i64, data: Vec<u8>) -> WalEntry {
    WalEntry::new(
        WalLsn(lsn), TxnId(0), WalLsn(0), 
        op_type,
        table.to_string(),
        key,
        data,
    )
}

// ============================================================
// Section 1: WAL Config 边界测试
// ============================================================

/// BUG-22-001: WAL Config 边界值
///
/// 测试 WAL 配置的边界情况
#[test]
fn bug_22_001_wal_config_boundaries() {
    let temp_path = create_test_wal_path();

    // 测试默认配置
    let config1 = WalConfig::new(&temp_path);
    assert_eq!(config1.max_batch_size, 64);
    assert_eq!(config1.max_batch_wait, Duration::from_millis(1));

    // 测试高吞吐配置
    let config2 = WalConfig::high_throughput(&temp_path);
    assert_eq!(config2.max_batch_size, 256);
    assert_eq!(config2.max_file_size, 1024 * 1024 * 1024);

    // 测试嵌入式 eMMC 配置
    let config3 = WalConfig::embedded_emmc(&temp_path);
    assert_eq!(config3.max_batch_size, 128);
    assert_eq!(config3.flush_bytes_threshold, 4096);
}

/// BUG-22-002: WAL Config 边界值（0 和 MAX）
///
/// 测试极端配置值的行为
#[test]
fn bug_22_002_wal_config_extreme_values() {
    let temp_path = create_test_wal_path();

    // 测试 max_batch_size = 1（最小值）
    let _config1 = WalConfig {
        path: temp_path.clone(),
        max_batch_size: 1,
        max_batch_wait: Duration::from_millis(1),
        max_file_size: 1024,
        flush_bytes_threshold: 0,
    };

    // 测试 max_batch_size = usize::MAX
    let _config2 = WalConfig {
        path: temp_path.clone(),
        max_batch_size: usize::MAX,
        max_batch_wait: Duration::from_millis(1),
        max_file_size: 1024,
        flush_bytes_threshold: 0,
    };

    // 测试 max_batch_wait = 0（立即 fsync）
    let _config3 = WalConfig {
        path: temp_path.clone(),
        max_batch_size: 64,
        max_batch_wait: Duration::ZERO,
        max_file_size: 1024,
        flush_bytes_threshold: 4096,
    };

    // 测试 max_file_size = 0（不允许任何写入）
    let _config4 = WalConfig {
        path: temp_path,
        max_batch_size: 64,
        max_batch_wait: Duration::from_millis(1),
        max_file_size: 0,
        flush_bytes_threshold: 4096,
    };

    // 这些配置应该被接受或拒绝
    // 不应该 panic
}

// ============================================================
// Section 2: WalEntry 边界测试
// ============================================================

/// BUG-22-003: 空表名 WalEntry
///
/// 测试空表名的 WAL 条目
#[test]
fn bug_22_003_empty_table_name() {
    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        "",
        42,
        vec![1, 2, 3],
    );

    assert_eq!(entry.table, "");
    assert_eq!(entry.key, 42);
    assert_eq!(entry.data.len(), 3);
}

/// BUG-22-004: 超长表名 WalEntry
///
/// 测试超长表名的 WAL 条目
#[test]
fn bug_22_004_oversized_table_name() {
    let long_name = "a".repeat(100000);
    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        &long_name,
        42,
        vec![1, 2, 3],
    );

    assert_eq!(entry.table.len(), 100000);
}

/// BUG-22-005: 空数据 WalEntry
///
/// 测试空数据的 WAL 条目
#[test]
fn bug_22_005_empty_data() {
    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        "test_table",
        42,
        vec![],
    );

    assert_eq!(entry.data.len(), 0);
}

/// BUG-22-006: 超大数据 WalEntry
///
/// 测试超大数据的 WAL 条目
#[test]
fn bug_22_006_oversized_data() {
    let large_data = vec![0u8; 10 * 1024 * 1024]; // 10 MB
    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        "test_table",
        42,
        large_data,
    );

    assert_eq!(entry.data.len(), 10 * 1024 * 1024);
}

/// BUG-22-007: 特殊字符表名
///
/// 测试包含特殊字符的表名
#[test]
fn bug_22_007_special_chars_table_name() {
    let special_names = vec![
        "table/with/slashes",
        "table\\with\\backslashes",
        "table\nwith\nnewlines",
        "table\twith\ttabs",
        "table\x00with\x00null",
        "table with spaces",
        "table-with-dashes",
    ];

    for name in special_names {
        let entry = create_test_entry(
            1,
            WalOpType::Insert,
            name,
            42,
            vec![1, 2, 3],
        );

        assert_eq!(entry.table, name);
    }
}

// ============================================================
// Section 3: WAL OpType 边界测试
// ============================================================

/// BUG-22-008: WalOpType from_u8 边界
///
/// 测试从 u8 转换 WalOpType 的边界情况
///
/// 注意：WalOpType::from_u8 是私有函数，不能直接测试
/// 但我们可以通过 WAL 读取器间接验证其行为
#[test]
fn bug_22_008_op_type_from_u8_boundaries() {
    // BUG-22-008-发现: from_u8 是私有函数，无法直接测试
    // 但可以通过构造无效的 WAL 数据来间接验证
    // 参见 bug_22_019_wal_reader_invalid_op_type 测试
}

// ============================================================
// Section 4: CRC32 边界测试
// ============================================================

/// BUG-22-009: CRC32 空数据
///
/// 测试对空数据计算 CRC32
#[test]
fn bug_22_009_crc32_empty_data() {
    use crate::storage::wal::reader::crc32;

    let crc = crc32(&[]);
    // CRC32 of empty data should be a specific value (0x00000000)
    assert_eq!(crc, 0x00000000);
}

/// BUG-22-010: CRC32 单字节
///
/// 测试对单字节数据计算 CRC32
#[test]
fn bug_22_010_crc32_single_byte() {
    use crate::storage::wal::reader::crc32;

    let crc1 = crc32(&[0x00]);
    let crc2 = crc32(&[0xFF]);
    let crc3 = crc32(&[0x42]);

    // 验证不同字节产生不同的 CRC
    assert_ne!(crc1, crc2);
    assert_ne!(crc1, crc3);
    assert_ne!(crc2, crc3);
}

/// BUG-22-011: CRC32 边界值
///
/// 测试对边界值计算 CRC32
#[test]
fn bug_22_011_crc32_boundary_values() {
    use crate::storage::wal::reader::crc32;

    // 全 0
    let zeros = vec![0u8; 1000];
    let crc_zeros = crc32(&zeros);

    // 全 1
    let ones = vec![0xFFu8; 1000];
    let crc_ones = crc32(&ones);

    // 验证不同模式产生不同的 CRC
    assert_ne!(crc_zeros, crc_ones);

    // 交替模式
    let mut pattern = Vec::with_capacity(1000);
    for _ in 0..500 {
        pattern.push(0xAA);
        pattern.push(0x55);
    }
    let crc_pattern = crc32(&pattern);

    assert_ne!(crc_zeros, crc_pattern);
    assert_ne!(crc_ones, crc_pattern);
}

// ============================================================
// Section 5: WAL 读写边界测试
// ============================================================

/// BUG-22-012: 写入空表名 WAL
///
/// 测试写入空表名的 WAL 条目
#[test]
fn bug_22_012_write_empty_table_name() -> io::Result<()> {
    let temp_path = create_test_wal_path();
    let config = WalConfig::new(&temp_path);
    let wal = GroupCommitWal::new(config)?;

    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        "", // 空表名
        42,
        vec![1, 2, 3],
    );

    let result = wal.write(entry);

    // 应该成功或被拒绝
    // 不应该 panic
    match result {
        Ok(lsn) => {
            assert!(lsn > 0);
        }
        Err(_) => {
            // 空表名被拒绝也是合理的行为
        }
    }

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-013: 写入超大数据 WAL
///
/// 测试写入超大数据的 WAL 条目
#[test]
fn bug_22_013_write_oversized_data() -> io::Result<()> {
    let temp_path = create_test_wal_path();
    let config = WalConfig::new(&temp_path);
    let wal = GroupCommitWal::new(config)?;

    // 测试写入 10 MB 数据
    let large_data = vec![0u8; 10 * 1024 * 1024];
    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        "test_table",
        42,
        large_data,
    );

    let result = wal.write(entry);

    // 应该成功或被拒绝
    // 不应该 panic
    match result {
        Ok(lsn) => {
            assert!(lsn > 0);
        }
        Err(_) => {
            // 超大数据被拒绝也是合理的行为
        }
    }

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-014: 异步写入边界
///
/// 测试异步写入的边界情况
#[test]
fn bug_22_014_async_write_boundaries() -> io::Result<()> {
    let temp_path = create_test_wal_path();
    let config = WalConfig::new(&temp_path);
    let wal = GroupCommitWal::new(config)?;

    // 测试异步写入空数据
    let entry1 = create_test_entry(
        1,
        WalOpType::Insert,
        "test_table",
        42,
        vec![],
    );

    let result1 = wal.write_async(entry1);
    assert!(result1.is_ok());

    // 测试异步写入超大数据
    let large_data = vec![0u8; 1024 * 1024];
    let entry2 = create_test_entry(
        2,
        WalOpType::Update,
        "test_table",
        43,
        large_data,
    );

    let result2 = wal.write_async(entry2);
    assert!(result2.is_ok());

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-015: 并发写入边界
///
/// 测试并发写入的边界情况
#[test]
fn bug_22_015_concurrent_writes() -> io::Result<()> {
    let temp_path = create_test_wal_path();
    let config = WalConfig::high_throughput(&temp_path);
    let wal = std::sync::Arc::new(GroupCommitWal::new(config)?);

    // 创建多个并发写入任务
    let mut handles = vec![];

    for i in 0..10 {
        let wal_clone = wal.clone();
        let handle = std::thread::spawn(move || {
            let entry = create_test_entry(
                i as u64 + 1,
                WalOpType::Insert,
                "test_table",
                (i * 10) as i64,
                vec![i as u8; 100],
            );

            wal_clone.write(entry)
        });

        handles.push(handle);
    }

    // 等待所有写入完成
    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result.is_ok());
    }

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-016: WAL 超时边界
///
/// 测试 WAL 写入超时的边界情况
#[test]
fn bug_22_016_timeout_boundary() -> io::Result<()> {
    let temp_path = create_test_wal_path();

    // 测试超时配置为 0（立即超时）
    let config = WalConfig {
        path: temp_path.clone(),
        max_batch_size: 64,
        max_batch_wait: Duration::ZERO,
        max_file_size: 1024 * 1024,
        flush_bytes_threshold: 4096,
    };

    let wal = GroupCommitWal::new(config)?;

    let entry = create_test_entry(
        1,
        WalOpType::Insert,
        "test_table",
        42,
        vec![1, 2, 3],
    );

    // 写入应该成功（即使超时为 0）
    let result = wal.write(entry);
    assert!(result.is_ok());

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-017: WAL 读取器空数据
///
/// 测试 WAL 读取器处理空数据
#[test]
fn bug_22_017_wal_reader_empty_data() {
    use crate::storage::wal::WalReader;

    // 测试空字节流的 WAL
    let reader = WalReader::from_bytes(vec![]);

    // 迭代应该立即结束
    let count = reader.count();
    assert_eq!(count, 0);
}

/// BUG-22-018: WAL 读取器截断数据
///
/// 测试 WAL 读取器处理截断的数据
#[test]
fn bug_22_018_wal_reader_truncated_data() {
    use crate::storage::wal::WalReader;

    // 测试只有部分记录长度字节数据
    let partial_data = vec![0x04, 0x00, 0x00, 0x00]; // 只有 record_len = 4，但没有后续数据
    let reader = WalReader::from_bytes(partial_data);

    // 迭代应该返回错误
    let mut iter = reader.into_iter();
    let result = iter.next();

    match result {
        Some(Err(_)) => {
            // 预期的错误：WAL record truncated
        }
        Some(Ok(_)) => {
            panic!("应该返回错误，因为数据截断");
        }
        None => {
            panic!("应该返回错误，而不是 None");
        }
    }
}

/// BUG-22-019: WAL 读取器无效操作类型
///
/// 测试 WAL 读取器处理无效的操作类型
#[test]
fn bug_22_019_wal_reader_invalid_op_type() {
    use crate::storage::wal::WalReader;
    use crate::storage::wal::types::{WalEntry, WalOpType};

    // 构造一个包含无效操作类型的 WAL 条目
    // 我们需要手动构造字节序列
    let mut data = vec![];

    // record_len: 占位，稍后填充
    data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

    let start_pos = data.len();

    // lsn (u64)
    data.extend_from_slice(&1u64.to_le_bytes());

    // op_type (u8) - 使用无效值 0xFF
    data.push(0xFF);

    // table (string) - 长度 + 数据
    let table = "test_table";
    data.push(table.len() as u8);
    data.extend_from_slice(table.as_bytes());

    // key (i64)
    data.extend_from_slice(&42i64.to_le_bytes());

    // entry_data (length + data)
    let entry_data = vec![1, 2, 3];
    data.push(entry_data.len() as u8);
    data.extend_from_slice(&entry_data);

    // checksum (u32) - 占位
    data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

    // 回填 record_len
    let record_len = (data.len() - start_pos) as u32;
    data[0..4].copy_from_slice(&record_len.to_le_bytes());

    let reader = WalReader::from_bytes(data);

    // 迭代应该返回错误（无效的操作类型）
    let mut iter = reader.into_iter();
    let result = iter.next();

    match result {
        Some(Err(_)) => {
            // 预期的错误：invalid op type
        }
        Some(Ok(_)) => {
            panic!("应该返回错误，因为操作类型无效");
        }
        None => {
            panic!("应该返回错误，而不是 None");
        }
    }
}

/// BUG-22-020: WAL LSN 边界
///
/// 测试 LSN 的边界情况
#[test]
fn bug_22_020_lsn_boundaries() -> io::Result<()> {
    let temp_path = create_test_wal_path();
    let config = WalConfig::new(&temp_path);
    let wal = GroupCommitWal::new(config)?;

    // 测试初始 LSN
    let initial_lsn = wal.current_lsn();
    assert_eq!(initial_lsn, 1); // LSN 从 1 开始

    // 测试写入后的 LSN
    let entry1 = create_test_entry(
        1,
        WalOpType::Insert,
        "test_table",
        42,
        vec![1, 2, 3],
    );

    let lsn1 = wal.write(entry1)?;
    assert!(lsn1 >= 1);

    // 验证 LSN 递增
    let current_lsn = wal.current_lsn();
    assert!(current_lsn > initial_lsn);

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-021: WAL Drop 行为
///
/// 测试 WAL Drop 时的边界情况
#[test]
fn bug_22_021_wal_drop_behavior() -> io::Result<()> {
    let temp_path = create_test_wal_path();
    let config = WalConfig::new(&temp_path);

    {
        let wal = GroupCommitWal::new(config)?;

        // 写入一些数据
        let entry = create_test_entry(
            1,
            WalOpType::Insert,
            "test_table",
            42,
            vec![1, 2, 3],
        );

        let _ = wal.write(entry);

        // wal 在此离开作用域，触发 Drop
    }

    // 验证后台线程已正确关闭
    // 不应该 panic 或挂起

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}

/// BUG-22-022: WAL 通道容量边界
///
/// 测试 WAL 通道满时的行为
#[test]
fn bug_22_022_channel_capacity_boundary() -> io::Result<()> {
    let temp_path = create_test_wal_path();

    // 测试非常小的 max_batch_size
    let config = WalConfig {
        path: temp_path.clone(),
        max_batch_size: 1,
        max_batch_wait: Duration::from_micros(100), // 非常短的超时
        max_file_size: 1024 * 1024,
        flush_bytes_threshold: 0,
    };

    let wal = GroupCommitWal::new(config)?;

    // 快速写入多个条目，测试通道背压
    let mut results = vec![];
    for i in 0..20 {
        let entry = create_test_entry(
            i as u64 + 1,
            WalOpType::Insert,
            "test_table",
            (i * 10) as i64,
            vec![i as u8; 100],
        );

        let result = wal.write(entry);
        results.push(result);
    }

    // 验证所有写入都成功（即使有背压）
    for result in results {
        assert!(result.is_ok());
    }

    // 清理
    std::fs::remove_file(temp_path).ok();
    Ok(())
}
