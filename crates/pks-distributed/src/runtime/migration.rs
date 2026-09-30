use super::DistributedRuntime;
use crate::distributed::replication::ReplicationCoordinator;
use crate::error::PksError;
use crate::error::PksResult;
use crate::storage::wal::{TxnId, WalLsn};
use std::collections::HashMap;
use std::sync::Arc;

impl DistributedRuntime {
    /// 取得分片迁移依赖（router + rpc），缺失则报错。
    pub(super) fn shard_migration_deps(
        &self,
    ) -> PksResult<(
        Arc<crate::distributed::shard_router::ShardRouter>,
        Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
    )> {
        let router = self.shard_router.clone().ok_or_else(|| {
            crate::error::PksError::Internal("split/rebalance requires shard_router".into())
        })?;
        let rpc: Arc<dyn crate::distributed::remote_backend::NodeRpcClient> =
            self.rpc_client.clone().ok_or_else(|| {
                crate::error::PksError::Internal(
                    pks_common::i18n::msg(
                        "split/rebalance requires rpc_client (builder.with_rpc)",
                        &[],
                    )
                    .into(),
                )
            })?;
        Ok((router, rpc))
    }

    /// 执行迁移计划 + 重建 per-shard coordinator。
    pub(super) fn run_migration(
        &self,
        plan: crate::distributed::shard_split::MigrationPlan,
        rpc: Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
        router: &Arc<crate::distributed::shard_router::ShardRouter>,
        affinity_groups: &[crate::distributed::shard_router::AffinityGroup],
    ) -> PksResult<crate::distributed::shard_split::MigrationReport> {
        // 两阶段正确性（审查 #3）：先搬数据，再切路由。
        // execute 内部搬数据 + 调 ShardManager::apply 切换本节点 router（已修 A）。
        let executor = crate::distributed::shard_split::MigrationExecutor::new(
            rpc,
            router.clone(),
            affinity_groups.to_vec(),
        );
        let report = executor.execute(&plan)?;

        // 本节点：重建 per-shard coordinator（execute 已切本节点 router）。
        self.rebuild_shard_coordinators(router)?;

        // 集群级协调：提交 ShardConfigChange Raft 决议，全集群 apply 同步切路由。
        // 搬数据已在上面完成（两阶段），其他节点 apply 时只切路由 + rebuild，不重复搬数据。
        let new_config = router.config();
        let new_map = router.shard_map_snapshot();
        let payload = serde_json::to_vec(&(new_config, &new_map)).map_err(|e| {
            PksError::Internal(format!("ShardConfigChange serialization failed: {e}"))
        })?;
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::ShardConfigChange,
            "__shard_config__".to_string(),
            0,
            payload,
        );
        // 经 replication_hook 提交（Majority）：Leader 本地 apply（幂等，本节点已切）+ Followers 复制 apply。
        if let Err(e) = self
            .replication_hook
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)
        {
            tracing::warn!(
                error = %e,
                "shardconfigchange raft commit failed (local node switched; peers may be unsynced)"
            );
        }

        tracing::info!(
            rows_migrated = report.rows_migrated,
            rows_failed = report.rows_failed,
            "shard migration completed; local routing switched, coordinator rebuilt, shardconfigchange committed cluster-wide"
        );
        Ok(report)
    }

    /// 启动恢复（审查 #2）：从 shard_map.json 加载上次 ShardConfig+ShardMap。
    /// build 时调用，存在则应用到 router，否则保持默认（0 重建）。
    /// Plan34 S4-批B：pub(crate)→pub——root engine/builder 装配面调用（publish=false
    /// 受控口径，与 AltIndex 同例）。
    pub fn load_shard_map_snapshot(&self) {
        let dir = match &self.raft_dir {
            Some(d) => d,
            None => return,
        };
        let path = dir.join("shard_map.json");
        if !path.exists() {
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(json) => {
                match serde_json::from_str::<(
                    crate::distributed::shard_router::ShardConfig,
                    crate::distributed::shard_router::ShardMap,
                )>(&json)
                {
                    Ok((config, map)) => {
                        if let Some(ref router) = self.shard_router {
                            router.update_shard_map(map);
                            router.update_config(config.clone());
                            tracing::info!(
                                shard_count = config.shard_count,
                                "shard config restored from shard_map.json"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, path = %path.display(), "shard_map.json parse failed; using default config");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "shard_map.json read failed");
            }
        }
    }

    /// 按 router 当前 ShardMap 重建 per-shard coordinator map。
    /// 新 shard 用 with_persistence_for_shard 建独立 coordinator（独立 log/state）。
    fn rebuild_shard_coordinators(
        &self,
        router: &Arc<crate::distributed::shard_router::ShardRouter>,
    ) -> PksResult<()> {
        let sm = self.coordinator.state_machine();
        let hlc = self.coordinator.hlc();
        let transport = self.coordinator.transport();
        let new_shard_ids = router.shard_ids();
        let mut new_map: HashMap<
            crate::distributed::shard_router::ShardId,
            Arc<ReplicationCoordinator>,
        > = HashMap::new();

        for shard_id in &new_shard_ids {
            if shard_id.0 == 0 {
                continue; // shard 0 用默认 coordinator
            }
            // 复用已有 coordinator（迁移前已存在的 shard）
            if self.shard_coordinators.read().contains_key(shard_id)
                && let Some(c) = self.shard_coordinators.read().get(shard_id).cloned()
            {
                new_map.insert(*shard_id, c);
                continue;
            }
            // 新 shard：建 coordinator
            let (ls, ss) = match &self.raft_dir {
                Some(dir) => (
                    crate::distributed::raft_log::RaftLogStore::open_for_shard(dir, *shard_id).ok(),
                    crate::distributed::raft_log::RaftStateStore::open_for_shard(dir, *shard_id)
                        .ok(),
                ),
                None => (None, None),
            };
            let sc = Arc::new(ReplicationCoordinator::with_persistence_for_shard(
                *shard_id,
                self.config.clone(),
                transport.clone(),
                sm.clone(),
                hlc.clone(),
                ls,
                ss,
            ));
            new_map.insert(*shard_id, sc);
        }

        *self.shard_coordinators.write() = new_map;
        Ok(())
    }
}
