use super::*;
use super::*;
use crate::storage::wal::WalLsn;
use crate::storage::wal::{GroupCommitWal, TxnId, WalConfig, WalOpType};

fn test_wal_config() -> WalConfig {
    WalConfig {
        path: std::path::PathBuf::from("test_shared_wal.log"),
        max_batch_size: 100,
        max_batch_wait: std::time::Duration::from_millis(1),
        max_file_size: 64 * 1024 * 1024,
        flush_bytes_threshold: 0,
    }
}

/// 指定 WAL 文件路径的测试配置（LocalSharedWal 的 wal_path 必须与
/// GroupCommitWal 的 config.path 一致，否则 read_from 读不到 append 写入的数据）。
fn test_wal_config_at(path: &str) -> WalConfig {
    WalConfig {
        path: std::path::PathBuf::from(path),
        max_batch_size: 100,
        max_batch_wait: std::time::Duration::from_millis(1),
        max_file_size: 64 * 1024 * 1024,
        flush_bytes_threshold: 0,
    }
}

#[test]
fn local_shared_wal_append_and_read() {
    // 使用临时目录隔离，避免硬编码文件路径在多次运行/并行测试间积累数据。
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("test_shared_wal.log");
    let path_str = path.to_str().expect("utf8 path");
    let wal = Arc::new(GroupCommitWal::new(test_wal_config_at(path_str)).unwrap());
    let shared = LocalSharedWal::single_node(wal.clone(), path.clone());

    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "users".into(),
        1,
        vec![1, 2, 3],
    );
    let lsns = shared.append(&[entry], AckLevel::LeaderOnly).unwrap();
    assert_eq!(lsns.len(), 1);
    assert_eq!(lsns[0], 1); // LSN 从 1 开始（0 保留）

    let entries = shared.read_from(0).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].table, "users");
}

#[test]
fn local_shared_wal_last_lsn() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("test_shared_wal2.log");
    let path_str = path.to_str().expect("utf8 path");
    let wal = Arc::new(GroupCommitWal::new(test_wal_config_at(path_str)).unwrap());
    let shared = LocalSharedWal::single_node(wal, path.clone());

    assert_eq!(shared.last_lsn(), 0); // 无条目时 last = 0

    let e1 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        1,
        vec![],
    );
    let e2 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        2,
        vec![],
    );
    shared.append(&[e1, e2], AckLevel::LeaderOnly).unwrap();

    assert_eq!(shared.last_lsn(), 2); // 最后一条的 LSN（LSN 从 1 起：e1=1, e2=2）
}

#[test]
fn local_shared_wal_truncate() {
    // LocalSharedWal::truncate 当前是 no-op（依赖 GroupCommitWal 的 checkpoint 机制
    // 做物理截断）。此测试验证 truncate 调用本身不报错（接口契约），
    // 物理截断正确性由 GroupCommitWal 自身的 checkpoint 测试覆盖。
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("test_shared_wal3.log");
    let path_str = path.to_str().expect("utf8 path");
    let wal = Arc::new(GroupCommitWal::new(test_wal_config_at(path_str)).unwrap());
    let shared = LocalSharedWal::single_node(wal, path.clone());

    let e1 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        1,
        vec![],
    );
    let e2 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        2,
        vec![],
    );
    let e3 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        3,
        vec![],
    );
    shared.append(&[e1, e2, e3], AckLevel::LeaderOnly).unwrap();

    // truncate 不报错（物理截断由 checkpoint 机制处理）
    shared.truncate(2).unwrap();
}

#[test]
fn palf_wal_leader_only_append() {
    let palf = PalfWal::new(1, true);
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        42,
        vec![7],
    );
    let lsns = palf.append(&[entry], AckLevel::LeaderOnly).unwrap();
    assert_eq!(lsns.len(), 1);

    let entries = palf.read_from(0).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].key, 42);
}

#[test]
fn palf_wal_follower_append_rejected() {
    let palf = PalfWal::new(2, false); // Follower
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        1,
        vec![],
    );
    assert!(palf.append(&[entry], AckLevel::LeaderOnly).is_err());
}

#[test]
fn palf_wal_read_last() {
    let palf = PalfWal::new(1, true);
    for i in 0..10 {
        let e = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            i,
            vec![i as u8],
        );
        palf.append(&[e], AckLevel::LeaderOnly).unwrap();
    }

    let last3 = palf.read_last(3).unwrap();
    assert_eq!(last3.len(), 3);
    assert_eq!(last3[0].key, 7);
    assert_eq!(last3[2].key, 9);
}

#[test]
fn palf_wal_set_leader_transitions() {
    let palf = PalfWal::new(1, false);
    // Follower 不能 append
    assert!(
        palf.append(
            &[WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                1,
                vec![]
            )],
            AckLevel::LeaderOnly
        )
        .is_err()
    );

    // 切换为 Leader
    palf.set_leader(true);
    let lsns = palf.append(
        &[WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            2,
            vec![],
        )],
        AckLevel::LeaderOnly,
    );
    assert!(lsns.is_ok());
}

#[test]
fn palf_wal_leader_addr_via_trait() {
    let palf = PalfWal::new(1, true);
    assert_eq!(palf.leader_addr(), None);

    let addr: Option<std::net::SocketAddr> = Some("127.0.0.1:5000".parse().unwrap());
    palf.set_leader_addr(addr);
    assert_eq!(palf.leader_addr(), addr);
}

#[test]
fn palf_wal_truncate_via_trait() {
    let palf = PalfWal::new(1, true);
    for i in 0..5 {
        let e = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            i,
            vec![i as u8],
        );
        palf.append(&[e], AckLevel::LeaderOnly).unwrap();
    }

    palf.truncate(3).unwrap();
    let entries = palf.read_from(0).unwrap();
    assert!(entries.iter().all(|e| e.lsn.0 >= 3));
    assert_eq!(entries.len(), 3); // LSN 3,4
}
