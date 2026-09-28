//! 状态访问器（自 mod.rs 1:1 下沉）：role/term/index/config/transport/hlc 等只读面。

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::hlc::HlcClock;
use crate::state_machine::RaftStateMachine;
use crate::transport::ReplicationTransport;
use crate::types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry};
use crate::error::{PksError, PksResult};

use super::{RaftInner, ReplicationCoordinator};

impl ReplicationCoordinator {

    /// 当前角色
    pub fn role(&self) -> NodeRole {
        self.inner.lock().role
    }

    /// 当前任期号
    pub fn current_term(&self) -> u64 {
        self.inner.lock().current_term
    }

    /// 当前投票对象（用于检测重复投票）
    pub fn voted_for(&self) -> Option<NodeId> {
        self.inner.lock().voted_for
    }

    /// 是否为 Leader
    pub fn is_leader(&self) -> bool {
        self.role().is_leader()
    }

    /// commit index
    pub fn commit_index(&self) -> u64 {
        self.inner.lock().commit_index
    }

    /// 下一条要分配的日志 index（= 最后一条 + 1）
    pub fn next_log_index(&self) -> u64 {
        self.inner.lock().next_log_index
    }

    /// 从指定 index 起读本地日志条目（2026-09-05 对账钩子用）。
    /// 无持久日志存储时报错（纯内存模式无可对账）。
    pub fn recover_entries_from_index(
        &self,
        start_index: u64,
    ) -> crate::error::PksResult<Vec<RaftLogEntry>> {
        let store = self.log_store.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal("no persistent raft log store".to_string())
        })?;
        store.lock().recover_entries_from(start_index).map_err(|e| {
            crate::error::PksError::Internal(format!("raft log read failed: {e}"))
        })
    }

    /// 查给定 index 的日志条目 term（用于 Election Restriction 的 last_log_term）
    pub fn last_log_term(&self, index: u64) -> u64 {
        if index == 0 {
            return 0;
        }
        if let Some(ref store) = self.log_store
            && let Some(term) = store.lock().term_for_index(index)
        {
            return term;
        }
        // 无 log_store 或查不到：回退到 current_term（保守估计）
        self.inner.lock().current_term
    }

    /// 是否为单节点模式
    pub fn is_single_node(&self) -> bool {
        self.config.read().replication.is_single_node()
    }

    /// 当前集群拓扑快照（成员变更后的认知观测面）。
    ///
    /// E5 配套：三节点集群 E2E 需要断言"各节点对成员列表的认知一致"
    /// （防 majority 认知分裂），此前 config 字段无私有性必要的对外只读访问，
    /// 集成测试只能黑盒。返回克隆快照，不暴露锁。
    pub fn cluster_config(&self) -> ClusterConfig {
        self.config.read().clone()
    }

    /// HLC 时钟引用（供 runtime 做 peer 时钟对齐 / split 重建 coordinator）
    pub fn hlc(&self) -> &Arc<HlcClock> {
        &self.hlc
    }

    /// 传输层引用（split 重建 per-shard coordinator 时复用）
    pub fn transport(&self) -> &Arc<dyn ReplicationTransport> {
        &self.transport
    }

    /// 状态机引用（split 重建 per-shard coordinator 时复用）
    pub fn state_machine(&self) -> &Arc<dyn RaftStateMachine> {
        &self.state_machine
    }

    /// 当前已知的 Leader 节点 ID（Follower 视角）
    ///
    /// Leader 时返回自身 ID。单节点模式返回自身 ID。
    pub fn known_leader(&self) -> Option<NodeId> {
        self.inner.lock().known_leader
    }

    /// 距上次确认收到合法 Leader 消息的时长（ms），`None` = 本进程启动以来尚未收到。
    ///
    /// P3 Pre-Vote 条件3（`pre_vote`）的观测面：`pre_vote` 在
    /// `该时长 < election_timeout_min` 时拒绝探票。运维排查「Follower 为何拒票」时看这里。
    pub fn millis_since_leader_contact(&self) -> Option<u128> {
        self.inner
            .lock()
            .last_leader_contact
            .map(|t| t.elapsed().as_millis())
    }

    /// Leader 的 RPC 地址（用于客户端重定向）
    pub fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        let leader_id = self.inner.lock().known_leader?;
        self.config
            .read()
            .nodes
            .iter()
            .find(|n| n.id == leader_id)
            .map(|n| n.rpc_addr)
    }
}
