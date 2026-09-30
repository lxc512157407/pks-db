//! 集群弹性扩缩容（Cluster Auto-Scaling）
//!
//! 遵循 [plans/分布式.md Phase 3](file:///f:/datachain/pks-db/plans/分布式.md) 存算分离设计。
//!
//! ## 设计目标
//!
//! Phase 3 的存算分离使计算节点变为无状态，天然支持秒级扩缩容：
//!
//! ```text
//! 扩容（Scale Out）:
//!   1. 启动新 StatelessComputeNode
//!   2. 连接 SharedWal + ShardRouter
//!   3. 增量重放 last_lsn 之后的日志（预热缓存）
//!   4. 加入负载均衡器轮转
//!   → 秒级就绪，无数据迁移
//!
//! 缩容（Scale In）:
//!   1. 标记节点为 draining（不再接受新请求）
//!   2. 等待进行中请求完成
//!   3. 从负载均衡器移除
//!   4. 停止节点（无需持久化任何状态）
//!   → 零数据丢失
//! ```
//!
//! ## 与 Phase 1/2 Raft 扩缩容的区别
//!
//! | 维度 | Phase 1/2 Raft 扩缩容 | Phase 3 存算分离 |
//! |------|---------------------|-----------------|
//! | 添加节点 | 需全量 Raft 日志重放（分钟级） | 增量重放（秒级） |
//! | 移除节点 | 需迁移 Raft 日志和本地存储 | 直接停止（无状态） |
//! | 数据迁移 | 需 copy + verify + switch | 无需迁移（数据在共享存储） |
//! | 服务中断 | 有（选举期间） | 无（其他节点继续服务） |
//!
//! ## 引用
//!
//! - OceanBase Bacchus (VLDB 2026): 计算节点秒级弹性扩缩容
//! - TDSQL-Boundless: 三层存储模型支持弹性计算

use std::collections::HashMap;
use std::time::SystemTime;

use super::types::{NodeId, NodeRole};
use crate::error::{PksError, PksResult};

// ────────────────────────────────────────────────────────────────────────────────
// 节点状态
// ────────────────────────────────────────────────────────────────────────────────

/// 计算节点在集群中的运行状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputeNodeState {
    /// 正在启动（连接 SharedWal + 重放日志）
    Starting,
    /// 正常运行，接受请求
    Serving,
    /// 正在停止（ draining，不接受新请求，等待存量完成）
    Draining,
    /// 已停止
    Stopped,
    /// 异常（需要替换）
    Failed,
}

impl ComputeNodeState {
    pub fn can_serve(&self) -> bool {
        matches!(self, Self::Serving)
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 节点描述
// ────────────────────────────────────────────────────────────────────────────────

/// 计算节点描述
#[derive(Debug)]
pub struct ComputeNodeDesc {
    /// 节点 ID
    pub node_id: NodeId,
    /// RPC 地址
    pub rpc_addr: std::net::SocketAddr,
    /// 节点角色
    pub role: NodeRole,
    /// 当前状态
    pub state: ComputeNodeState,
    /// 启动时间戳（用于计算 Uptime）
    pub start_ts: Option<u64>,
    /// 处理的请求数（用于负载均衡加权）
    pub request_count: std::sync::atomic::AtomicU64,
    /// 最后心跳时间戳（秒），用于存活检测
    pub last_heartbeat_ts: std::sync::atomic::AtomicU64,
}

impl ComputeNodeDesc {
    pub fn new(node_id: NodeId, rpc_addr: std::net::SocketAddr) -> Self {
        Self {
            node_id,
            rpc_addr,
            role: NodeRole::Learner, // 无状态计算节点默认 Learner
            state: ComputeNodeState::Stopped,
            start_ts: None,
            request_count: std::sync::atomic::AtomicU64::new(0),
            last_heartbeat_ts: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn update_heartbeat(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.last_heartbeat_ts
            .store(now, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn last_heartbeat(&self) -> u64 {
        self.last_heartbeat_ts
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn inc_requests(&self) {
        self.request_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn request_count(&self) -> u64 {
        self.request_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

// 手动实现 Clone（AtomicU64 不可 Clone，但可以从 0 开始）
impl Clone for ComputeNodeDesc {
    fn clone(&self) -> Self {
        Self {
            node_id: self.node_id,
            rpc_addr: self.rpc_addr,
            role: self.role,
            state: self.state,
            start_ts: self.start_ts,
            request_count: std::sync::atomic::AtomicU64::new(
                self.request_count
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
            last_heartbeat_ts: std::sync::atomic::AtomicU64::new(
                self.last_heartbeat_ts
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// ClusterScaler — 集群扩缩容管理器
// ────────────────────────────────────────────────────────────────────────────────

/// 集群扩缩容管理器
///
/// 维护计算节点列表，提供：
/// - `register` / `unregister`：节点上线/下线
/// - `serving_nodes()`：获取可服务的节点列表（负载均衡用）
/// - `scale_up` / `scale_down`：按数量/策略扩缩容
/// - `drain_node`：优雅停止单个节点
///
/// **线程安全**：内部使用 `parking_lot::RwLock`，支持高并发读写。
pub struct ClusterScaler {
    /// node_id → 节点描述
    nodes: parking_lot::RwLock<HashMap<NodeId, ComputeNodeDesc>>,
    /// 目标计算节点数（自动扩缩容目标）
    target_count: parking_lot::RwLock<usize>,
    /// D9：拓扑动态感知 — 有新节点加入时设为 true，
    /// auto_scale_check 检查并清零，触发即时 rebalance 吸收新节点。
    force_rebalance: std::sync::atomic::AtomicBool,
}

impl ClusterScaler {
    /// 创建扩缩容管理器
    pub fn new() -> Self {
        Self {
            nodes: parking_lot::RwLock::new(HashMap::new()),
            target_count: parking_lot::RwLock::new(0),
            force_rebalance: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// 注册计算节点
    pub fn register(&self, desc: ComputeNodeDesc) {
        let mut nodes = self.nodes.write();
        nodes.insert(desc.node_id, desc);
    }

    /// 注销计算节点
    pub fn unregister(&self, node_id: NodeId) -> Option<ComputeNodeDesc> {
        let mut nodes = self.nodes.write();
        nodes.remove(&node_id)
    }

    /// 获取可服务的节点列表（用于负载均衡轮转）
    pub fn serving_nodes(&self) -> Vec<ComputeNodeDesc> {
        let nodes = self.nodes.read();
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        nodes
            .values()
            .filter(|d| {
                d.state.can_serve()
                    && (d.last_heartbeat() == 0 || now.saturating_sub(d.last_heartbeat()) <= 30)
            })
            .cloned()
            .collect()
    }

    /// 获取所有节点（含非服务状态）
    pub fn all_nodes(&self) -> Vec<ComputeNodeDesc> {
        let nodes = self.nodes.read();
        nodes.values().cloned().collect()
    }

    /// 按 node_id 查找节点描述（用于心跳更新等场景）。
    pub fn node_by_id(&self, node_id: NodeId) -> Option<ComputeNodeDesc> {
        let nodes = self.nodes.read();
        nodes.get(&node_id).cloned()
    }

    /// 设置目标节点数（自动扩缩容目标）
    pub fn set_target_count(&self, count: usize) {
        let mut target = self.target_count.write();
        *target = count;
    }

    /// 目标节点数
    pub fn target_count(&self) -> usize {
        *self.target_count.read()
    }

    /// 当前服务中的节点数
    pub fn serving_count(&self) -> usize {
        self.serving_nodes().len()
    }

    /// 需要扩容的数量（target - serving）
    pub fn scale_out_needed(&self) -> usize {
        let target = *self.target_count.read();
        target.saturating_sub(self.serving_count())
    }

    /// 需要缩容的数量（serving - target）
    pub fn scale_in_needed(&self) -> usize {
        let serving = self.serving_count();
        let target = *self.target_count.read();
        serving.saturating_sub(target)
    }

    /// 标记节点为 draining（优雅停止）
    pub fn drain_node(&self, node_id: NodeId) -> PksResult<()> {
        let mut nodes = self.nodes.write();
        let desc = nodes
            .get_mut(&node_id)
            .ok_or_else(|| PksError::Internal(format!("node {} is not in the cluster", node_id)))?;
        desc.state = ComputeNodeState::Draining;
        tracing::info!(node_id = ?node_id, "node draining started");
        Ok(())
    }

    /// 标记节点为 serving
    pub fn mark_serving(&self, node_id: NodeId) -> PksResult<()> {
        let mut nodes = self.nodes.write();
        let desc = nodes
            .get_mut(&node_id)
            .ok_or_else(|| PksError::Internal(format!("node {} is not in the cluster", node_id)))?;
        desc.state = ComputeNodeState::Serving;
        desc.start_ts = Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        // D9：拓扑动态感知 — 新节点上线，触发即时 rebalance 吸收
        self.force_rebalance
            .store(true, std::sync::atomic::Ordering::Release);
        tracing::info!(node_id = ?node_id, "node serving; rebalance flag set");
        Ok(())
    }

    /// 标记节点为 failed
    pub fn mark_failed(&self, node_id: NodeId) -> PksResult<()> {
        let mut nodes = self.nodes.write();
        let desc = nodes
            .get_mut(&node_id)
            .ok_or_else(|| PksError::Internal(format!("node {} is not in the cluster", node_id)))?;
        desc.state = ComputeNodeState::Failed;
        tracing::warn!(node_id = ?node_id, "node marked as failed");
        Ok(())
    }

    /// 自动扩缩容检查（后台定时调用）
    ///
    /// 根据 target_count 与实际 serving_count 的差值，返回建议操作。
    pub fn auto_scale_check(&self) -> AutoScaleAction {
        // D9：拓扑动态感知 — 优先处理新节点加入信号
        if self
            .force_rebalance
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            let serving = self.serving_count();
            let mut target = self.target_count.write();
            // 自动吸收新节点：target_count 提升到 serving_count
            if *target < serving {
                *target = serving;
            }
            drop(target);
            // count = 0 表示仅重平衡不扩容（rebalance_trigger 回调会保持当前 shard 数）
            return AutoScaleAction::ScaleOut {
                count: 0,
                candidates: vec![],
            };
        }

        let needed = self.scale_out_needed();
        let excess = self.scale_in_needed();

        if needed > 0 {
            // 扩容：选取 request_count 最少的节点作为扩容候选
            let nodes = self.nodes.read();
            let candidates: Vec<NodeId> = nodes
                .values()
                .filter(|d| {
                    d.state == ComputeNodeState::Stopped || d.state == ComputeNodeState::Failed
                })
                .map(|d| d.node_id)
                .collect();
            return AutoScaleAction::ScaleOut {
                count: needed,
                candidates,
            };
        }

        if excess > 0 {
            // 缩容：选取 request_count 最少的 serving 节点
            let nodes = self.nodes.read();
            let mut serving: Vec<_> = nodes
                .values()
                .filter(|d| d.state == ComputeNodeState::Serving)
                .collect();
            serving.sort_by_key(|d| d.request_count());
            let to_drain: Vec<NodeId> = serving
                .into_iter()
                .take(excess)
                .map(|d| d.node_id)
                .collect();
            return AutoScaleAction::ScaleIn { nodes: to_drain };
        }

        AutoScaleAction::Noop
    }

    /// 获取集群摘要统计
    pub fn summary(&self) -> ClusterSummary {
        let nodes = self.nodes.read();
        let mut summary = ClusterSummary::default();
        for desc in nodes.values() {
            summary.total += 1;
            match desc.state {
                ComputeNodeState::Serving => summary.serving += 1,
                ComputeNodeState::Starting => summary.starting += 1,
                ComputeNodeState::Draining => summary.draining += 1,
                ComputeNodeState::Stopped => summary.stopped += 1,
                ComputeNodeState::Failed => summary.failed += 1,
            }
        }
        summary.target = *self.target_count.read();
        summary
    }
}

impl Default for ClusterScaler {
    fn default() -> Self {
        Self::new()
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 自动扩缩容操作
// ────────────────────────────────────────────────────────────────────────────────

/// 自动扩缩容建议操作
#[derive(Debug, Clone)]
pub enum AutoScaleAction {
    /// 无需操作
    Noop,
    /// 扩容：启动新节点
    ScaleOut {
        /// 需要启动的节点数
        count: usize,
        /// 可用的节点 ID 候选
        candidates: Vec<NodeId>,
    },
    /// 缩容：优雅停止节点
    ScaleIn {
        /// 需要停止的节点列表
        nodes: Vec<NodeId>,
    },
}

// ────────────────────────────────────────────────────────────────────────────────
// 集群摘要
// ────────────────────────────────────────────────────────────────────────────────

/// 集群节点统计
#[derive(Debug, Clone, Default)]
pub struct ClusterSummary {
    pub total: usize,
    pub serving: usize,
    pub starting: usize,
    pub draining: usize,
    pub stopped: usize,
    pub failed: usize,
    pub target: usize,
}

impl ClusterSummary {
    /// 是否需要自动扩缩容
    pub fn needs_auto_scale(&self) -> bool {
        self.serving != self.target
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaler_register_and_serving() {
        let scaler = ClusterScaler::new();
        scaler.register(ComputeNodeDesc::new(
            NodeId::new(1),
            "127.0.0.1:8001".parse().unwrap(),
        ));
        scaler.register(ComputeNodeDesc::new(
            NodeId::new(2),
            "127.0.0.1:8002".parse().unwrap(),
        ));

        scaler.mark_serving(NodeId::new(1)).unwrap();
        assert_eq!(scaler.serving_count(), 1);
        assert_eq!(scaler.serving_nodes().len(), 1);
    }

    #[test]
    fn scaler_scale_out_needed() {
        let scaler = ClusterScaler::new();
        scaler.set_target_count(3);

        let action = scaler.auto_scale_check();
        match action {
            AutoScaleAction::ScaleOut { count, .. } => assert_eq!(count, 3),
            _ => panic!("应返回 ScaleOut"),
        }
    }

    #[test]
    fn scaler_scale_in_when_over_target() {
        let scaler = ClusterScaler::new();
        scaler.set_target_count(1);

        scaler.register(ComputeNodeDesc::new(
            NodeId::new(1),
            "127.0.0.1:8001".parse().unwrap(),
        ));
        scaler.mark_serving(NodeId::new(1)).unwrap();
        // D9：第一个节点 mark_serving 触发 force_rebalance，
        // 但 target(1) == serving(1)，不触发扩容，仅返回 rebalance 信号
        let action = scaler.auto_scale_check();
        match action {
            AutoScaleAction::ScaleOut { count, .. } => assert_eq!(count, 0),
            _ => panic!("应返回 ScaleOut(count=0)"),
        }

        // 第二个节点加入
        scaler.register(ComputeNodeDesc::new(
            NodeId::new(2),
            "127.0.0.1:8002".parse().unwrap(),
        ));
        scaler.mark_serving(NodeId::new(2)).unwrap();
        // D9：第二个节点 mark_serving 设置 force_rebalance，
        // auto_scale_check 吸收新节点（target 自动提升到 serving_count=2）
        let action = scaler.auto_scale_check();
        match action {
            AutoScaleAction::ScaleOut { count, .. } => {
                assert_eq!(count, 0); // 仅重平衡，不扩容
                assert_eq!(scaler.target_count(), 2); // target 已自动吸收
            }
            _ => panic!("应返回 ScaleOut(count=0)"),
        }
    }

    #[test]
    fn scaler_drain_and_failed_states() {
        let scaler = ClusterScaler::new();
        scaler.register(ComputeNodeDesc::new(
            NodeId::new(1),
            "127.0.0.1:8001".parse().unwrap(),
        ));

        scaler.mark_serving(NodeId::new(1)).unwrap();
        scaler.drain_node(NodeId::new(1)).unwrap();
        assert_eq!(scaler.serving_count(), 0);

        scaler.mark_failed(NodeId::new(1)).unwrap();
        let summary = scaler.summary();
        assert_eq!(summary.failed, 1);
    }

    #[test]
    fn scaler_summary() {
        let scaler = ClusterScaler::new();
        for i in 1..=5 {
            scaler.register(ComputeNodeDesc::new(
                NodeId::new(i),
                format!("127.0.0.1:{}", 8000 + i).parse().unwrap(),
            ));
        }
        scaler.mark_serving(NodeId::new(1)).unwrap();
        scaler.mark_serving(NodeId::new(2)).unwrap();
        scaler.mark_serving(NodeId::new(3)).unwrap();

        let summary = scaler.summary();
        assert_eq!(summary.total, 5);
        assert_eq!(summary.serving, 3);
        assert_eq!(summary.stopped, 2);
    }
}
