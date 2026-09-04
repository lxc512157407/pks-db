use crate::distributed::types::AckLevel;
use crate::distributed::wal_hook::WalReplicationHook;
use crate::error::PksResult;
use crate::hooks::PksHook;
use crate::storage::wal::WalEntry;
use std::sync::Arc;

// ── Raft 复制钩子适配器 ───────────────────────────────────────────────

/// `WalReplicationHook` → `PksHook`（override `on_batch` + `is_leader`/`leader_addr`）。
///
/// `on_batch` = Raft flow（攒成批量后发 AppendEntries，可失败）。
/// `is_leader`/`leader_addr` 是 Raft 路由查询，保留为 trait 方法（非事件钩子）。
pub struct RaftFlowHook {
    inner: Arc<dyn WalReplicationHook>,
}

impl RaftFlowHook {
    pub fn new(inner: Arc<dyn WalReplicationHook>) -> Self {
        Self { inner }
    }
}

impl PksHook for RaftFlowHook {
    fn name(&self) -> &'static str {
        "raft_flow"
    }
    fn on_batch(&self, entries: &[WalEntry], ack: AckLevel) -> PksResult<()> {
        self.inner.on_batch_flushed(entries, ack)
    }
    fn is_leader(&self) -> bool {
        self.inner.is_leader()
    }
    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        self.inner.leader_addr()
    }
}
