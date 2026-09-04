//! 共享 WAL（Shared Write-Ahead Log）抽象层
//!
//! 遵循 [plans/分布式.md Phase 3](file:///f:/datachain/pks-db/plans/分布式.md) 存算分离设计。
//!
//! ## 设计动机
//!
//! Phase 1/2 中，每个节点独立持有 `GroupCommitWal`（本地 WAL 文件）。
//! Raft 复制将 WAL 条目广播到 Followers，每个 Follower 写自己的本地 WAL。
//! 这导致：
//! - 计算节点与存储耦合：节点宕机 = 本地 WAL 丢失风险
//! - 无法弹性扩缩容：新增计算节点需从 Leader 全量拉取日志
//! - 存储成本高：热数据与冷数据混在同一 SSD
//!
//! Phase 3 引入 `SharedWal` trait，将 WAL 接口抽象化：
//! - **LocalWal**：当前 `GroupCommitWal` 的直接包装（Phase 1/2 兼容）
//! - **PalfWal**：共享日志服务（Phase 3 新增），多个计算节点共用同一日志流
//!
//! ## 架构对比
//!
//! ```text
//! Phase 1/2（当前）:
//!   Client → Compute Node → Local GroupCommitWal → Local Storage
//!                         ↓ Raft
//!                     Follower Local WAL → Follower Storage
//!
//! Phase 3（目标）:
//!   Client → Stateless Compute Node → SharedWal Service → Shared Storage
//!                                     (PALF-like log)
//!   Compute Node 宕机 → 新节点从 SharedWal 恢复 → 零数据丢失
//!   扩缩容 → 新节点接入 SharedWal → 秒级就绪
//! ```
//!
//! ## 引用
//!
//! - OceanBase Bacchus (VLDB 2026): PALF (Paxos-backed Append-only Log File system)
//! - PolarDB PolarCXLMem (SIGMOD 2025): 共享内存池化

use std::path::PathBuf;
use std::sync::Arc;

use super::types::AckLevel;
use crate::error::PksResult;
use crate::storage::wal::{WalEntry, WalLsn};

// ────────────────────────────────────────────────────────────────────────────────
// SharedWal trait — WAL 接口抽象
// ────────────────────────────────────────────────────────────────────────────────

/// 共享 WAL 抽象 trait
///
/// 将 WAL 的 core 操作抽象为 trait，支持本地实现（Phase 1/2）和远程共享实现（Phase 3）。
///
/// ## 设计约束
///
/// - **Object-safe**：支持 `Arc<dyn SharedWal>` 动态分发（RemoteShardBackend 等场景）
/// - **不暴露 fsync 语义**：上层不关心数据是否已落盘，只关心是否已持久化（多数派确认）
/// - **LSN 单调递增**：所有实现的 LSN 全局单调递增，恢复时从 last_lsn 继续
pub trait SharedWal: Send + Sync {
    /// 追加一批日志条目
    ///
    /// 返回每条 entry 对应的 LSN（与入参顺序一一对应）。
    ///
    /// `ack_level` 决定持久化语义：
    /// - `Majority`：等待多数派持久化确认（RPO = 0）
    /// - `Parallel`：本地持久化与网络复制并行（RPO = 0）
    /// - `LeaderOnly`：仅本地持久化（可能静默丢失）
    fn append(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<Vec<u64>>;

    /// 从指定 LSN 开始读取日志条目（含 start_lsn）
    ///
    /// 用于恢复/追赶场景。
    fn read_from(&self, start_lsn: u64) -> PksResult<Vec<WalEntry>>;

    /// 读取最后 N 条日志（用于快照生成前的日志截断）
    fn read_last(&self, n: usize) -> PksResult<Vec<WalEntry>>;

    /// 截断指定 LSN 之前的日志（日志压缩 / 快照后调用）
    fn truncate(&self, below_lsn: u64) -> PksResult<()>;

    /// 获取最后一条已持久化的 LSN
    fn last_lsn(&self) -> u64;

    /// 当前节点是否是日志的 Leader（用于 Leader 直写优化）
    fn is_leader(&self) -> bool;

    /// 获取 Leader 地址（用于客户端重定向）
    fn leader_addr(&self) -> Option<std::net::SocketAddr>;

    /// plan26 3.6：本地形态向下转型钩子（默认 None）。
    ///
    /// 仅 LocalSharedWal 覆写——供 admin 层触达底层 GroupCommitWal 做
    /// 攒批参数热调（GET/PUT /api/wal）。远程形态返回 None（无本地攒批）。
    fn as_local(&self) -> Option<&LocalSharedWal> {
        None
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// LocalSharedWal — Phase 1/2 兼容适配器
// ────────────────────────────────────────────────────────────────────────────────

/// 本地 WAL 适配器（包装 `GroupCommitWal`）
///
/// Phase 1/2 行为不变：写入走本地 `GroupCommitWal` + `WalReplicationHook`。
/// Phase 3 可以无缝替换为 `PalfWal` 而不影响上层。
///
/// **关键设计**：`append()` 内部同时做两件事：
/// 1. `GroupCommitWal::write_batch_async()` — 本地攒批 fsync
/// 2. `WalReplicationHook::on_batch_flushed()` — Raft 复制（Majority 等 ACK）
///
/// 这保证 Phase 1/2 的"攒批 + Raft 复制"语义完全保留。
pub struct LocalSharedWal {
    /// 底层 GroupCommitWal
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    /// Raft 复制 Hook（单节点模式为 NoopReplicationHook）
    hook: Arc<dyn super::wal_hook::WalReplicationHook>,
    /// 默认 AckLevel（单节点模式常量；复制模式由配置驱动）
    #[allow(dead_code)]
    default_ack: AckLevel,
    /// WAL 文件路径（用于 read_from 恢复）
    wal_path: PathBuf,
    /// 统一钩子注册中心（PksHook，新体系）。None = 走旧 hook 路径（兼容）。
    hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
}

impl LocalSharedWal {
    /// 创建共享 WAL 适配器
    pub fn new(
        wal: Arc<crate::storage::wal::GroupCommitWal>,
        hook: Arc<dyn super::wal_hook::WalReplicationHook>,
        default_ack: AckLevel,
        wal_path: PathBuf,
    ) -> Self {
        Self {
            wal,
            hook,
            default_ack,
            wal_path,
            hook_registry: None,
        }
    }

    /// 创建单节点模式（无 Raft 复制）
    pub fn single_node(wal: Arc<crate::storage::wal::GroupCommitWal>, wal_path: PathBuf) -> Self {
        Self {
            wal,
            hook: Arc::new(super::wal_hook::NoopReplicationHook),
            default_ack: AckLevel::LeaderOnly,
            wal_path,
            hook_registry: None,
        }
    }

    /// 注入统一钩子注册中心（after_wal / on_batch 挂载点）。
    pub fn with_hook_registry(mut self, reg: Arc<crate::hooks::HookRegistry>) -> Self {
        self.hook_registry = Some(reg);
        self
    }

    /// 获取底层 GroupCommitWal（用于需要 fsync 保证的场景）
    pub fn inner(&self) -> &Arc<crate::storage::wal::GroupCommitWal> {
        &self.wal
    }

    /// 对首批条目运行钩子（如 before_batch / after_batch，只观测批次起点）。
    /// 无 registry 或空批次时不执行。
    fn run_hook_on_first<F>(
        registry: &Option<Arc<crate::hooks::HookRegistry>>,
        entries: &[WalEntry],
        f: F,
    ) where
        F: Fn(&crate::hooks::HookRegistry, &crate::hooks::HookCtx),
    {
        let Some(reg) = registry else { return };
        let Some(first) = entries.first() else { return };
        let hctx = crate::hooks::HookCtx::from_entry(first);
        f(reg, &hctx);
    }

    /// 对全部条目逐条运行钩子（如 before_wal / after_wal，每条都观测）。
    /// 无 registry 时不执行。
    fn run_hook_on_all<F>(
        registry: &Option<Arc<crate::hooks::HookRegistry>>,
        entries: &[WalEntry],
        f: F,
    ) where
        F: Fn(&crate::hooks::HookRegistry, &crate::hooks::HookCtx),
    {
        let Some(reg) = registry else { return };
        for e in entries {
            let hctx = crate::hooks::HookCtx::from_entry(e);
            f(reg, &hctx);
        }
    }
}

impl SharedWal for LocalSharedWal {
    /// plan26 3.6：本地形态转型钩子（admin WAL 热调链路）
    fn as_local(&self) -> Option<&LocalSharedWal> {
        Some(self)
    }

    fn append(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<Vec<u64>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }

        // 批量写入本地 WAL（同步等待 fsync，确保 read_from 立即可见）
        let mut wal_entries = entries.to_vec();
        for e in &mut wal_entries {
            e.checksum = e.compute_checksum();
        }

        // 【统一钩子体系】⑤ 攒批前 → before_batch（批量组装前的观测点/计时起点）。
        // 与 after_batch 成对：测"一批从攒批到复制完成的总耗时"。
        Self::run_hook_on_first(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_before_batch(hctx);
        });

        // 【统一钩子体系】④ WAL 落盘前 → before_wal（最后一个"还没落盘"的观测点）。
        // 与 after_wal 成对：要测"WAL 写入耗时"就 override before_wal + after_wal。
        Self::run_hook_on_all(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_before_wal(hctx);
        });

        let lsns = self.wal.write_batch_sync(wal_entries.clone())?;

        // 【统一钩子体系】④ WAL 落盘后、Raft 复制前 → after_wal。
        // 热区注册、审计取值（读 Old + 组 New）挂这：此时数据还没被 apply 覆盖，
        // 读旧值的时机天然正确。不可失败（观测/注册，不阻断主路径）。
        Self::run_hook_on_all(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_after_wal(hctx);
        });

        // 触发 Raft 复制（使用调用方指定的 ack_level——AckLevel 枚举仅有
        // Majority/Parallel/LeaderOnly 三种变体，调用方传入值即为最终值）
        let ack = ack_level;
        // ⑤ on_batch（Raft flow）——始终走旧 hook。
        // Raft 复制是关键路径、不易平替；registry 暂不接管 on_batch（RaftFlowHook
        // 适配器预留给后续全量迁移）。after_wal 已在上面经 registry 叠加触发。
        let result = self
            .hook
            .on_batch_flushed(&wal_entries, ack)
            .map(|_| ())
            .map_err(|e| crate::error::PksError::Internal(format!("Raft replication failed: {}", e)));

        // 【统一钩子体系】⑤ 攒批后 → after_batch（批量已发出、完成前的观测终点）。
        Self::run_hook_on_first(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_after_batch(hctx, &result);
        });

        result?;
        Ok(lsns)
    }

    fn read_from(&self, start_lsn: u64) -> PksResult<Vec<WalEntry>> {
        // 从本地 WAL 文件读取（跳过已截断的部分）
        use crate::storage::wal::reader::WalReader;
        let truncate_point = self.last_lsn().saturating_sub(1); // 简化：不追踪精确截断点
        if start_lsn < truncate_point {
            tracing::warn!(
                start_lsn,
                truncate_point,
                "SharedWal read_from 请求的 LSN 可能已被截断"
            );
        }
        let reader = WalReader::open(&self.wal_path)?;
        reader
            .filter(|r| r.as_ref().map(|e| e.lsn.0 >= start_lsn).unwrap_or(true))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| crate::error::PksError::Internal(format!("WAL read failed: {}", e)))
    }

    fn read_last(&self, n: usize) -> PksResult<Vec<WalEntry>> {
        let start = self.last_lsn().saturating_sub(n as u64 - 1);
        self.read_from(start)
    }

    fn truncate(&self, _below_lsn: u64) -> PksResult<()> {
        // 本地 WAL 截断由 GroupCommitWal 内部管理（基于 checkpoint）
        // Phase 3 完整实现需对接 checkpoint 机制
        tracing::debug!(
            below_lsn = _below_lsn,
            last_lsn = self.last_lsn(),
            "LocalSharedWal truncate（由 checkpoint 机制实际截断）"
        );
        Ok(())
    }

    fn last_lsn(&self) -> u64 {
        // current_lsn 返回下一个待分配的 LSN（从 1 开始）。
        // last_lsn 语义是「最后一条已分配的 LSN」，即 current_lsn - 1；
        // 无条目时 current_lsn=1 → 返回 0（表示无已分配 LSN）。
        self.wal.current_lsn().saturating_sub(1)
    }

    fn is_leader(&self) -> bool {
        self.hook.is_leader()
    }

    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        self.hook.leader_addr()
    }
}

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

// ────────────────────────────────────────────────────────────────────────────────
// SharedWal 适配：LocalSharedWal → dyn SharedWal
// ────────────────────────────────────────────────────────────────────────────────

/// 将 `LocalSharedWal` 包装为 `Arc<dyn SharedWal>`（Phase 3 统一入口）
pub fn local_shared_wal(
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    hook: Arc<dyn super::wal_hook::WalReplicationHook>,
    default_ack: AckLevel,
    wal_path: PathBuf,
) -> Arc<dyn SharedWal> {
    Arc::new(LocalSharedWal::new(wal, hook, default_ack, wal_path))
}

/// 创建单节点模式的 `Arc<dyn SharedWal>`
pub fn single_node_shared_wal(
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    wal_path: PathBuf,
) -> Arc<dyn SharedWal> {
    Arc::new(LocalSharedWal::single_node(wal, wal_path))
}

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::wal::{GroupCommitWal, TxnId, WalConfig, WalOpType};

    fn test_wal_config() -> WalConfig {
        WalConfig {
            path: std::path::PathBuf::from("test_shared_wal.log"),
            max_batch_size: 100,
            max_batch_wait: std::time::Duration::from_millis(1),
            max_file_size: 64 * 1024 * 1024,
            flush_bytes_threshold: 0,
        }
    }

    /// 指定 WAL 文件路径的测试配置（LocalSharedWal 的 wal_path 必须与
    /// GroupCommitWal 的 config.path 一致，否则 read_from 读不到 append 写入的数据）。
    fn test_wal_config_at(path: &str) -> WalConfig {
        WalConfig {
            path: std::path::PathBuf::from(path),
            max_batch_size: 100,
            max_batch_wait: std::time::Duration::from_millis(1),
            max_file_size: 64 * 1024 * 1024,
            flush_bytes_threshold: 0,
        }
    }

    #[test]
    fn local_shared_wal_append_and_read() {
        // 使用临时目录隔离，避免硬编码文件路径在多次运行/并行测试间积累数据。
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("test_shared_wal.log");
        let path_str = path.to_str().expect("utf8 path");
        let wal = Arc::new(GroupCommitWal::new(test_wal_config_at(path_str)).unwrap());
        let shared = LocalSharedWal::single_node(wal.clone(), path.clone());

        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "users".into(),
            1,
            vec![1, 2, 3],
        );
        let lsns = shared.append(&[entry], AckLevel::LeaderOnly).unwrap();
        assert_eq!(lsns.len(), 1);
        assert_eq!(lsns[0], 1); // LSN 从 1 开始（0 保留）

        let entries = shared.read_from(0).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].table, "users");
    }

    #[test]
    fn local_shared_wal_last_lsn() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("test_shared_wal2.log");
        let path_str = path.to_str().expect("utf8 path");
        let wal = Arc::new(GroupCommitWal::new(test_wal_config_at(path_str)).unwrap());
        let shared = LocalSharedWal::single_node(wal, path.clone());

        assert_eq!(shared.last_lsn(), 0); // 无条目时 last = 0

        let e1 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![],
        );
        let e2 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            2,
            vec![],
        );
        shared.append(&[e1, e2], AckLevel::LeaderOnly).unwrap();

        assert_eq!(shared.last_lsn(), 2); // 最后一条的 LSN（LSN 从 1 起：e1=1, e2=2）
    }

    #[test]
    fn local_shared_wal_truncate() {
        // LocalSharedWal::truncate 当前是 no-op（依赖 GroupCommitWal 的 checkpoint 机制
        // 做物理截断）。此测试验证 truncate 调用本身不报错（接口契约），
        // 物理截断正确性由 GroupCommitWal 自身的 checkpoint 测试覆盖。
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("test_shared_wal3.log");
        let path_str = path.to_str().expect("utf8 path");
        let wal = Arc::new(GroupCommitWal::new(test_wal_config_at(path_str)).unwrap());
        let shared = LocalSharedWal::single_node(wal, path.clone());

        let e1 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![],
        );
        let e2 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            2,
            vec![],
        );
        let e3 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            3,
            vec![],
        );
        shared.append(&[e1, e2, e3], AckLevel::LeaderOnly).unwrap();

        // truncate 不报错（物理截断由 checkpoint 机制处理）
        shared.truncate(2).unwrap();
    }

    #[test]
    fn palf_wal_leader_only_append() {
        let palf = PalfWal::new(1, true);
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            42,
            vec![7],
        );
        let lsns = palf.append(&[entry], AckLevel::LeaderOnly).unwrap();
        assert_eq!(lsns.len(), 1);

        let entries = palf.read_from(0).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, 42);
    }

    #[test]
    fn palf_wal_follower_append_rejected() {
        let palf = PalfWal::new(2, false); // Follower
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![],
        );
        assert!(palf.append(&[entry], AckLevel::LeaderOnly).is_err());
    }

    #[test]
    fn palf_wal_read_last() {
        let palf = PalfWal::new(1, true);
        for i in 0..10 {
            let e = WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                i,
                vec![i as u8],
            );
            palf.append(&[e], AckLevel::LeaderOnly).unwrap();
        }

        let last3 = palf.read_last(3).unwrap();
        assert_eq!(last3.len(), 3);
        assert_eq!(last3[0].key, 7);
        assert_eq!(last3[2].key, 9);
    }

    #[test]
    fn palf_wal_set_leader_transitions() {
        let palf = PalfWal::new(1, false);
        // Follower 不能 append
        assert!(
            palf.append(
                &[WalEntry::new(
                    WalLsn(0),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    "t".into(),
                    1,
                    vec![]
                )],
                AckLevel::LeaderOnly
            )
            .is_err()
        );

        // 切换为 Leader
        palf.set_leader(true);
        let lsns = palf.append(
            &[WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                2,
                vec![],
            )],
            AckLevel::LeaderOnly,
        );
        assert!(lsns.is_ok());
    }

    #[test]
    fn palf_wal_leader_addr_via_trait() {
        let palf = PalfWal::new(1, true);
        assert_eq!(palf.leader_addr(), None);

        let addr: Option<std::net::SocketAddr> = Some("127.0.0.1:5000".parse().unwrap());
        palf.set_leader_addr(addr);
        assert_eq!(palf.leader_addr(), addr);
    }

    #[test]
    fn palf_wal_truncate_via_trait() {
        let palf = PalfWal::new(1, true);
        for i in 0..5 {
            let e = WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                i,
                vec![i as u8],
            );
            palf.append(&[e], AckLevel::LeaderOnly).unwrap();
        }

        palf.truncate(3).unwrap();
        let entries = palf.read_from(0).unwrap();
        assert!(entries.iter().all(|e| e.lsn.0 >= 3));
        assert_eq!(entries.len(), 3); // LSN 3,4
    }
}
