use std::thread;
use std::time::Duration;

use pks_db::storage::wal::*;
use tempfile::TempDir;

#[test]
fn test_crc32() {
    let data = b"hello world";
    let c = pks_db::storage::wal::reader::crc32(data);
    assert_eq!(c, pks_db::storage::wal::reader::crc32(data));
    assert_ne!(c, pks_db::storage::wal::reader::crc32(b"hello worle"));
}

#[test]
fn test_wal_write_read() {
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("test.wal");

    let config = WalConfig::new(&wal_path);
    let wal = GroupCommitWal::new(config).unwrap();

    // 写入几条记录
    for i in 0..10 {
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "users".to_string(),
            i,
            format!("data_{}", i).into_bytes(),
        );
        let lsn = wal.write(entry).unwrap();
        assert_eq!(lsn, i as u64 + 1);
    }

    // 关闭 WAL
    drop(wal);

    // 读取并验证
    let mut reader = WalReader::open(&wal_path).unwrap();
    for i in 0..10 {
        let entry = reader.next().unwrap().unwrap();
        assert_eq!(entry.lsn, WalLsn(i as u64 + 1));
        assert_eq!(entry.op_type, WalOpType::Insert);
        assert_eq!(entry.table, "users");
        assert_eq!(entry.key, i);
        assert_eq!(entry.data, format!("data_{}", i).into_bytes());
    }
    assert!(reader.next().is_none());
}

#[test]
fn test_group_commit_batching() {
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("batch.wal");

    let config = WalConfig {
        max_batch_size: 8,
        max_batch_wait: Duration::from_millis(10),
        ..WalConfig::new(&wal_path)
    };
    let wal = GroupCommitWal::new(config).unwrap();

    // 构造写入条目
    let entries: Vec<_> = (0..32)
        .map(|i| {
            WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "batch_test".to_string(),
                i,
                vec![i as u8; 100],
            )
        })
        .collect();

    // 顺序写入测试
    for entry in entries {
        let _lsn = wal.write(entry).unwrap();
    }

    drop(wal);

    // 验证所有记录都被写入
    let mut count = 0;
    let reader = WalReader::open(&wal_path).unwrap();
    for entry in reader {
        let entry = entry.unwrap();
        assert_eq!(entry.table, "batch_test");
        count += 1;
    }
    assert_eq!(count, 32);
}

#[test]
fn test_wal_write_async() {
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("async.wal");

    let config = WalConfig::new(&wal_path);
    let wal = GroupCommitWal::new(config).unwrap();

    // 异步写入（不阻塞）
    for i in 0..5 {
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "async_test".to_string(),
            i,
            vec![0u8; 10],
        );
        let _lsn = wal.write_async(entry).unwrap();
    }

    // 等待 Group Commit 线程处理
    thread::sleep(Duration::from_millis(50));
    drop(wal);

    // 验证写入
    let reader = WalReader::open(&wal_path).unwrap();
    let entries: Vec<_> = reader.collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(entries.len(), 5);
}

#[test]
fn test_wal_corruption_detection() {
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("corrupt.wal");

    // 写一条合法记录
    let config = WalConfig::new(&wal_path);
    let wal = GroupCommitWal::new(config).unwrap();
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "test".to_string(),
        1,
        b"good data".to_vec(),
    );
    wal.write(entry).unwrap();
    drop(wal);

    // 篡改文件中的数据
    let mut data = std::fs::read(&wal_path).unwrap();
    // 布局: [len:4][lsn:8][op:1][table_len:2][table:"test"(4)][key:8][data_len:4][data:"good data"(9)][checksum:4]
    let data_start = 4 + 8 + 1 + 2 + 4 + 8 + 4; // = 31
    if data.len() > data_start + 1 {
        data[data_start] ^= 0xFF;
    }
    std::fs::write(&wal_path, &data).unwrap();

    // 读取应检测到校验错误
    let reader = WalReader::open(&wal_path).unwrap();
    let result = reader.last().unwrap();
    assert!(result.is_err());
}
