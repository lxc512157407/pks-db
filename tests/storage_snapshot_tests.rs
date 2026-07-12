//! Snapshot 占位结构测试（铁律 17：每个 public API 至少 1 个测试）
//!
//! snapshot.rs 当前为 Stub（成熟度: Stub），仅含一个 struct。

use pks_db::storage::snapshot::Snapshot;

/// 默认构造的 Snapshot lsn 应为 None
#[test]
fn snapshot_default_lsn_is_none() {
    let snap = Snapshot::default();
    assert_eq!(snap.lsn, None);
}

/// 手动设置 lsn 后应正确返回
#[test]
fn snapshot_with_lsn_preserves_value() {
    let snap = Snapshot { lsn: Some(42) };
    assert_eq!(snap.lsn, Some(42));
}

/// Clone 应保持 lsn 值一致
#[test]
fn snapshot_clone_preserves_lsn() {
    let snap = Snapshot { lsn: Some(99) };
    let cloned = snap.clone();
    assert_eq!(snap, cloned);
}

// ==================== 从 storage_snapshot_coverage_tests.rs 合并的测试 ====================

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
    assert_eq!(a, b);
}

/// Debug 输出
#[test]
fn snapshot_debug_output() {
    let s = Snapshot { lsn: Some(7) };
    let debug_str = format!("{:?}", s);
    assert!(debug_str.contains("Snapshot"));
}

