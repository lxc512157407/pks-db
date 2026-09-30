use super::*;
use crate::shared_wal::SharedWal;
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
            "sharedwal cdc stream commit (skeleton: log only)"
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

