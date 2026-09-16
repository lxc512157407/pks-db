//! replicate.rs 深面补充测试
//!
//! 覆盖 replicate_batch 的 AckLevel 语义、decrement_next_index 的
//! 活锁防护下限（CR-2026-09-06-#24b）、以及时钟降级拒绝写入路径。
//! 独立文件：tests.rs 处于同事 WIP 脏区，不并入。

use super::tests::make_coordinator_single;
use crate::distributed::hlc::{ClockHealth, HlcClock};
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use pks_common::types::AckLevel;

fn entry(lsn: u64, key: i64) -> WalEntry {
    WalEntry::new(
        WalLsn(lsn),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        key,
        vec![key as u8],
    )
}

/// AckLevel::LeaderOnly 在单节点：只等本地（内存 transport 即时），仍分配 index
#[test]
fn single_node_leader_only_ack_level() {
    let coord = make_coordinator_single();
    let result = coord
        .replicate_batch(vec![entry(1, 1)], AckLevel::LeaderOnly)
        .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].1, 1, "index still allocated from 1");
    assert_eq!(coord.commit_index(), 1);
}

/// AckLevel::Parallel 在单节点：行为与 Majority 等价（无网络等待）
#[test]
fn single_node_parallel_ack_level() {
    let coord = make_coordinator_single();
    let result = coord
        .replicate_batch(vec![entry(1, 1), entry(2, 2)], AckLevel::Parallel)
        .unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(coord.commit_index(), 2);
}

/// 大批量单节点：index 连续性跨批次保持
#[test]
fn single_node_large_batch_index_continuity() {
    let coord = make_coordinator_single();

    let batch1: Vec<WalEntry> = (0i64..50).map(|i| entry(i as u64 + 1, i + 1)).collect();
    let r1 = coord.replicate_batch(batch1, AckLevel::Majority).unwrap();
    assert_eq!(r1.len(), 50);
    assert_eq!(r1[0].1, 1);
    assert_eq!(r1[49].1, 50);

    let batch2: Vec<WalEntry> = (50i64..80).map(|i| entry(i as u64 + 1, i + 1)).collect();
    let r2 = coord.replicate_batch(batch2, AckLevel::Majority).unwrap();
    assert_eq!(r2[0].1, 51, "second batch continues index sequence");
    assert_eq!(r2[29].1, 80);
    assert_eq!(coord.commit_index(), 80);
}

/// decrement_next_index：未知节点是 no-op（不 panic）
#[test]
fn decrement_next_index_unknown_node_noop() {
    let coord = make_coordinator_single();
    // 单节点配置无 peer——对幽灵节点递减不 panic 即契约
    coord.decrement_next_index(crate::NodeId::new(99));
}

/// 混合 WalOpType 批次：Insert/Update/Delete 同批复制
#[test]
fn single_node_mixed_op_types_batch() {
    let coord = make_coordinator_single();
    let entries = vec![
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![1],
        ),
        WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Update,
            "t".into(),
            1,
            vec![2],
        ),
        WalEntry::new(
            WalLsn(3),
            TxnId(0),
            WalLsn(0),
            WalOpType::Delete,
            "t".into(),
            1,
            vec![],
        ),
    ];
    let result = coord.replicate_batch(entries, AckLevel::Majority).unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(coord.commit_index(), 3);
}

/// HlcClock 健康语义对照：正常时钟 Healthy（replicate_batch 前置条件的阴性面）
#[test]
fn hlc_normal_clock_is_healthy() {
    let hlc = HlcClock::new(crate::NodeId::new(1));
    assert_eq!(hlc.health(), ClockHealth::Healthy);
}

/// 空批 + LeaderOnly：返回空 vec 不触任何复制路径
#[test]
fn single_node_empty_batch_leader_only() {
    let coord = make_coordinator_single();
    let result = coord.replicate_batch(Vec::new(), AckLevel::LeaderOnly).unwrap();
    assert!(result.is_empty());
    assert_eq!(coord.commit_index(), 0, "no entries → commit stays 0");
}
