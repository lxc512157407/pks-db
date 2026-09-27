//! tests（自 transport.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

#[test]
fn passthrough_append_entries_success() {
    let transport = PassthroughTransport;
    let req = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![RaftLogEntry::new(
            1,
            1,
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                1,
                vec![1],
            ),
        )],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let resp = transport.append_entries(NodeId::new(1), req).unwrap();
    assert!(resp.success);
    assert_eq!(resp.match_index, 1);
}

#[test]
fn passthrough_request_vote_granted() {
    let transport = PassthroughTransport;
    let req = RequestVoteRequest {
        shard_id: 0,
        term: 1,
        candidate_id: NodeId::new(1),
        last_log_index: 0,
        last_log_term: 0,
        pre_vote: false,
    };
    let resp = transport.request_vote(NodeId::new(1), req).unwrap();
    assert!(resp.vote_granted);
}

#[test]
fn in_memory_unreachable() {
    let transport = InMemoryTransport::new(NodeId::new(1));
    let result = transport.append_entries(
        NodeId::new(2),
        AppendEntriesRequest {
            shard_id: 0,
            term: 1,
            leader_id: NodeId::new(1),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        },
    );
    assert!(matches!(result, Err(TransportError::Unreachable(_))));
}
