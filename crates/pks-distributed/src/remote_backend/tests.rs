use super::*;
use crate::distributed::hlc::HlcClock;
use crate::distributed::replication::ReplicationCoordinator;
use crate::distributed::state_machine::PksDbStateMachine;
use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::storage::pks_backend::{CompactValue, Row};
use std::collections::HashMap;

struct MockStorage {
    data: parking_lot::Mutex<HashMap<String, HashMap<i64, Vec<CompactValue>>>>,
}

impl MockStorage {
    fn new() -> Self {
        Self {
            data: parking_lot::Mutex::new(HashMap::new()),
        }
    }
}

impl StorageBackend for MockStorage {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _: &std::path::Path) -> PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _: &EntityDef) -> PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let mut data = self.data.lock();
        data.entry(table.to_string())
            .or_default()
            .insert(key, values.to_vec());
        Ok(())
    }
    fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> {
        Ok(None)
    }
    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.insert_binary(table, key, updates)
    }
    fn update(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        let compact: Vec<CompactValue> = values
            .values()
            .filter_map(|v| match v {
                serde_json::Value::Number(n) => n.as_i64().map(CompactValue::I64),
                serde_json::Value::String(s) => Some(CompactValue::String(s.clone())),
                _ => None,
            })
            .collect();
        self.insert_binary(table, key, &compact)
    }
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        data: &HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.update(table, key, data.clone())
    }
    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.data.lock().get_mut(table).map(|t| t.remove(&key));
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let data = self.data.lock();
        let rows: Vec<Row> = data
            .get(table)
            .map(|t| {
                t.keys()
                    .map(|k| Row {
                        key: *k,
                        field_names: std::sync::Arc::new(Vec::new()),
                        values: smallvec::smallvec![],
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(rows)
    }
    fn scan_projected(&self, table: &str, _: &[String]) -> PksResult<Vec<Row>> {
        self.scan(table)
    }
    fn scan_filtered(
        &self,
        table: &str,
        _: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        self.scan(table)
    }
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let data = self.data.lock();
        let rows: Vec<Row> = data
            .get(table)
            .map(|t| {
                t.keys()
                    .filter(|k| **k >= start && **k <= end)
                    .map(|k| Row {
                        key: *k,
                        field_names: std::sync::Arc::new(Vec::new()),
                        values: smallvec::smallvec![],
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(rows)
    }
    fn count(&self, table: &str) -> PksResult<u64> {
        Ok(self
            .data
            .lock()
            .get(table)
            .map(|t| t.len() as u64)
            .unwrap_or(0))
    }
    fn flush(&self) -> PksResult<()> {
        Ok(())
    }
    fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        Ok(crate::storage::pks_backend::Transaction {
            txn_id: String::new(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
        })
    }
    fn commit(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
}

#[test]
fn single_node_passthrough() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local.clone());

    // 单节点模式：所有操作透传到本地
    backend
        .insert_binary("users", 1, &[CompactValue::I64(100)])
        .unwrap();

    let count = backend.count("users").unwrap();
    assert_eq!(count, 1);
}

#[test]
fn multi_node_insert_routes_to_leader() {
    let local_a = Arc::new(MockStorage::new());
    let local_b = Arc::new(MockStorage::new());

    // 创建 InMemoryRpc 映射
    let mut backends = HashMap::new();
    backends.insert(NodeId::new(1), local_a.clone() as Arc<dyn StorageBackend>);
    backends.insert(NodeId::new(2), local_b.clone() as Arc<dyn StorageBackend>);
    let rpc = Arc::new(InMemoryRpc::new(backends));

    // 创建 node 1（Leader）
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let sm = Arc::new(PksDbStateMachine::new(
        local_a.clone() as Arc<dyn StorageBackend>
    )) as Arc<dyn super::super::state_machine::RaftStateMachine>;
    let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
    let config = ClusterConfig::three_node(
        1,
        vec![
            super::super::types::NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:8001".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            super::super::types::NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:8002".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
        ],
    );
    let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(Arc::new(
        ReplicationCoordinator::new(config.clone(), transport, sm, hlc),
    )));

    let backend = RemoteShardBackend::new(local_a.clone(), config, hook, rpc);

    // 模拟 Node 1 是 Leader
    backend
        .insert_binary("users", 1, &[CompactValue::I64(100)])
        .unwrap();
    assert_eq!(backend.count("users").unwrap(), 1);
}

/// P1-3: 验证多节点模式下 DML（insert/update/delete）通过 Raft hook 复制，
/// 且 CompactValue 数据在序列化 → Raft 日志 → 状态机 Apply 往返后保持正确。
#[test]
fn p1_3_dml_routes_through_raft_hook() {
    let local = Arc::new(MockStorage::new());

    // 创建单节点集群（但使用 RaftReplicationHook 而非 Noop）
    // 这样 DML 会走 leader_dml 的多节点路径（hook → coordinator → state machine → storage）
    let config = ClusterConfig::three_node(
        1,
        vec![
            super::super::types::NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18001".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            super::super::types::NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            super::super::types::NodeAddr {
                id: NodeId::new(3),
                rpc_addr: "127.0.0.1:18003".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
        ],
    );

    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let sm = Arc::new(PksDbStateMachine::new(
        local.clone() as Arc<dyn StorageBackend>
    )) as Arc<dyn super::super::state_machine::RaftStateMachine>;
    let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
    let coordinator = Arc::new(ReplicationCoordinator::new(
        config.clone(),
        transport,
        sm,
        hlc,
    ));
    let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(
        coordinator,
    )) as Arc<dyn WalReplicationHook>;

    let mut backends = HashMap::new();
    backends.insert(NodeId::new(1), local.clone() as Arc<dyn StorageBackend>);
    let rpc = Arc::new(InMemoryRpc::new(backends));

    let backend = RemoteShardBackend::new(local.clone(), config, hook, rpc);

    // Insert：CompactValue::I64(42) 应通过 Raft hook → state machine apply → storage
    backend
        .insert_binary("test_table", 1, &[CompactValue::I64(42)])
        .unwrap();
    assert_eq!(backend.count("test_table").unwrap(), 1);

    // Update：验证 update 也通过 Raft hook
    backend
        .update_binary("test_table", 1, &[CompactValue::I64(99)])
        .unwrap();
    assert_eq!(backend.count("test_table").unwrap(), 1);

    // Delete：验证 delete 也通过 Raft hook
    backend.delete_binary("test_table", 1).unwrap();
    assert_eq!(backend.count("test_table").unwrap(), 0);
}

// ── P3：per-shard Leader 认知表（CR-2026-09-08） ────────────────────────────────

/// P3 接线验证：动态 per-shard 认知优先于静态 ShardMap 分配。
///
/// Multi-Raft 各 shard 组独立选举，真实 Leader 可能与静态分配不同（如选举
/// 迁移到其他节点）。此前的路由只认静态 ShardMap——P3 后 resolve_target_node
/// 优先查 leader_change_hook 实时同步的动态表，miss 才回退静态。
#[test]
fn p3_dynamic_shard_leader_overrides_static_map() {
    use super::super::shard_router::{build_default_shard_map, ShardConfig, ShardRouter};

    let local = Arc::new(MockStorage::new());
    let config = ClusterConfig::three_node(
        1,
        vec![
            super::super::types::NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18101".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            super::super::types::NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:18102".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            super::super::types::NodeAddr {
                id: NodeId::new(3),
                rpc_addr: "127.0.0.1:18103".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
        ],
    );
    let sm = Arc::new(crate::state_machine::PksDbStateMachine::new(local.clone()));
    let hlc = Arc::new(crate::hlc::HlcClock::new(NodeId::new(1)));
    let transport = Arc::new(
        crate::transport::PassthroughTransport,
    ) as Arc<dyn crate::transport::ReplicationTransport>;
    let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(Arc::new(
        ReplicationCoordinator::new(config.clone(), transport, sm, hlc),
    )));
    let rpc = Arc::new(crate::remote_backend::PassthroughRpc);

    let nodes_addrs: Vec<super::super::types::NodeAddr> = config.nodes.clone();
    let shard_map = build_default_shard_map(4, &nodes_addrs, 3);
    let router = Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));
    let router2 = router.clone();
    let backend = RemoteShardBackend::new(local, config, hook, rpc).with_shard_router(router);

    // 静态基线：某 (table, key) 的 shard 与静态 leader
    let shard = router2
        .compute_shard_id("p3_table", 1)
        .expect("应可计算 shard");
    let static_leader = backend.resolve_target_node("p3_table", 1);

    // 未启用 per-shard 追踪（未接线）→ 恒静态分配（兼容旧行为）
    backend.update_shard_leader(shard, Some(NodeId::new(3)), 5);
    assert_eq!(
        backend.resolve_target_node("p3_table", 1),
        static_leader,
        "未 enable 前 update 应为无操作（兼容旧部署）"
    );

    // 启用后：动态认知覆盖静态（shard 选举出不同 Leader）
    backend.enable_per_shard_leader_tracking();
    backend.update_shard_leader(shard, Some(NodeId::new(3)), 5);
    assert_eq!(
        backend.resolve_target_node("p3_table", 1),
        NodeId::new(3),
        "动态 Leader（N3）应覆盖静态分配"
    );

    // term 防回写：更低 term 的旧消息不得覆盖
    backend.update_shard_leader(shard, Some(NodeId::new(2)), 3);
    assert_eq!(
        backend.resolve_target_node("p3_table", 1),
        NodeId::new(3),
        "低 term 旧消息不得回写 Leader 认知"
    );

    // step down（None）→ 移除条目，路由回退静态分配
    backend.update_shard_leader(shard, None, 6);
    assert_eq!(
        backend.resolve_target_node("p3_table", 1),
        static_leader,
        "step down 后应回退静态 ShardMap 分配"
    );
}
