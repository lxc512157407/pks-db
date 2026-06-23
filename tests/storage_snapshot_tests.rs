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
