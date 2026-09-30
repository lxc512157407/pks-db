//! 集群配置段（`[cluster]`）。
//!
//! 分布式模式的生产入口：`pks.toml` 中配置 `[cluster]` 段后，
//! `PksDbBuilder::build()` 解析为 `ClusterConfig` 并调 `with_cluster_config`。
//!
//! 之所以单独定义而非复用 `distributed::types::ClusterConfig`：
//! 后者含 `SocketAddr`（非 serde 默认友好）且是运行时结构（带 `ReplicationConfig`）。
//! 本节是面向 TOML 的声明式配置，`build()` 负责 glue 转换。

use serde::{Deserialize, Serialize};
#[cfg(feature = "distributed")] // 仅 to_cluster_config（distributed 门内）与 distributed 测试使用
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
    /// 返回值语义（🟠-2 审计批次 03 修复）：
    /// - `Ok(None)`：集群未启用（`enabled=false`）或启用了但未配节点（退化为单节点）
    /// - `Ok(Some(cfg))`：成功生成运行时集群配置
    /// - `Err(...)`：**任一节点地址解析失败**。原实现 `continue` 静默跳过坏节点，
    ///   导致用户配 3 节点（replication_factor=3）实际只生效 2 节点——多数派计算
    ///   偏差，集群可能永远无法达成共识。此属 AUDIT-SOP 类别 4（fail-open 异常路径），
    ///   修复为 fail-loud：遇到无法解析的地址立即报错，强制用户修正配置。
    #[cfg(feature = "distributed")]
    pub fn to_cluster_config(
        &self,
    ) -> crate::error::PksResult<Option<crate::distributed::types::ClusterConfig>> {
        use crate::distributed::types::{ClusterConfig, NodeAddr, NodeId, ReplicationConfig};
        use crate::error::PksError;

        if !self.enabled {
            return Ok(None);
        }

        // 解析所有节点地址
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            // 🟠-2：节点地址解析失败不再 continue 静默跳过，直接返回 Err。
            // 集群拓扑是安全关键配置——少一个节点可能导致 replication_factor
            // 无法达到多数派，集群静默降级为不可用。fail-loud 优于 fail-open。
            let addr: SocketAddr = n.rpc_addr.parse().map_err(|e: std::net::AddrParseError| {
                PksError::ConfigError(pks_common::i18n::msg(
                    "[cluster] node {0} (id={1}) address '{2}' parse failed: {3}. \
                     Check the [cluster.nodes] config; format must be host:port",
                    &[
                        &(nodes.len() + 1).to_string(),
                        &n.id.to_string(),
                        &n.rpc_addr,
                        &e.to_string(),
                    ],
                ))
            })?;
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
            tracing::warn!("[cluster].enabled=true but nodes empty, falling back to single-node mode");
            return Ok(Some(ClusterConfig::single_node()));
        }

        let single = nodes.len() <= 1;
        // ReplicationConfig 的多数派 = node_count / 2 + 1（majority() 方法），无需显式存 quorum。
        // replication_factor 仅用于校验合理性（用户配的应 <= node_count）。
        let rf = self.replication_factor.max(1);
        if rf > nodes.len() {
            tracing::warn!(
                replication_factor = rf,
                node_count = nodes.len(),
                "[cluster].replication_factor exceeds node count, majority computed from actual node count"
            );
        }
        let replication = ReplicationConfig {
            node_count: nodes.len(),
            single_node: single,
            ..Default::default()
        };

        Ok(Some(ClusterConfig {
            local_id: NodeId::new(self.local_id),
            nodes,
            replication,
        }))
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
                NodeConfigEntry {
                    id: 1,
                    rpc_addr: "127.0.0.1:8001".into(),
                    rack_id: Some("rack-a".into()),
                },
                NodeConfigEntry {
                    id: 2,
                    rpc_addr: "127.0.0.1:8002".into(),
                    rack_id: Some("rack-a".into()),
                },
                NodeConfigEntry {
                    id: 3,
                    rpc_addr: "127.0.0.1:8003".into(),
                    rack_id: Some("rack-b".into()),
                },
            ],
            replication_factor: 3,
            ..Default::default()
        };
        let rt = cfg
            .to_cluster_config()
            .expect("应成功解析")
            .expect("应生成运行时配置");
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
                NodeConfigEntry {
                    id: 1,
                    rpc_addr: "127.0.0.1:8001".into(),
                    rack_id: None,
                },
                NodeConfigEntry {
                    id: 2,
                    rpc_addr: "127.0.0.1:8002".into(),
                    rack_id: None,
                },
            ],
            replication_factor: 2,
            ..Default::default()
        };
        let rt = cfg
            .to_cluster_config()
            .expect("应成功解析")
            .expect("应生成运行时配置");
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

    /// 🟠-2（审计批次 03）：节点地址解析失败应返回 Err，而非静默跳过。
    ///
    /// 原实现 `continue` 跳过坏节点 → 用户配 3 节点实际只生效 2 节点，
    /// replication_factor=3 的多数派（3/2+1=2）可能凑不齐 → 集群静默不可用。
    /// 修复后 fail-loud：第一个坏地址就报错，阻止以残缺拓扑启动。
    #[test]
    fn o2_malformed_node_addr_returns_error_not_silent_skip() {
        let cfg = ClusterConfigSection {
            enabled: true,
            local_id: 1,
            nodes: vec![
                NodeConfigEntry {
                    id: 1,
                    rpc_addr: "127.0.0.1:8001".into(),
                    rack_id: None,
                },
                NodeConfigEntry {
                    id: 2,
                    rpc_addr: "not-a-valid-addr".into(), // 无法解析为 SocketAddr
                    rack_id: None,
                },
            ],
            replication_factor: 2,
            ..Default::default()
        };
        let result = cfg.to_cluster_config();
        assert!(
            result.is_err(),
            "坏地址应返回 Err 而非静默跳过，实际: {:?}",
            result
        );
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("解析失败") || msg.contains("parse"),
            "错误消息应说明地址解析失败: {}",
            msg
        );
    }
}

#[cfg(all(test, feature = "distributed"))]
mod to_cluster_config_boundary_tests {
    use super::*;
    use crate::distributed::types::NodeId;

    fn node(id: u64, addr: &str) -> NodeConfigEntry {
        NodeConfigEntry {
            id,
            rpc_addr: addr.to_string(),
            rack_id: None,
        }
    }

    #[test]
    fn disabled_cluster_returns_none() {
        let mut s = ClusterConfigSection::default();
        s.nodes = vec![node(1, "127.0.0.1:8000")];
        // enabled=false（默认）→ Ok(None) 即使配了节点
        assert!(s.to_cluster_config().unwrap().is_none());
    }

    #[test]
    fn enabled_without_nodes_degrades_single_node() {
        let mut s = ClusterConfigSection::default();
        s.enabled = true;
        let cfg = s.to_cluster_config().unwrap().expect("应返回 Some");
        assert!(cfg.replication.single_node, "空 nodes 退化为单节点");
        // ClusterConfig::single_node() 的 nodes 为空 Vec（本节点地址不进列表）
        assert_eq!(cfg.nodes.len(), 0);
    }

    #[test]
    fn multi_node_parses_addrs_and_derives_internal_port() {
        let mut s = ClusterConfigSection::default();
        s.enabled = true;
        s.nodes = vec![
            node(1, "127.0.0.1:8000"),
            node(2, "127.0.0.1:8100"),
            node(3, "127.0.0.1:8200"),
        ];
        let cfg = s.to_cluster_config().unwrap().unwrap();
        assert_eq!(cfg.nodes.len(), 3);
        assert!(!cfg.replication.single_node);
        // internal 端口 = rpc 端口 + 1
        for n in &cfg.nodes {
            assert_eq!(
                n.internal_addr.unwrap().port(),
                n.rpc_addr.port() + 1,
                "Raft gRPC 端口应自动派生"
            );
        }
        assert_eq!(cfg.local_id, NodeId::new(1));
    }

    #[test]
    fn bad_addr_fails_loud_with_node_context() {
        let mut s = ClusterConfigSection::default();
        s.enabled = true;
        s.nodes = vec![
            node(1, "127.0.0.1:8000"),
            node(2, "not a valid addr"),
        ];
        let err = s.to_cluster_config().expect_err("坏地址必须 fail-loud");
        let msg = err.to_string();
        assert!(msg.contains("解析失败") || msg.contains("host:port"), "错误应带修正指引：{msg}");
        assert!(msg.contains('2') && msg.contains("id=2"), "错误应指明第几个节点：{msg}");
    }

    #[test]
    fn replication_factor_larger_than_nodes_warns_but_proceeds() {
        // rf > 节点数：warn 但不拒（多数派按实际节点数算）
        let mut s = ClusterConfigSection::default();
        s.enabled = true;
        s.replication_factor = 5;
        s.nodes = vec![node(1, "127.0.0.1:8000"), node(2, "127.0.0.1:8100")];
        let cfg = s.to_cluster_config().unwrap().unwrap();
        assert_eq!(cfg.replication.node_count, 2);
    }

    #[test]
    fn single_node_config_section_not_single_when_two_nodes() {
        let mut s = ClusterConfigSection::default();
        s.enabled = true;
        s.nodes = vec![node(1, "127.0.0.1:8000"), node(2, "127.0.0.1:8100")];
        let cfg = s.to_cluster_config().unwrap().unwrap();
        assert!(!cfg.replication.single_node);
    }
}
