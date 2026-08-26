//! 校验体系补课 ⑥（分布式对账）e2e：Leader 区间摘要 ↔ Follower 应答比对。
//!
//! 用 InMemoryTransport 的 RpcMessage::Reconcile 通道模拟 Follower：
//! - 一致 Follower：持有相同日志副本，回相同 digest → Match
//! - 分叉 Follower：data 被篡改（位翻转等价物）→ DigestMismatch → diverged
//! - 截断 Follower：日志短于请求区间 → Truncated → diverged
//! - 不可达 Follower：传输层错误 → Unreachable，**不**置 diverged（防误报）
//!
//! 运行：cargo test -p pks-distributed --test reconciliation_tests -- --test-threads=1

use std::sync::Arc;
use std::thread;

use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use pks_distributed::distributed::transport::{
    ReplicationTransport, ReconcileRequest, TransportError,
};
use pks_distributed::raft_log::RaftLogStore;
use pks_distributed::reconciliation::{
    digest_entries, ReconcileOutcome, ReconciliationChecker,
};
use pks_distributed::transport::{InMemoryTransport, RpcMessage};
use pks_distributed::types::{NodeId, RaftLogEntry};

fn entry(index: u64) -> RaftLogEntry {
    RaftLogEntry::new(
        1,
        index,
        WalEntry::new(
            WalLsn(index),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "recon_t".into(),
            index as i64,
            vec![index as u8; 4],
        ),
    )
}

/// 单 Follower 模拟器：按持有的日志副本应答 Reconcile 请求。
struct FakeFollower {
    log: Vec<RaftLogEntry>,
    /// Some((idx, byte)) = 篡改第 idx 条的 data 字节（分叉注入）
    tamper: Option<(usize, u8)>,
    /// 截断到前 n 条（截断注入）
    truncate_to: Option<usize>,
}


#[test]
fn reconcile_match_diverge_truncate_and_unreachable() {
    let dir_leader = tempfile::tempdir().unwrap();
    let mut leader_log = RaftLogStore::open(dir_leader.path()).unwrap();
    let entries: Vec<_> = (1..=8).map(entry).collect();
    leader_log.append_entries(&entries, true).unwrap();
    let leader_log = Arc::new(leader_log);

    let follower_a = FakeFollower { log: entries.clone(), tamper: None, truncate_to: None };
    let follower_b = FakeFollower {
        log: entries.clone(),
        tamper: Some((2, 0xEE)),
        truncate_to: None,
    };

    // 先把 transport 内部指向 Follower 的接收端跑起来需要真实 RPC——
    // 简化：为可控性改用直接调 transport.reconcile，在 serve 线程里泵通道。
    // unreachable follower（无 peer 注册）→ Unreachable 分支
    let transport = Arc::new(InMemoryTransport::new(NodeId::new(1)));
    let checker_probe_unreachable = ReconciliationChecker::new(
        Arc::clone(&leader_log) as Arc<RaftLogStore>,
        Arc::clone(&transport) as Arc<dyn ReplicationTransport>,
        vec![NodeId::new(99)],
    );
    let report = checker_probe_unreachable.probe_span(1, 8, 1).unwrap();
    assert!(!report.diverged, "不可达不是分叉（防误报）");
    assert!(matches!(report.outcomes[0].1, ReconcileOutcome::Unreachable(_)));

    // 好副本 / 篡改副本：手工构造应答比对 checker 判定逻辑
    let (digest_ok, count_ok) = digest_entries(&entries);
    let mut tampered = entries.clone();
    tampered[2].wal_entry.data[0] = 0xEE;
    // 篡改后 checksum 过期：digest 链喂的是 checksum 而非 data 本体，
    // 所以分叉副本必须体现为"checksum 分叉"——真实位翻转场景 checksum
    // 不变而 data 变（读取侧 verify_checksum 那道防线负责），
    // 这里模拟的是"checksum 已随数据重算的静默分叉"（对账的目标场景）。
    tampered[2].wal_entry.checksum = tampered[2].wal_entry.compute_checksum();
    let (digest_bad, _) = digest_entries(&tampered);
    let mut truncated = entries[..5].to_vec();
    let _ = &mut truncated;
    let (digest_trunc, count_trunc) = digest_entries(&entries[..5]);

    let resp_ok = pks_distributed::distributed::transport::ReconcileResponse {
        shard_id: 0, term: 1, end_index: 8, digest: digest_ok, entry_count: count_ok,
    };
    let resp_bad = pks_distributed::distributed::transport::ReconcileResponse {
        shard_id: 0, term: 1, end_index: 8, digest: digest_bad, entry_count: count_ok,
    };
    let resp_trunc = pks_distributed::distributed::transport::ReconcileResponse {
        shard_id: 0, term: 1, end_index: 5, digest: digest_trunc, entry_count: count_trunc,
    };

    // 用静态应答传输逐个验证判定矩阵
    let static_ok = StaticReconcileTransport(Some(resp_ok.clone()));
    let c1 = ReconciliationChecker::new(
        Arc::clone(&leader_log) as Arc<RaftLogStore>,
        Arc::new(static_ok) as Arc<dyn ReplicationTransport>,
        vec![NodeId::new(2)],
    );
    let r1 = c1.probe_span(1, 8, 1).unwrap();
    assert!(!r1.diverged);
    assert!(matches!(r1.outcomes[0].1, ReconcileOutcome::Match { .. }));

    let static_bad = StaticReconcileTransport(Some(resp_bad));
    let c2 = ReconciliationChecker::new(
        Arc::clone(&leader_log) as Arc<RaftLogStore>,
        Arc::new(static_bad) as Arc<dyn ReplicationTransport>,
        vec![NodeId::new(2)],
    );
    let r2 = c2.probe_span(1, 8, 1).unwrap();
    assert!(r2.diverged, "篡改副本必须判分叉");
    assert!(matches!(r2.outcomes[0].1, ReconcileOutcome::DigestMismatch));

    let static_trunc = StaticReconcileTransport(Some(resp_trunc));
    let c3 = ReconciliationChecker::new(
        Arc::clone(&leader_log) as Arc<RaftLogStore>,
        Arc::new(static_trunc) as Arc<dyn ReplicationTransport>,
        vec![NodeId::new(2)],
    );
    let r3 = c3.probe_span(1, 8, 1).unwrap();
    assert!(r3.diverged, "截断副本必须判分叉");
    assert!(matches!(r3.outcomes[0].1, ReconcileOutcome::Truncated { got_end: 5 }));

    // 空 RPC 面走 InMemoryTransport::reconcile 真通道（RcpMessage::Reconcile 编解码路径）
    // ——上面的 unreachable 分支已覆盖错误路径；成功路径用泵线程验证。
    let (t_mem, _stub, rx) = InMemoryTransport::new_pair(NodeId::new(1), NodeId::new(10));
    let checker_mem = ReconciliationChecker::new(
        Arc::clone(&leader_log) as Arc<RaftLogStore>,
        Arc::clone(&t_mem) as Arc<dyn ReplicationTransport>,
        vec![NodeId::new(10)],
    );
    let serve_thread = thread::spawn(move || {
        if let Ok(RpcMessage::Reconcile { request, reply_tx }) =
            rx.recv_timeout(std::time::Duration::from_secs(3))
        {
            let visible: Vec<_> = follower_a
                .log
                .iter()
                .filter(|e| e.index >= request.start_index && e.index <= request.end_index)
                .cloned()
                .collect();
            let (d, c) = digest_entries(&visible);
            let _ = reply_tx.send(Ok(
                pks_distributed::distributed::transport::ReconcileResponse {
                    shard_id: request.shard_id,
                    term: request.term,
                    end_index: visible.last().map(|e| e.index).unwrap_or(0),
                    digest: d,
                    entry_count: c,
                },
            ));
        }
    });
    let r4 = checker_mem.probe_span(1, 4, 1).unwrap();
    serve_thread.join().unwrap();
    assert!(!r4.diverged, "InMemory 通道一致副本必须 Match");
    assert!(matches!(r4.outcomes[0].1, ReconcileOutcome::Match { .. }));

    // probe_latest：从 next_index 回取 span（默认最近 N 条）
    let c5 = ReconciliationChecker::new(
        leader_log,
        Arc::new(StaticReconcileTransport(None)) as Arc<dyn ReplicationTransport>,
        vec![],
    );
    let r5 = c5.probe_latest(4).unwrap();
    assert_eq!(r5.span.start_index, 5, "最近 4 条 = [5,8]");
    assert_eq!(r5.span.end_index, 8);
    assert!(r5.outcomes.is_empty(), "无 Follower = 空判定，不误报");
    let _ = (digest_trunc, count_trunc, resp_ok, follower_b);
}

/// 静态应答传输：只实现 reconcile（其余接口 panic——本测试不触达）。
struct StaticReconcileTransport(Option<pks_distributed::distributed::transport::ReconcileResponse>);

impl ReplicationTransport for StaticReconcileTransport {
    fn append_entries(
        &self,
        _t: NodeId,
        _r: pks_distributed::distributed::transport::AppendEntriesRequest,
    ) -> Result<pks_distributed::distributed::transport::AppendEntriesResponse, TransportError> {
        unimplemented!("本测试只用 reconcile")
    }
    fn request_vote(
        &self,
        _t: NodeId,
        _r: pks_distributed::distributed::transport::RequestVoteRequest,
    ) -> Result<pks_distributed::distributed::transport::RequestVoteResponse, TransportError> {
        unimplemented!("本测试只用 reconcile")
    }
    fn install_snapshot(
        &self,
        _t: NodeId,
        _r: pks_distributed::distributed::transport::InstallSnapshotRequest,
    ) -> Result<pks_distributed::distributed::transport::InstallSnapshotResponse, TransportError> {
        unimplemented!("本测试只用 reconcile")
    }
    fn reconcile(
        &self,
        _t: NodeId,
        _r: ReconcileRequest,
    ) -> Result<pks_distributed::distributed::transport::ReconcileResponse, TransportError> {
        self.0
            .clone()
            .ok_or_else(|| TransportError::Unreachable(NodeId::new(0)))
    }
}
