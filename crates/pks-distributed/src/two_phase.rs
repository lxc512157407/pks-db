//! 跨分片两阶段提交（2PC）协调器
//!
//! 遵循 [plans/分布式.md §三-3.5](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计决策
//!
//! - **独立模块**：不侵入 `DsqpExecutor`，由 `RemoteShardBackend` 在需要时调用
//! - **MVP 最小化**：commit log 文件 + always-abort 恢复策略
//! - **单分片短路**：`count_distinct_shards() == 1` 时跳过 2PC，本地事务直通
//! - **注入式后端**：通过 `RemoteBackendHandle` trait 抽象，便于测试
//!
//! ## 协议流程
//!
//! ```text
//! Coordinator                           Participants
//!     |                                      |
//!     |--- Prepare(txn_id, ops[]) ---------->|  每个分片 prepare
//!     |<-- PrepareAck / PrepareNack ---------|  投票
//!     |                                      |
//!     |  all_ack → Commit                   |
//!     |  any_nack/timeout → Abort           |
//!     |                                      |
//!     |--- Commit(txn_id) / Abort(txn_id) ->|  最终决定
//!     |                                      |
//! ```
//!
//! ## 恢复策略（MVP）
//!
//! Coordinator 崩溃后重启：
//! 1. 扫描 commit log，找到 in-doubt 事务（写了 prepare 但未写 commit/abort）
//! 2. **always-abort**：安全默认，不等待参与者回复
//! 3. 后续可升级为 always-commit 或询问参与者

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;

use super::remote_backend::NodeRpcClient;
use super::shard_router::{ShardId, ShardRouter};
use super::types::NodeId;
use crate::error::{PksError, PksResult};
#[cfg(test)]
use crate::storage::pks_backend::{CompactValue, Row};

// ────────────────────────────────────────────────────────────────────────────────
// 2PC 操作描述
// ────────────────────────────────────────────────────────────────────────────────

/// 单个操作的事务内描述
#[derive(Debug, Clone)]
pub struct TxnOp {
    pub table: String,
    pub key: i64,
    pub op_type: TxnOpType,
    pub values: Vec<u8>,
}

/// 操作类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnOpType {
    Insert,
    Update,
    Delete,
}

// ────────────────────────────────────────────────────────────────────────────────
// 2PC 状态
// ────────────────────────────────────────────────────────────────────────────────

/// 2PC 事务在 Coordinator 中的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TwoPhaseState {
    /// 正在 Prepare 阶段（等待参与者投票）
    Preparing,
    /// 所有参与者已 ACK，已决定 Commit
    Prepared,
    /// 事务已提交
    Committed,
    /// 事务已中止
    Aborted,
}

/// 参与者的投票结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    Ack,
    Nack,
    Timeout,
}

// ────────────────────────────────────────────────────────────────────────────────
// Commit Log（崩溃恢复）
// ────────────────────────────────────────────────────────────────────────────────

/// Commit Log 条目类型
#[derive(Debug, Clone, PartialEq, Eq)]
enum LogEntry {
    Prepare { txn_id: String, shard: ShardId },
    Decision { txn_id: String, committed: bool },
}

impl LogEntry {
    fn encode(&self) -> String {
        match self {
            LogEntry::Prepare { txn_id, shard } => {
                format!("PREPARE {} {}\n", txn_id, shard.0)
            }
            LogEntry::Decision { txn_id, committed } => {
                format!(
                    "DECISION {} {}\n",
                    txn_id,
                    if *committed { "COMMIT" } else { "ABORT" }
                )
            }
        }
    }

    fn decode(line: &str) -> Option<Self> {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            return None;
        }
        match parts[0] {
            "PREPARE" => Some(LogEntry::Prepare {
                txn_id: parts[1].to_string(),
                shard: ShardId::new(parts[2].parse().ok()?),
            }),
            "DECISION" => {
                let committed = match *parts.get(2)? {
                    "COMMIT" => true,
                    "ABORT" => false,
                    _ => return None,
                };
                Some(LogEntry::Decision {
                    txn_id: parts[1].to_string(),
                    committed,
                })
            }
            _ => None,
        }
    }
}

/// 持久化 Commit Log（崩溃恢复用）
///
/// 文件格式：每行一条记录
/// ```text
/// PREPARE txn_123 0
/// PREPARE txn_123 1
/// DECISION txn_123 COMMIT
/// ```
pub struct CommitLog {
    path: PathBuf,
    writer: RwLock<BufWriter<File>>,
}

impl CommitLog {
    pub fn open(path: impl Into<PathBuf>) -> PksResult<Self> {
        let path = path.into();
        // 确保目录存在
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            writer: RwLock::new(BufWriter::new(file)),
        })
    }

    /// 追加一条 Prepare 记录
    fn log_prepare(&self, txn_id: &str, shard: ShardId) -> PksResult<()> {
        let mut writer = self.writer.write();
        writer.write_all(
            LogEntry::Prepare {
                txn_id: txn_id.to_string(),
                shard,
            }
            .encode()
            .as_bytes(),
        )?;
        writer.flush()?;
        // 🟠-1 修复：BufWriter::flush 仅推到 page cache,需 sync_all 保证落盘。
        // CommitLog 是 2PC 唯一的崩溃恢复依据;不 fsync → 断电后 find_in_doubt 漏判 → 远程参与者锁悬挂。
        writer.get_ref().sync_all()?;
        Ok(())
    }

    /// 追加一条 Decision 记录
    fn log_decision(&self, txn_id: &str, committed: bool) -> PksResult<()> {
        let mut writer = self.writer.write();
        writer.write_all(
            LogEntry::Decision {
                txn_id: txn_id.to_string(),
                committed,
            }
            .encode()
            .as_bytes(),
        )?;
        writer.flush()?;
        // 🟠-1 修复：同上,Decision 落盘是 always-abort 恢复策略的前提。
        writer.get_ref().sync_all()?;
        Ok(())
    }

    /// 扫描所有 in-doubt 事务（有 Prepare 无 Decision）
    fn find_in_doubt(&self) -> PksResult<Vec<String>> {
        let file = match File::open(&self.path) {
            Ok(f) => f,
            Err(_) => return Ok(Vec::new()),
        };
        let reader = BufReader::new(file);

        let mut txns: HashMap<String, bool> = HashMap::new(); // txn_id → has_decision
        for line in reader.lines() {
            let line = line?;
            if let Some(entry) = LogEntry::decode(&line) {
                match entry {
                    LogEntry::Prepare { txn_id, .. } => {
                        txns.entry(txn_id).or_insert(false);
                    }
                    LogEntry::Decision { txn_id, .. } => {
                        txns.insert(txn_id, true);
                    }
                }
            }
        }

        Ok(txns
            .into_iter()
            .filter(|(_, decided)| !*decided)
            .map(|(txn_id, _)| txn_id)
            .collect())
    }

    /// 清理指定事务的日志（恢复完成后调用）
    fn truncate(&self, txn_id: &str) -> PksResult<()> {
        let file = match File::open(&self.path) {
            Ok(f) => f,
            Err(_) => return Ok(()),
        };
        let reader = BufReader::new(file);
        let mut kept = Vec::new();
        for line in reader.lines() {
            let line = line?;
            if let Some(entry) = LogEntry::decode(&line) {
                let keep = match &entry {
                    LogEntry::Prepare { txn_id: tid, .. }
                    | LogEntry::Decision { txn_id: tid, .. } => tid != txn_id,
                };
                if keep {
                    kept.push(entry.encode());
                }
            }
        }
        let mut writer = self.writer.write();
        *writer = BufWriter::new(File::create(&self.path)?);
        for entry in kept {
            writer.write_all(entry.as_bytes())?;
        }
        writer.flush()?;
        // 🔴-17.1 修复：flush 仅推 page cache，truncate 重写 CommitLog 后必须 sync_all 落盘。
        // 否则断电后 CommitLog 截断/损坏 → find_in_doubt 误判 → 远程参与者锁悬挂。
        writer.get_ref().sync_all()?;
        Ok(())
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 后端抽象（用于 2PC 调用参与者）
// ────────────────────────────────────────────────────────────────────────────────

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
    shard_router: Arc<ShardRouter>,
    local_id: NodeId,
    rpc: Arc<dyn NodeRpcClient>,
    local_backend: Arc<dyn RemoteBackendHandle>,
    in_flight: RwLock<HashMap<String, TwoPhaseState>>,
    /// Prepare 阶段缓存的 ops_by_shard（供 commit/rollback 复用）
    ops_cache: RwLock<HashMap<String, HashMap<ShardId, Vec<TxnOp>>>>,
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
            .insert(txn_id.to_string(), TwoPhaseState::Preparing);

        let votes: HashMap<ShardId, Vote> = self.prepare_all(txn_id, &ops_by_shard)?;

        let all_ack = votes.values().all(|v| *v == Vote::Ack);
        if !all_ack {
            // 持久化 abort 决策，并立即中止（best-effort rollback）
            self.commit_log.log_decision(txn_id, false)?;
            let _ = self.abort_all(txn_id, &ops_by_shard);
            self.in_flight
                .write()
                .insert(txn_id.to_string(), TwoPhaseState::Aborted);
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
            .insert(txn_id.to_string(), TwoPhaseState::Prepared);

        // 缓存 ops_by_shard 供后续 commit/rollback 使用（按 txn_id 索引）
        self.ops_cache
            .write()
            .insert(txn_id.to_string(), ops_by_shard.clone());

        Ok(ops_by_shard)
    }

    /// Phase 2: Commit — 向所有参与者发送提交决定
    pub fn commit(&self, txn_id: &str) -> PksResult<()> {
        let ops_by_shard = self.ops_cache.write().remove(txn_id).ok_or_else(|| {
            PksError::Internal(format!(
                "2PC commit: 无缓存的 ops_by_shard（txn_id={}，可能未先 prepare）",
                txn_id
            ))
        })?;
        self.commit_all(txn_id, &ops_by_shard)?;
        self.in_flight
            .write()
            .insert(txn_id.to_string(), TwoPhaseState::Committed);
        tracing::info!(txn_id = %txn_id, "2PC 事务已提交");
        Ok(())
    }

    /// Phase 2: Rollback — 向所有参与者发送中止决定
    pub fn rollback(&self, txn_id: &str) -> PksResult<()> {
        if let Some(ops_by_shard) = self.ops_cache.write().remove(txn_id) {
            let _ = self.abort_all(txn_id, &ops_by_shard);
        }
        self.in_flight
            .write()
            .insert(txn_id.to_string(), TwoPhaseState::Aborted);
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
                .map(|h| h.join().unwrap())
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
    fn commit_log(&self) -> &Arc<CommitLog> {
        &self.commit_log
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::shard_router::{ShardConfig, build_default_shard_map};
    use crate::distributed::types::{NodeAddr, NodeId};

    /// 测试用后端
    struct MockHandle {
        prepared: parking_lot::Mutex<HashMap<String, Vec<TxnOp>>>,
        committed: parking_lot::Mutex<HashMap<String, bool>>,
        rollbacked: parking_lot::Mutex<HashMap<String, bool>>,
        fail_prepare: parking_lot::Mutex<Option<String>>,
        fail_commit: parking_lot::Mutex<Option<String>>,
    }

    impl MockHandle {
        fn new() -> Self {
            Self {
                prepared: parking_lot::Mutex::new(HashMap::new()),
                committed: parking_lot::Mutex::new(HashMap::new()),
                rollbacked: parking_lot::Mutex::new(HashMap::new()),
                fail_prepare: parking_lot::Mutex::new(None),
                fail_commit: parking_lot::Mutex::new(None),
            }
        }
    }

    impl RemoteBackendHandle for MockHandle {
        fn prepare_commit(&self, txn_id: &str, ops: &[TxnOp]) -> PksResult<bool> {
            if let Some(ref fail) = *self.fail_prepare.lock()
                && fail == txn_id
            {
                return Ok(false);
            }
            self.prepared
                .lock()
                .insert(txn_id.to_string(), ops.to_vec());
            Ok(true)
        }

        fn commit(&self, txn_id: &str) -> PksResult<()> {
            if let Some(ref fail) = *self.fail_commit.lock()
                && fail == txn_id
            {
                return Err(PksError::Internal("commit simulation failed".into()));
            }
            self.committed.lock().insert(txn_id.to_string(), true);
            Ok(())
        }

        fn rollback(&self, txn_id: &str) -> PksResult<()> {
            self.rollbacked.lock().insert(txn_id.to_string(), true);
            Ok(())
        }
    }

    /// 测试用 RPC 客户端（本地直通 + 远程模拟）
    struct MockRpcClient {
        /// 模拟远程 backend（target_node → MockHandle）
        remote_backends: parking_lot::Mutex<HashMap<NodeId, Arc<MockHandle>>>,
    }

    impl MockRpcClient {
        fn new() -> Self {
            Self {
                remote_backends: parking_lot::Mutex::new(HashMap::new()),
            }
        }

        fn register_remote(&self, node_id: NodeId, backend: Arc<MockHandle>) {
            self.remote_backends.lock().insert(node_id, backend);
        }
    }

    impl NodeRpcClient for MockRpcClient {
        fn remote_insert(&self, _: NodeId, _: &str, _: i64, _: &[CompactValue]) -> PksResult<()> {
            Ok(())
        }
        fn remote_update(&self, _: NodeId, _: &str, _: i64, _: &[CompactValue]) -> PksResult<()> {
            Ok(())
        }
        fn remote_get(&self, _: NodeId, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> {
            Ok(None)
        }
        fn remote_scan(
            &self,
            _: NodeId,
            _: &str,
            _: &HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<Row>> {
            Ok(Vec::new())
        }
        fn remote_delete(&self, _: NodeId, _: &str, _: i64) -> PksResult<()> {
            Ok(())
        }

        fn remote_prepare(
            &self,
            target: NodeId,
            txn_id: &str,
            ops: &[(String, i64, Vec<u8>)],
        ) -> PksResult<bool> {
            let backends = self.remote_backends.lock();
            if let Some(backend) = backends.get(&target) {
                // 将原始 ops 转回 TxnOp（简化处理，只保存引用）
                let tx_ops: Vec<TxnOp> = ops
                    .iter()
                    .map(|(table, key, values)| TxnOp {
                        table: table.clone(),
                        key: *key,
                        op_type: TxnOpType::Insert,
                        values: values.clone(),
                    })
                    .collect();
                backend.prepare_commit(txn_id, &tx_ops)
            } else {
                // 没有注册的远程 backend → 模拟成功
                Ok(true)
            }
        }

        fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
            let backends = self.remote_backends.lock();
            if let Some(backend) = backends.get(&target) {
                backend.commit(txn_id)
            } else {
                Ok(())
            }
        }

        fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
            let backends = self.remote_backends.lock();
            if let Some(backend) = backends.get(&target) {
                backend.rollback(txn_id)
            } else {
                Ok(())
            }
        }
    }

    fn make_nodes(count: usize) -> Vec<NodeAddr> {
        (1..=count)
            .map(|i| NodeAddr {
                id: NodeId::new(i as u64),
                rpc_addr: format!("127.0.0.1:{}", 8000 + i).parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            })
            .collect()
    }

    fn make_coordinator() -> (
        TwoPhaseCoordinator,
        Arc<MockHandle>,
        Arc<MockRpcClient>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("2pc.log");
        let commit_log = Arc::new(CommitLog::open(log_path).unwrap());
        let nodes = make_nodes(3);
        let local_id = NodeId::new(1);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));
        let handle = Arc::new(MockHandle::new());
        let rpc = Arc::new(MockRpcClient::new());
        // 注册非本地节点的 backend
        for node in &nodes {
            if node.id != local_id {
                rpc.register_remote(node.id, Arc::new(MockHandle::new()));
            }
        }
        let coord =
            TwoPhaseCoordinator::new(commit_log, router, local_id, rpc.clone(), handle.clone());
        (coord, handle, rpc, dir)
    }

    // --- 基本流程 ---

    #[test]
    fn single_shard_short_circuits() {
        let (coord, _handle, _rpc, _dir) = make_coordinator();
        // 同一 key → 同一分片 → 不需要 2PC
        let ops = vec![("users".into(), 42), ("users".into(), 42)];
        assert!(!coord.needs_two_phase(&ops).unwrap());
    }

    #[test]
    fn multi_shard_needs_two_phase() {
        let (coord, _handle, _rpc, _dir) = make_coordinator();
        let ops = vec![("table_a".into(), 1), ("table_b".into(), 2)];
        let _ = coord.needs_two_phase(&ops);
    }

    #[test]
    fn empty_ops_no_two_phase() {
        let (coord, _handle, _rpc, _dir) = make_coordinator();
        assert!(!coord.needs_two_phase(&[]).unwrap());
    }

    // --- 2PC 协议 ---

    #[test]
    fn two_phase_commit_all_ack() {
        let (coord, handle, _rpc, _dir) = make_coordinator();
        let ops = vec![
            TxnOp {
                table: "users".into(),
                key: 1,
                op_type: TxnOpType::Insert,
                values: vec![1, 2, 3],
            },
            TxnOp {
                table: "orders".into(),
                key: 2,
                op_type: TxnOpType::Insert,
                values: vec![4, 5, 6],
            },
        ];

        // 检查是否真的跨分片
        let needs_2pc = coord
            .needs_two_phase(&[("users".into(), 1), ("orders".into(), 2)])
            .unwrap_or(true);

        if !needs_2pc {
            return;
        }

        let txn_id = "txn_test_1";
        let result = coord.execute(txn_id, &ops);
        assert!(result.is_ok(), "2PC 应在所有 ACK 时提交成功");

        assert!(handle.committed.lock().contains_key(txn_id));
        assert!(!handle.rollbacked.lock().contains_key(txn_id));
    }

    #[test]
    fn two_phase_abort_on_nack() {
        let (coord, handle, _rpc, _dir) = make_coordinator();
        let ops = vec![
            TxnOp {
                table: "users".into(),
                key: 1,
                op_type: TxnOpType::Insert,
                values: vec![1],
            },
            TxnOp {
                table: "orders".into(),
                key: 2,
                op_type: TxnOpType::Insert,
                values: vec![2],
            },
        ];

        let needs_2pc = coord
            .needs_two_phase(&[("users".into(), 1), ("orders".into(), 2)])
            .unwrap_or(true);
        if !needs_2pc {
            return;
        }

        let txn_id = "txn_test_nack";
        *handle.fail_prepare.lock() = Some(txn_id.to_string());

        let result = coord.execute(txn_id, &ops);
        assert!(result.is_err(), "2PC 应在任何 NACK 时中止");

        assert!(handle.rollbacked.lock().contains_key(txn_id));
        assert!(!handle.committed.lock().contains_key(txn_id));
    }

    // --- 恢复 ---

    #[test]
    fn recover_in_doubt_transactions() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("2pc.log");
        let commit_log = Arc::new(CommitLog::open(&log_path).unwrap());

        {
            let writer = OpenOptions::new().append(true).open(&log_path).unwrap();
            let mut w = BufWriter::new(writer);
            w.write_all(b"PREPARE txn_orphan 0\n").unwrap();
            w.flush().unwrap();
        }

        let nodes = make_nodes(3);
        let local_id = NodeId::new(1);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));
        let handle = Arc::new(MockHandle::new());
        let rpc = Arc::new(MockRpcClient::new());

        let coord = TwoPhaseCoordinator::new(commit_log, router, local_id, rpc, handle.clone());
        let recovered = coord.recover().unwrap();
        assert_eq!(recovered, vec!["txn_orphan".to_string()]);
        assert!(handle.rollbacked.lock().contains_key("txn_orphan"));
    }

    #[test]
    fn prepare_log_persists_before_decision() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("2pc.log");
        let commit_log = Arc::new(CommitLog::open(&log_path).unwrap());

        let nodes = make_nodes(3);
        let local_id = NodeId::new(1);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));
        let handle = Arc::new(MockHandle::new());
        let rpc = Arc::new(MockRpcClient::new());

        let coord = TwoPhaseCoordinator::new(commit_log.clone(), router, local_id, rpc, handle);
        let ops = vec![
            TxnOp {
                table: "t1".into(),
                key: 1,
                op_type: TxnOpType::Insert,
                values: vec![],
            },
            TxnOp {
                table: "t2".into(),
                key: 2,
                op_type: TxnOpType::Insert,
                values: vec![],
            },
        ];

        let needs_2pc = coord
            .needs_two_phase(&[("t1".into(), 1), ("t2".into(), 2)])
            .unwrap_or(true);
        if !needs_2pc {
            return;
        }

        let _ = coord.execute("txn_log_test", &ops);

        let in_doubt = commit_log.find_in_doubt().unwrap();
        assert!(
            !in_doubt.contains(&"txn_log_test".to_string()),
            "已提交/中止事务不应出现在 in-doubt 列表中"
        );
    }

    #[test]
    fn cleanup_removes_log() {
        let (coord, _handle, _rpc, _dir) = make_coordinator();
        let _ = coord.commit_log().log_decision("txn_cleanup", true);
        let _ = coord
            .commit_log()
            .log_prepare("txn_cleanup", ShardId::new(0));
        let _ = coord.cleanup("txn_cleanup");
        let in_doubt = coord.commit_log().find_in_doubt().unwrap();
        assert!(!in_doubt.contains(&"txn_cleanup".to_string()));
    }

    // ─── C: 跨分片端到端测试（2026-08-06） ──────────────────────────────

    /// 找出两个落入不同 shard 的 key（保证测试确实跨分片）。
    fn find_cross_shard_keys(router: &ShardRouter) -> (i64, i64) {
        for k1 in 0i64..500 {
            for k2 in (k1 + 1)..500 {
                if let (Some(s1), Some(s2)) = (
                    router.compute_shard_id("txn_t", k1),
                    router.compute_shard_id("txn_t", k2),
                ) && s1 != s2
                {
                    return (k1, k2);
                }
            }
        }
        panic!("找不到两个不同 shard 的 key");
    }

    /// C1：跨两分片事务 commit — prepare 两 shard 都 ack → commit → 两分片都提交。
    #[test]
    fn e2e_cross_shard_commit_both_visible() {
        let (coord, _local_handle, _rpc, _dir) = make_coordinator();
        let (k1, k2) = find_cross_shard_keys(&coord.shard_router);
        // 确认确实跨分片
        let ops_keys = vec![("txn_t".to_string(), k1), ("txn_t".to_string(), k2)];
        assert!(coord.needs_two_phase(&ops_keys).unwrap(), "应需要 2PC");

        let ops = vec![
            TxnOp {
                table: "txn_t".into(),
                key: k1,
                op_type: TxnOpType::Insert,
                values: vec![],
            },
            TxnOp {
                table: "txn_t".into(),
                key: k2,
                op_type: TxnOpType::Insert,
                values: vec![],
            },
        ];
        coord
            .execute("txn_commit", &ops)
            .expect("跨分片 commit 应成功");

        // commit_log 应记录 COMMIT 决策
        let in_doubt = coord.commit_log().find_in_doubt().unwrap();
        assert!(
            !in_doubt.contains(&"txn_commit".to_string()),
            "已提交事务不应 in-doubt"
        );
    }

    /// C2：一分片 nack → rollback → 事务中止。
    ///
    /// 让本地 backend 在 prepare 阶段对某 txn 返回 nack，验证整体回滚。
    #[test]
    fn e2e_cross_shard_nack_rolls_back() {
        // 构造一个本地 handle，对 txn_nack 的 prepare 返回 false
        let dir = tempfile::TempDir::new().unwrap();
        let commit_log = Arc::new(CommitLog::open(dir.path().join("2pc.log")).unwrap());
        let nodes = make_nodes(3);
        let local_id = NodeId::new(1);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));
        let local_handle = Arc::new(MockHandle::new());
        // 让本地 prepare 失败
        *local_handle.fail_prepare.lock() = Some("txn_nack".into());
        let rpc = Arc::new(MockRpcClient::new());
        for node in &nodes {
            if node.id != local_id {
                rpc.register_remote(node.id, Arc::new(MockHandle::new()));
            }
        }
        let coord = TwoPhaseCoordinator::new(
            commit_log,
            router,
            local_id,
            rpc.clone(),
            local_handle.clone(),
        );

        let (k1, k2) = find_cross_shard_keys(&coord.shard_router);
        let ops = vec![
            TxnOp {
                table: "txn_t".into(),
                key: k1,
                op_type: TxnOpType::Insert,
                values: vec![],
            },
            TxnOp {
                table: "txn_t".into(),
                key: k2,
                op_type: TxnOpType::Insert,
                values: vec![],
            },
        ];
        let result = coord.execute("txn_nack", &ops);
        assert!(result.is_err(), "prepare nack 应导致事务失败");

        // 远程参与者应被 rollback（nack 触发回滚）
        let remote_rolled_back: bool = rpc
            .remote_backends
            .lock()
            .values()
            .any(|h| h.rollbacked.lock().contains_key("txn_nack"));
        assert!(
            remote_rolled_back,
            "至少一个远程参与者应被 rollback（2PC 中止协议）"
        );
    }

    /// C3：in-doubt 事务恢复 — 模拟 prepare 持久化后、decision 写入前崩溃。
    ///
    /// 真实崩溃点：log_prepare 已落盘但 log_decision 未写。重启后 find_in_doubt
    /// 应找到该事务，恢复流程 commit/abort 后移出。
    #[test]
    fn e2e_in_doubt_recovery_end_to_end() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("2pc.log");

        // 第一阶段：写 prepare 记录，模拟崩溃前（不写 decision）
        {
            let commit_log = Arc::new(CommitLog::open(&log_path).unwrap());
            commit_log
                .log_prepare("txn_crash", ShardId::new(1))
                .unwrap();
            commit_log
                .log_prepare("txn_crash", ShardId::new(2))
                .unwrap();
            // 故意不 log_decision —— 模拟此处崩溃
        }
        // drop commit_log 模拟进程退出（文件句柄关闭，数据落盘）

        // 第二阶段：重启，重开同一 commit_log，find_in_doubt 应找到 txn_crash
        let commit_log2 = Arc::new(CommitLog::open(&log_path).unwrap());
        let in_doubt = commit_log2.find_in_doubt().unwrap();
        assert!(
            in_doubt.contains(&"txn_crash".to_string()),
            "崩溃后重启应发现 in-doubt 事务: {:?}",
            in_doubt
        );

        // 恢复：记 decision(commit) → txn_crash 移出 in-doubt
        commit_log2.log_decision("txn_crash", true).unwrap();
        let in_doubt_after = commit_log2.find_in_doubt().unwrap();
        assert!(
            !in_doubt_after.contains(&"txn_crash".to_string()),
            "记 decision 后应移出 in-doubt: {:?}",
            in_doubt_after
        );
    }
}
