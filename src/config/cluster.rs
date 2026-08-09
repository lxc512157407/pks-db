//! 集群配置段（`[cluster]`）。
//!
//! 分布式模式的生产入口：`pks.toml` 中配置 `[cluster]` 段后，
//! `PksDbBuilder::build()` 解析为 `ClusterConfig` 并调 `with_cluster_config`。
//!
//! 之所以单独定义而非复用 `distributed::types::ClusterConfig`：
//! 后者含 `SocketAddr`（非 serde 默认友好）且是运行时结构（带 `ReplicationConfig`）。
//! 本节是面向 TOML 的声明式配置，`build()` 负责 glue 转换。

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// 集群部署模式
///
/// - `coupled`（默认）：传统耦合架构，每节点 = 计算 + 存储 + WAL + Raft
/// - `disaggregated`：存算分离，本节点角色由是否有本地 path 决定
///   （有 path = 存储节点；无 path = 计算节点，行级 RPC 转发）
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClusterMode {
    #[default]
    Coupled,
    Disaggregated,
}

/// `[cluster]` 配置段
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClusterConfigSection {
    /// 本节点 ID（集群内唯一，1 起）
    pub local_id: u64,
    /// 集群内所有节点（含自己）。空 = 单节点模式
    pub nodes: Vec<NodeConfigEntry>,
    /// 复制因子（多数派 = replication_factor / 2 + 1）
    pub replication_factor: usize,
    /// 启用即走分布式路径；未配置 `[cluster]` 段时为 None（单机纯引擎模式）
    pub enabled: bool,
    /// 部署模式（coupled / disaggregated）
    pub mode: ClusterMode,
    /// D3：自动分片分裂开关（默认关）。开启后后台线程定期检查各 shard 写入热度，
    /// 超阈值时自动触发 split_shards。
    pub auto_split: bool,
    /// D3：自动分裂写入阈值（默认 100_000）
    pub auto_split_threshold: u64,
    /// D6：自动负载均衡/扩缩容开关（默认关）。需配合 scaler 使用。
    pub auto_scale: bool,
    /// D9：CDC 变更数据捕获开关（默认关）。开启后 builder 自动构造
    /// DistributedCdcManager 并注入，DML 路径在写入后 fan-out 变更事件。
    pub cdc_enabled: bool,
    /// Phase 1b: 计算节点本地缓存开关（默认关）。开启后本节点（stateless_mode）
    /// 会用 `PaxBackend::memory()` 作本地缓存，增量重放预热热键。
    pub compute_local_cache: bool,
}

impl Default for ClusterConfigSection {
    fn default() -> Self {
        Self {
            local_id: 1,
            nodes: Vec::new(),
            replication_factor: 1,
            enabled: false,
            mode: ClusterMode::default(),
            auto_split: false,
            auto_split_threshold: 100_000,
            auto_scale: false,
            cdc_enabled: false,
            compute_local_cache: false,
        }
    }
}

    /// 单个节点配置项
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
    pub struct NodeConfigEntry {
        pub id: u64,
        /// `host:port`，解析为 `SocketAddr`。
        ///
        /// 该端口用于 MCP/DSQP 外部通信（HTTP/1 JSON）。内部 Raft gRPC 通信
        /// 自动派生到 `rpc_addr.port() + 1`（见 `to_cluster_config`），用户无需单独配置。
        pub rpc_addr: String,
        /// D4：机架 ID（可选）。任一节点配了 `rack_id` 即启用 rack-aware 副本放置——
        /// 同一分片的 Leader/Follower 优先分布到不同 rack，单 rack 整体故障不丢分片。
        /// 全部留空（默认）→ 退化为 round-robin 轮转放置（现有行为不变）。
        #[serde(default)]
        pub rack_id: Option<String>,
    }

impl ClusterConfigSection {
    /// 转换为运行时 `ClusterConfig`。
    ///
    /// 返回 `None` 表示未启用或配置非法（已记 warn）。
    #[cfg(feature = "distributed")]
    pub fn to_cluster_config(&self) -> Option<crate::distributed::types::ClusterConfig> {
        use crate::distributed::types::{ClusterConfig, NodeAddr, NodeId, ReplicationConfig};

        if !self.enabled {
            return None;
        }

        // 解析所有节点地址
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            let addr: SocketAddr = match n.rpc_addr.parse() {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!(
                        node_id = n.id,
                        rpc_addr = %n.rpc_addr,
                        error = %e,
                        "[cluster] 节点地址解析失败，跳过该节点"
                    );
                    continue;
                }
            };
            nodes.push(NodeAddr {
                id: NodeId::new(n.id),
                rpc_addr: addr,
                // 内部 Raft gRPC 端口自动派生：rpc_addr.port() + 1
                // 客户端（GrpcTransport）和服务端（RaftGrpcServer）对称使用此地址。
                // 用户只配 rpc_addr 一个端口，无需知道 internal_addr 的存在。
                internal_addr: Some(SocketAddr::new(
                    addr.ip(),
                    addr.port().checked_add(1).unwrap_or(addr.port()),
                )),
                // D4：从配置透传 rack_id（未配→None→build_default_shard_map 退化为 round-robin）
                rack_id: n.rack_id.clone(),
            });
        }

        if nodes.is_empty() {
            // 启用了 cluster 但未配节点 → 退化为单节点
            tracing::warn!("[cluster].enabled=true 但 nodes 为空，退化为单节点模式");
            return Some(ClusterConfig::single_node());
        }

        let single = nodes.len() <= 1;
        // ReplicationConfig 的多数派 = node_count / 2 + 1（majority() 方法），无需显式存 quorum。
        // replication_factor 仅用于校验合理性（用户配的应 <= node_count）。
        let rf = self.replication_factor.max(1);
        if rf > nodes.len() {
            tracing::warn!(
                replication_factor = rf,
                node_count = nodes.len(),
                "[cluster].replication_factor > 节点数，多数派按实际节点数计算"
            );
        }
        let replication = ReplicationConfig {
            node_count: nodes.len(),
            single_node: single,
            ..Default::default()
        };

        Some(ClusterConfig {
            local_id: NodeId::new(self.local_id),
            nodes,
            replication,
        })
    }
}

#[cfg(all(test, feature = "distributed"))]
mod tests {
    use super::*;

    #[test]
    fn d4_rack_id_propagates_to_runtime_config() {
        // D4：NodeConfigEntry.rack_id → to_cluster_config → NodeAddr.rack_id
        // 配置 3 节点跨 2 rack（Node1/2=rack-a, Node3=rack-b）
        let cfg = ClusterConfigSection {
            enabled: true,
            local_id: 1,
            nodes: vec![
                NodeConfigEntry { id: 1, rpc_addr: "127.0.0.1:8001".into(), rack_id: Some("rack-a".into()) },
                NodeConfigEntry { id: 2, rpc_addr: "127.0.0.1:8002".into(), rack_id: Some("rack-a".into()) },
                NodeConfigEntry { id: 3, rpc_addr: "127.0.0.1:8003".into(), rack_id: Some("rack-b".into()) },
            ],
            replication_factor: 3,
            ..Default::default()
        };
        let rt = cfg.to_cluster_config().expect("应生成运行时配置");
        assert_eq!(rt.nodes.len(), 3);
        // 逐节点验证 rack_id 透传
        assert_eq!(rt.nodes[0].rack_id.as_deref(), Some("rack-a"));
        assert_eq!(rt.nodes[1].rack_id.as_deref(), Some("rack-a"));
        assert_eq!(rt.nodes[2].rack_id.as_deref(), Some("rack-b"));
    }

    #[test]
    fn d4_no_rack_id_defaults_to_none() {
        // 不配 rack_id（TOML serde default）→ None → build_default_shard_map 退化为 round-robin
        let cfg = ClusterConfigSection {
            enabled: true,
            local_id: 1,
            nodes: vec![
                NodeConfigEntry { id: 1, rpc_addr: "127.0.0.1:8001".into(), rack_id: None },
                NodeConfigEntry { id: 2, rpc_addr: "127.0.0.1:8002".into(), rack_id: None },
            ],
            replication_factor: 2,
            ..Default::default()
        };
        let rt = cfg.to_cluster_config().expect("应生成运行时配置");
        assert!(rt.nodes.iter().all(|n| n.rack_id.is_none()));
    }

    #[test]
    fn d4_toml_round_trip_with_rack_id() {
        // TOML 反序列化：rack_id 是可选字段，缺省=round-robin，配了=rack-aware
        let toml = r#"
            enabled = true
            local_id = 1
            replication_factor = 3
            [[nodes]]
            id = 1
            rpc_addr = "127.0.0.1:8001"
            rack_id = "rack-a"
            [[nodes]]
            id = 2
            rpc_addr = "127.0.0.1:8002"
            # 不配 rack_id → None
        "#;
        let cfg: ClusterConfigSection = toml::from_str(toml).expect("TOML 解析");
        assert_eq!(cfg.nodes.len(), 2);
        assert_eq!(cfg.nodes[0].rack_id.as_deref(), Some("rack-a"));
        assert_eq!(cfg.nodes[1].rack_id, None);
    }
}
