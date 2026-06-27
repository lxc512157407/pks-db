//! storage/snapshot.rs 覆盖率驱动测试
//!
//! 测试目标：Snapshot — 存储快照元信息（lsn: Option<u64>）
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::storage::snapshot::Snapshot;

/// Default：lsn = None
#[test]
fn snapshot_default_lsn_none() {
    let s = Snapshot::default();
    assert_eq!(s.lsn, None);
}

/// 构造带 lsn
#[test]
fn snapshot_with_lsn() {
    let s = Snapshot { lsn: Some(42) };
    assert_eq!(s.lsn, Some(42));
}

/// 构造无 lsn
#[test]
fn snapshot_without_lsn() {
    let s = Snapshot { lsn: None };
    assert_eq!(s.lsn, None);
}

/// PartialEq：等 lsn 相等
#[test]
fn snapshot_partial_eq() {
    let a = Snapshot { lsn: Some(1) };
    let b = Snapshot { lsn: Some(1) };
    let c = Snapshot { lsn: Some(2) };
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_eq!(Snapshot::default(), Snapshot::default());
}

/// Clone 保持字段
#[test]
fn snapshot_clone_preserves_lsn() {
    let s = Snapshot { lsn: Some(99) };
    let c = s.clone();
    assert_eq!(c.lsn, s.lsn);
}

/// Debug 输出
#[test]
fn snapshot_debug_output() {
    let s = Snapshot { lsn: Some(7) };
    let debug = format!("{:?}", s);
    assert!(debug.contains("7"), "Debug 应包含 lsn 值");
}
