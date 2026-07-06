//! storage::wal::group_commit 覆盖率驱动集成测试
//!
//! 覆盖 GroupCommitWal 的 public API：new / write / write_async / current_lsn / Drop。
//! 每个测试用 tempfile 创建独立临时目录，确保测试隔离（铁律 17 §独立性）。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::time::Duration;

use pks_db::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType};

/// 构造最小 WalEntry（lsn/checksum 由 write 内部覆盖）。
fn make_entry(op: WalOpType, key: i64, data: Vec<u8>) -> WalEntry {
    WalEntry::new(0, 0, 0, op, "test_table".to_string(), key, data)
    WalEntry::new(
        0, 0, 0,
        op,
        "test_table".to_string(),
        key,
        data,
    )
}

/// new 创建 WAL 成功，父目录自动创建，current_lsn 初始为 1。
#[test]
fn group_commit_new_creates_wal_and_parent_dir() {
    // Arrange — 嵌套父目录不存在
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal_path = tmp.path().join("nested").join("deep").join("test.wal");

    // Act
    let wal = GroupCommitWal::new(WalConfig::new(&wal_path)).expect("创建 WAL 失败");

    // Assert — 父目录被创建
    assert!(wal_path.parent().unwrap().exists(), "父目录应被自动创建");
    // lsn 初始为 1（AtomicU64::new(1)）
    assert_eq!(wal.current_lsn(), 1, "初始 LSN 应为 1");
}

/// write 同步写入返回 LSN，current_lsn 递增。
#[test]
fn group_commit_write_returns_lsn_and_increments() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal = GroupCommitWal::new(WalConfig::new(tmp.path().join("w.wal"))).expect("创建 WAL 失败");

    // Act — 第一次写入
    let lsn1 = wal
        .write(make_entry(WalOpType::Insert, 1, vec![1]))
        .expect("写入失败");

    // Assert — 返回 LSN=1（fetch_add 旧值），current_lsn 递增到 2
    assert_eq!(lsn1, 1, "第一次 write 应返回 LSN 1");
    assert_eq!(wal.current_lsn(), 2, "current_lsn 应递增到 2");
}

/// write 多次 LSN 单调递增。
#[test]
fn group_commit_write_lsn_monotonic_increase() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("seq.wal"))).expect("创建 WAL 失败");

    // Act + Assert — 连续写入 LSN 严格递增
    for i in 0..5 {
        let lsn = wal
            .write(make_entry(WalOpType::Insert, i, vec![i as u8]))
            .expect("写入失败");
        assert_eq!(
            lsn,
            (i + 1) as u64,
            "第 {} 次写入应返回 LSN {}",
            i + 1,
            i + 1
        );
    }
    assert_eq!(wal.current_lsn(), 6, "5 次写入后 current_lsn 应为 6");
}

/// write_async 异步写入返回 LSN，不阻塞等待 fsync。
#[test]
fn group_commit_write_async_returns_lsn_immediately() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("async.wal"))).expect("创建 WAL 失败");

    // Act
    let lsn = wal
        .write_async(make_entry(WalOpType::Update, 10, vec![9, 8, 7]))
        .expect("异步写入失败");

    // Assert — 返回 LSN=1
    assert_eq!(lsn, 1, "第一次 write_async 应返回 LSN 1");
    assert_eq!(wal.current_lsn(), 2);
}

/// write_async 多次 LSN 递增。
#[test]
fn group_commit_write_async_lsn_increments() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("async2.wal"))).expect("创建 WAL 失败");

    // Act + Assert
    let lsn1 = wal
        .write_async(make_entry(WalOpType::Insert, 1, vec![]))
        .expect("失败");
    let lsn2 = wal
        .write_async(make_entry(WalOpType::Insert, 2, vec![]))
        .expect("失败");
    let lsn3 = wal
        .write_async(make_entry(WalOpType::Insert, 3, vec![]))
        .expect("失败");

    assert_eq!(lsn1, 1);
    assert_eq!(lsn2, 2);
    assert_eq!(lsn3, 3);
    assert_eq!(wal.current_lsn(), 4);
}

/// write 与 write_async 混合使用，LSN 连续不冲突。
#[test]
fn group_commit_mixed_write_and_write_async_lsn_consistent() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("mixed.wal"))).expect("创建 WAL 失败");

    // Act — 交替同步/异步
    let sync1 = wal
        .write(make_entry(WalOpType::Insert, 1, vec![1]))
        .expect("失败");
    let async1 = wal
        .write_async(make_entry(WalOpType::Insert, 2, vec![2]))
        .expect("失败");
    let sync2 = wal
        .write(make_entry(WalOpType::Insert, 3, vec![3]))
        .expect("失败");

    // Assert — LSN 严格连续
    assert_eq!(sync1, 1);
    assert_eq!(async1, 2);
    assert_eq!(sync2, 3);
    assert_eq!(wal.current_lsn(), 4);
}

/// 不同 WalOpType 变体均可写入。
#[test]
fn group_commit_write_all_op_types() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("ops.wal"))).expect("创建 WAL 失败");

    // Act + Assert — 5 种操作类型
    let ops = [
        WalOpType::Insert,
        WalOpType::Update,
        WalOpType::Delete,
        WalOpType::Commit,
        WalOpType::Checkpoint,
    ];
    for (i, op) in ops.iter().enumerate() {
        let lsn = wal
            .write(make_entry(*op, i as i64, vec![]))
            .expect("写入失败");
        assert_eq!(lsn, (i + 1) as u64, "操作 {:?} 应返回 LSN {}", op, i + 1);
    }
    assert_eq!(wal.current_lsn(), 6);
}

/// high_throughput 配置下 WAL 正常工作。
#[test]
fn group_commit_high_throughput_config_works() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal = GroupCommitWal::new(WalConfig::high_throughput(tmp.path().join("ht.wal")))
        .expect("创建 WAL 失败");

    // Act
    let lsn = wal
        .write(make_entry(WalOpType::Insert, 1, vec![1]))
        .expect("写入失败");

    // Assert
    assert_eq!(lsn, 1);
    assert_eq!(wal.current_lsn(), 2);
}

/// embedded_emmc 配置下 WAL 正常工作。
#[test]
fn group_commit_embedded_emmc_config_works() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal = GroupCommitWal::new(WalConfig::embedded_emmc(tmp.path().join("emmc.wal")))
        .expect("创建 WAL 失败");

    // Act
    let lsn = wal
        .write(make_entry(WalOpType::Insert, 1, vec![1]))
        .expect("写入失败");

    // Assert
    assert_eq!(lsn, 1);
    assert_eq!(wal.current_lsn(), 2);
}

/// Drop 后 WAL 文件存在（数据已持久化），且不 panic。
#[test]
fn group_commit_drop_persists_file_without_panic() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal_path = tmp.path().join("persist.wal");
    let wal = GroupCommitWal::new(WalConfig::new(&wal_path)).expect("创建 WAL 失败");
    wal.write(make_entry(WalOpType::Insert, 1, vec![1, 2, 3]))
        .expect("写入失败");

    // Act — Drop WAL（触发后台线程关闭 + join）
    drop(wal);

    // Assert — WAL 文件存在（后台线程已写入）
    // 注：文件可能在后台线程异步创建，Drop 的 join 确保线程退出
    // 给一点时间让 OS 刷新文件系统元数据
    std::thread::sleep(Duration::from_millis(50));
    assert!(wal_path.exists(), "Drop 后 WAL 文件应存在: {:?}", wal_path);
}

/// 大数据量写入（触发攒批 fsync）。
#[test]
fn group_commit_write_large_batch_triggers_fsync() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("batch.wal"))).expect("创建 WAL 失败");
    let large_data = vec![0xAB; 1024]; // 1KB 每条

    // Act — 写入 100 条（超过 max_batch_size=64，触发多次 fsync）
    let mut last_lsn = 0;
    for i in 0..100 {
        last_lsn = wal
            .write(make_entry(WalOpType::Insert, i, large_data.clone()))
            .expect("写入失败");
    }

    // Assert — 所有写入成功，LSN 连续
    assert_eq!(last_lsn, 100, "最后一条 LSN 应为 100");
    assert_eq!(wal.current_lsn(), 101);
}

/// 空数据写入合法。
#[test]
fn group_commit_write_empty_data_succeeds() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal =
        GroupCommitWal::new(WalConfig::new(tmp.path().join("empty.wal"))).expect("创建 WAL 失败");

    // Act
    let lsn = wal
        .write(make_entry(WalOpType::Insert, 0, vec![]))
        .expect("写入失败");

    // Assert
    assert_eq!(lsn, 1);
    assert_eq!(wal.current_lsn(), 2);
}

/// 自定义配置参数（短等待 + 小批次）正常工作。
#[test]
fn group_commit_custom_config_short_wait() {
    // Arrange — 极短等待确保快速 fsync
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let mut config = WalConfig::new(tmp.path().join("custom.wal"));
    config.max_batch_wait = Duration::from_micros(100);
    config.max_batch_size = 8;

    // Act
    let wal = GroupCommitWal::new(config).expect("创建 WAL 失败");
    let lsn = wal
        .write(make_entry(WalOpType::Insert, 1, vec![1]))
        .expect("写入失败");

    // Assert
    assert_eq!(lsn, 1);
}
