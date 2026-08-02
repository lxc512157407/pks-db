//! Leader 重定向 — 客户端透明路由
//!
//! 遵循 [plans/分布式.md Phase 1b §6](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计
//!
//! 1. 写请求（insert/update/delete）必须发到 Leader
//! 2. 如果 Follower 收到写请求，返回 `307 Temporary Redirect` 到 Leader 地址
//! 3. Leader 故障时，客户端轮询重试直到新 Leader 选出
//!
//! ## 与 DSQP HTTP Server 集成
//!
//! 在 `mcp::http::handle_request()` 中插入 `LeaderRedirectGuard`：
//!
//! ```ignore
//! if !coordinator.is_leader() && is_write_request(&req) {
//!     return redirect_to_leader(&coordinator);
//! }
//! ```

use std::net::SocketAddr;
use std::sync::Arc;

use crate::distributed::replication::ReplicationCoordinator;

/// Leader 重定向守卫
///
/// 检查写请求是否应重定向到 Leader。
pub struct LeaderRedirectGuard {
    coordinator: Arc<ReplicationCoordinator>,
}

impl LeaderRedirectGuard {
    pub fn new(coordinator: Arc<ReplicationCoordinator>) -> Self {
        Self { coordinator }
    }

    /// 检查请求是否需要重定向到 Leader
    ///
    /// 返回 `None` 表示当前节点可以处理此请求（即本节点是 Leader 或单节点模式）。
    /// 返回 `Some(addr)` 表示应重定向到 Leader 的地址。
    pub fn check_redirect(&self, is_write: bool) -> Option<SocketAddr> {
        if !is_write {
            return None; // 读请求可在任意节点处理（非强一致读）
        }

        if self.coordinator.is_leader() {
            return None; // 本节点是 Leader
        }

        if self.coordinator.is_single_node() {
            return None; // 单节点模式，无需重定向
        }

        // 需要重定向到 Leader
        self.coordinator.leader_addr()
    }

    /// 是否为 Leader（用于健康检查）
    pub fn is_leader(&self) -> bool {
        self.coordinator.is_leader()
    }

    /// 获取 Leader 地址（HTTP redirect 专用）
    pub fn redirect_url(&self) -> Option<String> {
        self.coordinator
            .leader_addr()
            .map(|addr| format!("http://{}", addr))
    }
}

/// 判断 DSQP 操作是否为写请求
pub fn is_write_operation(operation: &str) -> bool {
    let op_lower = operation.to_lowercase();
    matches!(
        op_lower.as_str(),
        "insert" | "update" | "delete" | "upsert" | "create" | "drop" | "alter"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};
    use crate::distributed::types::{ClusterConfig, NodeId};
    use crate::distributed::TestStorage;
    use crate::storage::pks_backend::StorageBackend;

    fn make_guard() -> LeaderRedirectGuard {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(TestStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage));
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(config, transport, sm, hlc));
        LeaderRedirectGuard::new(coordinator)
    }

    #[test]
    fn is_write_operation_positive() {
        assert!(is_write_operation("insert"));
        assert!(is_write_operation("UPDATE"));
        assert!(is_write_operation("Delete"));
        assert!(is_write_operation("upsert"));
        assert!(is_write_operation("create"));
        assert!(is_write_operation("drop"));
    }

    #[test]
    fn is_write_operation_negative() {
        assert!(!is_write_operation("query"));
        assert!(!is_write_operation("get"));
        assert!(!is_write_operation("scan"));
        assert!(!is_write_operation("search"));
        assert!(!is_write_operation("aggregate"));
    }

    #[test]
    fn single_node_no_redirect() {
        let guard = make_guard();
        // 单节点：写请求不重定向
        assert!(guard.check_redirect(true).is_none());
        assert!(guard.is_leader());
    }

    #[test]
    fn redirect_url_single_node() {
        let guard = make_guard();
        // 单节点无 peer 地址
        assert!(guard.redirect_url().is_none());
    }
}