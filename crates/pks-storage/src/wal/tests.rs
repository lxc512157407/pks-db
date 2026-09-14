use std::thread;
use std::time::Duration;

use super::*;
use tempfile::TempDir;

#[test]
fn test_crc32() {
    let data = b"hello world";
    let c = super::reader::crc32(data);
    assert_eq!(c, super::reader::crc32(data));
    assert_ne!(c, super::reader::crc32(b"hello worle"));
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
        assert_eq!(entry.lsn.get(), i as u64 + 1);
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
    // 布局（ARIES 增强）:
    //   [len:4][lsn:8][txn_id:8][prev_lsn:8][op:1][table_len:2][table:"test"(4)]
    //   [key:8][data_len:4][data:"good data"(9)][checksum:4]
    let data_start = 4 + 8 + 8 + 8 + 1 + 2 + 4 + 8 + 4; // = 47
    if data.len() > data_start + 1 {
        data[data_start] ^= 0xFF;
    }
    std::fs::write(&wal_path, &data).unwrap();

    // 读取应检测到校验错误
    let reader = WalReader::open(&wal_path).unwrap();
    let result = reader.last().unwrap();
    assert!(result.is_err());
}

/// CR-2026-09-06-D4：并发写下 WAL 物理序必须严格 = LSN 递增序。
///
/// 修复前：write/write_async 的 fetch_add 与 channel send 之间存在交错窗口，
/// 高并发下文件内可出现相邻 LSN 倒置（该测试在修复前以低概率复现——
/// 8 线程 × 200 条的调度压力下窗口命中率可观）。
/// 修复后：send_gate 串行化"分配+checksum+send"，物理序恒单调。
#[test]
fn test_wal_concurrent_lsn_monotonic() {
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("mono.wal");
    let wal = GroupCommitWal::new(WalConfig::new(&wal_path)).unwrap();

    const THREADS: usize = 8;
    const PER_THREAD: usize = 200;
    let wal = std::sync::Arc::new(wal);
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let wal = wal.clone();
            thread::spawn(move || {
                for i in 0..PER_THREAD {
                    let entry = WalEntry::new(
                        WalLsn(0),
                        TxnId(t as u64),
                        WalLsn(0),
                        WalOpType::Insert,
                        format!("tbl_{t}"),
                        i as i64,
                        vec![0u8; 32],
                    );
                    wal.write_async(entry).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    let total = THREADS * PER_THREAD;
    // drop 触发 drain（后台线程把 channel 内剩余请求写完再退出）
    drop(wal);

    let mut reader = WalReader::open(&wal_path).unwrap();
    let mut prev_lsn: u64 = 0;
    let mut count: u64 = 0;
    for entry in reader.by_ref() {
        let e = entry.unwrap();
        assert!(
            e.lsn.0 > prev_lsn,
            "WAL 物理序 LSN 倒置：prev={prev_lsn}, current={}（D4 send_gate 失效）",
            e.lsn.0
        );
        prev_lsn = e.lsn.0;
        count += 1;
    }
    assert_eq!(count, total as u64, "并发写入条数不全（drain 丢失）");
}
