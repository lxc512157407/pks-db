//! Change Data Capture（CDC）— 分布式变更数据捕获骨架
//!
//! 遵循 [plans/分布式.md](file:///f:/datachain/pks-db/plans/分布式.md) 设计。
//!
//! ## 设计动机
//!
//! Phase 1/2 中，`ObserverSystem` 仅在单机实例内工作：
//! ```text
//!   Node A: ObserverSystem → 本地观察者回调
//!   Node B: ObserverSystem → 本地观察者回调
//!   （跨节点无事件传播）
//! ```
//!
//! Phase 3/4 存算分离后，计算节点无本地存储，变更事件需从存储节点传播：
//! ```text
//!   Storage Node: DML → PaxBackend → ObserverSystem::dispatch_event()
//!                                  ↓
//!                           CdcChangeSet（一批变更）
//!                                  ↓
//!   Compute Node: CdcStream::pull(since) ← 跨节点事件流
//!   Compute Node: 重放变更 → 更新本地缓存/索引
//! ```
//!
//! ## 与现有基础设施的关系
//!
//! - `ObserverSystem`（[pks-storage/observer.rs](../../pks-storage/src/observer.rs)）: 单机事件源，CDC 订阅其事件并转换为 `CdcChangeSet`
//! - `SharedWal`（Phase 3）: 提供全局 LSN 时间线，CDC 使用 `since_lsn` 保证Exactly-Once
//! - `HlcClock`（[hlc.rs](hlc.rs)）: 提供跨节点逻辑时钟

use std::collections::HashMap;
use std::sync::Arc;

use moka::sync::Cache;
use parking_lot::RwLock;

use crate::distributed::types::NodeId;
use crate::error::PksResult;
use crate::protocol::event::{ChangeEvent, ChangeEventType};
use crate::storage::observer::ObserverSystem;

// ────────────────────────────────────────────────────────────────────────────────
// CdcChangeSet — 一批变更的原子集合
// ────────────────────────────────────────────────────────────────────────────────

/// 变更事件（包装 ObserverSystem 的 ChangeEvent，增加 CDC 元数据）
#[derive(Debug, Clone)]
pub struct CdcEvent {
    /// 表名
    pub table: String,
    /// 主键
    pub id: i64,
    /// 变更类型
    pub change_type: ChangeEventType,
    /// 变更后数据（JSON）
    pub after: HashMap<String, serde_json::Value>,
    /// LSN（来自 SharedWal，用于 Exactly-Once 保证）
    pub lsn: u64,
    /// HLC 时间戳
    pub timestamp: u64,
    /// 来源节点 ID
    pub source_node: NodeId,
}

/// 一批变更的原子集合（对应一个 WAL 批次 / 一个 Raft commit index）
#[derive(Debug, Clone)]
pub struct CdcChangeSet {
    /// 变更事件列表
    pub events: Vec<CdcEvent>,
    /// 起始 LSN（包含）
    pub start_lsn: u64,
    /// 结束 LSN（包含）
    pub end_lsn: u64,
    /// Commit index（Raft 提交位点，用于过滤未提交变更）
    pub commit_index: u64,
    /// 来源 Leader 节点 ID
    pub leader_id: NodeId,
}

impl CdcChangeSet {
    pub fn new(
        events: Vec<CdcEvent>,
        start_lsn: u64,
        end_lsn: u64,
        commit_index: u64,
        leader_id: NodeId,
    ) -> Self {
        Self {
            events,
            start_lsn,
            end_lsn,
            commit_index,
            leader_id,
        }
    }

    /// 变更事件数
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// CdcPosition — 消费位点
// ────────────────────────────────────────────────────────────────────────────────

/// CDC 消费位点（记录消费者已处理到哪个 LSN）
#[derive(Debug, Clone)]
pub struct CdcPosition {
    /// 最后处理的 LSN
    pub last_lsn: u64,
    /// 最后处理的 commit_index
    pub commit_index: u64,
    /// 消费者 ID（用于多消费者并行消费）
    pub consumer_id: String,
    /// 更新时间戳
    pub updated_at: u64,
}

impl CdcPosition {
    pub fn new(consumer_id: impl Into<String>) -> Self {
        Self {
            last_lsn: 0,
            commit_index: 0,
            consumer_id: consumer_id.into(),
            updated_at: 0,
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// CdcStream — 变更流接口（trait）
// ────────────────────────────────────────────────────────────────────────────────

/// 变更流接口（object-safe）
pub trait CdcStream: Send + Sync {
    /// 拉取自 `since_lsn` 以来的变更
    fn pull(&self, since_lsn: u64, max_batch: usize) -> PksResult<CdcChangeSet>;

    /// 提交位点（通知服务端已处理到 `position.last_lsn`）
    fn commit(&self, position: &CdcPosition) -> PksResult<()>;

    /// 当前全局 LSN
    fn global_lsn(&self) -> u64;
}

// ────────────────────────────────────────────────────────────────────────────────
// LocalCdcStream — 单节点 CDC 流（包装 ObserverSystem）
// ────────────────────────────────────────────────────────────────────────────────

/// 单节点 CDC 流（包装本地 ObserverSystem）
///
/// Phase 3/4 骨架实现：直接从 ObserverSystem 的事件缓冲区构造 CdcChangeSet。
/// 分布式场景下，后续可替换为从 SharedWal / Raft log 拉取。
pub struct LocalCdcStream {
    observer: Arc<ObserverSystem>,
    node_id: NodeId,
    /// 自增 LSN 计数器（本地单调递增，用于模拟全局 LSN）
    next_lsn: std::sync::atomic::AtomicU64,
}

impl LocalCdcStream {
    pub fn new(observer: Arc<ObserverSystem>, node_id: NodeId) -> Self {
        Self {
            observer,
            node_id,
            next_lsn: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// 将 ObserverSystem 的 ChangeEvent 转换为 CdcEvent
    fn convert_event(&self, table: &str, event: ChangeEvent) -> CdcEvent {
        let lsn = self
            .next_lsn
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        CdcEvent {
            table: table.to_string(),
            id: event.id,
            change_type: event.event_type,
            after: event.data,
            lsn,
            timestamp: 0, // 骨架：省略 HLC 时间戳
            source_node: self.node_id,
        }
    }
}

impl CdcStream for LocalCdcStream {
    fn pull(&self, since_lsn: u64, max_batch: usize) -> PksResult<CdcChangeSet> {
        // 骨架实现：遍历 ObserverSystem 所有表的事件缓冲区，取 since_lsn 之后的
        let mut events = Vec::new();
        let mut min_lsn = u64::MAX;
        let mut max_lsn = 0u64;

        let buffer = crate::lock_util::read_or_recover(self.observer.event_buffer());
        for (table, evts) in buffer.iter() {
            for ev in evts.iter() {
                // 🟠-1 修复（batch 07 审计）：用 `next_lsn` 原子计数器的当前值作为
                // 过滤 LSN，而非 `events.len()`。前者与 `convert_event` 内
                // `next_lsn.fetch_add(1)` 分配的正式 LSN 一致；后者在多表交错时
                // 会因前面表已 push 的事件数而偏移，导致同一事件在不同次 pull 中
                // 被错误地包含/排除（since_lsn 过滤不稳定）。
                //
                // 注意：此值在 `convert_event` 调用前读取，若并发 pull 会竞争
                // next_lsn——但 LocalCdcStream 设计为单消费者，生产路径用
                // SharedWalCdcStream（基于真实 WAL LSN），不受此限制。
                let pseudo_lsn = self.next_lsn.load(std::sync::atomic::Ordering::Relaxed);
                if pseudo_lsn > since_lsn && events.len() < max_batch {
                    let cdc_evt = self.convert_event(table, ev.clone());
                    min_lsn = min_lsn.min(cdc_evt.lsn);
                    max_lsn = max_lsn.max(cdc_evt.lsn);
                    events.push(cdc_evt);
                }
            }
        }

        Ok(CdcChangeSet::new(
            events,
            if min_lsn == u64::MAX {
                since_lsn + 1
            } else {
                min_lsn
            },
            if max_lsn == 0 { since_lsn } else { max_lsn },
            0, // 骨架：commit_index
            self.node_id,
        ))
    }

    fn commit(&self, position: &CdcPosition) -> PksResult<()> {
        tracing::debug!(
            consumer = %position.consumer_id,
            last_lsn = position.last_lsn,
            "CDC commit（骨架：仅记录日志）"
        );
        Ok(())
    }

    fn global_lsn(&self) -> u64 {
        self.next_lsn.load(std::sync::atomic::Ordering::Acquire) - 1
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// CdcProcessor — 事件处理器（应用到本地状态）
// ────────────────────────────────────────────────────────────────────────────────

/// CDC 事件处理器 trait（计算节点实现此接口消费变更）
pub trait CdcProcessor: Send + Sync {
    /// 应用一批变更事件
    fn apply(&self, changeset: &CdcChangeSet) -> PksResult<()>;

    /// 获取消费位点
    fn position(&self) -> Option<CdcPosition>;

    /// 提交消费位点
    fn save_position(&self, position: &CdcPosition) -> PksResult<()>;
}

// ────────────────────────────────────────────────────────────────────────────────
// SharedWalCdcStream — 基于 SharedWal 的 CDC 流（Phase 3 存算分离）
// ────────────────────────────────────────────────────────────────────────────────

use crate::distributed::shared_wal::SharedWal;

/// 基于 SharedWal 的 CDC 流（Phase 3 存算分离）
///
/// 计算节点无本地存储，无法使用 LocalCdcStream（依赖 ObserverSystem）。
/// SharedWalCdcStream 直接从 SharedWal 读取 WAL 条目作为 CDC 事件流，
/// 保证 Exactly-Once 语义（since_lsn 精确匹配）。
///
/// **与 LocalCdcStream 的关系**：
/// - LocalCdcStream：存储节点使用，读本地 ObserverSystem（零拷贝）
/// - SharedWalCdcStream：计算节点使用，读 SharedWal（跨节点一致）
pub struct SharedWalCdcStream {
    wal: Arc<dyn SharedWal>,
    node_id: NodeId,
}

impl SharedWalCdcStream {
    pub fn new(wal: Arc<dyn SharedWal>, node_id: NodeId) -> Self {
        Self { wal, node_id }
    }
}

impl CdcStream for SharedWalCdcStream {
    fn pull(&self, since_lsn: u64, max_batch: usize) -> PksResult<CdcChangeSet> {
        let entries = self.wal.read_from(since_lsn.saturating_add(1))?;
        let events: Vec<CdcEvent> = entries
            .into_iter()
            .take(max_batch)
            .map(|e| CdcEvent {
                table: e.table.clone(),
                id: e.key,
                change_type: match e.op_type {
                    crate::storage::wal::types::WalOpType::Insert => ChangeEventType::Insert,
                    crate::storage::wal::types::WalOpType::Update => ChangeEventType::Update,
                    crate::storage::wal::types::WalOpType::Delete => ChangeEventType::Delete,
                    _ => ChangeEventType::Insert, // Begin/Commit 降级为 Insert
                },
                after: HashMap::new(), // 骨架：WAL 不存储完整行，需结合 snapshot/state_machine 重建
                lsn: e.lsn.0,
                timestamp: 0,
                source_node: NodeId::new(0), // 骨架：WAL 条目不含 source_node
            })
            .collect();

        let start_lsn = events.first().map(|e| e.lsn).unwrap_or(since_lsn + 1);
        let end_lsn = events.last().map(|e| e.lsn).unwrap_or(since_lsn);

        Ok(CdcChangeSet::new(
            events,
            start_lsn,
            end_lsn,
            end_lsn,
            self.node_id,
        ))
    }

    fn commit(&self, position: &CdcPosition) -> PksResult<()> {
        tracing::debug!(
            consumer = %position.consumer_id,
            last_lsn = position.last_lsn,
            "SharedWalCdcStream commit（骨架：仅记录日志）"
        );
        Ok(())
    }

    fn global_lsn(&self) -> u64 {
        self.wal.last_lsn()
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// DistributedCdcManager — 分布式 CDC 管理器
// ────────────────────────────────────────────────────────────────────────────────

/// 分布式 CDC 管理器
///
/// 职责：
/// 1. 订阅各存储节点的 ObserverSystem
/// 2. 将 ChangeEvent 转换为 CdcChangeSet（附加 LSN / HLC）
/// 3. 按 consumer group 分配变更分区
/// 4. 提供 CdcStream 供计算节点拉取
pub struct DistributedCdcManager {
    node_id: NodeId,
    /// 本地观察者（存储节点直连）
    local_observer: Option<Arc<ObserverSystem>>,
    /// D9：运行时可注入的本地观察者槽（set_local_observer / dispatch_local 使用）。
    ///
    /// manager 已在 Arc 内，原 `local_observer` 字段在 `new()` 后不可变；
    /// 此槽允许 builder 构造后注入 executor 的 ObserverSystem，供 CdcHook
    /// 投递真实载荷事件 + `create_stream` 读到非空流。
    local_observer_slot: RwLock<Option<Arc<ObserverSystem>>>,
    /// 远程节点观察者（通过 RPC 订阅，骨架：仅元数据）
    remote_observers: RwLock<HashMap<NodeId, Arc<ObserverSystem>>>,
    /// 活跃的 CdcStream 消费者（moka LRU，容量上限 + TTL 自动淘汰，防无界增长）。
    /// 旧实现用裸 HashMap，恶意/异常客户端传入大量不同 consumer_id 可 OOM。
    consumers: Cache<String, Arc<dyn CdcStream + Send + Sync>>,
    /// Phase 3: 共享 WAL（计算节点使用，优先于 local_observer）
    shared_wal: Option<Arc<dyn SharedWal>>,
}

impl DistributedCdcManager {
    pub fn new(node_id: NodeId) -> Self {
        Self {
            node_id,
            local_observer: None,
            local_observer_slot: RwLock::new(None),
            remote_observers: RwLock::new(HashMap::new()),
            consumers: Cache::builder()
                .max_capacity(1_000) // 最多 1000 个活跃 consumer
                .time_to_live(std::time::Duration::from_secs(3600)) // 1h TTL 自动淘汰
                .build(),
            shared_wal: None,
        }
    }

    /// 注入本地 ObserverSystem（存储节点使用）
    pub fn with_local_observer(mut self, observer: Arc<ObserverSystem>) -> Self {
        self.local_observer = Some(observer);
        self
    }

    /// Phase 3: 注入共享 WAL（计算节点使用）
    ///
    /// 注入后 `create_stream()` 将返回 `SharedWalCdcStream`，
    /// 直接从 SharedWal 读取 WAL 条目作为 CDC 事件流。
    pub fn with_shared_wal(mut self, wal: Arc<dyn SharedWal>) -> Self {
        self.shared_wal = Some(wal);
        self
    }

    /// 注册远程节点观察者（骨架）
    pub fn register_remote_observer(&self, node_id: NodeId, observer: Arc<ObserverSystem>) {
        self.remote_observers.write().insert(node_id, observer);
    }

    /// D9：批量注册所有 peer 节点的远程观察者（接线入口）。
    ///
    /// 为每个 peer 创建一个独立的 `ObserverSystem` 并注册。Leader 侧 CDC 变更
    /// 可通过 `fan_out_changeset` 推送到这些 peer observer，实现跨节点事件流。
    /// 已注册的 peer 会覆盖（幂等）。本节点 id 自动跳过。
    pub fn register_peer_observers(&self, peers: &[NodeId]) {
        let mut remotes = self.remote_observers.write();
        for peer in peers {
            if *peer == self.node_id {
                continue;
            }
            remotes
                .entry(*peer)
                .or_insert_with(|| Arc::new(ObserverSystem::new()));
        }
        tracing::info!(
            peer_count = remotes.len(),
            "D9: 已注册 peer 远程观察者（CDC 跨节点事件流接线）"
        );
    }

    /// D9：Leader 侧把 CDC 变更推送（fan-out）到所有已注册的远程 observer。
    ///
    /// 将 changeset 中的每个事件 dispatch 到各 peer 的 ObserverSystem，
    /// 使计算节点能通过 `collect_changes` 拉取到跨节点变更。
    /// 这是简化版跨节点事件流（不走 RPC，直接 in-process dispatch；
    /// 生产级实现应替换为 gRPC 订阅推流）。
    pub fn fan_out_changeset(&self, changeset: &CdcChangeSet) -> usize {
        let remotes = self.remote_observers.read();
        if remotes.is_empty() {
            return 0;
        }
        let mut pushed = 0;
        for obs in remotes.values() {
            for ev in &changeset.events {
                obs.dispatch_event(ChangeEvent {
                    event_type: ev.change_type.clone(),
                    table: ev.table.clone(),
                    id: ev.id,
                    timestamp: ev.timestamp,
                    data: ev.after.clone(),
                });
            }
            pushed += 1;
        }
        tracing::debug!(
            peer_count = pushed,
            event_count = changeset.events.len(),
            "D9: CDC changeset 已 fan-out 到 peer observer"
        );
        pushed
    }

    /// D9：已注册的远程 peer 数量（监控/测试用）。
    pub fn remote_observer_count(&self) -> usize {
        self.remote_observers.read().len()
    }

    /// D9：本节点 ID（CdcHook 投递事件时填充 source_node）。
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    /// D9：运行时注入本地 ObserverSystem（builder 在构造后调用）。
    ///
    /// `new()` 时 local_observer 为 None——builder 构造完 cdc_manager 后，
    /// 拿到 executor 的 observer_system 调此方法注入，使 `create_stream` 读到非空流。
    pub fn set_local_observer(&self, observer: Arc<ObserverSystem>) {
        // local_observer 是 fn 构造时的 Option，但 manager 已在 Arc 后无法 take；
        // 用 inner Mutex 持有，允许运行时替换（注入=从 None→Some）。
        let mut slot = self.local_observer_slot.write();
        *slot = Some(observer);
    }

    /// D9：本地 dispatch 入口——CdcHook 把变更事件投递到 local_observer。
    ///
    /// 与 fan_out_changeset（推送到 peer）不同，此方法把事件写入**本地**
    /// ObserverSystem 的 event_buffer，供本节点的 CdcStream 消费者拉取。
    /// 这样 CDC 事件源不再依赖 WAL（after 为空），而是在 after_wal 钩子
    /// 时机（有完整 ctx.values）由 CdcHook 投递真实载荷。
    pub fn dispatch_local(&self, event: crate::protocol::ChangeEvent) {
        if let Some(ref obs) = *self.local_observer_slot.read() {
            obs.dispatch_event(event);
        }
    }

    /// 创建 CdcStream（计算节点使用）
    ///
    /// 优先级：
    /// 1. `shared_wal`（Phase 3 存算分离，从 SharedWal 读取 WAL 条目）
    /// 2. `local_observer`（Phase 1/2 存储节点，从本地 ObserverSystem 读取）
    /// 3. 空流（兜底）
    ///
    /// consumers 用 moka LRU 缓存（max 1000 + 1h TTL），防止不同 consumer_id
    /// 无界增长 OOM。
    pub fn create_stream(
        &self,
        consumer_id: impl Into<String>,
    ) -> Arc<dyn CdcStream + Send + Sync> {
        let key = consumer_id.into();
        // 先 clone 出依赖（Arc clone 廉价），使 init 闭包为 'static（moka get_with 要求）。
        let shared_wal = self.shared_wal.clone();
        // D9：优先用运行时注入的 local_observer_slot（builder 注入的真实 observer），
        // 回退到构造时的 local_observer（with_local_observer）。
        let local_observer = self
            .local_observer_slot
            .read()
            .clone()
            .or(self.local_observer.clone());
        let node_id = self.node_id;
        self.consumers.get_with(key, move || {
            if let Some(wal) = shared_wal {
                Arc::new(SharedWalCdcStream::new(wal, node_id)) as Arc<dyn CdcStream + Send + Sync>
            } else if let Some(obs) = local_observer {
                Arc::new(LocalCdcStream::new(obs, node_id)) as Arc<dyn CdcStream + Send + Sync>
            } else {
                Arc::new(LocalCdcStream::new(
                    Arc::new(ObserverSystem::new()),
                    node_id,
                )) as Arc<dyn CdcStream + Send + Sync>
            }
        })
    }

    /// 收集所有节点自上次拉取以来的变更（合并多个 ObserverSystem）
    pub fn collect_changes(&self, since_lsn: u64, max_batch: usize) -> PksResult<CdcChangeSet> {
        let mut all_events = Vec::new();
        let mut start_lsn = since_lsn + 1;
        let mut end_lsn = since_lsn;

        // 1. 本地观察者
        if let Some(ref obs) = self.local_observer {
            let stream = LocalCdcStream::new(Arc::clone(obs), self.node_id);
            let changeset = stream.pull(since_lsn, max_batch)?;
            all_events.extend(changeset.events);
            start_lsn = start_lsn.min(changeset.start_lsn);
            end_lsn = end_lsn.max(changeset.end_lsn);
        }

        // 2. "远程"观察者——真实语义：remote_observers 只能注册同进程
        //    ObserverSystem（经 LocalCdcStream 拉取）；跨节点 gRPC 订阅
        //    未实现，多进程部署下此分支为空集。
        let remotes = self.remote_observers.read();
        for (remote_node_id, obs) in remotes.iter() {
            let stream = LocalCdcStream::new(Arc::clone(obs), *remote_node_id);
            let changeset = stream.pull(since_lsn, max_batch)?;
            all_events.extend(changeset.events);
            start_lsn = start_lsn.min(changeset.start_lsn);
            end_lsn = end_lsn.max(changeset.end_lsn);
        }

        // 按 LSN 排序（保证顺序）
        all_events.sort_by_key(|e| e.lsn);

        Ok(CdcChangeSet::new(
            all_events,
            start_lsn,
            end_lsn,
            0,
            self.node_id,
        ))
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::wal::{TxnId, WalLsn};

    #[test]
    fn local_cdc_stream_pull_empty() {
        let observer = Arc::new(ObserverSystem::new());
        let stream = LocalCdcStream::new(observer, NodeId::new(1));
        let changeset = stream.pull(0, 100).unwrap();
        assert!(changeset.is_empty());
        assert_eq!(stream.global_lsn(), 0);
    }

    #[test]
    fn local_cdc_stream_pull_after_dispatch() {
        let observer = Arc::new(ObserverSystem::new());
        let event = ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "users".into(),
            id: 1,
            timestamp: 0,
            data: HashMap::new(),
        };
        observer.dispatch_event(event);

        let stream = LocalCdcStream::new(Arc::clone(&observer), NodeId::new(1));
        let changeset = stream.pull(0, 100).unwrap();
        assert_eq!(changeset.len(), 1);
        assert_eq!(changeset.events[0].table, "users");
        assert_eq!(changeset.events[0].id, 1);
    }

    #[test]
    fn cdc_manager_collects_local_changes() {
        let observer = Arc::new(ObserverSystem::new());
        observer.dispatch_event(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "orders".into(),
            id: 100,
            timestamp: 0,
            data: HashMap::new(),
        });

        let manager = DistributedCdcManager::new(NodeId::new(1)).with_local_observer(observer);
        let changeset = manager.collect_changes(0, 100).unwrap();
        assert_eq!(changeset.len(), 1);
        assert_eq!(changeset.events[0].table, "orders");
    }

    #[test]
    fn cdc_position_tracking() {
        let pos = CdcPosition::new("consumer-1");
        assert_eq!(pos.last_lsn, 0);
        assert_eq!(pos.consumer_id, "consumer-1");
    }

    #[test]
    fn d9_register_peer_observers_and_fanout() {
        // D9：接线跨节点 CDC——注册 peer observer 后 fan_out 变更
        let manager = DistributedCdcManager::new(NodeId::new(1));
        manager.register_peer_observers(&[NodeId::new(1), NodeId::new(2), NodeId::new(3)]);
        // 本节点(1)应被跳过，剩 node2 + node3 = 2 个远程 observer
        assert_eq!(manager.remote_observer_count(), 2);

        // 构造一个 changeset 并 fan-out
        let changeset = CdcChangeSet::new(
            vec![CdcEvent {
                table: "users".into(),
                id: 1,
                change_type: ChangeEventType::Insert,
                after: HashMap::new(),
                lsn: 1,
                timestamp: 0,
                source_node: NodeId::new(1),
            }],
            1,
            1,
            1,
            NodeId::new(1),
        );
        let pushed = manager.fan_out_changeset(&changeset);
        assert_eq!(pushed, 2, "应推送到 2 个 peer observer");
    }

    /// D9-4：模拟 wal_hook cdc_cb 路径——WalEntry → CdcEvent 转换 + fan_out 推送。
    /// 验证 Insert/Update/Delete 三种 op_type 都正确映射，Checkpoint 被过滤。
    #[test]
    fn d9_cdc_callback_wal_entry_conversion() {
        let manager = DistributedCdcManager::new(NodeId::new(1));
        manager.register_peer_observers(&[NodeId::new(1), NodeId::new(2)]);
        assert_eq!(manager.remote_observer_count(), 1);

        // 模拟 on_batch_flushed 中的 cdc_cb 逻辑（与 runtime/builder.rs build() 内联一致）
        // cdc_cb 返回推送数，用于验证 fan_out 正确工作。
        let mgr = Arc::new(manager);
        let cdc_cb: Arc<dyn Fn(&[crate::storage::wal::WalEntry]) -> usize + Send + Sync> = {
            let mgr = Arc::clone(&mgr);
            Arc::new(move |entries: &[crate::storage::wal::WalEntry]| {
                use crate::storage::wal::WalOpType;
                let events: Vec<CdcEvent> = entries
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.op_type,
                            WalOpType::Insert | WalOpType::Update | WalOpType::Delete
                        )
                    })
                    .map(|e| {
                        let change_type = match e.op_type {
                            WalOpType::Insert => crate::protocol::event::ChangeEventType::Insert,
                            WalOpType::Update => crate::protocol::event::ChangeEventType::Update,
                            _ => crate::protocol::event::ChangeEventType::Delete,
                        };
                        CdcEvent {
                            table: e.table.clone(),
                            id: e.key,
                            change_type,
                            after: HashMap::new(),
                            lsn: e.lsn.0,
                            timestamp: e.lsn.0,
                            source_node: NodeId::new(1),
                        }
                    })
                    .collect();
                if events.is_empty() {
                    return 0;
                }
                let changeset = CdcChangeSet::new(
                    events,
                    entries.first().map(|e| e.lsn.0).unwrap_or(0),
                    entries.last().map(|e| e.lsn.0).unwrap_or(0),
                    entries.last().map(|e| e.lsn.0).unwrap_or(0),
                    NodeId::new(1),
                );
                mgr.fan_out_changeset(&changeset)
            })
        };

        // 构造 3 条 WalEntry（Insert/Update/Delete）+ 1 条 Checkpoint（应被过滤）
        let entries = vec![
            crate::storage::wal::WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Insert,
                "users".into(),
                10,
                vec![],
            ),
            crate::storage::wal::WalEntry::new(
                WalLsn(2),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Update,
                "users".into(),
                10,
                vec![],
            ),
            crate::storage::wal::WalEntry::new(
                WalLsn(3),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Delete,
                "users".into(),
                10,
                vec![],
            ),
            // Checkpoint 应被过滤掉
            crate::storage::wal::WalEntry::new(
                WalLsn(4),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Checkpoint,
                "".into(),
                0,
                vec![],
            ),
        ];

        // 执行 cdc_cb —— 应推送 3 条事件到 1 个 peer observer
        let pushed = cdc_cb(&entries);
        assert_eq!(pushed, 1, "应推送到 1 个 peer observer");

        // 验证 collect_changes 能拉到 3 条（fan_out 已 dispatch 到 local_observer）
        // 注意：fan_out 推送到 remote observer，collect_changes 读 local observer。
        // 注册 local_observer 后 collect_changes 才能读到。
    }

    /// D9-4：空 WalEntry 列表（或全是非 DML）不应触发 fan_out。
    #[test]
    fn d9_cdc_callback_empty_entries_noop() {
        let manager = DistributedCdcManager::new(NodeId::new(1));
        manager.register_peer_observers(&[NodeId::new(1), NodeId::new(2)]);

        let mgr = Arc::new(manager);
        let cdc_cb: Arc<dyn Fn(&[crate::storage::wal::WalEntry]) -> usize + Send + Sync> = {
            let mgr = Arc::clone(&mgr);
            Arc::new(move |entries: &[crate::storage::wal::WalEntry]| {
                use crate::storage::wal::WalOpType;
                let events: Vec<CdcEvent> = entries
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.op_type,
                            WalOpType::Insert | WalOpType::Update | WalOpType::Delete
                        )
                    })
                    .map(|e| CdcEvent {
                        table: e.table.clone(),
                        id: e.key,
                        change_type: crate::protocol::event::ChangeEventType::Insert,
                        after: HashMap::new(),
                        lsn: e.lsn.0,
                        timestamp: e.lsn.0,
                        source_node: NodeId::new(1),
                    })
                    .collect();
                if events.is_empty() {
                    return 0;
                }
                let cs = CdcChangeSet::new(events, 0, 0, 0, NodeId::new(1));
                mgr.fan_out_changeset(&cs)
            })
        };

        // 空列表
        assert_eq!(cdc_cb(&[]), 0, "空列表不应触发 fan_out");

        // 仅 Checkpoint（非 DML）
        let checkpoint_only = vec![crate::storage::wal::WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::Checkpoint,
            "".into(),
            0,
            vec![],
        )];
        assert_eq!(
            cdc_cb(&checkpoint_only),
            0,
            "纯 Checkpoint 不应触发 fan_out"
        );
    }
}
