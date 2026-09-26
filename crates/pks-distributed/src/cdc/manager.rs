use super::*;
use crate::shared_wal::SharedWal;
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

