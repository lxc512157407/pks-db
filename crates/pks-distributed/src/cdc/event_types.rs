use super::*;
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
            "cdc commit (skeleton: log only)"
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

