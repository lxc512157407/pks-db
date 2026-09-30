//! 协调器生命周期（自 coordinator.rs 1:1 下沉）：new/evict/needs_two_phase/execute。

use super::{CommitLog, TwoPhaseState, TxnOp, Vote};
use crate::distributed::remote_backend::NodeRpcClient;
use crate::distributed::shard_router::{ShardId, ShardRouter};
use crate::distributed::types::NodeId;
use crate::error::{PksError, PksResult};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use super::TwoPhaseCoordinator;
use super::RemoteBackendHandle;

impl TwoPhaseCoordinator {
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
                        "2pc in_flight entry leaked past timeout; evicting (abort semantics covered by recover)"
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
            return Err(PksError::TransactionError(pks_common::i18n::msg(
                "2PC transaction {0} vetoed at Prepare phase ({1} of {2} participants voted no or timed out)",
                &[
                    txn_id,
                    &votes.values().filter(|v| **v != Vote::Ack).count().to_string(),
                    &votes.len().to_string(),
                ],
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
            PksError::Internal(pks_common::i18n::msg(
                "2PC commit: no cached ops_by_shard (txn_id={0}, prepare may not have been called)",
                &[txn_id],
            ))
        })?;
        self.commit_all(txn_id, &ops_by_shard)?;
        self.in_flight
            .write()
            .insert(txn_id.to_string(), (Instant::now(), TwoPhaseState::Committed));
        tracing::info!(txn_id = %txn_id, "2pc transaction committed");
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
}
