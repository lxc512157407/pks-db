//! 分布式对账（校验体系补课 ⑥）—— Leader/Follower Raft 日志区间摘要比对。
//!
//! ## 定位：防"静默分叉"
//!
//! Raft 多数派只保证"commit 过的日志在多数节点持久"，但**不**保证各副本
//! 比特一致：磁盘位翻转、错位应用、bug 级 apply 跳号都可能让某个 Follower
//! 的日志在 Raft 协议视角下"正常"、内容上已分叉（参考 Kafka 的
//! offset 校验 / TiDB 的 `raftlog consistency check` / etcd 的
//! `--experimental-compact-hash-check`——业界共识：副本一致性要独立通道验证）。
//!
//! ## 当前状态（2026-09-05 审计补记）
//!
//! 算法与插件本体就位，但**全仓尚无构造方**：没有任何 builder/二进制把
//! `ReconciliationHook` 注册进 `HookRegistry`——当前所有部署形态下对账
//! 实际不运行（插件范式"不装即不存在"使然）。接线方式 = builder 显式
//! 挂载本插件；接通前请勿假设副本分叉会被本机制发现。
//!
//! ## 机制
//!
//! 1. `ReconciliationHook`（PksHook 插件，挂 ⑤ `after_batch`）在每批复制
//!    完成后推进"已对账水位"，累计计数驱动周期探测（`every_n_batches`）。
//!    符合插件优先范式：不装即零开销，主路径零改动。
//! 2. 到达周期时，Leader 取本地 Raft 日志区间 [start, end]（`probe_span`，
//!    默认最近 64 条），计算链式摘要（`digest_entries`），向所有 Follower
//!    发 `ReconcileRequest` 比对。
//! 3. 摘要不一致 / 区间终点短于请求 / entry 数不符 = 分叉，置
//!    `Divergence` 并告警（tracing::error）。**只告警不阻断**——对账是
//!    观测面（与 after_batch 语义一致），修复动作（重新同步/快照）由
//!    运维或后续计划决定。
//!
//! ## 链式摘要（`digest_entries`，PKS-RECON-V1）
//!
//! ```text
//! h₀ = H(seed)                      // seed = b"PKS-RECON-V1"（域分隔，防跨用途碰撞）
//! hᵢ = H(hᵢ₋₁ ∥ term ∥ index ∥ wal_entry.checksum)
//! ```
//!
//! - **序敏感**：任何错位/跳号改变摘要（term/index 进链）。
//! - **值敏感**：`WalEntry.checksum`（crc32，pks-common::wal::WalEntry::new
//!   自动计算）覆盖 LSN/txn/table/key/data 全字段。
//! - **增量友好**：区间起点对齐即可续算，无需每次全量。
//! - 摘要函数：crypto-gm 开启 = SM3（`pks_crypto` 32 字节，与审计链同族）；
//!   关闭 = 双轮 crc32 链拼 32 字节（降级口径：防意外损坏，不防对抗性伪造——
//!   符合"feature 关闭 = 降级而非崩溃"政策）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::error::PksResult;
use crate::hooks::{AccessCtx, AccessResult, GateAction, HookCtx, PksHook};
use crate::raft_log::RaftLogStore;
use crate::transport::{ReconcileRequest, ReplicationTransport};
use crate::replication::ReplicationCoordinator;
use crate::types::{NodeId, RaftLogEntry};

/// 对账探测的 Raft 日志区间（闭区间，index 单调递增）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeSpan {
    pub start_index: u64,
    pub end_index: u64,
}

/// 单个 Follower 的对账判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileOutcome {
    /// 摘要一致（区间终点与条目数都对得上）。
    Match { end_index: u64, entry_count: u64 },
    /// 摘要不一致——日志内容分叉（位翻转/错位应用）。
    DigestMismatch,
    /// Follower 日志短于请求区间（响应 end_index < 请求 end_index）。
    Truncated { got_end: u64 },
    /// 条目数不一致（区间同长但日志有洞/重号）。
    CountMismatch { expected: u64, got: u64 },
    /// 传输不可达 / 该传输不支持 reconcile RPC——**不是**分叉信号，
    /// 不触发 Divergence（防误报；旧 gRPC 传输 proto 未扩就属此类）。
    Unreachable(String),
}

/// 一次对账周期的结果（探测区间 + 各 Follower 判定）。
#[derive(Debug, Clone)]
pub struct ReconcileReport {
    pub span: ProbeSpan,
    pub leader_digest: [u8; 32],
    pub outcomes: Vec<(NodeId, ReconcileOutcome)>,
    /// 任一 Follower 出现分叉类判定（DigestMismatch/Truncated/CountMismatch）。
    pub diverged: bool,
}

// ── 链式摘要 ──────────────────────────────────────────────────────────────

/// PKS-RECON-V1 域分隔种子：摘要链固定起点，防同函数跨用途碰撞。
const RECON_SEED: &[u8] = b"PKS-RECON-V1";

/// 单块 32 字节摘要：crypto-gm 开 = SM3；关 = 双轮 crc32 拼接（降级口径）。
fn hash32(parts: &[&[u8]]) -> [u8; 32] {
    #[cfg(feature = "crypto-gm")]
    {
        let mut h = pks_crypto::crypto::sm3::Sm3Hash::new();
        for p in parts {
            h.update(p);
        }
        h.finalize()
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        let mut a = crc32fast::Hasher::new();
        let mut b = crc32fast::Hasher::new();
        for (i, p) in parts.iter().enumerate() {
            // 双轮错位喂料：一轮吃数据+轮次，一轮再吃一轮的输出，
            // 拼成 8 字节（防单 crc32 碰撞轻易穿透链）。
            a.update(p);
            a.update(&(i as u32).to_le_bytes());
            b.update(&a.clone().finalize().to_le_bytes());
        }
        let mut out = [0u8; 32];
        for word in 0..4 {
            let src = if word % 2 == 0 { a.clone() } else { b.clone() };
            out[word * 8..word * 8 + 4].copy_from_slice(&src.finalize().to_le_bytes());
            let alt = if word % 2 == 0 { b.clone() } else { a.clone() };
            out[word * 8 + 4..word * 8 + 8].copy_from_slice(&alt.finalize().to_le_bytes());
        }
        out
    }
}

/// 计算区间链式摘要：hᵢ = H(hᵢ₋₁ ∥ term ∥ index ∥ wal_entry.checksum)。
///
/// 空区间返回 seed 摘要（调用方以 entry_count=0 语义区分）。
pub fn digest_entries(entries: &[RaftLogEntry]) -> ([u8; 32], u64) {
    let mut cur = hash32(&[RECON_SEED]);
    for e in entries {
        cur = hash32(&[
            &cur,
            &e.term.to_le_bytes(),
            &e.index.to_le_bytes(),
            &e.wal_entry.checksum.to_le_bytes(),
        ]);
    }
    (cur, entries.len() as u64)
}

// ── 对账钩子（⑤ after_batch 挂载，插件优先范式）──────────────────────────

/// 对账驱动钩子：挂 `after_batch`，按批计数触发周期探测。
///
/// 不安装 = 对账不存在（零开销）；安装后每 `every_n_batches` 批探测一次
/// 最近 `probe_span_len` 条日志区间。探测结果原子存档，供运维/MCP 拉取。
pub struct ReconciliationHook {
    /// 每 N 批触发一次探测。
    pub every_n_batches: u64,
    /// 每次探测的日志区间长度（从本地最新 index 往回取）。
    pub probe_span_len: u64,
    /// 已观测批次数（after_batch 计数）。
    pub batches_seen: AtomicU64,
    /// 已执行探测次数。
    pub probes_done: AtomicU64,
    checker: parking_lot::Mutex<Option<ReconciliationChecker>>,
}

impl ReconciliationHook {
    /// 绑定对账检查器（Leader 日志 + 传输 + Follower 列表）。
    pub fn with_checker(
        every_n_batches: u64,
        probe_span_len: u64,
        checker: ReconciliationChecker,
    ) -> Self {
        Self {
            every_n_batches: every_n_batches.max(1),
            probe_span_len: probe_span_len.max(1),
            batches_seen: AtomicU64::new(0),
            probes_done: AtomicU64::new(0),
            checker: parking_lot::Mutex::new(Some(checker)),
        }
    }

    /// 无检查器模式（未装配集群时的占位：只计数不探测）。
    pub fn counter_only(every_n_batches: u64) -> Self {
        Self {
            every_n_batches: every_n_batches.max(1),
            probe_span_len: 64,
            batches_seen: AtomicU64::new(0),
            probes_done: AtomicU64::new(0),
            checker: parking_lot::Mutex::new(None),
        }
    }

    /// 最近一次探测报告（None = 尚未到周期/未装配）。
    pub fn last_report(&self) -> Option<ReconcileReport> {
        self.checker
            .lock()
            .as_ref()
            .and_then(|c| c.last_report())
    }

    fn on_batch_done(&self) {
        let n = self.batches_seen.fetch_add(1, Ordering::SeqCst) + 1;
        if !n.is_multiple_of(self.every_n_batches) {
            return;
        }
        let mut guard = self.checker.lock();
        let Some(checker) = guard.as_mut() else { return };
        match checker.probe_latest(self.probe_span_len) {
            Ok(report) => {
                self.probes_done.fetch_add(1, Ordering::SeqCst);
                if report.diverged {
                    tracing::error!(
                        span = ?report.span,
                        outcomes = ?report.outcomes,
                        "reconciliation found log divergence; digest mismatch, manual intervention required"
                    );
                } else {
                    tracing::debug!(span = ?report.span, "reconciliation passed");
                }
            }
            Err(e) => {
                // 探测自身失败（本地日志读失败等）：告警但不算分叉。
                tracing::warn!(error = %e, "reconciliation probe failed (not divergence)");
            }
        }
    }
}

impl PksHook for ReconciliationHook {
    fn name(&self) -> &'static str {
        "reconciliation"
    }

    fn after_batch(&self, _ctx: &HookCtx, result: &PksResult<()>) {
        // 只在批次成功后计数（失败批重试会重复计数，把探测提前——无害）。
        if result.is_ok() {
            self.on_batch_done();
        }
    }

    // 其余挂载点继承默认 noop——插件只管 after_batch。
    #[allow(unused_variables)]
    fn on_access(&self, ctx: &AccessCtx, result: AccessResult) {}
    #[allow(unused_variables)]
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        GateAction::Continue
    }
}

// ── 对账检查器（Leader 侧执行体）─────────────────────────────────────────

/// Leader 侧日志读源：直连存储（测试用）或经 Coordinator（运行时挂载，
/// 2026-09-05 接线——coordinator 独占持有 log_store，运行时只能经它读）。
enum LeaderLogSource {
    Store(Arc<RaftLogStore>),
    Coordinator(Arc<ReplicationCoordinator>),
}

/// Leader 侧对账执行体：本地日志区间摘要 ↔ Follower 应答比对。
pub struct ReconciliationChecker {
    leader_log: LeaderLogSource,
    transport: Arc<dyn ReplicationTransport>,
    followers: Vec<NodeId>,
    last: parking_lot::RwLock<Option<ReconcileReport>>,
}

impl ReconciliationChecker {
    pub fn new(
        leader_log: Arc<RaftLogStore>,
        transport: Arc<dyn ReplicationTransport>,
        followers: Vec<NodeId>,
    ) -> Self {
        Self {
            leader_log: LeaderLogSource::Store(leader_log),
            transport,
            followers,
            last: parking_lot::RwLock::new(None),
        }
    }

    /// 运行时挂载构造（2026-09-05 审计 R3 接线）：经 Coordinator 读本地日志。
    pub fn with_coordinator(
        coordinator: Arc<ReplicationCoordinator>,
        transport: Arc<dyn ReplicationTransport>,
        followers: Vec<NodeId>,
    ) -> Self {
        Self {
            leader_log: LeaderLogSource::Coordinator(coordinator),
            transport,
            followers,
            last: parking_lot::RwLock::new(None),
        }
    }

    /// 本地最新 log index（下一写入位）。
    fn local_next_index(&self) -> u64 {
        match &self.leader_log {
            LeaderLogSource::Store(s) => s.next_index(),
            LeaderLogSource::Coordinator(c) => c.next_log_index(),
        }
    }

    /// 从指定 index 起读本地日志条目。
    fn recover_entries_from(&self, start_index: u64) -> PksResult<Vec<RaftLogEntry>> {
        match &self.leader_log {
            LeaderLogSource::Store(s) => s.recover_entries_from(start_index).map_err(|e| {
                crate::error::PksError::Internal(format!("raft log read failed: {e}"))
            }),
            LeaderLogSource::Coordinator(c) => c.recover_entries_from_index(start_index),
        }
    }

    /// 从本地最新 index 往回取 `span_len` 条作为探测区间并比对。
    pub fn probe_latest(&self, span_len: u64) -> PksResult<ReconcileReport> {
        let next = self.local_next_index();
        if next <= 1 {
            // 空日志：无区间可探，报成功空报告（计数 0、无 Follower 判定）。
            return Ok(ReconcileReport {
                span: ProbeSpan { start_index: 0, end_index: 0 },
                leader_digest: digest_entries(&[]).0,
                outcomes: Vec::new(),
                diverged: false,
            });
        }
        let end = next - 1;
        let start = end.saturating_sub(span_len - 1).max(1);
        self.probe_span(start, end, 0)
    }

    /// 对 [start_index, end_index] 闭区间执行一轮对账（term=0：当前任期视角，
    /// 探测语义不参与选举——Follower 只回摘要不改协议状态）。
    pub fn probe_span(&self, start_index: u64, end_index: u64, term: u64) -> PksResult<ReconcileReport> {
        let all = self.recover_entries_from(start_index)?;
        let span_entries: Vec<_> = all.into_iter().filter(|e| e.index <= end_index).collect();
        let (leader_digest, entry_count) = digest_entries(&span_entries);

        let mut outcomes = Vec::with_capacity(self.followers.len());
        let mut diverged = false;
        for f in &self.followers {
            let outcome = match self.transport.reconcile(
                *f,
                ReconcileRequest {
                    shard_id: 0,
                    term,
                    leader_id: NodeId::new(0),
                    start_index,
                    end_index,
                },
            ) {
                Ok(resp) => {
                    if resp.end_index < end_index {
                        diverged = true;
                        ReconcileOutcome::Truncated { got_end: resp.end_index }
                    } else if resp.digest != leader_digest {
                        diverged = true;
                        ReconcileOutcome::DigestMismatch
                    } else if resp.entry_count != entry_count {
                        diverged = true;
                        ReconcileOutcome::CountMismatch {
                            expected: entry_count,
                            got: resp.entry_count,
                        }
                    } else {
                        ReconcileOutcome::Match { end_index: resp.end_index, entry_count }
                    }
                }
                Err(e) => ReconcileOutcome::Unreachable(e.to_string()),
            };
            outcomes.push((*f, outcome));
        }

        let report = ReconcileReport {
            span: ProbeSpan { start_index, end_index },
            leader_digest,
            outcomes,
            diverged,
        };
        *self.last.write() = Some(report.clone());
        Ok(report)
    }

    /// 最近一次探测报告。
    pub fn last_report(&self) -> Option<ReconcileReport> {
        self.last.read().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
    use pks_common::wal::{TxnId as CTxnId, WalEntry as CWalEntry, WalLsn as CWalLsn, WalOpType as CWalOpType};

    fn entry(index: u64) -> RaftLogEntry {
        RaftLogEntry::new(
            1,
            index,
            CWalEntry::new(
                CWalLsn(index),
                CTxnId(0),
                CWalLsn(0),
                CWalOpType::Insert,
                "recon_t".into(),
                index as i64,
                vec![index as u8; 3],
            ),
        )
    }

    #[test]
    fn digest_is_order_and_value_sensitive() {
        let a = vec![entry(1), entry(2), entry(3)];
        let (d1, _) = digest_entries(&a);
        let (d1_again, _) = digest_entries(&a);
        assert_eq!(d1, d1_again, "同输入摘要必须确定");

        // 序敏感：换序
        let b = vec![entry(2), entry(1), entry(3)];
        let (d2, _) = digest_entries(&b);
        assert_ne!(d1, d2, "换序必须改变摘要");

        // 值敏感：同 index 不同 data（checksum 变）
        let mut c = vec![entry(1), entry(2), entry(3)];
        c[2].wal_entry = CWalEntry::new(
            CWalLsn(3),
            CTxnId(0),
            CWalLsn(0),
            CWalOpType::Insert,
            "recon_t".into(),
            3,
            vec![0xAA; 3], // 不同于 entry(3) 的 [3,3,3]
        );
        let (d3, _) = digest_entries(&c);
        assert_ne!(d1, d3, "同 index 不同值必须改变摘要");

        // 前缀链性质：扩展区间保留链走向（增量友好的基础）
        let longer = vec![entry(1), entry(2), entry(3), entry(4)];
        let (d4, n) = digest_entries(&longer);
        assert_ne!(d1, d4);
        assert_eq!(n, 4);
    }

    #[test]
    fn digest_empty_returns_seed_hash() {
        let (d, n) = digest_entries(&[]);
        assert_eq!(n, 0);
        let (d2, _) = digest_entries(&[]);
        assert_eq!(d, d2, "空区间摘要确定且非全零");
        assert!(d.iter().any(|&b| b != 0));
    }
}
