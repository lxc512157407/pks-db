use super::DistributedRuntime;
use crate::error::PksResult;
use std::sync::Arc;

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::distributed::TestStorage;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::transport::PassthroughTransport;
    use crate::distributed::transport::ReplicationTransport;
    use crate::distributed::types::NodeId;
    use crate::storage::pks_backend::StorageBackend;

    /// 构造无 shard_router/rpc 的单节点 Runtime（split/rebalance/merge 会报错）
    fn runtime_no_shard_deps() -> Arc<DistributedRuntime> {
        Arc::new(
            DistributedRuntime::builder()
                .config(crate::distributed::types::ClusterConfig::single_node())
                .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
                .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
                .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
                .build(),
        )
    }

    /// split_shards 缺少 shard_router → 错误
    #[test]
    fn split_shards_requires_shard_router() {
        let rt = runtime_no_shard_deps();
        let err = rt.split_shards(&["t1".into()]).unwrap_err();
        assert!(
            err.to_string().contains("shard_router"),
            "应报 shard_router 缺失: {}",
            err
        );
    }

    /// split_shards 仅有 router 缺少 rpc → 错误
    #[test]
    fn split_shards_requires_rpc() {
        use crate::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
        use crate::distributed::types::NodeAddr;
        use std::net::SocketAddr;

        let nodes = vec![NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:8001".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        }];
        let config = Arc::new(ShardConfig::default());
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(config, shard_map, Vec::new()));

        let rt = Arc::new(
            DistributedRuntime::builder()
                .config(crate::distributed::types::ClusterConfig::single_node())
                .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
                .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
                .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
                .shard_router(router)
                .build(),
        );
        let err = rt.split_shards(&["t1".into()]).unwrap_err();
        assert!(
            err.to_string().contains("rpc") || err.to_string().contains("需要 rpc"),
            "应报 rpc_client 缺失: {}",
            err
        );
    }

    /// rebalance_shards 缺少 shard_router → 错误
    #[test]
    fn rebalance_requires_shard_router() {
        let rt = runtime_no_shard_deps();
        let err = rt.rebalance_shards(4, &["t1".into()]).unwrap_err();
        assert!(
            err.to_string().contains("shard_router"),
            "应报 shard_router 缺失: {}",
            err
        );
    }

    /// merge_shards 缺少 shard_router → 错误
    #[test]
    fn merge_requires_shard_router() {
        let rt = runtime_no_shard_deps();
        let err = rt.merge_shards(&["t1".into()]).unwrap_err();
        assert!(
            err.to_string().contains("shard_router"),
            "应报 shard_router 缺失: {}",
            err
        );
    }

    /// install_split_trigger: 安装后 split_trigger 不为 None
    #[test]
    fn split_trigger_install() {
        use crate::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
        use crate::distributed::types::NodeAddr;
        use std::net::SocketAddr;

        let nodes = vec![NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:8001".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        }];
        let config = Arc::new(ShardConfig::default());
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(config, shard_map, Vec::new()));

        let rt = Arc::new(
            DistributedRuntime::builder()
                .config(crate::distributed::types::ClusterConfig::single_node())
                .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
                .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
                .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
                .shard_router(router)
                .build(),
        );

        assert!(rt.split_trigger.lock().is_none(), "初始 split_trigger 为 None");
        rt.install_split_trigger();
        assert!(rt.split_trigger.lock().is_some(), "install_split_trigger 后应为 Some");
    }

    /// install_rebalance_trigger: 安装后 rebalance_trigger 不为 None
    #[test]
    fn rebalance_trigger_install() {
        use crate::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
        use crate::distributed::types::NodeAddr;
        use std::net::SocketAddr;

        let nodes = vec![NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:8001".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        }];
        let config = Arc::new(ShardConfig::default());
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(ShardRouter::new(config, shard_map, Vec::new()));

        let rt = Arc::new(
            DistributedRuntime::builder()
                .config(crate::distributed::types::ClusterConfig::single_node())
                .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
                .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
                .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
                .shard_router(router)
                .build(),
        );

        assert!(rt.rebalance_trigger.lock().is_none(), "初始 rebalance_trigger 为 None");
        rt.install_rebalance_trigger();
        assert!(rt.rebalance_trigger.lock().is_some(), "install_rebalance_trigger 后应为 Some");
    }
}

impl DistributedRuntime {
    // ─── 动态分片分裂/重平衡（2026-08-06 接线） ─────────────────────────

    /// 触发分片分裂（shard_count 翻倍）。
    ///
    /// ⚠️ 单节点视角的手动触发，假设本节点有全集群 rpc 访问。
    /// 真正生产级需要集群级协调（所有节点同步切路由），本轮标注此边界。
    /// 需注入 shard_router + rpc_client（builder.with_rpc）。
    pub fn split_shards(
        &self,
        tables: &[String],
    ) -> PksResult<crate::distributed::shard_split::MigrationReport> {
        let (router, rpc) = self.shard_migration_deps()?;
        let plan = crate::distributed::shard_split::ShardManager::plan_split(
            &router,
            &self.config,
            &[],
            tables,
        )?;
        let report = self.run_migration(plan, rpc, &router, &[])?;
        Ok(report)
    }

    /// 触发重平衡到指定 shard 数。
    ///
    /// 若有 ClusterScaler，从各节点 request_count 填充 node_loads 传入 plan_rebalance，
    /// 使 Leader 分配按负载加权（D6-4）。
    pub fn rebalance_shards(
        &self,
        target_count: u32,
        tables: &[String],
    ) -> PksResult<crate::distributed::shard_split::MigrationReport> {
        let (router, rpc) = self.shard_migration_deps()?;

        // D6-4：从 ClusterScaler 读各节点负载，传入 rebalance 计划做加权 Leader 分配。
        let node_loads: std::collections::HashMap<crate::distributed::types::NodeId, u64> =
            if let Some(scaler) = &self.cluster_scaler {
                scaler
                    .serving_nodes()
                    .iter()
                    .map(|n| (n.node_id, n.request_count()))
                    .collect()
            } else {
                std::collections::HashMap::new()
            };

        let plan = crate::distributed::shard_split::ShardManager::plan_rebalance(
            &router,
            &self.config,
            &[],
            tables,
            target_count,
            &node_loads,
        )?;
        let report = self.run_migration(plan, rpc, &router, &[])?;
        Ok(report)
    }

    /// 触发分片合并（shard_count 减半）。
    ///
    /// 与 split 对称：plan_merge(old_count/2) → execute → rebuild coordinator。
    /// 合并后旧 shard 的 coordinator 被 rebuild 自然清理（重建整个 map）。
    /// 需 shard_count >= 2。
    pub fn merge_shards(
        &self,
        tables: &[String],
    ) -> PksResult<crate::distributed::shard_split::MigrationReport> {
        let (router, rpc) = self.shard_migration_deps()?;
        let plan = crate::distributed::shard_split::ShardManager::plan_merge(
            &router,
            &self.config,
            &[],
            tables,
        )?;
        let report = self.run_migration(plan, rpc, &router, &[])?;
        Ok(report)
    }

    /// D6：安装 rebalance 触发器（auto_scale 后台线程检测到不均衡时调用）。
    /// 封装 rebalance_shards，通过 Weak<DistributedRuntime> 避免循环引用。
    /// 在 build() 后、start_background_tasks 前由 builder 调用。
    ///
    /// **delta 语义（修复 ScaleIn 反向扩容 bug）**：
    /// - `delta > 0`：ScaleOut，新目标 = current + delta
    /// - `delta < 0`：ScaleIn，新目标 = (current - |delta|).max(1)
    /// - `delta == 0`：仅重平衡，shard 数不变
    pub fn install_rebalance_trigger(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let trigger: Arc<dyn Fn(i32) + Send + Sync> = Arc::new(move |delta: i32| {
            if let Some(rt) = weak.upgrade() {
                let current = rt
                    .shard_router
                    .as_ref()
                    .map(|r| r.config().shard_count)
                    .unwrap_or(1) as i32;
                let new_target = if delta > 0 {
                    current + delta
                } else if delta < 0 {
                    (current + delta).max(1) // delta 为负，current+delta = current - |delta|
                } else {
                    current.max(1)
                };
                match rt.rebalance_shards(new_target as u32, &[]) {
                    Ok(report) => {
                        tracing::info!(
                            rows_migrated = report.rows_migrated,
                            rows_failed = report.rows_failed,
                            new_target,
                            "rebalance completed"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "rebalance failed");
                    }
                }
            }
        });
        *self.rebalance_trigger.lock() = Some(trigger);
    }

    /// D3：安装自动分片分裂回调（供 auto_split 后台线程调用）。
    ///
    /// 与 `install_rebalance_trigger` 同构：用 `Weak<Self>` 打破 Arc 循环，
    /// 后台线程检测到热点时 upgrade 为 `Arc<DistributedRuntime>` 并调
    /// `trigger_split_if_hot()`。builder 默认不安装（`split_trigger` 为 None），
    /// 用户需显式调用本方法启用自动分裂——与 `auto_split=true` 配合使用。
    pub fn install_split_trigger(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let trigger: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(rt) = weak.upgrade()
                && let Err(e) = rt.trigger_split_if_hot()
            {
                tracing::warn!(error = %e, "auto split failed");
            }
        });
        *self.split_trigger.lock() = Some(trigger);
    }
}
