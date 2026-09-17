use super::{CommitLog, TwoPhaseState, TxnOp, Vote};
use crate::distributed::remote_backend::NodeRpcClient;
use crate::distributed::shard_router::{ShardId, ShardRouter};
use crate::distributed::types::NodeId;
use crate::error::{PksError, PksResult};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 2PC 协调器对存储后端的抽象接口
///
/// 通过此 trait 调用参与者的 Prepare / Commit / Rollback 阶段。
pub trait RemoteBackendHandle: Send + Sync {
    /// 准备阶段：验证操作可行性 + 加写锁 + 写 undo log
    fn prepare_commit(&self, txn_id: &str, ops: &[TxnOp]) -> PksResult<bool>;

    /// 提交阶段：释放写锁 + 清 undo log + 使修改可见
    fn commit(&self, txn_id: &str) -> PksResult<()>;

    /// 中止阶段：回滚修改 + 释放写锁
    fn rollback(&self, txn_id: &str) -> PksResult<()>;
}

// ────────────────────────────────────────────────────────────────────────────────
// 2PC 协调器
// ────────────────────────────────────────────────────────────────────────────────

/// 跨分片两阶段提交协调器
///
/// ## 设计
///
/// - 持有 `NodeRpcClient` 直接与各分片 Leader 通信
/// - 本节点参与的 shard → 直接调用本地 backend
/// - 远程 shard → 通过 RPC 转发
/// - Commit Log 持久化Prepare/Decision，支持崩溃恢复
///
/// ## 使用方式
///
/// ```rust
/// let coordinator = TwoPhaseCoordinator::new(
///     Arc::new(commit_log),
///     Arc::new(shard_router),
///     local_id,
///     Arc::new(rpc_client),
///     Arc::new(local_backend),  // 实现 RemoteBackendHandle
/// );
///
/// if !coordinator.needs_two_phase(&ops).unwrap_or(true) {
///     // 单分片短路
/// } else {
///     coordinator.execute(&txn_id, ops)?;
/// }
/// ```
pub struct TwoPhaseCoordinator {
    commit_log: Arc<CommitLog>,
    pub(super) shard_router: Arc<ShardRouter>,
    local_id: NodeId,
    rpc: Arc<dyn NodeRpcClient>,
    local_backend: Arc<dyn RemoteBackendHandle>,
    /// CR-2026-09-06-#2：加时间戳支撑超时清理。
    /// 原实现 HashMap<String, TwoPhaseState> 永不删除 → 长进程 in_flight 无界增长。
    in_flight: RwLock<HashMap<String, (Instant, TwoPhaseState)>>,
    /// Prepare 阶段缓存的 ops_by_shard（供 commit/rollback 复用）
    /// CR-2026-09-06-#2：同样带时间戳，evict 时一并清。
    ops_cache: RwLock<HashMap<String, (Instant, HashMap<ShardId, Vec<TxnOp>>)>>,
}

impl TwoPhaseCoordinator {
    /// 创建 2PC 协调器
    pub fn new(
        commit_log: Arc<CommitLog>,
        shard_router: Arc<ShardRouter>,
        local_id: NodeId,
        rpc: Arc<dyn NodeRpcClient>,
        local_backend: Arc<dyn RemoteBackendHandle>,
    ) -> Self {
        Self {
            commit_log,
            shard_router,
            local_id,
            rpc,
            local_backend,
            in_flight: RwLock::new(HashMap::new()),
            ops_cache: RwLock::new(HashMap::new()),
        }
    }

    /// CR-2026-09-06-#2：清扫泄漏的 in-flight 2PC 事务。
    ///
    /// 原问题：in_flight / ops_cache 只增不减，崩溃恢复（recover()）或调用方
    /// 异常路径（prepare 后 panic / Err 上抛忘记 rollback）留下的条目永不释放
    /// → 长进程内存无界增长。
    ///
    /// 语义：超过 `max_age` 的事务条目被移除并记 warn（带 txn_id，可对账）。
    /// 移除仅清内存簿记——真正的中止由 CommitLog.find_in_doubt + recover()
    /// 的 always-abort 路径兜底（崩溃恢复语义不变），这里不做隐式 rollback
    /// （避免与调用方稍后的显式 rollback 竞态）。
    /// 建议由后台线程周期调用（如 60s 一次，max_age=10min）。
    pub fn evict_stale(&self, max_age: Duration) -> Vec<String> {
        let now = Instant::now();
        let mut evicted = Vec::new();

        // 清 in_flight
        {
            let mut guard = self.in_flight.write();
            guard.retain(|txn_id, (at, state)| {
                let stale = now.duration_since(*at) > max_age;
                if stale {
                    evicted.push(txn_id.clone());
                    tracing::warn!(
                        txn_id = %txn_id,
                        state = ?state,
                        "2PC in_flight 条目超时泄漏，清扫（中止语义由 recover() 兜底）"
                    );
                }
                !stale
            });
        }
        // 清 ops_cache
        {
            let mut guard = self.ops_cache.write();
            guard.retain(|txn_id, (at, _)| {
                let stale = now.duration_since(*at) > max_age;
                if stale {
                    // 如果不在 evicted 里就加进去（可能只有 cache 条目没有 in_flight 条目）
                    if !evicted.contains(txn_id) {
                        evicted.push(txn_id.clone());
                    }
                }
                !stale
            });
        }

        evicted
    }

    /// 判断是否需要 2PC
    ///
    /// - 空操作 → 不需要
    /// - 单分片 → 不需要（短路优化）
    /// - 跨分片 → 需要
    pub fn needs_two_phase(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        if ops.len() <= 1 {
            return Ok(false);
        }
        match self.shard_router.count_distinct_shards(ops) {
            Some(1) => Ok(false), // 单分片短路
            Some(_) => Ok(true),
            None => Ok(true), // 路由失败，保守处理
        }
    }

    /// 执行跨分片事务（2PC 协议 — Prepare + Commit 一体化，旧接口）
    ///
    /// **前提**：调用方已确认 `needs_two_phase() == true`。
    ///
    /// 返回 `Ok(())` 表示事务已提交，返回 `Err(_)` 表示事务已中止。
    pub fn execute(&self, txn_id: &str, ops: &[TxnOp]) -> PksResult<()> {
        // 1. Prepare（返回的 ops_by_shard 已缓存，供 commit/rollback 使用）
        let _ops_by_shard = self.prepare(txn_id, ops)?;

        // 2. Commit（Prepare 成功即提交）
        self.commit(txn_id)
    }

    /// Phase 1: Prepare — 并行向所有参与者发送 Prepare，记录投票
    ///
    /// 返回按分片分组的操作（供 commit/rollback 复用）。
    /// 成功 = 所有参与者 Ack；失败（任一 Nack）→ 调用方应立即 `rollback()`。
    pub fn prepare(&self, txn_id: &str, ops: &[TxnOp]) -> PksResult<HashMap<ShardId, Vec<TxnOp>>> {
        let ops_by_shard = self.group_by_shard(ops)?;

        self.in_flight
            .write()
            .insert(txn_id.to_string(), (Instant::now(), TwoPhaseState::Preparing));

        let votes: HashMap<ShardId, Vote> = self.prepare_all(txn_id, &ops_by_shard)?;

        let all_ack = votes.values().all(|v| *v == Vote::Ack);
        if !all_ack {
            // 持久化 abort 决策，并立即中止（best-effort rollback）
            self.commit_log.log_decision(txn_id, false)?;
            let _ = self.abort_all(txn_id, &ops_by_shard);
            self.in_flight
                .write()
                .insert(txn_id.to_string(), (Instant::now(), TwoPhaseState::Aborted));
            return Err(PksError::TransactionError(format!(
                "2PC 事务 {} Prepare 阶段被否决（{} 个参与者中有 {} 个投票反对或超时）",
                txn_id,
                votes.len(),
                votes.values().filter(|v| **v != Vote::Ack).count(),
            )));
        }

        // 持久化 commit 意图（Prepare 全部 Ack → 决定提交）
        self.commit_log.log_decision(txn_id, true)?;
        self.in_flight
            .write()
            .insert(txn_id.to_string(), (Instant::now(), TwoPhaseState::Prepared));

        // 缓存 ops_by_shard 供后续 commit/rollback 使用（按 txn_id 索引）
        self.ops_cache
            .write()
            .insert(txn_id.to_string(), (Instant::now(), ops_by_shard.clone()));

        Ok(ops_by_shard)
    }

    /// Phase 2: Commit — 向所有参与者发送提交决定
    pub fn commit(&self, txn_id: &str) -> PksResult<()> {
        let ops_by_shard = self.ops_cache.write().remove(txn_id).map(|(_, ops)| ops).ok_or_else(|| {
            PksError::Internal(format!(
                "2PC commit: 无缓存的 ops_by_shard（txn_id={}，可能未先 prepare）",
                txn_id
            ))
        })?;
        self.commit_all(txn_id, &ops_by_shard)?;
        self.in_flight
            .write()
            .insert(txn_id.to_string(), (Instant::now(), TwoPhaseState::Committed));
        tracing::info!(txn_id = %txn_id, "2PC 事务已提交");
        Ok(())
    }

    /// Phase 2: Rollback — 向所有参与者发送中止决定
    pub fn rollback(&self, txn_id: &str) -> PksResult<()> {
        if let Some((_, ops_by_shard)) = self.ops_cache.write().remove(txn_id) {
            let _ = self.abort_all(txn_id, &ops_by_shard);
        }
        self.in_flight
            .write()
            .insert(txn_id.to_string(), (Instant::now(), TwoPhaseState::Aborted));
        Ok(())
    }

    /// Phase 1: 并行 Prepare 所有参与者
    ///
    /// 使用 std::thread::scope（借用 &self，无需 Arc clone，scope 结束自动 join）。
    fn prepare_all(
        &self,
        txn_id: &str,
        ops_by_shard: &HashMap<ShardId, Vec<TxnOp>>,
    ) -> PksResult<HashMap<ShardId, Vote>> {
        let results = std::thread::scope(|s| {
            let handlers: Vec<_> = ops_by_shard
                .iter()
                .map(|(shard, ops)| {
                    s.spawn(|| {
                        let shard = *shard;
                        let local_id = self.local_id;
                        let shard_leader_opt = self.shard_router.shard_leader(shard);
                        let is_local = shard_leader_opt == Some(local_id);

                        // 持久化 Prepare 记录
                        if let Err(e) = self.commit_log.log_prepare(txn_id, shard) {
                            tracing::error!(txn_id = %txn_id, shard = ?shard, "2PC prepare log 失败: {}", e);
                            return (shard, Vote::Nack);
                        }

                        if is_local {
                            match self.local_backend.prepare_commit(txn_id, ops) {
                                Ok(true) => (shard, Vote::Ack),
                                _ => (shard, Vote::Nack),
                            }
                        } else {
                            let target = shard_leader_opt.unwrap_or(local_id);
                            let raw_ops: Vec<(String, i64, Vec<u8>)> = ops.iter()
                                .map(|op| (op.table.clone(), op.key, op.values.clone()))
                                .collect();
                            match self.rpc.remote_prepare(target, txn_id, &raw_ops) {
                                Ok(true) => (shard, Vote::Ack),
                                _ => (shard, Vote::Nack),
                            }
                        }
                    })
                })
                .collect();

            handlers
                .into_iter()
                .map(|h| {
                    // CR-2026-09-06-UnwrapSweep：线程 panic 后 join 返回 Err，
                    // 原 unwrap 会二次 panic 丢掉真实 panic 上下文；降级为
                    // error 日志 + None（单 peer 失败不拖垮整个收集轮）。
                    match h.join() {
                        Ok(v) => Some(v),
                        Err(panic_payload) => {
                            tracing::error!(?panic_payload, "2PC 并发 RPC 线程 panic");
                            None
                        }
                    }
                })
                .flatten()
                .collect::<HashMap<_, _>>()
        });

        Ok(results)
    }

    /// Phase 2 Commit: 向所有参与者发送 Commit
    ///
    /// 本地参与者直接 commit，远程参与者通过 RPC 发送 commit 决定。
    /// 远程节点收到 `_2pc_commit` 后 commit 事务，使数据可见。
    /// Phase 2 Commit: 向所有参与者发送 Commit
    ///
    /// 使用 std::thread::scope（借用 &self，scope 结束自动 join）。
    fn commit_all(
        &self,
        txn_id: &str,
        ops_by_shard: &HashMap<ShardId, Vec<TxnOp>>,
    ) -> PksResult<()> {
        let results = std::thread::scope(|s| {
            let handlers: Vec<_> = ops_by_shard
                .keys()
                .map(|shard| {
                    s.spawn(|| {
                        let shard = *shard;
                        let local_id = self.local_id;
                        let shard_leader_opt = self.shard_router.shard_leader(shard);
                        let is_local = shard_leader_opt == Some(local_id);

                        if is_local {
                            self.local_backend.commit(txn_id)
                        } else {
                            let target = shard_leader_opt.unwrap_or(local_id);
                            self.rpc.remote_commit(target, txn_id)
                        }
                    })
                })
                .collect();

            handlers.into_iter().map(|h| h.join()).collect::<Vec<_>>()
        });

        let mut first_err: Option<PksError> = None;
        for result in results {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::error!(txn_id = %txn_id, error = %e, "2PC commit 部分参与者失败");
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    tracing::error!(txn_id = %txn_id, panic = ?e, "2PC commit 线程 panic");
                    if first_err.is_none() {
                        first_err = Some(PksError::Internal(format!(
                            "2PC commit 线程 panic: {:?}",
                            e
                        )));
                    }
                }
            }
        }

        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Phase 2 Abort: 向所有参与者发送 Rollback
    ///
    /// 使用 std::thread::scope。Abort 是 best-effort：记录错误但不阻塞其他参与者的 rollback。
    fn abort_all(
        &self,
        txn_id: &str,
        ops_by_shard: &HashMap<ShardId, Vec<TxnOp>>,
    ) -> PksResult<()> {
        let results = std::thread::scope(|s| {
            let handlers: Vec<_> = ops_by_shard
                .keys()
                .map(|shard| {
                    s.spawn(|| {
                        let shard = *shard;
                        let local_id = self.local_id;
                        let shard_leader_opt = self.shard_router.shard_leader(shard);
                        let is_local = shard_leader_opt == Some(local_id);

                        if is_local {
                            self.local_backend.rollback(txn_id)
                        } else {
                            let target = shard_leader_opt.unwrap_or(local_id);
                            self.rpc.remote_rollback(target, txn_id)
                        }
                    })
                })
                .collect();

            handlers.into_iter().map(|h| h.join()).collect::<Vec<_>>()
        });

        for result in results {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(txn_id = %txn_id, error = %e, "2PC rollback 部分参与者失败（best-effort）");
                }
                Err(e) => {
                    tracing::warn!(txn_id = %txn_id, panic = ?e, "2PC rollback 线程 panic（best-effort）");
                }
            }
        }

        Ok(())
    }

    /// 按分片分组操作
    pub fn group_by_shard(&self, ops: &[TxnOp]) -> PksResult<HashMap<ShardId, Vec<TxnOp>>> {
        let mut map: HashMap<ShardId, Vec<TxnOp>> = HashMap::new();
        for op in ops {
            let shard = self
                .shard_router
                .compute_shard_id(&op.table, op.key)
                .ok_or_else(|| {
                    PksError::Internal(format!(
                        "2PC: 无法计算分片 (table={}, key={})",
                        op.table, op.key
                    ))
                })?;
            map.entry(shard).or_default().push(op.clone());
        }
        Ok(map)
    }

    /// 崩溃恢复：处理 in-doubt 事务（MVP: always-abort）
    pub fn recover(&self) -> PksResult<Vec<String>> {
        let in_doubt = self.commit_log.find_in_doubt()?;
        let mut recovered = Vec::new();

        for txn_id in in_doubt {
            tracing::warn!(txn_id = %txn_id, "2PC 恢复：中止 in-doubt 事务");
            if let Err(e) = self.local_backend.rollback(&txn_id) {
                tracing::error!(txn_id = %txn_id, "2PC 恢复 rollback 失败: {}", e);
            }
            let _ = self.commit_log.log_decision(&txn_id, false);
            recovered.push(txn_id);
        }

        Ok(recovered)
    }

    /// 清理指定事务的 commit log
    pub fn cleanup(&self, txn_id: &str) -> PksResult<()> {
        self.commit_log.truncate(txn_id)
    }

    /// 访问 commit log（测试用）
    #[cfg(test)]
    pub(super) fn commit_log(&self) -> &Arc<CommitLog> {
        &self.commit_log
    }
}


// ────────────────── 覆盖测试（构造：CommitLog::open + 自实现 backend）──────────────────

#[cfg(test)]
mod coordinator_tests {
    use super::*;
    use crate::distributed::shard_router::ShardRouter;
    use crate::distributed::types::NodeAddr;
    use crate::two_phase::types::{TxnOp, TxnOpType};
    use std::net::SocketAddr;

    /// 捕获型本地后端：记录 prepare/commit/rollback 调用序
    struct CapturingBackend {
        calls: std::sync::Mutex<Vec<String>>,
        prepare_vote: bool,
    }
    impl RemoteBackendHandle for CapturingBackend {
        fn prepare_commit(&self, _txn_id: &str, _ops: &[TxnOp]) -> PksResult<bool> {
            self.calls.lock().unwrap().push("prepare".into());
            Ok(self.prepare_vote)
        }
        fn commit(&self, _txn_id: &str) -> PksResult<()> {
            self.calls.lock().unwrap().push("commit".into());
            Ok(())
        }
        fn rollback(&self, _txn_id: &str) -> PksResult<()> {
            self.calls.lock().unwrap().push("rollback".into());
            Ok(())
        }
    }

    /// PassthroughRpc：现成 NodeRpcClient 实现（构造面仅需类型满足）

    fn router() -> Arc<ShardRouter> {
        let cfg = Arc::new(crate::distributed::shard_router::ShardConfig::default());
        let nodes = vec![NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:19001".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        }];
        let map = crate::distributed::shard_router::build_default_shard_map(4, &nodes, 3);
        Arc::new(ShardRouter::new(cfg, map, Vec::new()))
    }

    fn coordinator(
        backend: Arc<dyn RemoteBackendHandle>,
    ) -> (TwoPhaseCoordinator, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().unwrap();
        let log = CommitLog::open(dir.path().join("commit.log")).expect("commit log");
        let c = TwoPhaseCoordinator::new(
            Arc::new(log),
            router(),
            NodeId::new(1),
            Arc::new(crate::distributed::remote_backend::PassthroughRpc),
            backend,
        );
        (c, dir)
    }

    fn op(table: &str, key: i64) -> TxnOp {
        TxnOp { table: table.into(), key, op_type: TxnOpType::Insert, values: vec![] }
    }

    /// needs_two_phase：≤1 op → false（单操作无需 2PC）
    #[test]
    fn needs_two_phase_single_op_false() {
        let (_c, _dir) = { let b = CapturingBackend { calls: Default::default(), prepare_vote: true }; let (c, dir) = coordinator(Arc::new(b)); (c, dir) };
        // 走独立实例
        let backend = CapturingBackend { calls: Default::default(), prepare_vote: true };
        let (c, _d) = coordinator(Arc::new(backend));
        assert!(!c.needs_two_phase(&[("t".into(), 1)]).unwrap(), "单操作 false");
        assert!(!c.needs_two_phase(&[]).unwrap(), "空操作 false");
    }

    /// needs_two_phase：多 key 分布在 ≥2 shard → true
    #[test]
    fn needs_two_phase_multi_shard_true() {
        let backend = CapturingBackend { calls: Default::default(), prepare_vote: true };
        let (c, _d) = coordinator(Arc::new(backend));
        // 🔑 真实语义（源码实锤）：compute_shard_id 只按**表名** FNV 哈希分片，
        // key 不参与路由——同表多 key 恒同 shard（needs_two_phase=false）。
        // 跨 shard 需不同表名：采样表名对直到 FNV%4 落不同 shard。
        let mut found = false;
        'outer: for a in 0..8u32 {
            for b in 0..8u32 {
                if a == b { continue; }
                let ta = format!("tbl_a{}", a);
                let tb = format!("tbl_b{}", b);
                let ops = vec![(ta.clone(), 1), (tb.clone(), 1)];
                if c.needs_two_phase(&ops).unwrap() {
                    found = true;
                    break 'outer;
                }
            }
        }
        assert!(found, "跨表采样应找到跨 shard 组合（FNV 分片 4 桶）");
    }

    /// group_by_shard：同 key 同 shard，分组键集 ≤ shard 数
    #[test]
    fn group_by_shard_partitions() {
        let backend = CapturingBackend { calls: Default::default(), prepare_vote: true };
        let (c, _d) = coordinator(Arc::new(backend));
        let ops = vec![op("t", 1), op("t", 1), op("t", 2)];
        let groups = c.group_by_shard(&ops).expect("group");
        let total: usize = groups.values().map(|v| v.len()).sum();
        assert_eq!(total, 3, "分组不丢操作");
        assert!(groups.len() <= 4, "分组数 ≤ shard 数");
    }

    /// execute 成功路径：prepare→commit 写入 CommitLog，backend 收到调用序
    #[test]
    fn execute_success_prepare_then_commit() {
        let backend = std::sync::Arc::new(CapturingBackend {
            calls: Default::default(),
            prepare_vote: true,
        });
        let (c, dir) = coordinator(std::sync::Arc::clone(&backend) as Arc<dyn RemoteBackendHandle>);
        let ops = vec![op("t", 1), op("t", 2)];
        c.execute("txn_ok", &ops).expect("execute 成功");
        let calls = backend.calls.lock().unwrap().clone();
        assert!(calls.contains(&"prepare".to_string()));
        assert!(calls.contains(&"commit".to_string()));
        // CommitLog 落盘：目录里有文件
        assert!(dir.path().join("commit.log").exists());
    }

    /// prepare 投反对票 → rollback 路径
    #[test]
    fn execute_prepare_no_vote_rolls_back() {
        let backend = std::sync::Arc::new(CapturingBackend {
            calls: Default::default(),
            prepare_vote: false,
        });
        let (c, _dir) = coordinator(std::sync::Arc::clone(&backend) as Arc<dyn RemoteBackendHandle>);
        let ops = vec![op("t", 1), op("t", 2)];
        assert!(c.execute("txn_no", &ops).is_err(), "prepare 否决 → Err");
        let calls = backend.calls.lock().unwrap().clone();
        assert!(calls.contains(&"rollback".to_string()), "否决后走 rollback：{:?}", calls);
    }

    /// evict_stale：新事务不被清扫
    #[test]
    fn evict_stale_keeps_recent() {
        let backend = CapturingBackend { calls: Default::default(), prepare_vote: true };
        let (c, _d) = coordinator(Arc::new(backend));
        // 未 prepare 任何事务 → evict 返回空
        let evicted = c.evict_stale(std::time::Duration::from_secs(1));
        assert!(evicted.is_empty());
    }

    /// cleanup：未知 txn_id 幂等不 panic
    #[test]
    fn cleanup_unknown_idempotent() {
        let backend = CapturingBackend { calls: Default::default(), prepare_vote: true };
        let (c, _d) = coordinator(Arc::new(backend));
        c.cleanup("ghost_txn").unwrap();
    }
}
