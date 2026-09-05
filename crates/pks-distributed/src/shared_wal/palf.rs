use super::{LocalSharedWal, SharedWal};
use crate::distributed::types::AckLevel;
use crate::error::{PksError, PksResult};
use crate::storage::wal::{WalEntry, WalLsn};
use std::sync::Arc;

// ────────────────────────────────────────────────────────────────────────────────
// PalfWal — Phase 3 共享日志服务（PALF-like）
// ────────────────────────────────────────────────────────────────────────────────

/// PALF-like 共享日志条目
///
/// 在 `WalEntry` 基础上增加全局一致性元数据：
/// - `global_lsn`：共享日志全局 LSN（跨所有计算节点单调递增）
/// - `origin_node`：原始写入节点（用于故障恢复时的归属判断）
#[derive(Debug, Clone)]
pub struct PalfLogEntry {
    /// 共享日志全局 LSN
    pub global_lsn: u64,
    /// 原始 WalEntry（含 table/key/data）
    pub wal_entry: WalEntry,
    /// 原始写入节点 ID
    pub origin_node: u32,
    /// 写入时间戳（HLC，用于日志排序/过期判断）
    pub write_ts: u64,
}

impl PalfLogEntry {
    pub fn new(global_lsn: u64, wal_entry: WalEntry, origin_node: u32, write_ts: u64) -> Self {
        Self {
            global_lsn,
            wal_entry,
            origin_node,
            write_ts,
        }
    }
}

/// PALF 共享日志服务
///
/// **Phase 3 骨架实现**。核心接口已定义，实际存储/网络层在 Phase 3 实施时完善。
///
/// ## 设计目标
///
/// 1. 多计算节点共享同一日志流（无需 Raft 复制到每个 Follower 的本地 WAL）
/// 2. Leader 写入共享日志 → Follower 直接从共享日志读取（零复制延迟）
/// 3. 计算节点无状态化：宕机重启后从共享日志恢复，无需本地 WAL
/// 4. 日志自动分层：热日志在 SSD，温日志在共享存储，冷日志在对象存储
///
/// ## 与 GroupCommitWal 的关系
///
/// ```text
/// Phase 1/2:
///   Compute → GroupCommitWal (local fsync) → Raft复制 → Follower WAL
///
/// Phase 3 (PalfWal):
///   Compute → PalfWal::append() → Shared Log Service (PALF)
///                                         ↓
///                                   ┌─────────┴─────────┐
///                                   ↓                   ↓
///                              SSD (热)           Object Store (温/冷)
///   Follower ← PalfWal::read_from(lsn) ← 直接从共享日志读
/// ```
///
/// ## 引用
///
/// - OceanBase Bacchus (VLDB 2026): PALF — Paxos-backed Append-only Log File system
pub struct PalfWal {
    /// 当前全局 LSN（单调递增）
    global_lsn: std::sync::atomic::AtomicU64,
    /// 本地节点 ID
    node_id: u32,
    /// 是否为本集群的日志 Leader（AtomicBool 支持 interior mutability）
    is_leader: std::sync::atomic::AtomicBool,
    /// Leader 地址（用于客户端重定向）
    leader_addr: parking_lot::Mutex<Option<std::net::SocketAddr>>,
    /// 日志条目存储（内存缓存 + read_from 快速读取）
    entries: parking_lot::Mutex<Vec<PalfLogEntry>>,
    /// 日志截断点（低于此 LSN 的条目可被清理）
    truncate_point: std::sync::atomic::AtomicU64,
    /// **复用已有基础设施**：LocalSharedWal 内含 GroupCommitWal(攒批fsync) + Raft hook(多数派复制)
    /// PalfWal 的 Majority 模式直接委托 local，不重复造轮子。
    /// Phase 3 真共享存储（S3/EBS）时替换为远程后端。
    local: Option<Arc<LocalSharedWal>>,
}

impl PalfWal {
    /// 创建 PALF 共享日志实例（内存模式，测试用）
    pub fn new(node_id: u32, is_leader: bool) -> Self {
        Self {
            global_lsn: std::sync::atomic::AtomicU64::new(1),
            node_id,
            is_leader: std::sync::atomic::AtomicBool::new(is_leader),
            leader_addr: parking_lot::Mutex::new(None),
            entries: parking_lot::Mutex::new(Vec::new()),
            truncate_point: std::sync::atomic::AtomicU64::new(0),
            local: None,
        }
    }

    /// 创建 PALF 共享日志实例（生产模式，复用 LocalSharedWal 的 fsync + Raft 复制）
    ///
    /// 不重复造轮子：Majority 模式委托 `local.append()`（GroupCommitWal fsync + Raft hook）。
    /// Phase 3 真共享存储（S3/EBS）时，替换 local 为远程后端实现。
    pub fn with_local(node_id: u32, is_leader: bool, local: Arc<LocalSharedWal>) -> Self {
        Self {
            global_lsn: std::sync::atomic::AtomicU64::new(1),
            node_id,
            is_leader: std::sync::atomic::AtomicBool::new(is_leader),
            leader_addr: parking_lot::Mutex::new(None),
            entries: parking_lot::Mutex::new(Vec::new()),
            truncate_point: std::sync::atomic::AtomicU64::new(0),
            local: Some(local),
        }
    }

    /// 设置为 Leader
    pub fn set_leader(&self, leader: bool) {
        self.is_leader
            .store(leader, std::sync::atomic::Ordering::SeqCst);
    }

    /// 设置 Leader 地址
    pub fn set_leader_addr(&self, addr: Option<std::net::SocketAddr>) {
        *self.leader_addr.lock() = addr;
    }
}

impl SharedWal for PalfWal {
    fn append(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<Vec<u64>> {
        if !self.is_leader.load(std::sync::atomic::Ordering::Acquire) {
            return Err(crate::error::PksError::Internal(
                "PalfWal: 只有 Leader 可以追加日志".into(),
            ));
        }

        // 🔴 修复 LSN 双重分配 bug：
        // 旧代码先分配 global_lsn 写内存，再委托 local.append()（GroupCommitWal 再分配一套 LSN）。
        // 两套 LSN 分叉 → 重启恢复错位。
        // 修复：有 local 时直接委托，返回 local 的 LSN（GroupCommitWal 的 LSN 是权威的）。
        if let Some(ref local) = self.local {
            return local.append(entries, ack_level);
        }

        // 纯内存模式（测试用）：分配 global_lsn 写内存 Vec
        let mut guard = self.entries.lock();
        let mut lsns = Vec::with_capacity(entries.len());
        for e in entries {
            let lsn = self
                .global_lsn
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut entry_clone = e.clone();
            entry_clone.lsn = WalLsn(lsn);
            // LSN 重分配后 checksum 必须重算（checksum 覆盖 lsn 字段，
            // 沿用写入方旧值 = read_from 侧 verify_checksum 必败）。
            entry_clone.checksum = entry_clone.compute_checksum();
            let entry = PalfLogEntry::new(lsn, entry_clone, self.node_id, 0);
            guard.push(entry);
            lsns.push(lsn);
        }

        if matches!(ack_level, AckLevel::Majority | AckLevel::Parallel) {
            tracing::debug!(
                ?ack_level,
                "PalfWal: Majority 模式无 local 后端，仅内存写入（测试模式）"
            );
        }
        Ok(lsns)
    }

    fn read_from(&self, start_lsn: u64) -> PksResult<Vec<WalEntry>> {
        let guard = self.entries.lock();
        let truncate = self
            .truncate_point
            .load(std::sync::atomic::Ordering::Acquire);
        let result: Vec<WalEntry> = guard
            .iter()
            .skip_while(|e| e.global_lsn < start_lsn.max(truncate))
            .map(|e| e.wal_entry.clone())
            .collect();
        Ok(result)
    }

    fn read_last(&self, n: usize) -> PksResult<Vec<WalEntry>> {
        let guard = self.entries.lock();
        let truncate = self
            .truncate_point
            .load(std::sync::atomic::Ordering::Acquire);
        let len = guard.len();
        if len == 0 {
            return Ok(Vec::new());
        }
        let start = len.saturating_sub(n);
        let result: Vec<WalEntry> = guard
            .iter()
            .skip(start)
            .skip_while(|e| e.global_lsn < truncate)
            .map(|e| e.wal_entry.clone())
            .collect();
        Ok(result)
    }

    fn truncate(&self, below_lsn: u64) -> PksResult<()> {
        let current = self
            .truncate_point
            .load(std::sync::atomic::Ordering::Acquire);
        self.truncate_point
            .store(current.max(below_lsn), std::sync::atomic::Ordering::Release);

        let mut guard = self.entries.lock();
        guard.retain(|e| e.global_lsn >= below_lsn);
        Ok(())
    }

    fn last_lsn(&self) -> u64 {
        self.global_lsn
            .load(std::sync::atomic::Ordering::Acquire)
            .saturating_sub(1)
    }

    fn is_leader(&self) -> bool {
        self.is_leader.load(std::sync::atomic::Ordering::Acquire)
    }

    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        *self.leader_addr.lock()
    }
}
