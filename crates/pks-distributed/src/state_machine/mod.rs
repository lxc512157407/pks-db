//! Raft 状态机抽象
//!
//! 遵循 [plans/分布式.md §三-3.3](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计
//!
//! Raft 的 Apply 阶段将已提交的 `RaftLogEntry`（即 `WalEntry`）应用到存储引擎。
//! `RaftStateMachine` trait 定义了这个 Apply 接口，使 Raft 逻辑与存储引擎解耦。
//!
//! ## Apply 流程
//!
//! ```text
//! RaftStateMachine::apply(RaftLogEntry) →
//!   1. 写 WalEntry 到本地 WAL 文件（fsync）
//!   2. Apply 到存储引擎（PAX/Bitcask）
//!   3. 更新 last_applied = (term, index)
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use super::types::RaftLogEntry;
use crate::error::PksResult;
use crate::storage::binary_codec::decoding::decode_compact_values;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::wal::{WalEntry, WalOpType};

/// 已应用的 Raft 日志位置（term, index）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct AppliedPosition {
    pub term: u64,
    pub index: u64,
}

/// Raft 状态机 trait
///
/// Raft 框架在日志被 commit（多数派确认）后，按 index 顺序调用 `apply` 将日志应用到状态机。
pub trait RaftStateMachine: Send + Sync {
    /// 应用一条已提交的日志条目到状态机
    ///
    /// 实现：
    /// 1. 写 WalEntry 到本地 WAL（fsync）
    /// 2. Apply 到存储引擎
    /// 3. 更新 last_applied
    fn apply(&self, entry: &RaftLogEntry) -> PksResult<()>;

    /// 创建快照（用于日志压缩 + 新节点全量同步）
    ///
    /// 返回快照数据和快照对应的 `last_included_index`。
    fn create_snapshot(&self) -> PksResult<Snapshot>;

    /// 从快照恢复状态机（新节点加入 / 日志压缩后恢复）
    fn restore_snapshot(&self, snapshot: &Snapshot) -> PksResult<()>;

    /// 当前已应用的日志位置
    fn last_applied(&self) -> AppliedPosition;

    /// 从本地 WAL 条目重放恢复状态（Follower 重启后调用）
    ///
    /// 默认实现为空（不支持 WAL 恢复的状态机）。
    /// 返回成功 apply 的条目数。
    fn recover_from_wal(&self, _entries: &[WalEntry]) -> usize {
        0
    }

    /// 下转型支持：返回 `&dyn Any`，供调用方按具体类型 downcast（如 builder.rs
    /// 把 `Arc<dyn RaftStateMachine>` 转回 `PksDbStateMachine` 注入 RoleRegistry）。
    ///
    /// 默认返回空 Any（不支持下转型的实现）；具体状态机实现应覆盖此方法。
    fn as_any(&self) -> &dyn std::any::Any {
        &()
    }
}

/// 快照数据
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    /// 快照中包含的最后一条日志的 index
    pub last_included_index: u64,
    /// 快照中包含的最后一条日志的 term
    pub last_included_term: u64,
    /// 序列化的快照数据
    pub data: Vec<u8>,
}

// ────────────────────────────────────────────────────────────────────────────────
// ParallelRaft Phase 3: 乱序 Apply 支持
// ────────────────────────────────────────────────────────────────────────────────

/// PksDb 的 Raft 状态机适配器
///
/// 将 Raft 已提交的 `WalEntry` 应用到 `StorageBackend`。
///
/// **注意**：当前为简化版——直接调用 `StorageBackend` 方法。
/// 完整版需接入 `GroupCommitWal`（Follower 收到 AppendEntries 后写本地 WAL 再 Apply）。
pub struct PksDbStateMachine {
    /// 本地存储后端
    storage: Arc<dyn StorageBackend>,
    /// 已应用的 term（原子，用于并发读取）
    applied_term: AtomicU64,
    /// 已应用的 index（原子，单调递增）
    applied_index: AtomicU64,
    /// 已应用 (index, term) 集合——精确去重，支持乱序/并发 apply。
    ///
    /// `applied_index`（高水位）只能防止"重放已 apply 的最大 index"，
    /// 但并发 replicate_batch 会乱序 apply（index=6 的线程先于 index=2 的线程完成），
    /// 导致 `2 <= 6` 误判 → entry@2 被静默跳过 = 数据丢失。
    /// HashSet 确保每个 (index, term) 恰好 apply 一次，不依赖顺序。
    /// 键含 term（CR-2026-09-06-E3）：分叉重放的新 term 条目不被旧 term 的
    /// 同 index 记录误吞（详见 apply 注释）。
    /// restore_snapshot 时清空（快照已含全部状态，旧 set 作废）。
    applied_indices: parking_lot::Mutex<std::collections::HashSet<(u64, u64, u64)>>,
    /// 缓存失效回调（Phase 2 分布式缓存中毒修复）。
    ///
    /// 当 DML 经 Raft apply 时（Leader 本地 apply + Follower 复制 apply 都走
    /// `apply_wal_entry`），对受影响表调用此回调——失效本地 CacheManager 并
    /// 推进 generation 计数器。None 时跳过（单节点由 dispatch_post 兜底）。
    /// 通过回调解耦，避免 distributed 模块硬依赖 executor/cache 类型。
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    invalidate_hook: parking_lot::Mutex<Option<Box<dyn Fn(&str) + Send + Sync>>>,
    /// ShardConfigChange 回调：apply 分片配置变更时，通知 runtime 切路由 + rebuild coordinator。
    /// None 时跳过（单节点/未注入）。回调收到 (ShardConfig, ShardMap) 的反序列化结果。
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    shard_config_hook: parking_lot::Mutex<
        Option<
            Box<
                dyn Fn(&super::shard_router::ShardConfig, &super::shard_router::ShardMap)
                    + Send
                    + Sync,
            >,
        >,
    >,
    /// 共享表版本号 map（Phase 2 / Bug 2 补全）。restore_snapshot 后清空+重初始化，
    /// 防止 Snapshot 前的旧缓存条目通过 generation 校验（防 Snapshot 后缓存中毒）。
    /// 由 executor 共享注入；None 时跳过（分布式未启用 / 单节点）。
    /// 共享计数器的嵌套 Arc 类型即所有权契约。
    #[allow(clippy::type_complexity)]
    table_generations: parking_lot::Mutex<Option<Arc<dashmap::DashMap<String, Arc<AtomicU64>>>>>,
    /// 🟠-2 修复：快照生成写冻结锁。
    ///
    /// `create_snapshot` 持有期间阻止 `apply_wal_entry` 修改 storage，
    /// 保证逐表 scan_raw 读到同一逻辑时间点的全量视图（跨表一致性）。
    /// create_snapshot 频率低（日志压缩时触发），apply 每次仅短暂持锁，开销可忽略。
    snapshot_freeze: parking_lot::Mutex<()>,
    /// 统一钩子注册中心（PksHook）的节点前/后挂载点。
    /// None = 未启用（节点前/后跳过）。Leader+Follower 都触发。
    apply_hook_registry: parking_lot::Mutex<Option<Arc<crate::hooks::HookRegistry>>>,
    /// P3-4：ACL 变更回调（apply_wal_entry 遇到 CreateRole/DropRole/Grant/Revoke 时触发）。
    ///
    /// 持有 `Arc<RoleRegistry>` 的引用，使 ACL 变更经 Raft apply 后即时生效于所有节点。
    acl_change_hook: parking_lot::Mutex<Option<Arc<crate::auth::rbac::RoleRegistry>>>,
    /// CR-2026-09-08-P15：PksDb 实例级 entity_graph（DDL apply 端 schema 注册用）。
    /// None = 未接线（旧测试构造，DDL 复制只建 storage namespace——graph 注册
    /// 由各节点 build 期 recover 自行完成）；Some = engine 装配（Follower 收到
    /// CreateTable/DropTable 复制时同步注册/注销 graph，Select/executor 才能
    /// 发现复制来的表——否则 "table not found"。
    entity_graph: parking_lot::Mutex<Option<Arc<dashmap::DashMap<String, crate::entity::EntityDef>>>>,
}


// ===== 模块拆分（2026-09-26，自原 1697 行单文件按层拆出）=====
// 并行 apply 器（含其 RaftStateMachine 实现）
mod parallel_applier;
// PksDbStateMachine 主体与内部方法
mod sm_impl;
// RaftStateMachine trait 实现
mod sm_raft;

pub use parallel_applier::*;
pub use sm_impl::*;
pub(crate) use sm_raft::*;

#[cfg(test)]
mod tests;
