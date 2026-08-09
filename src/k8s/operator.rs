//! PKS-DB K8s Operator — CRD Spec 定义 + Reconcile 设计骨架
//!
//! ## 架构定位
//!
//! K8s Operator 作为**独立 binary crate**实现（类似 `plugins/` 目录下的独立 crate），
//! 不在主 lib 中引入 kube/k8s-openapi 重量级依赖链。
//!
//! 本模块提供：
//! 1. `PksDbClusterSpec` — CRD spec 的 Rust 类型（serde 兼容，与 YAML 对齐）
//! 2. `ReconcilePlan` — 从 spec 推导期望的 K8s 资源清单
//! 3. 设计文档：Operator binary 如何 watch + reconcile
//!
//! ## CRD 定义
//!
//! CRD YAML 在 `deploy/chart/templates/cluster-crd.yaml`，kind = PksDbCluster。
//! Operator binary（待建 `operator/` crate）watch 此 CRD，按 spec 调和：
//!   - StatefulSet（存储节点）
//!   - Deployment（计算节点，Disaggregated 模式）
//!   - Service / Headless Service
//!   - ConfigMap（集群配置）
//!   - HPA（计算节点自动扩缩容）

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// PksDbCluster CRD Spec（与 deploy/chart/templates/cluster-crd.yaml openAPIV3Schema 对齐）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PksDbClusterSpec {
    /// 部署模式：Coupled | Disaggregated
    pub mode: ClusterMode,
    /// 存储节点副本数（StatefulSet replicas）
    pub storage_replicas: i32,
    /// 计算节点副本数（Deployment replicas，Disaggregated 模式）
    #[serde(default)]
    pub compute_replicas: i32,
    /// Raft 复制因子（通常 = storage_replicas）
    #[serde(default)]
    pub replication_factor: Option<i32>,
    /// 初始分片数
    #[serde(default)]
    pub shard_count: Option<i32>,
}

/// 集群部署模式
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ClusterMode {
    /// 耦合模式：存储+计算在同一 Pod（传统分布式）
    Coupled,
    /// 存算分离：存储 StatefulSet + 计算 Deployment
    Disaggregated,
}

impl Default for ClusterMode {
    fn default() -> Self {
        Self::Coupled
    }
}

/// 从 CRD spec 推导出的期望 K8s 资源清单
///
/// Operator 的 reconcile 循环比较 ReconcilePlan 与集群实际状态，
/// 差异部分通过 Server-Side Apply 补齐。
#[derive(Debug, Clone)]
pub struct ReconcilePlan {
    /// 存储节点期望副本数
    pub storage_replicas: i32,
    /// 计算节点期望副本数（Disaggregated 模式，Coupled = 0）
    pub compute_replicas: i32,
    /// 是否需要计算节点 Deployment
    pub needs_compute_deployment: bool,
    /// 是否需要 HPA
    pub needs_hpa: bool,
    /// 集群配置（序列化为 ConfigMap data）
    pub config: BTreeMap<String, String>,
}

impl PksDbClusterSpec {
    /// 从 spec 推导 reconcile 计划
    pub fn reconcile_plan(&self) -> ReconcilePlan {
        let mut config = BTreeMap::new();
        config.insert("mode".to_string(), format!("{:?}", self.mode));
        config.insert(
            "storageReplicas".to_string(),
            self.storage_replicas.to_string(),
        );
        config.insert(
            "computeReplicas".to_string(),
            self.compute_replicas.to_string(),
        );
        if let Some(rf) = self.replication_factor {
            config.insert("replicationFactor".to_string(), rf.to_string());
        }
        if let Some(sc) = self.shard_count {
            config.insert("shardCount".to_string(), sc.to_string());
        }

        let (compute_replicas, needs_compute_deployment, needs_hpa) = match self.mode {
            ClusterMode::Coupled => (0, false, false),
            ClusterMode::Disaggregated => {
                let cr = self.compute_replicas.max(1);
                (cr, true, cr > 1)
            }
        };

        ReconcilePlan {
            storage_replicas: self.storage_replicas.max(1),
            compute_replicas,
            needs_compute_deployment,
            needs_hpa,
            config,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coupled_mode_no_compute() {
        let spec = PksDbClusterSpec {
            mode: ClusterMode::Coupled,
            storage_replicas: 3,
            compute_replicas: 0,
            replication_factor: Some(3),
            shard_count: Some(4),
        };
        let plan = spec.reconcile_plan();
        assert_eq!(plan.storage_replicas, 3);
        assert_eq!(plan.compute_replicas, 0);
        assert!(!plan.needs_compute_deployment);
        assert!(!plan.needs_hpa);
    }

    #[test]
    fn disaggregated_mode_with_compute() {
        let spec = PksDbClusterSpec {
            mode: ClusterMode::Disaggregated,
            storage_replicas: 3,
            compute_replicas: 5,
            replication_factor: Some(3),
            shard_count: Some(8),
        };
        let plan = spec.reconcile_plan();
        assert_eq!(plan.storage_replicas, 3);
        assert_eq!(plan.compute_replicas, 5);
        assert!(plan.needs_compute_deployment);
        assert!(plan.needs_hpa);
        assert!(plan.config.contains_key("mode"));
        assert!(plan.config.contains_key("shardCount"));
    }

    #[test]
    fn min_replicas_enforced() {
        let spec = PksDbClusterSpec {
            mode: ClusterMode::Disaggregated,
            storage_replicas: 0,
            compute_replicas: 0,
            replication_factor: None,
            shard_count: None,
        };
        let plan = spec.reconcile_plan();
        assert_eq!(plan.storage_replicas, 1, "storage min 1");
        assert_eq!(plan.compute_replicas, 1, "compute min 1 in Disaggregated");
    }

    #[test]
    fn spec_serialization_roundtrip() {
        let spec = PksDbClusterSpec {
            mode: ClusterMode::Disaggregated,
            storage_replicas: 3,
            compute_replicas: 2,
            replication_factor: Some(3),
            shard_count: Some(4),
        };
        let json = serde_json::to_string(&spec).unwrap();
        let back: PksDbClusterSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(spec, back);
    }
}
