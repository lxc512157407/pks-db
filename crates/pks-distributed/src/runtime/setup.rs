use super::CacheInvalidator;
use crate::distributed::hlc::HlcClock;
use crate::distributed::replication::ReplicationCoordinator;
use crate::distributed::state_machine::PksDbStateMachine;
use crate::distributed::transport::ReplicationTransport;
use crate::distributed::types::{ClusterConfig, NodeId};
use crate::distributed::wal_hook::RaftReplicationHook;
use crate::storage::wal::{WalEntry, WalOpType};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// 集群级 split 协调：注册 shard_config_hook（build 时，sm 还是具体类型）。
/// apply ShardConfigChange 时：切 router + 写 shard_map.json（审查 #2）。
/// coordinator rebuild 在 run_migration 显式做（hook 只切 router + 持久化）。
pub(super) fn install_shard_config_hook(
    sm: &Arc<PksDbStateMachine>,
    shard_router: &Option<Arc<crate::distributed::shard_router::ShardRouter>>,
    raft_dir: &Option<PathBuf>,
) {
    let router_for_hook = shard_router.clone();
    let raft_dir_for_hook = raft_dir.clone();
    sm.set_shard_config_hook(move |config, map| {
        if let Some(ref router) = router_for_hook {
            router.update_shard_map(map.clone());
            router.update_config(config.clone());
            if let Some(ref dir) = raft_dir_for_hook {
                let snapshot = (config.clone(), map.clone());
                match serde_json::to_string_pretty(&snapshot) {
                    Ok(json) => {
                        let path = dir.join("shard_map.json");
                        if let Err(e) = std::fs::write(&path, json) {
                            tracing::warn!(error = %e, "shard_map.json write failed");
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "shard_map.json serialization failed"),
                }
            }
            tracing::info!(
                shard_count = config.shard_count,
                "shardconfigchange applied: router switched + persisted"
            );
        }
    });
}

/// 缓存中毒修复（Phase 2）：若注入了 executor 共享的 cache_manager/generations，
/// 在状态机挂失效回调。Leader 本地 apply 与 Follower 复制 apply 都经此路径，
/// 保证 DML 在所有节点统一失效本地缓存 + 推进 generation（跨节点失效天然成立）。
pub(super) fn install_invalidate_hook(
    sm: &Arc<PksDbStateMachine>,
    cache_manager: &Option<Arc<dyn CacheInvalidator>>,
    table_generations: &Option<Arc<dashmap::DashMap<String, Arc<std::sync::atomic::AtomicU64>>>>,
    instance_id: Option<u64>,
) {
    let (cache_mgr, gens, inst_id) = match (
        cache_manager.clone(),
        table_generations.clone(),
        instance_id,
    ) {
        (Some(cm), Some(g), Some(id)) => (cm, g, id),
        _ => return,
    };
    let gens_for_state_machine = Arc::clone(&gens);
    sm.set_invalidate_hook(move |table: &str| {
        // 命名空间与 executor.cache_table_key 一致：{instance_id}::{table}
        let cache_key = format!("{}::{}", inst_id, table);
        cache_mgr.invalidate_table(cache_key.as_str());
        // 推进 generation（fetch_add 幂等，多次调用无害）
        if let Some(g) = gens.get(table) {
            g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        } else {
            gens.entry(table.to_string())
                .or_insert_with(|| Arc::new(std::sync::atomic::AtomicU64::new(0)))
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    // Bug 2：注入共享 generation map，使 restore_snapshot 后能清空+重初始化。
    sm.set_table_generations(gens_for_state_machine);
}

/// G2: 打开持久化存储。配置了 raft_dir 则打开 RaftLogStore + RaftStateStore 接通落盘；
/// 否则退回纯内存（测试用）。打开失败时退化为内存模式（崩溃即丢日志/任期/投票）。
pub(super) fn open_persistence(
    raft_dir: &Option<PathBuf>,
) -> (
    Option<crate::distributed::raft_log::RaftLogStore>,
    Option<crate::distributed::raft_log::RaftStateStore>,
) {
    let Some(dir) = raft_dir else {
        return (None, None);
    };
    let ls = match crate::distributed::raft_log::RaftLogStore::open(dir) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(
                error = %e,
                dir = %dir.display(),
                "raftlogstore open failed; degrading to in-memory mode (logs lost on crash)"
            );
            None
        }
    };
    let ss = match crate::distributed::raft_log::RaftStateStore::open(dir) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(
                error = %e,
                dir = %dir.display(),
                "raftstatestore open failed; degrading to in-memory mode (term/votes lost on crash)"
            );
            None
        }
    };
    (ls, ss)
}

/// Multi-Raft：为每个 shard（除 shard 0）建独立 coordinator，并触发崩溃恢复。
/// 结果写入 `shard_coord_map`。shared-leader 模式（复用同一 transport + election）。
pub(super) fn build_multi_shard_coordinators(
    router: &crate::distributed::shard_router::ShardRouter,
    raft_dir: &Option<PathBuf>,
    config: &ClusterConfig,
    transport: &Arc<dyn ReplicationTransport>,
    sm: &Arc<PksDbStateMachine>,
    hlc: &Arc<HlcClock>,
    shard_coord_map: &mut HashMap<
        crate::distributed::shard_router::ShardId,
        Arc<ReplicationCoordinator>,
    >,
) {
    for shard_id in router.shard_ids() {
        if shard_id.0 == 0 {
            continue; // shard 0 已有默认 coordinator
        }
        let (ls, ss) = match raft_dir {
            Some(dir) => (
                crate::distributed::raft_log::RaftLogStore::open_for_shard(dir, shard_id).ok(),
                crate::distributed::raft_log::RaftStateStore::open_for_shard(dir, shard_id).ok(),
            ),
            None => (None, None),
        };
        let sc = Arc::new(ReplicationCoordinator::with_persistence_for_shard(
            shard_id,
            config.clone(),
            transport.clone(),
            sm.clone(),
            hlc.clone(),
            ls,
            ss,
        ));
        if raft_dir.is_some() {
            let _ = sc.recover_from_log_store();
        }
        shard_coord_map.insert(shard_id, sc);
    }
    tracing::info!(
        shard_count = shard_coord_map.len() + 1,
        per_shard_coordinators = shard_coord_map.len(),
        "multi-raft: per-shard coordinators built (shared-leader mode)"
    );
}

/// D9: 构建 CDC 回调。注入了 cdc_manager 时返回 Some(cb)，批次复制成功后 fan-out 变更事件。
/// source_node/leader_id 用本节点实际 ID（原硬编码 NodeId::new(1) 致多节点环境所有事件错误归属节点 1）。
/// 回调 trait object 的包装类型即线程安全契约。
#[allow(clippy::type_complexity)]
pub(super) fn build_cdc_callback(
    cdc_manager: Option<&Arc<crate::distributed::cdc::DistributedCdcManager>>,
    local_id: NodeId,
) -> Option<Arc<dyn Fn(&[WalEntry]) + Send + Sync>> {
    let mgr = cdc_manager?;
    let mgr = mgr.clone();
    Some(Arc::new(move |entries: &[WalEntry]| {
        use crate::distributed::cdc::{CdcChangeSet, CdcEvent};
        let events: Vec<CdcEvent> = entries
            .iter()
            .filter(|e| {
                matches!(
                    e.op_type,
                    WalOpType::Insert | WalOpType::Update | WalOpType::Delete
                )
            })
            .map(|e| {
                let change_type = match e.op_type {
                    WalOpType::Insert => crate::protocol::event::ChangeEventType::Insert,
                    WalOpType::Update => crate::protocol::event::ChangeEventType::Update,
                    _ => crate::protocol::event::ChangeEventType::Delete,
                };
                CdcEvent {
                    table: e.table.clone(),
                    id: e.key,
                    change_type,
                    after: std::collections::HashMap::new(), // WAL 不存完整行（CdcHook after_wal 补真实载荷）
                    lsn: e.lsn.0,
                    timestamp: e.lsn.0, // 用 LSN 做时间序号
                    source_node: local_id,
                }
            })
            .collect();
        if events.is_empty() {
            return;
        }
        let end_lsn = entries.last().map(|e| e.lsn.0).unwrap_or(0);
        let changeset = CdcChangeSet {
            events,
            start_lsn: entries.first().map(|e| e.lsn.0).unwrap_or(0),
            end_lsn,
            commit_index: end_lsn,
            leader_id: local_id,
        };
        mgr.fan_out_changeset(&changeset);
    }) as Arc<dyn Fn(&[WalEntry]) + Send + Sync>)
}

/// 若存在 CDC 回调则附加到 replication hook，否则原样返回。
/// 回调 trait object 的包装类型即线程安全契约。
#[allow(clippy::type_complexity)]
pub(super) fn maybe_attach_cdc(
    hook: RaftReplicationHook,
    cdc_cb: Option<&Arc<dyn Fn(&[WalEntry]) + Send + Sync>>,
) -> RaftReplicationHook {
    match cdc_cb {
        Some(cb) => hook.with_cdc_callback(cb.clone()),
        None => hook,
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod setup_tests {
    use super::*;

    /// open_persistence：None → 纯内存 (None, None)
    #[test]
    fn open_persistence_none_is_memory_mode() {
        let (ls, ss) = open_persistence(&None);
        assert!(ls.is_none() && ss.is_none(), "无 raft_dir 退回内存模式");
    }

    /// open_persistence：合法临时目录 → 双 Some（日志+任期落盘接通）
    #[test]
    fn open_persistence_valid_dir() {
        let td = tempfile::tempdir().unwrap();
        let (ls, ss) = open_persistence(&Some(td.path().to_path_buf()));
        assert!(ls.is_some(), "RaftLogStore 打开成功");
        assert!(ss.is_some(), "RaftStateStore 打开成功");
    }

    /// build_cdc_callback：未注入 manager → None
    #[test]
    fn cdc_callback_none_without_manager() {
        assert!(build_cdc_callback(None, NodeId::new(1)).is_none());
    }

    /// build_cdc_callback：注入后返回 Some，回调对 DML 事件映射 ChangeEventType
    #[test]
    fn cdc_callback_maps_dml_events() {
        let mgr = std::sync::Arc::new(crate::distributed::cdc::DistributedCdcManager::new(NodeId::new(7)));
        let cb = build_cdc_callback(Some(&mgr), NodeId::new(7)).expect("有 manager 应 Some");

        let mk = |op: WalOpType, table: &str, key: i64, lsn: u64| {
            WalEntry::new(crate::storage::wal::WalLsn(lsn), crate::storage::wal::TxnId(0),
                          crate::storage::wal::WalLsn(0), op, table.into(), key, vec![])
        };
        let entries = vec![
            mk(WalOpType::Insert, "t1", 1, 10),
            mk(WalOpType::Update, "t1", 2, 11),
            mk(WalOpType::Delete, "t2", 3, 12),
        ];
        // 回调不 panic（fan-out 到 manager 内部通道）；DDL 等非 DML 已被过滤不报错
        cb(&entries);
        cb(&[]); // 空批次直接 return 分支
    }

    /// ShardRouter + invalidate hook 端到端验证（使用 TestStorage 走真实 apply 路径）
    #[test]
    fn sharding_and_invalidate_hook_e2e() {
        use crate::distributed::shard_router::{ShardConfig, ShardMap, ShardRouter, ShardStrategy, ShardId, ShardPlacement};
        use crate::distributed::state_machine::{PksDbStateMachine, RaftStateMachine};
        use crate::distributed::types::{NodeId, RaftLogEntry};
        use crate::storage::wal::{WalEntry, WalLsn, TxnId, WalOpType};
        use crate::integration_tests::TestStorage;
        use crate::storage::binary_codec::decoding::encode_compact_values;
        use crate::storage::pks_backend::CompactValue;
        use std::sync::Arc;

        // 构造状态机 + Router
        let storage = Arc::new(TestStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage.clone() as Arc<dyn crate::storage::pks_backend::StorageBackend>));

        // 注入 ShardRouter（模拟 install_shard_config_hook 后的状态）
        let config = Arc::new(ShardConfig { shard_count: 4, shard_key: "id".into(), strategy: ShardStrategy::Hash, replication_factor: 3 });
        let mut map = ShardMap::default();
        map.placements.insert(ShardId(0), ShardPlacement::new(ShardId(0), NodeId(0), vec![]));
        let router = Arc::new(ShardRouter::new(config.clone(), map.clone(), vec![]));
        
        // 验证初始 Router 状态
        assert_eq!(router.config().shard_count, 4);

        // 注入 invalidate hook（install_invalidate_hook 真实路径：MockCache 记录失效键）
        use crate::distributed::runtime::CacheInvalidator;
        use dashmap::DashMap;
        use std::sync::atomic::AtomicU64;
        #[derive(Clone)]
        struct MockCache { invalidated: Arc<std::sync::Mutex<Vec<String>>> }
        impl CacheInvalidator for MockCache {
            fn invalidate_table(&self, cache_key: &str) {
                self.invalidated.lock().unwrap().push(cache_key.to_string());
            }
        }
        let cache = Arc::new(MockCache { invalidated: Arc::new(std::sync::Mutex::new(vec![])) });
        let gens: Arc<DashMap<String, Arc<AtomicU64>>> = Arc::new(DashMap::new());
        gens.insert("t1".into(), Arc::new(AtomicU64::new(5)));
        install_invalidate_hook(&sm, &Some(cache.clone() as Arc<dyn CacheInvalidator>), &Some(gens.clone()), Some(42));

        // 模拟 DML apply → invalidate_hook（走真实 apply_wal_entry 路径）
        let values = encode_compact_values(&[CompactValue::Null]);
        let entry = WalEntry::new(
            WalLsn(1), TxnId(1), WalLsn(0),
            WalOpType::Insert, "t1".into(), 1, values
        );
        let raft_entry = RaftLogEntry::new(1, 1, entry);
        sm.apply(&raft_entry).expect("apply 应成功");

        // 验证 DML 已写入 storage（经 trait 的 scan 验证 t1 有数据）
        use crate::storage::pks_backend::StorageBackend;
        let rows = storage.scan("t1").expect("scan 应成功");
        assert_eq!(rows.len(), 1, "DML 已写入 t1 一行");

        // 验证 invalidate hook 真正被 DML apply 触发：cache_key 命名空间 + generation 推进
        let inv = cache.invalidated.lock().unwrap();
        assert!(inv.iter().any(|k| k == "42::t1"), "cache_key 应为 instance_id::table（实际 {inv:?}）");
        drop(inv);
        let gen_now = gens.get("t1").unwrap().load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(gen_now, 6, "generation 应从 5 推进到 6");

        // 注入 shard_config_hook（真实 install 路径）后 apply ShardConfigChange → router 切换 + 落盘
        let td = tempfile::tempdir().unwrap();
        install_shard_config_hook(&sm, &Some(router.clone()), &Some(td.path().to_path_buf()));
        let new_config = ShardConfig { shard_count: 8, shard_key: "id".into(), strategy: ShardStrategy::Hash, replication_factor: 3 };
        let mut new_map = ShardMap::default();
        new_map.placements.insert(ShardId(0), ShardPlacement::new(ShardId(0), NodeId(0), vec![]));
        new_map.placements.insert(ShardId(1), ShardPlacement::new(ShardId(1), NodeId(1), vec![]));
        let data = serde_json::to_vec(&(new_config, new_map)).unwrap();
        let sc_entry = RaftLogEntry::new(1, 2, WalEntry::new(
            WalLsn(2), TxnId(2), WalLsn(0), WalOpType::ShardConfigChange, "meta".into(), 0, data
        ));
        sm.apply(&sc_entry).expect("ShardConfigChange apply 应成功");
        assert_eq!(router.config().shard_count, 8, "router config 应已切换到 8 分片");
        assert_eq!(router.shard_map_snapshot().placements.len(), 2, "router map 应已更新");
        assert!(td.path().join("shard_map.json").exists(), "shard_map.json 应已持久化");
    }
}
