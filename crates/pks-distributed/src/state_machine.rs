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

/// 乱序 Apply 待执行队列（PolarFS look-behind-buffer 思路简化版）
///
/// ## 设计
///
/// 标准 Raft 状态机按 index 顺序 Apply，限制了并发度。
/// ParallelRaft 允许乱序 Apply，但**有依赖关系的日志必须保持因果序**：
///
/// - **无依赖关系**（不同 table 的 Insert/Update/Delete）→ 可并行 Apply
/// - **有依赖关系**（同一 key 的 Update→Update、Delete→Insert）→ 仍需顺序
///
/// 本实现采用简化策略：
/// 1. 用 `BTreeMap<u64, RaftLogEntry>` 暂存未到 apply 时机的日志
/// 2. `next_to_apply` 维护"下一个可 Apply 的 index"
/// 3. 收到日志时：
///    - index == next_to_apply → 立即 Apply 并推进
///    - index > next_to_apply → 放入 pending（hole）
///    - index < next_to_apply → 跳过（重复）
/// 4. 推进 next_to_apply 时尝试 drain pending 中的可 Apply 日志
///
/// ## 与存储引擎的协调
///
/// 当前 PksDb 的 `StorageBackend` 写路径已经支持并发（内部有锁），
/// 简单把 Apply 拆成多线程调用是安全的。完整版需引入依赖图分析。
pub struct ParallelApplier {
    /// 底层状态机（按序 Apply）
    inner: Arc<dyn RaftStateMachine>,
    /// 下一个待 Apply 的 index
    next_to_apply: AtomicU64,
    /// pending 队列（hole 后到达的日志）
    pending: Mutex<std::collections::BTreeMap<u64, super::types::RaftLogEntry>>,
    /// 乱序 Apply 统计
    stats: ParallelStats,
}

/// 乱序 Apply 统计
#[derive(Debug, Default)]
struct ParallelStats {
    /// 立即 Apply 次数（无 hole）
    immediate: AtomicU64,
    /// 缓冲到 pending 的次数（hole）
    buffered: AtomicU64,
    /// 从 pending drain 的次数
    drained: AtomicU64,
}

impl ParallelApplier {
    pub fn new(inner: Arc<dyn RaftStateMachine>) -> Self {
        let next = inner.last_applied().index + 1;
        Self {
            inner,
            next_to_apply: AtomicU64::new(next),
            pending: Mutex::new(std::collections::BTreeMap::new()),
            stats: ParallelStats::default(),
        }
    }

    /// 提交一条日志到 Apply 队列
    ///
    /// - 立即可 Apply（index == next）→ 同步 Apply
    /// - 需等待前置 → 放入 pending
    /// - 重复 → 跳过
    pub fn submit(&self, entry: &super::types::RaftLogEntry) -> PksResult<()> {
        let next = self.next_to_apply.load(Ordering::Acquire);

        if entry.index < next {
            // 已 Apply 过（重复或乱序到达的旧日志）
            tracing::trace!(
                index = entry.index,
                next,
                "ParallelApplier: 跳过已 Apply 日志"
            );
            return Ok(());
        }

        if entry.index == next {
            // 立即 Apply
            self.stats.immediate.fetch_add(1, Ordering::Relaxed);
            self.apply_one(entry)?;
            self.drain_pending()?;
        } else {
            // Hole：index > next，缓冲到 pending
            self.stats.buffered.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                index = entry.index,
                next,
                "ParallelApplier: hole 检测，缓冲到 pending"
            );
            let mut pending = self.pending.lock();
            pending.insert(entry.index, entry.clone());
        }

        Ok(())
    }

    /// Apply 单条日志（带幂等保护）
    fn apply_one(&self, entry: &super::types::RaftLogEntry) -> PksResult<()> {
        self.inner.apply(entry)?;
        self.next_to_apply.store(entry.index + 1, Ordering::Release);
        Ok(())
    }

    /// 从 pending 中连续 drain 出可 Apply 的日志
    fn drain_pending(&self) -> PksResult<()> {
        loop {
            let next = self.next_to_apply.load(Ordering::Acquire);
            let mut pending = self.pending.lock();

            match pending.remove(&next) {
                Some(entry) => {
                    drop(pending);
                    self.stats.drained.fetch_add(1, Ordering::Relaxed);
                    self.apply_one(&entry)?;
                }
                None => return Ok(()),
            }
        }
    }

    /// 当前已 Apply 的最大 index（内部方法）
    pub fn applied_position(&self) -> AppliedPosition {
        let next = self.next_to_apply.load(Ordering::Acquire);
        AppliedPosition {
            term: 0, // 简化：不追踪 term
            index: next.saturating_sub(1),
        }
    }

    /// pending 队列大小（用于监控）
    pub fn pending_len(&self) -> usize {
        self.pending.lock().len()
    }

    /// 统计信息快照
    pub fn stats(&self) -> (u64, u64, u64) {
        (
            self.stats.immediate.load(Ordering::Relaxed),
            self.stats.buffered.load(Ordering::Relaxed),
            self.stats.drained.load(Ordering::Relaxed),
        )
    }
}

impl RaftStateMachine for ParallelApplier {
    fn apply(&self, entry: &super::types::RaftLogEntry) -> PksResult<()> {
        // 委托给 submit（带 hole 处理 + drain）
        self.submit(entry)
    }

    fn create_snapshot(&self) -> PksResult<Snapshot> {
        self.inner.create_snapshot()
    }

    fn restore_snapshot(&self, snapshot: &Snapshot) -> PksResult<()> {
        self.inner.restore_snapshot(snapshot)?;
        // 恢复后重置 next_to_apply
        let pos = snapshot.last_included_index;
        self.next_to_apply.store(pos + 1, Ordering::Release);
        self.pending.lock().clear();
        Ok(())
    }

    fn last_applied(&self) -> AppliedPosition {
        self.applied_position()
    }

    fn recover_from_wal(&self, entries: &[WalEntry]) -> usize {
        // 顺序恢复（避免乱序恢复的复杂性）
        self.inner.recover_from_wal(entries)
    }
}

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
    applied_indices: parking_lot::Mutex<std::collections::HashSet<(u64, u64)>>,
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

impl PksDbStateMachine {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            applied_term: AtomicU64::new(0),
            applied_index: AtomicU64::new(0),
            applied_indices: parking_lot::Mutex::new(std::collections::HashSet::new()),
            invalidate_hook: parking_lot::Mutex::new(None),
            shard_config_hook: parking_lot::Mutex::new(None),
            table_generations: parking_lot::Mutex::new(None),
            // 🟠-2: 快照冻结锁初始化为未锁定
            snapshot_freeze: parking_lot::Mutex::new(()),
            apply_hook_registry: parking_lot::Mutex::new(None),
            acl_change_hook: parking_lot::Mutex::new(None),
            entity_graph: parking_lot::Mutex::new(None),
        }
    }

    /// 注入缓存失效回调（Leader + Follower 都经 apply_wal_entry 触发，保证跨节点失效）。
    pub fn set_invalidate_hook<F>(&self, hook: F)
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        *self.invalidate_hook.lock() = Some(Box::new(hook));
    }

    /// 注入分片配置变更回调（apply ShardConfigChange 时触发，runtime 切路由 + rebuild）。
    pub fn set_shard_config_hook<F>(&self, hook: F)
    where
        F: Fn(&super::shard_router::ShardConfig, &super::shard_router::ShardMap)
            + Send
            + Sync
            + 'static,
    {
        *self.shard_config_hook.lock() = Some(Box::new(hook));
    }

    /// 注入共享表版本号 map（Bug 2：snapshot 恢复后清空+重初始化所需）。
    pub fn set_table_generations(&self, gens: Arc<dashmap::DashMap<String, Arc<AtomicU64>>>) {
        *self.table_generations.lock() = Some(gens);
    }

    /// 统一钩子体系：注入 `HookRegistry`（节点前/后挂载点，Leader+Follower 都触发）。
    /// 不设置则跳过。
    pub fn set_apply_hook_registry(&self, reg: Arc<crate::hooks::HookRegistry>) {
        *self.apply_hook_registry.lock() = Some(reg);
    }

    /// P3-4：注入共享 RoleRegistry 引用（ACL 变更经 Raft apply 后即时生效）。
    ///
    /// 在 `PksDbBuilder::build()` 中与 `RbacAuthorizer` 共享同一 `Arc<RoleRegistry>` 实例。
    pub fn set_role_registry(&self, registry: Arc<crate::auth::rbac::RoleRegistry>) {
        *self.acl_change_hook.lock() = Some(registry);
    }

    /// CR-2026-09-08-P15：注入 PksDb 实例级 entity_graph（engine 装配调用）。
    /// DDL 复制 apply 时注册 schema，使 Follower 的 executor 能发现复制来的表。
    pub fn set_entity_graph(
        &self,
        graph: Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
    ) {
        *self.entity_graph.lock() = Some(graph);
    }

    /// 恢复 last_applied（从持久化文件加载）
    pub fn restore_applied(&self, pos: AppliedPosition) {
        self.applied_term.store(pos.term, Ordering::SeqCst);
        self.applied_index.store(pos.index, Ordering::SeqCst);
        // 快照恢复后，旧 applied_indices 全部作废（快照已含全部状态）
        self.applied_indices.lock().clear();
    }

    /// 从本地 WAL 日志重放恢复状态
    ///
    /// Follower 重启后调用。遍历 WAL 条目，逐条 apply 到存储引擎，
    /// 最终设置 `last_applied` 为最大 LSN。
    ///
    /// **注意**：此方法假设 WAL 条目已按 LSN 排序。
    /// 在 ARIES 恢复之后调用（Redo/Undo 已完成）。
    pub fn recover_from_wal_entries(&self, entries: &[WalEntry]) -> usize {
        let mut applied_count = 0;
        let mut max_lsn = 0u64;

        for entry in entries {
            // 跳过 Checkpoint 信号
            if matches!(entry.op_type, crate::storage::wal::WalOpType::Checkpoint)
                && entry.data.is_empty()
            {
                continue;
            }

            // 重放到存储引擎
            let raft_entry = RaftLogEntry {
                term: 0, // 重启时 term 未知，从 Leader 的 AppendEntries 学习
                index: entry.lsn.0,
                wal_entry: entry.clone(),
                membership: None,
            };

            if self.apply(&raft_entry).is_ok() {
                applied_count += 1;
                if entry.lsn.0 > max_lsn {
                    max_lsn = entry.lsn.0;
                }
            }
        }

        // 恢复 last_applied
        if max_lsn > 0 {
            self.restore_applied(AppliedPosition {
                term: 0,
                index: max_lsn,
            });
        }

        tracing::info!(applied_count, max_lsn, "从 WAL 重放恢复完成");

        applied_count
    }

    /// 将 WalEntry 应用到存储引擎
    ///
    /// 根据 `WalOpType` 分发到对应的 `StorageBackend` 方法。
    fn apply_wal_entry(&self, entry: &WalEntry) -> PksResult<()> {
        // 【统一钩子体系】节点前（before_node，Leader+Follower 都触发，不可短路，只读）。
        if let Some(reg) = self.apply_hook_registry.lock().as_ref() {
            let hctx = crate::hooks::HookCtx::from_entry(entry);
            reg.run_before_node(&hctx);
        }

        let mut is_dml = false;
        match entry.op_type {
            WalOpType::Insert | WalOpType::Update | WalOpType::Delete => {
                is_dml = true;
                self.apply_dml_entry(entry)?;
            }
            WalOpType::Commit => {
                self.storage.commit(&entry.txn_id.to_string())?;
            }
            WalOpType::Abort => {
                self.storage.rollback(&entry.txn_id.to_string())?;
            }
            WalOpType::Begin => {
                self.storage.begin(&entry.txn_id.to_string())?;
            }
            WalOpType::Checkpoint | WalOpType::CLR => {
                // Checkpoint/CLR 由 WAL 恢复引擎处理，状态机 Apply 时跳过
            }
            WalOpType::CreateTable => {
                // 🟠-2 修复：DDL 也需阻塞，防止 create_snapshot 的 list_tables→scan_raw
                // 窗口期发生表结构变更导致跨表快照不一致。
                let _freeze_guard = self.snapshot_freeze.lock();
                let entity: crate::entity::EntityDef = serde_json::from_slice(&entry.data)
                    .map_err(|e| {
                        crate::error::PksError::Internal(format!(
                            "CreateTable 反序列化 EntityDef 失败: {e}"
                        ))
                    })?;
                self.storage.create_table(&entity)?;
                // CR-2026-09-08-P15：同步注册 entity_graph（engine 装配了才生效）。
                // 幂等 insert：Follower 重放旧 DDL 不破坏现有注册。
                if let Some(graph) = self.entity_graph.lock().clone() {
                    graph.insert(entity.table_name.clone(), entity);
                }
            }
            WalOpType::DropTable => {
                // 不可变表保护（第三层防御）：分布式 WAL 回放也跳过不可变系统表，
                // 防止某节点 DropTable 日志把审计表删掉。保护一致性的核心约束。
                self.apply_drop_table(entry)?;
            }
            WalOpType::ColdBlockEviction => {
                // Cold tier eviction is handled by TieredStore + BlockPersistence;
                // the state machine does not need to replay it.
            }
            WalOpType::ShardConfigChange => {
                self.apply_shard_config_change(entry);
            }
            WalOpType::CreateRole => {
                self.apply_create_role(entry)?;
            }
            WalOpType::DropRole => {
                self.apply_drop_role(entry)?;
            }
            WalOpType::GrantPermission => {
                self.apply_grant_permission(entry)?;
            }
            WalOpType::RevokePermission => {
                self.apply_revoke_permission(entry)?;
            }
        }
        // 缓存中毒修复（Phase 2 分布式）：DML apply 后失效本地缓存 + 推进 generation。
        // Leader 本地 apply 与 Follower 复制 apply 都经此路径，跨节点失效天然成立。
        if is_dml && let Some(hook) = self.invalidate_hook.lock().as_ref() {
            hook(&entry.table);
        }

        // plan31 2.1：用户/凭证/角色系统表落地 → bump UserRegistry epoch。
        // 各节点（Leader 本地 apply 与 Follower 复制 apply 都经此路径）下次认证
        // 请求时懒重载，实现"改角色/禁用/吊销全集群即时生效"。ACL entry
        // （CreateRole/DropRole/Grant/Revoke，op 12-15）改的是内存角色表且 table
        // 字段不指向三系统表——单独判断，一并 bump 保持内存态与表持久态同步收敛。
        {
            let is_auth_table_dml = is_dml && {
                let t = entry.table.as_str();
                t == crate::auth::user_registry::SYS_USERS
                    || t == crate::auth::user_registry::SYS_CREDENTIALS
                    || t == crate::auth::user_registry::SYS_ROLES
            };
            let is_acl_op = matches!(
                entry.op_type,
                WalOpType::CreateRole
                    | WalOpType::DropRole
                    | WalOpType::GrantPermission
                    | WalOpType::RevokePermission
            );
            if is_auth_table_dml || is_acl_op {
                crate::auth::user_registry::bump_epoch();
            }
        }

        let result = Ok(());

        // 【统一钩子体系】节点后（after_node，Leader+Follower 都触发）。
        // 缓存失效/分片变更/ACL 变更/审计最终结果挂这（按 op_type 区分子事件）。
        if let Some(reg) = self.apply_hook_registry.lock().as_ref() {
            let hctx = crate::hooks::HookCtx::from_entry(entry);
            reg.run_after_node(&hctx, &result);
        }

        result
    }

    /// Apply Insert/Update/Delete（DML）。持 snapshot_freeze 锁，保证 create_snapshot
    /// 逐表 scan_raw 读到全量一致视图（🟠-2）。
    fn apply_dml_entry(&self, entry: &WalEntry) -> PksResult<()> {
        let _freeze_guard = self.snapshot_freeze.lock();
        match entry.op_type {
            WalOpType::Insert => {
                let values = decode_compact_values(&entry.data);
                self.storage
                    .insert_binary(&entry.table, entry.key, &values)?;
            }
            WalOpType::Update => {
                let values = decode_compact_values(&entry.data);
                self.storage
                    .update_binary(&entry.table, entry.key, &values)?;
            }
            WalOpType::Delete => {
                self.storage.delete_binary(&entry.table, entry.key)?;
            }
            _ => unreachable!("apply_dml_entry 仅处理 Insert/Update/Delete"),
        }
        Ok(())
    }

    /// Apply DropTable：不可变系统表保护（第三层防御）——分布式回放跳过不可变系统表，
    /// 防止某节点 DropTable 日志把审计表删掉。
    fn apply_drop_table(&self, entry: &WalEntry) -> PksResult<()> {
        if crate::protocol::system_tables::is_immutable_table(&entry.table) {
            tracing::warn!(
                table = %entry.table,
                "分布式回放跳过 drop_table：目标为不可变系统表"
            );
            return Ok(());
        }
        let _freeze_guard = self.snapshot_freeze.lock();
        self.storage.drop_table(&entry.table)?;
        // CR-2026-09-08-P15：同步注销 entity_graph（与 CreateTable 注册对称）
        if let Some(graph) = self.entity_graph.lock().clone() {
            graph.remove(&entry.table);
        }
        Ok(())
    }

    /// Apply ShardConfigChange：反序列化 (ShardConfig, ShardMap) → 回调 runtime 切路由。
    /// data = serde_json 序列化的 (ShardConfig, ShardMap) 元组。
    fn apply_shard_config_change(&self, entry: &WalEntry) {
        let Ok((config, map)): serde_json::Result<(
            super::shard_router::ShardConfig,
            super::shard_router::ShardMap,
        )> = serde_json::from_slice(&entry.data) else {
            tracing::warn!("ShardConfigChange 反序列化失败，跳过");
            return;
        };
        if let Some(hook) = self.shard_config_hook.lock().as_ref() {
            hook(&config, &map);
        } else {
            tracing::warn!(
                "ShardConfigChange apply 但无 shard_config_hook，路由未切换（单节点？）"
            );
        }
    }

    /// Apply CreateRole：反序列化 Role → registry.create_role。
    fn apply_create_role(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("CreateRole apply 但无 acl_change_hook，跳过");
            return Ok(());
        };
        let role: crate::auth::rbac::Role = serde_json::from_slice(&entry.data).map_err(|e| {
            crate::error::PksError::Internal(format!("CreateRole deserialization failed: {e}"))
        })?;
        registry.create_role(role)?;
        Ok(())
    }

    /// Apply DropRole：解码 role_name → registry.drop_role。
    fn apply_drop_role(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("DropRole apply 但无 acl_change_hook，跳过");
            return Ok(());
        };
        let role_name = String::from_utf8(entry.data.clone())
            .map_err(|e| crate::error::PksError::Internal(format!("DropRole decoding failed: {e}")))?;
        registry.drop_role(&role_name)?;
        Ok(())
    }

    /// Apply GrantPermission：反序列化 (role_name, permission) → registry.grant_permission。
    fn apply_grant_permission(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("GrantPermission apply 但无 acl_change_hook，跳过");
            return Ok(());
        };
        let (role_name, permission): (String, crate::auth::rbac::Permission) =
            serde_json::from_slice(&entry.data).map_err(|e| {
                crate::error::PksError::Internal(format!("GrantPermission deserialization failed: {e}"))
            })?;
        registry.grant_permission(&role_name, permission.privilege, permission.resource)?;
        Ok(())
    }

    /// Apply RevokePermission：反序列化 (role_name, privilege, resource) → registry.revoke_permission。
    fn apply_revoke_permission(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("RevokePermission apply 但无 acl_change_hook，跳过");
            return Ok(());
        };
        let (role_name, privilege, resource): (
            String,
            crate::auth::rbac::Privilege,
            crate::auth::rbac::Resource,
        ) = serde_json::from_slice(&entry.data).map_err(|e| {
            crate::error::PksError::Internal(format!("RevokePermission deserialization failed: {e}"))
        })?;
        registry.revoke_permission(&role_name, privilege, &resource)?;
        Ok(())
    }
}

impl RaftStateMachine for PksDbStateMachine {
    fn apply(&self, entry: &RaftLogEntry) -> PksResult<()> {
        // 防止重复 apply（精确去重）。
        //
        // 此前用高水位 `entry.index <= applied_index` 判重，在并发 replicate_batch
        // 场景下会误杀：index=6 的线程先 apply 后，index=2 的线程发现 `2 <= 6`
        // 就静默跳过 → 数据丢失。改用 HashSet 精确记录每个已 apply 的 index，
        // 与 apply 顺序无关（CheckPoint/CLR 等空 op 也记录，防重复消耗）。
        //
        // CR-2026-09-06-E3：幂等键从 index 扩为 (index, term)。
        // 日志分叉场景（Leader 崩溃后新 Leader 以不同 term 重发同一 index 的
        // 条目），Follower truncate_divergent_entries 截断了日志，但状态机
        // 无法回滚已 apply 的旧 term 条目；若仍按 index 判重，新 term 条目
        // 会被跳过 → 该副本状态机永久缺失该条目（State Machine Safety 违例，
        // 副本静默分叉）。键入 (index, term) 后，不同 term 的重发会被重新
        // apply（同 key last-write-wins，与 Leader 终态一致）。
        // 内存代价：(u64,u64) 16 字节 vs 原 u64 8 字节，快照恢复时清空重建。
        {
            let mut applied = self.applied_indices.lock();
            if !applied.insert((entry.index, entry.term)) {
                tracing::debug!(
                    index = entry.index,
                    term = entry.term,
                    "跳过已 Apply 的日志条目（幂等保护）"
                );
                return Ok(());
            }
        }

        // Apply WalEntry 到存储引擎
        self.apply_wal_entry(&entry.wal_entry)?;

        // 更新 last_applied（高水位，仍用于 snapshot/restore 的快位置）
        self.applied_term.store(entry.term, Ordering::SeqCst);
        self.applied_index.store(entry.index, Ordering::SeqCst);

        Ok(())
    }

    fn create_snapshot(&self) -> PksResult<Snapshot> {
        let index = self.applied_index.load(Ordering::SeqCst);
        let term = self.applied_term.load(Ordering::SeqCst);

        // 🟠-2 修复：快照生成期间冻结 storage 写入，保证全表 scan_raw 读到同一逻辑时间点。
        // create_snapshot 频率低（日志压缩时触发），持有时间 ~scan 全表耗时（秒级）。
        // 正常 DML apply 每次仅短暂持锁（单次 insert/update/delete），开销可忽略。
        let _freeze_guard = self.snapshot_freeze.lock();

        // 序列化全表数据为二进制快照
        // 格式：[table_count: u32] [对每个表: name_len(u32) name(utf8) row_count(u32) [key(i64) val_len(u32) val(bytes)]...]
        let mut data = Vec::new();
        let tables = self.storage.list_tables()?;

        data.extend_from_slice(&(tables.len() as u32).to_le_bytes());
        for table in &tables {
            let name_bytes = table.as_bytes();
            data.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(name_bytes);

            let rows = self.storage.scan_raw(table)?;
            data.extend_from_slice(&(rows.len() as u32).to_le_bytes());
            for (key, val) in &rows {
                data.extend_from_slice(&key.to_le_bytes());
                data.extend_from_slice(&(val.len() as u32).to_le_bytes());
                data.extend_from_slice(val);
            }
        }

        tracing::info!(
            tables = tables.len(),
            bytes = data.len(),
            index,
            term,
            "快照创建完成"
        );

        Ok(Snapshot {
            last_included_index: index,
            last_included_term: term,
            data,
        })
    }

    fn restore_snapshot(&self, snapshot: &Snapshot) -> PksResult<()> {
        if snapshot.data.is_empty() {
            // 空快照：只恢复 last_applied
            self.restore_applied(AppliedPosition {
                term: snapshot.last_included_term,
                index: snapshot.last_included_index,
            });
            return Ok(());
        }

        let data = &snapshot.data[..];
        let mut pos = 0;

        fn read_u32(data: &[u8], pos: &mut usize) -> PksResult<u32> {
            if *pos + 4 > data.len() {
                return Err(crate::error::PksError::Internal("snapshot data truncated: u32".into()));
            }
            let v =
                u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
            *pos += 4;
            Ok(v)
        }

        fn read_i64(data: &[u8], pos: &mut usize) -> PksResult<i64> {
            if *pos + 8 > data.len() {
                return Err(crate::error::PksError::Internal("snapshot data truncated: i64".into()));
            }
            let v = i64::from_le_bytes([
                data[*pos],
                data[*pos + 1],
                data[*pos + 2],
                data[*pos + 3],
                data[*pos + 4],
                data[*pos + 5],
                data[*pos + 6],
                data[*pos + 7],
            ]);
            *pos += 8;
            Ok(v)
        }

        let table_count = read_u32(data, &mut pos)?;
        // 安全修复：table_count 来自网络（Raft 对端快照），未封顶时恶意/损坏的
        // 快照可声称 table_count = u32::MAX，在首次截断前空转 ~43 亿次循环。
        // 实际表名/行数读取有截断守卫会提前退出，这里补齐顶层对称校验省 CPU。
        const MAX_SNAPSHOT_TABLES: u32 = 1_000_000;
        if table_count > MAX_SNAPSHOT_TABLES {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "快照声明 {} 个表，超过上限 {}（拒绝 CPU 耗尽）",
                table_count, MAX_SNAPSHOT_TABLES
            )));
        }
        // Bug 2 修复：收集快照中的表名，用于后续重初始化 generation。
        // 不能用 list_tables()——快照可能含 row_count=0 的表（insert_binary 未调用
        // → namespace 未创建 → list_tables 漏掉这些表 → generation 重初始化丢失）。
        let mut snapshot_tables: Vec<String> = Vec::with_capacity(table_count as usize);
        for _ in 0..table_count {
            let name_len = read_u32(data, &mut pos)? as usize;
            if pos + name_len > data.len() {
                return Err(crate::error::PksError::Internal(
                    "快照数据截断: 表名".into(),
                ));
            }
            let table = std::str::from_utf8(&data[pos..pos + name_len])
                .map_err(|e| crate::error::PksError::Internal(format!("table name UTF-8 error: {}", e)))?
                .to_string();
            pos += name_len;
            snapshot_tables.push(table.clone());

            let row_count = read_u32(data, &mut pos)?;
            // 🟠-17.11 修复：row_count 来自网络快照，无上限时恶意快照传 u32::MAX
            // → ~4.3G 次循环 insert_binary 导致 CPU 耗尽 DoS。
            // table_count 已有 100 万上限，此处对 row_count 加 1 亿/表上限。
            const MAX_SNAPSHOT_ROWS_PER_TABLE: u32 = 100_000_000;
            if row_count > MAX_SNAPSHOT_ROWS_PER_TABLE {
                return Err(crate::error::PksError::CapacityExceeded(format!(
                    "快照声明表 {} 有 {} 行，超过上限 {}（拒绝 CPU 耗尽）",
                    table, row_count, MAX_SNAPSHOT_ROWS_PER_TABLE
                )));
            }
            for _ in 0..row_count {
                let key = read_i64(data, &mut pos)?;
                let val_len = read_u32(data, &mut pos)? as usize;
                if pos + val_len > data.len() {
                    return Err(crate::error::PksError::Internal(
                        "快照数据截断: 行数据".into(),
                    ));
                }
                let val = data[pos..pos + val_len].to_vec();
                pos += val_len;

                // 反序列化 CompactValue 并写入存储
                let mut values = Vec::new();
                let mut remaining = &val[..];
                while let Some((cv, consumed)) =
                    crate::storage::binary_codec::decoding::decode_value_from_bytes(remaining)
                {
                    values.push(cv);
                    remaining = &remaining[consumed..];
                }
                self.storage.insert_binary(&table, key, &values)?;
            }
        }

        self.restore_applied(AppliedPosition {
            term: snapshot.last_included_term,
            index: snapshot.last_included_index,
        });

        // Bug 2 补全（snapshot→generation 联动）：Snapshot 恢复后清空并重初始化
        // 所有表的 generation。这使该节点内存中残留的旧缓存条目无法通过 generation
        // 校验（任何读旧 generation 的缓存都会 mismatch 而失效），防止 Snapshot 前
        // 的过期缓存数据在恢复后返回（缓存中毒）。clear() 由 DashMap 保证原子性。
        // 用 clear 而非"递增现有项"：避免已删除表的残留 generation 条目漏网。
        //
        // 表名来源：从快照解析的 snapshot_tables（包含 row_count=0 的空表），
        // 而非 list_tables()——后者只返回已注册 namespace，空表未 insert_binary
        // → namespace 不存在 → 漏初始化 generation。
        if let Some(gens) = self.table_generations.lock().clone() {
            gens.clear();
            for table in &snapshot_tables {
                gens.insert(table.clone(), Arc::new(AtomicU64::new(1)));
            }
            tracing::info!(
                table_count = snapshot_tables.len(),
                "快照恢复后已重置 table_generations（清空+重初始化）"
            );
        }

        tracing::info!(
            index = snapshot.last_included_index,
            term = snapshot.last_included_term,
            bytes = snapshot.data.len(),
            "快照恢复完成"
        );

        Ok(())
    }

    fn last_applied(&self) -> AppliedPosition {
        AppliedPosition {
            term: self.applied_term.load(Ordering::SeqCst),
            index: self.applied_index.load(Ordering::SeqCst),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    // 测试用 mock 存储后端
    struct MockStorage;

    impl StorageBackend for MockStorage {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _path: &std::path::Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _entity: &crate::entity::EntityDef) -> PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _table: &str) -> PksResult<()> {
            Ok(())
        }
        fn insert_binary(
            &self,
            _table: &str,
            _key: i64,
            _values: &[crate::storage::pks_backend::CompactValue],
        ) -> PksResult<()> {
            Ok(())
        }
        fn get_raw(&self, _table: &str, _key: i64) -> PksResult<Option<std::sync::Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(
            &self,
            _table: &str,
            _key: i64,
        ) -> PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {
            Ok(None)
        }
        fn update_binary(
            &self,
            _table: &str,
            _key: i64,
            _updates: &[crate::storage::pks_backend::CompactValue],
        ) -> PksResult<()> {
            Ok(())
        }
        fn update(
            &self,
            _table: &str,
            _key: i64,
            _values: std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn update_atomic(
            &self,
            _table: &str,
            _key: i64,
            _atomic_data: &std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn delete_binary(&self, _table: &str, _key: i64) -> PksResult<()> {
            Ok(())
        }
        fn scan_raw(&self, _table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(Vec::new())
        }
        fn scan(&self, _table: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_projected(
            &self,
            _table: &str,
            _fields: &[String],
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_filtered(
            &self,
            _table: &str,
            _filters: &std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_range(
            &self,
            _table: &str,
            _start: i64,
            _end: i64,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn count(&self, _table: &str) -> PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> PksResult<()> {
            Ok(())
        }
        fn begin(&self, _txn_id: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
            Ok(crate::storage::pks_backend::Transaction {
                txn_id: _txn_id.to_string(),
                status: crate::storage::pks_backend::TransactionStatus::Active,
                snapshot: std::collections::HashMap::new(),
                begin_ts: 0,
                commit_ts: None,
            })
        }
        fn commit(&self, _txn_id: &str) -> PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _txn_id: &str) -> PksResult<()> {
            Ok(())
        }
        fn rename_table(&self, _old_name: &str, _new_name: &str) -> PksResult<()> {
            Ok(())
        }
    }

    // ═══════════════════════════════════════════════════════════════════════════
    // apply_wal_entry 分支覆盖补强（345→目标 70%+）
    // ═══════════════════════════════════════════════════════════════════════════

    /// 测试 Commit 分支
    #[test]
    fn state_machine_apply_commit() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(100),
            WalLsn(0),
            WalOpType::Commit,
            "test".into(),
            0,
            vec![],
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 Abort 分支
    #[test]
    fn state_machine_apply_abort() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(100),
            WalLsn(0),
            WalOpType::Abort,
            "test".into(),
            0,
            vec![],
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 Begin 分支
    #[test]
    fn state_machine_apply_begin() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(100),
            WalLsn(0),
            WalOpType::Begin,
            "test".into(),
            0,
            vec![],
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 CreateTable 分支
    #[test]
    fn state_machine_apply_create_table() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entity = crate::entity::EntityDef {
            table_name: "test_table".into(),
            ..Default::default()
        };
        let entity_json = serde_json::to_vec(&entity).unwrap();
        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::CreateTable,
            "test_table".into(),
            0,
            entity_json,
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 DropTable 分支（普通表）
    #[test]
    fn state_machine_apply_drop_table() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::DropTable,
            "test_table".into(),
            0,
            vec![],
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 Checkpoint 分支（应跳过）
    #[test]
    fn state_machine_apply_checkpoint() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Checkpoint,
            "".into(),
            0,
            vec![],
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 ColdBlockEviction 分支（应跳过）
    #[test]
    fn state_machine_apply_cold_block_eviction() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::ColdBlockEviction,
            "".into(),
            0,
            vec![],
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).unwrap();
    }

    /// 测试 recover_from_wal_entries 重放路径
    #[test]
    fn state_machine_recover_from_wal_entries() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entries = vec![
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t1".into(),
                1,
                vec![],
            ),
            WalEntry::new(
                WalLsn(2),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t2".into(),
                2,
                vec![],
            ),
            // Checkpoint 应被跳过
            WalEntry::new(
                WalLsn(3),
                TxnId(0),
                WalLsn(0),
                WalOpType::Checkpoint,
                "".into(),
                0,
                vec![],
            ),
        ];
        let count = sm.recover_from_wal_entries(&entries);
        assert_eq!(count, 2, "应跳过 Checkpoint");
        assert_eq!(sm.last_applied().index, 2);
    }

    #[test]
    fn state_machine_apply_advances_index() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = RaftLogEntry::new(
            1,
            1,
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                1,
                vec![],
            ),
        );
        sm.apply(&entry).unwrap();
        assert_eq!(sm.last_applied().index, 1);
        assert_eq!(sm.last_applied().term, 1);
    }

    #[test]
    fn state_machine_idempotent_apply() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        let entry = RaftLogEntry::new(
            1,
            5,
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                1,
                vec![],
            ),
        );
        sm.apply(&entry).unwrap();
        assert_eq!(sm.last_applied().index, 5);

        // 再次 apply 同一条 → 幂等跳过
        sm.apply(&entry).unwrap();
        assert_eq!(sm.last_applied().index, 5);
    }

    #[test]
    fn state_machine_snapshot_restore() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        // Apply 一些日志
        for i in 1..=10 {
            let entry = RaftLogEntry::new(
                1,
                i,
                WalEntry::new(
                    WalLsn(i),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    "test".into(),
                    i as i64,
                    vec![],
                ),
            );
            sm.apply(&entry).unwrap();
        }

        // 创建快照
        let snapshot = sm.create_snapshot().unwrap();
        assert_eq!(snapshot.last_included_index, 10);

        // 从快照恢复（新状态机）
        let sm2 = PksDbStateMachine::new(Arc::new(MockStorage) as Arc<dyn StorageBackend>);
        sm2.restore_snapshot(&snapshot).unwrap();
        assert_eq!(sm2.last_applied().index, 10);
    }

    // ─── ParallelApplier 测试（ParallelRaft Phase 3） ──────────────────

    fn make_parallel_applier() -> ParallelApplier {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let inner: Arc<dyn RaftStateMachine> = Arc::new(PksDbStateMachine::new(storage));
        ParallelApplier::new(inner)
    }

    #[test]
    fn parallel_applier_sequential_apply() {
        // 顺序提交 3 条日志，应立即 Apply
        let applier = make_parallel_applier();

        for i in 1..=3u64 {
            let entry = RaftLogEntry::new(
                1,
                i,
                WalEntry::new(
                    WalLsn(i),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    "test".into(),
                    i as i64,
                    vec![],
                ),
            );
            applier.submit(&entry).unwrap();
        }

        assert_eq!(applier.applied_position().index, 3);
        assert_eq!(applier.pending_len(), 0);

        let (immediate, buffered, drained) = applier.stats();
        assert_eq!(immediate, 3);
        assert_eq!(buffered, 0);
        assert_eq!(drained, 0);
    }

    #[test]
    fn parallel_applier_hole_buffering() {
        // 提交 index=1，然后跳到 index=3（hole）→ index=3 应进入 pending
        let applier = make_parallel_applier();

        let e1 = RaftLogEntry::new(
            1,
            1,
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                1,
                vec![],
            ),
        );
        applier.submit(&e1).unwrap();
        assert_eq!(applier.applied_position().index, 1);
        assert_eq!(applier.pending_len(), 0);

        // 提交 index=3（跳过 2）→ 应缓冲
        let e3 = RaftLogEntry::new(
            1,
            3,
            WalEntry::new(
                WalLsn(3),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                3,
                vec![],
            ),
        );
        applier.submit(&e3).unwrap();
        assert_eq!(applier.applied_position().index, 1); // 仍为 1
        assert_eq!(applier.pending_len(), 1); // index=3 在 pending

        // 提交 index=2 → 立即 Apply + drain index=3
        let e2 = RaftLogEntry::new(
            1,
            2,
            WalEntry::new(
                WalLsn(2),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                2,
                vec![],
            ),
        );
        applier.submit(&e2).unwrap();
        assert_eq!(applier.applied_position().index, 3); // 推进到 3
        assert_eq!(applier.pending_len(), 0); // pending 清空

        let (immediate, buffered, drained) = applier.stats();
        assert_eq!(immediate, 2); // index=1, 2 立即 Apply
        assert_eq!(buffered, 1); // index=3 缓冲
        assert_eq!(drained, 1); // index=3 从 pending drain
    }

    #[test]
    fn parallel_applier_idempotent() {
        // 重复提交同一条 → 跳过
        let applier = make_parallel_applier();

        let e1 = RaftLogEntry::new(
            1,
            1,
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                1,
                vec![],
            ),
        );
        applier.submit(&e1).unwrap();
        assert_eq!(applier.applied_position().index, 1);

        // 重复提交 → 幂等
        applier.submit(&e1).unwrap();
        assert_eq!(applier.applied_position().index, 1);

        let (immediate, _, _) = applier.stats();
        assert_eq!(immediate, 1); // 只统计一次
    }

    #[test]
    fn parallel_applier_multi_hole_chain() {
        // 复杂场景：1 → 5 → 3 → 2 → 4，验证最终全部 Apply
        let applier = make_parallel_applier();

        let entries: Vec<(u64, i64)> = vec![(1, 1), (5, 5), (3, 3), (2, 2), (4, 4)];

        for (idx, key) in &entries {
            let e = RaftLogEntry::new(
                1,
                *idx,
                WalEntry::new(
                    WalLsn(*idx),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    "test".into(),
                    *key,
                    vec![],
                ),
            );
            applier.submit(&e).unwrap();
        }

        assert_eq!(applier.applied_position().index, 5);
        assert_eq!(applier.pending_len(), 0);
    }

    // ═══════════════════════════════════════════════════════════════════════════
    // ACL apply 分支 + setter/hook 注入路径补强
    // ═══════════════════════════════════════════════════════════════════════════

    fn acl_entry(op: WalOpType, table: &str, data: Vec<u8>) -> RaftLogEntry {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let idx = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        RaftLogEntry::new(
            1,
            idx,
            WalEntry::new(WalLsn(idx), TxnId(0), WalLsn(0), op, table.into(), 0, data),
        )
    }

    /// CreateRole → RoleRegistry.create_role（注入 registry 后生效）
    #[test]
    fn state_machine_apply_create_role_with_registry() {
        use crate::auth::rbac::{Role, RoleRegistry};
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);
        let registry = Arc::new(RoleRegistry::default());
        sm.set_role_registry(registry.clone());

        let role = Role {
            name: "writer".into(),
            permissions: vec![],
            is_builtin: false,
        };
        let data = serde_json::to_vec(&role).unwrap();
        sm.apply(&acl_entry(WalOpType::CreateRole, "", data)).unwrap();
        assert!(registry.get("writer").is_some(), "CreateRole apply 后角色应注册");
    }

    /// CreateRole 无 registry → 跳过（Ok，不报错）
    #[test]
    fn state_machine_apply_create_role_no_registry_skip() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        use crate::auth::rbac::Role;
        let role = Role {
            name: "writer".into(),
            permissions: vec![],
            is_builtin: false,
        };
        let data = serde_json::to_vec(&role).unwrap();
        sm.apply(&acl_entry(WalOpType::CreateRole, "", data)).unwrap();
    }

    /// DropRole → registry.drop_role
    #[test]
    fn state_machine_apply_drop_role_with_registry() {
        use crate::auth::rbac::{Role, RoleRegistry};
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);
        let registry = Arc::new(RoleRegistry::default());
        sm.set_role_registry(registry.clone());

        registry
            .create_role(Role {
                name: "temp".into(),
                permissions: vec![],
                is_builtin: false,
            })
            .unwrap();
        sm.apply(&acl_entry(WalOpType::DropRole, "", b"temp".to_vec()))
            .unwrap();
        assert!(registry.get("temp").is_none(), "DropRole apply 后角色应移除");
    }

    /// GrantPermission / RevokePermission → registry 授权链
    #[test]
    fn state_machine_apply_grant_revoke_permission() {
        use crate::auth::rbac::{Permission, Privilege, Resource, Role, RoleRegistry};
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);
        let registry = Arc::new(RoleRegistry::default());
        sm.set_role_registry(registry.clone());

        registry
            .create_role(Role {
                name: "app".into(),
                permissions: vec![],
                is_builtin: false,
            })
            .unwrap();

        // Grant：(role_name, Permission)
        let perm = Permission {
            privilege: Privilege::Select,
            resource: Resource::Table("t1".into()),
            grantable: false,
        };
        let grant_data = serde_json::to_vec(&("app".to_string(), perm)).unwrap();
        sm.apply(&acl_entry(WalOpType::GrantPermission, "", grant_data))
            .unwrap();
        let granted = registry.get("app").unwrap();
        assert_eq!(granted.permissions.len(), 1, "Grant apply 后应有 1 条权限");

        // Revoke：(role_name, Privilege, Resource)
        let revoke_data =
            serde_json::to_vec(&("app".to_string(), Privilege::Select, Resource::Table("t1".into())))
                .unwrap();
        sm.apply(&acl_entry(WalOpType::RevokePermission, "", revoke_data))
            .unwrap();
        let revoked = registry.get("app").unwrap();
        assert_eq!(revoked.permissions.len(), 0, "Revoke apply 后权限应收回");
    }

    /// ShardConfigChange → shard_config_hook 回调（注入后生效；未注入仅 warn）
    #[test]
    fn state_machine_apply_shard_config_change() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);

        // 未注入 hook：不 panic、路由未切换（warn 分支）
        let bad = acl_entry(WalOpType::ShardConfigChange, "", vec![0xFF; 8]);
        sm.apply(&bad).unwrap(); // 反序列化失败 → warn 跳过

        // 注入 hook + 合法 payload：回调应触发
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fired2 = fired.clone();
        sm.set_shard_config_hook(move |_cfg, _map| {
            fired2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });

        let config = super::super::shard_router::ShardConfig::default();
        let map = super::super::shard_router::ShardMap::default();
        let data = serde_json::to_vec(&(config, map)).unwrap();
        sm.apply(&acl_entry(WalOpType::ShardConfigChange, "", data))
            .unwrap();
        assert_eq!(
            fired.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "ShardConfigChange apply 应触发 hook 回调"
        );
    }

    /// entity_graph 注册/注销（CreateTable/DropTable 联动）
    #[test]
    fn state_machine_apply_ddl_entity_graph_sync() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);
        let graph: Arc<dashmap::DashMap<String, crate::entity::EntityDef>> =
            Arc::new(dashmap::DashMap::new());
        sm.set_entity_graph(graph.clone());

        let entity = crate::entity::EntityDef {
            table_name: "graph_t".into(),
            ..Default::default()
        };
        let data = serde_json::to_vec(&entity).unwrap();
        sm.apply(&acl_entry(WalOpType::CreateTable, "graph_t", data))
            .unwrap();
        assert!(graph.contains_key("graph_t"), "CreateTable apply 后 graph 应注册");

        sm.apply(&acl_entry(WalOpType::DropTable, "graph_t", vec![]))
            .unwrap();
        assert!(
            !graph.contains_key("graph_t"),
            "DropTable apply 后 graph 应注销"
        );
    }

    /// apply_hook_registry 注入：before_node/after_node 挂载点触发
    #[test]
    fn state_machine_apply_with_hook_registry() {
        use crate::hooks::HookRegistry;
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);
        sm.set_apply_hook_registry(Arc::new(HookRegistry::new()));

        let entry = RaftLogEntry::new(
            1,
            1,
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                1,
                vec![],
            ),
        );
        sm.apply(&entry).unwrap();
    }

    /// ParallelApplier trait 方法透传（restore_snapshot / recover_from_wal）
    #[test]
    fn parallel_applier_trait_passthrough() {
        use super::RaftStateMachine;
        let applier = make_parallel_applier();

        // create_snapshot / last_applied 经 trait 直调
        let snap = applier.create_snapshot().unwrap();
        applier.restore_snapshot(&snap).unwrap();
        assert_eq!(applier.last_applied().index, snap.last_included_index);

        // recover_from_wal 透传 inner
        let entries = vec![WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![],
        )];
        let n = applier.recover_from_wal(&entries);
        assert_eq!(n, 0, "inner MockStorage 状态机 recover 语义：无 WAL 可恢复");
    }

    /// set_invalidate_hook：DML apply 后缓存失效回调触发
    #[test]
    fn state_machine_dml_invalidates_cache_via_hook() {
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = PksDbStateMachine::new(storage);
        let invalidated = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let sink = invalidated.clone();
        sm.set_invalidate_hook(move |table: &str| {
            sink.lock().push(table.to_string());
        });

        sm.apply(&acl_entry(WalOpType::Insert, "cache_t", vec![])).unwrap();
        sm.apply(&acl_entry(WalOpType::Delete, "cache_t", vec![])).unwrap();
        assert_eq!(
            *invalidated.lock(),
            vec!["cache_t".to_string(), "cache_t".to_string()],
            "Insert/Delete apply 都应触发失效回调"
        );
    }
}
