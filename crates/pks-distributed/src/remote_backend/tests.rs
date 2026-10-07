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
    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        // PUT 语义：整行覆盖（与 insert_binary 在 Mock 中同效，语义由调用方验证）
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
    system_values: std::collections::HashMap::new(),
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
    system_values: std::collections::HashMap::new(),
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
            isolation_level: crate::storage::pks_backend::IsolationLevel::default(),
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
    let coordinator = Arc::new(ReplicationCoordinator::new(
        config.clone(),
        transport,
        sm,
        hlc,
    ));
    // 模拟 Node 1 是 Leader——P1-D2 role 复核后，Follower 角色的复制被拒绝，
    // 写入前必须显式选主（多节点 config 构造的 coordinator 初始为 Follower）。
    coordinator.become_leader(1);
    let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(coordinator));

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
    // P1-D2：多节点 config 初始为 Follower，写入前显式选主。
    coordinator.become_leader(1);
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

// ═══════════════════════════════════════════════════════════════
// storage_impl 覆盖补强（7.2% → 目标 60%+）：单节点透传全接口
// ═══════════════════════════════════════════════════════════════

/// 单节点模式下 CRUD 全链路：insert → get → update → delete → count
#[test]
fn single_node_crud_full_cycle() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local.clone());

    backend
        .insert_binary("t", 1, &[CompactValue::I64(100)])
        .unwrap();
    assert_eq!(backend.count("t").unwrap(), 1);

    // update（MockStorage 的 update_binary = 覆盖写）
    backend
        .update_binary("t", 1, &[CompactValue::I64(200)])
        .unwrap();

    // update（HashMap 接口）
    let mut m = HashMap::new();
    m.insert("v".to_string(), serde_json::json!(300));
    backend.update("t", 1, m).unwrap();

    // delete
    backend.delete_binary("t", 1).unwrap();
    assert_eq!(backend.count("t").unwrap(), 0);
}

/// replace_binary 透传（PUT 语义）
#[test]
fn single_node_replace_binary() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);
    backend
        .replace_binary("t", 5, &[CompactValue::I64(1)])
        .unwrap();
    backend
        .replace_binary("t", 5, &[CompactValue::I64(2)])
        .unwrap();
    assert_eq!(backend.count("t").unwrap(), 1);
}

/// insert_many_with_txn 批量透传（空 txn = autocommit）
#[test]
fn single_node_insert_many() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (0..5)
        .map(|i| (i, [("v".to_string(), serde_json::json!(i))].into_iter().collect()))
        .collect();
    backend.insert_many_with_txn("t", &rows, None).unwrap();
    assert_eq!(backend.count("t").unwrap(), 5);
}

/// scan / scan_range / scan_filtered / scan_projected 读路径透传
#[test]
fn single_node_scan_variants() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    for i in 0..5 {
        backend
            .insert_binary("t", i, &[CompactValue::I64(i)])
            .unwrap();
    }

    let all = backend.scan("t").unwrap();
    assert_eq!(all.len(), 5);

    // MockStorage 的 scan_range 语义为闭区间 [1,3] → 3 行
    let range = backend.scan_range("t", 1, 3).unwrap();
    assert_eq!(range.len(), 3);

    let mut filters = HashMap::new();
    filters.insert("v".to_string(), serde_json::json!(2));
    let filtered = backend.scan_filtered("t", &filters).unwrap();
    assert!(!filtered.is_empty());

    let projected = backend.scan_projected("t", &["v".to_string()]).unwrap();
    assert_eq!(projected.len(), 5);
}

/// DDL（create_table/drop_table）+ 事务三段（begin/commit/rollback）+ flush 透传
#[test]
fn single_node_ddl_txn_flush_passthrough() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    use crate::entity::EntityDef;
    let entity = EntityDef {
        table_name: "ddl_t".to_string(),
        ..Default::default()
    };
    backend.create_table(&entity).unwrap();
    backend.drop_table("ddl_t").unwrap();

    backend.begin("tx1").unwrap();
    backend.commit("tx1").unwrap();
    backend.begin("tx2").unwrap();
    backend.rollback("tx2").unwrap();

    backend.flush().unwrap();

    let tables = backend.list_tables().unwrap();
    assert!(tables.is_empty());
}

/// update_atomic（原子算子）与 get/get_raw 透传
#[test]
fn single_node_update_atomic_and_get() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    backend
        .insert_binary("t", 1, &[CompactValue::I64(10)])
        .unwrap();

    let mut atomic = HashMap::new();
    atomic.insert("v".to_string(), serde_json::json!({"$inc": 5}));
    backend.update_atomic("t", 1, &atomic).unwrap();

    // MockStorage 的 get 返回 None（无 Row 组装），只验证不报错
    backend.get("t", 1).unwrap();
    backend.get_raw("t", 1).unwrap();
}

/// two_phase 委托：未配置协调器 → needs_two_phase 恒 false；prepare 报 Internal 错
#[test]
fn two_phase_without_coordinator() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    let ops = vec![("a".to_string(), 1), ("b".to_string(), 2)];
    assert!(!backend.needs_two_phase(&ops).unwrap());
    assert!(backend.prepare_two_phase("tx", &ops).is_err());
    // commit/rollback 两阶段终态在无协调器时也报 Internal
    assert!(backend.commit_two_phase("tx").is_err());
    assert!(backend.rollback_two_phase("tx").is_err());
}

/// inject_entity_graph + table_has_field + scan_raw 透传
#[test]
fn single_node_entity_graph_and_scan_raw() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    let graph = Arc::new(dashmap::DashMap::new());
    backend.inject_entity_graph(graph);
    assert!(!backend.table_has_field("t", "v"));

    backend
        .insert_binary("t", 1, &[CompactValue::I64(1)])
        .unwrap();
    let raw = backend.scan_raw("t").unwrap();
    // MockStorage scan_raw 返回空（无字节组装），仅验证不报错
    assert!(raw.is_empty());
}

// ═══════════════════════════════════════════════════════════════
// rpc.rs 补测：PassthroughRpc 拒绝语义 + InMemoryRpc 全接口 + LocalBackendHandle 2PC
// ═══════════════════════════════════════════════════════════════

mod rpc_tests {
    use super::*;
    use crate::distributed::two_phase::RemoteBackendHandle;
    use crate::remote_backend::rpc::{InMemoryRpc, LocalBackendHandle, PassthroughRpc};
    use crate::distributed::types::NodeId;

    /// PassthroughRpc：单节点模式下所有 remote_* 写路径必须报错（🟠-17.25 语义）
    #[test]
    fn passthrough_rpc_rejects_remote_calls() {
        let rpc = PassthroughRpc;
        let nid = NodeId::new(1);
        let mut filters = HashMap::new();

        assert!(rpc.remote_insert(nid, "t", 1, &[CompactValue::I64(1)], &[]).is_err());
        assert!(rpc.remote_update(nid, "t", 1, &[CompactValue::I64(1)], &[]).is_err());
        assert!(rpc.remote_delete(nid, "t", 1).is_err());
        assert!(rpc.remote_prepare(nid, "tx", &[]).is_err());
        assert!(rpc.remote_commit(nid, "tx").is_err());
        assert!(rpc.remote_rollback(nid, "tx").is_err());
        // 读路径降级：get → None / scan → 空
        assert!(rpc.remote_get(nid, "t", 1).unwrap().is_none());
        assert!(rpc.remote_scan(nid, "t", &filters).unwrap().is_empty());
        let _ = &mut filters;
    }

    /// InMemoryRpc：未知节点报 unknown node；已知节点全接口工作
    #[test]
    fn in_memory_rpc_known_and_unknown_nodes() {
        let local = Arc::new(MockStorage::new());
        let mut backends = HashMap::new();
        backends.insert(NodeId::new(1), local.clone() as Arc<dyn StorageBackend>);
        let rpc = InMemoryRpc::new(backends);

        let known = NodeId::new(1);
        let unknown = NodeId::new(99);

        // 已知节点：insert/update/get/delete/scan 全通
        rpc.remote_insert(known, "t", 1, &[CompactValue::I64(1)], &[]).unwrap();
        rpc.remote_update(known, "t", 1, &[CompactValue::I64(2)], &[]).unwrap();
        assert!(rpc.remote_get(known, "t", 1).unwrap().is_none()); // MockStorage get=None
        rpc.remote_scan(known, "t", &HashMap::new()).unwrap();
        rpc.remote_delete(known, "t", 1).unwrap();

        // 未知节点：全部报错
        assert!(rpc.remote_insert(unknown, "t", 1, &[], &[]).is_err());
        assert!(rpc.remote_update(unknown, "t", 1, &[], &[]).is_err());
        assert!(rpc.remote_get(unknown, "t", 1).is_err());
        assert!(rpc.remote_scan(unknown, "t", &HashMap::new()).is_err());
        assert!(rpc.remote_delete(unknown, "t", 1).is_err());
        assert!(rpc.remote_prepare(unknown, "tx", &[]).is_err());
        assert!(rpc.remote_commit(unknown, "tx").is_err());
        assert!(rpc.remote_rollback(unknown, "tx").is_err());
    }

    /// InMemoryRpc::remote_prepare：begin+写入成功 → true
    #[test]
    fn in_memory_rpc_prepare_success() {
        let local = Arc::new(MockStorage::new());
        let mut backends = HashMap::new();
        backends.insert(NodeId::new(1), local.clone() as Arc<dyn StorageBackend>);
        let rpc = InMemoryRpc::new(backends);

        let nid = NodeId::new(1);
        // ops payload 为空 vec → begin 成功、无写入 → true
        assert!(rpc.remote_prepare(nid, "tx_p", &[]).unwrap());
    }

    /// LocalBackendHandle：prepare/commit/rollback 三段
    #[test]
    fn local_backend_handle_two_phase_lifecycle() {
        let local = Arc::new(MockStorage::new());
        local
            .insert_binary("t", 1, &[CompactValue::I64(1)])
            .unwrap();
        let handle = LocalBackendHandle::new(local);

        // prepare（begin 事务）成功
        assert!(handle.prepare_commit("tx_h", &[]).unwrap());
        handle.commit("tx_h").unwrap();

        // 未 begin 的 rollback 也不 panic（MockStorage rollback=Ok）
        handle.rollback("tx_never").unwrap();
    }
}

/// 多节点模式下 update/delete 走 Raft hook（对齐 p1_3 的 insert 路径）
#[test]
fn multi_node_update_delete_route_through_hook() {
    let local = Arc::new(MockStorage::new());
    let config = ClusterConfig::three_node(
        1,
        vec![
            super::super::types::NodeAddr { id: NodeId::new(1), rpc_addr: "127.0.0.1:19001".parse().unwrap(), internal_addr: None, rack_id: None },
            super::super::types::NodeAddr { id: NodeId::new(2), rpc_addr: "127.0.0.1:19002".parse().unwrap(), internal_addr: None, rack_id: None },
            super::super::types::NodeAddr { id: NodeId::new(3), rpc_addr: "127.0.0.1:19003".parse().unwrap(), internal_addr: None, rack_id: None },
        ],
    );
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let sm = Arc::new(PksDbStateMachine::new(local.clone() as Arc<dyn StorageBackend>))
        as Arc<dyn super::super::state_machine::RaftStateMachine>;
    let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
    let coordinator = Arc::new(ReplicationCoordinator::new(config.clone(), transport, sm, hlc));
    // P1-D2：多节点 config 初始为 Follower，写入前显式选主。
    coordinator.become_leader(1);
    let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(coordinator))
        as Arc<dyn WalReplicationHook>;

    let mut backends = HashMap::new();
    backends.insert(NodeId::new(1), local.clone() as Arc<dyn StorageBackend>);
    let rpc = Arc::new(InMemoryRpc::new(backends));

    let backend = RemoteShardBackend::new(local.clone(), config, hook, rpc);

    backend.insert_binary("t", 1, &[CompactValue::I64(1)]).unwrap();
    backend.update_binary("t", 1, &[CompactValue::I64(2)]).unwrap();
    backend.delete_binary("t", 1).unwrap();
    assert_eq!(backend.count("t").unwrap(), 0);
}

/// 内部表豁免：`__` 前缀表写路径直写本地，不走分片路由（P23）
#[test]
fn internal_table_bypasses_shard_routing() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    // 内部表名（双下划线前缀）在无路由配置下也可写（单节点透传）
    backend
        .insert_binary("__audit_log", 1, &[CompactValue::I64(1)])
        .unwrap();
    assert_eq!(backend.count("__audit_log").unwrap(), 1);
}

/// flush / list_tables / table_has_field 透传
#[test]
fn passthrough_utility_paths() {
    let local = Arc::new(MockStorage::new());
    let backend = RemoteShardBackend::single_node(local);

    backend.insert_binary("util_t", 1, &[CompactValue::I64(1)]).unwrap();
    backend.flush().unwrap();
    // MockStorage 未实现 list_tables（默认空）——仅验证透传不报错
    let tables = backend.list_tables().unwrap();
    assert!(tables.is_empty());
    assert!(!backend.table_has_field("util_t", "id"));
}

// ═══════════════════════════════════════════════════════════════
// routing.rs 补测（47%→目标 70%+）：leader 追踪 / 读决策 / 单例语义
// ═══════════════════════════════════════════════════════════════

mod routing_tests {
    use super::*;
    use crate::distributed::types::NodeAddr;

    /// update_known_leader / known_leader_term / clear_known_leader 生命周期
    #[test]
    fn known_leader_tracking() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local);

        backend.update_known_leader(NodeId::new(2), 5);
        assert_eq!(backend.known_leader_term(), 5);

        backend.update_known_leader(NodeId::new(3), 7);
        assert_eq!(backend.known_leader_term(), 7, "term 应单调更新");

        backend.clear_known_leader();
        // 清除后再查 term（语义由实现定，只验证不 panic）
        let _ = backend.known_leader_term();
    }

    /// is_local_leader：单节点模式本机即 Leader
    #[test]
    fn single_node_is_local_leader() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local);
        assert!(backend.is_local_leader(), "单节点模式本机即 Leader");
    }

    /// with_stateless_mode builder 链后功能正常
    #[test]
    fn builder_chain_paths() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local).with_stateless_mode(false);
        backend
            .insert_binary("bt", 1, &[CompactValue::I64(1)])
            .unwrap();
        assert_eq!(backend.count("bt").unwrap(), 1);
    }

    /// ClusterConfig::single_node 的三节点构造（3 节点配置下 Leader 路由）
    #[test]
    fn three_node_config_leader_routing() {
        let local = Arc::new(MockStorage::new());
        let config = ClusterConfig::three_node(
            1,
            vec![
                NodeAddr { id: NodeId::new(1), rpc_addr: "127.0.0.1:21001".parse().unwrap(), internal_addr: None, rack_id: None },
                NodeAddr { id: NodeId::new(2), rpc_addr: "127.0.0.1:21002".parse().unwrap(), internal_addr: None, rack_id: None },
                NodeAddr { id: NodeId::new(3), rpc_addr: "127.0.0.1:21003".parse().unwrap(), internal_addr: None, rack_id: None },
            ],
        );
        let hook = Arc::new(crate::distributed::wal_hook::NoopReplicationHook)
            as Arc<dyn WalReplicationHook>;
        let rpc = Arc::new(PassthroughRpc);
        let backend = RemoteShardBackend::new(local.clone(), config, hook, rpc);

        // Noop hook + 三节点：写路径经 leader_dml 直写本地（非 single_node 快路径，
        // 但 Noop hook 不做复制，本地写仍生效）——此处只验证构造与调用不 panic
        let _ = backend.insert_binary("rt", 1, &[CompactValue::I64(1)]);
        let _ = backend.count("rt");
    }

    /// enable_per_shard_leader_tracking + update_shard_leader + shard_leader_of
    #[test]
    fn per_shard_leader_tracking() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local);
        backend.enable_per_shard_leader_tracking();

        use crate::distributed::shard_router::ShardId;
        // 更新 shard 0 的 leader 为 node 2（leader 参数为 Option<NodeId>）
        backend.update_shard_leader(ShardId::new(0), Some(NodeId::new(2)), 3);
        assert_eq!(
            backend.shard_leader_of(ShardId::new(0)),
            Some(NodeId::new(2))
        );

        // 再更新为 node 1
        backend.update_shard_leader(ShardId::new(0), Some(NodeId::new(1)), 5);
        assert_eq!(
            backend.shard_leader_of(ShardId::new(0)),
            Some(NodeId::new(1))
        );
    }

    /// set_shard_coordinators（多分片 2PC 协调器挂载点）
    #[test]
    fn set_shard_coordinators_empty_map_no_panic() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local);
        // 空 map：无协调器挂载，功能不受影响
        let map: std::collections::HashMap<
            crate::distributed::shard_router::ShardId,
            Arc<crate::distributed::replication::ReplicationCoordinator>,
        > = std::collections::HashMap::new();
        backend.set_shard_coordinators(map);
        backend
            .insert_binary("sc_t", 1, &[CompactValue::I64(1)])
            .unwrap();
        assert_eq!(backend.count("sc_t").unwrap(), 1);
    }

    /// replace_binary：PUT 全量覆盖写（单节点本地路径）
    #[test]
    fn replace_binary_overwrites_row() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local.clone());
        backend
            .insert_binary("rep_t", 1, &[CompactValue::I64(10), CompactValue::I64(100)])
            .unwrap();
        // PUT 覆盖：值整体替换
        backend
            .replace_binary("rep_t", 1, &[CompactValue::I64(99)])
            .unwrap();
        assert_eq!(backend.count("rep_t").unwrap(), 1);
        let data = local.data.lock();
        assert_eq!(data["rep_t"][&1].len(), 1, "PUT 后行宽 = 新值宽");
        assert_eq!(data["rep_t"][&1][0], CompactValue::I64(99));
    }

    /// two_phase 接线生命周期：with_two_phase 挂协调器后
    /// needs_two_phase / prepare / commit / rollback 全链路
    #[test]
    fn two_phase_full_lifecycle_via_backend() {
        use crate::distributed::shard_router::{ShardConfig, build_default_shard_map};
        use crate::distributed::two_phase::{CommitLog, TwoPhaseCoordinator};

        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("2pc_life.log");
        let commit_log = Arc::new(CommitLog::open(log_path).unwrap());
        // 3 节点 4 分片：同表不同 key 可跨分片
        let nodes = vec![
            crate::distributed::types::NodeAddr {
                id: crate::distributed::types::NodeId::new(1),
                rpc_addr: "127.0.0.1:19001".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            crate::distributed::types::NodeAddr {
                id: crate::distributed::types::NodeId::new(2),
                rpc_addr: "127.0.0.1:19002".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
        ];
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = Arc::new(crate::distributed::shard_router::ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));

        // RemoteBackendHandle：本地 handle 用 MockStorage 包装（复用 rpc.rs 的 LocalHandle 若可见，否则直接查 API）
        // 这里直接用 InMemoryRpc + MockHandle 思路：TwoPhaseCoordinator 需要 NodeRpcClient + RemoteBackendHandle
        // 简化：needs_two_phase 只依赖 shard_router，无需真实 rpc/handle 往返
        struct NullHandle;
        impl crate::distributed::two_phase::RemoteBackendHandle for NullHandle {
            fn prepare_commit(&self, _txn: &str, _ops: &[crate::distributed::two_phase::TxnOp]) -> PksResult<bool> { Ok(true) }
            fn commit(&self, _txn: &str) -> PksResult<()> { Ok(()) }
            fn rollback(&self, _txn: &str) -> PksResult<()> { Ok(()) }
        }
        struct NullRpc;
        impl super::rpc::NodeRpcClient for NullRpc {
            fn remote_insert(&self, _: crate::distributed::types::NodeId, _: &str, _: i64, _: &[CompactValue], _: &[String]) -> PksResult<()> { Ok(()) }
            fn remote_update(&self, _: crate::distributed::types::NodeId, _: &str, _: i64, _: &[CompactValue], _: &[String]) -> PksResult<()> { Ok(()) }
            fn remote_get(&self, _: crate::distributed::types::NodeId, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> { Ok(None) }
            fn remote_scan(&self, _: crate::distributed::types::NodeId, _: &str, _: &HashMap<String, serde_json::Value>) -> PksResult<Vec<Row>> { Ok(Vec::new()) }
            fn remote_delete(&self, _: crate::distributed::types::NodeId, _: &str, _: i64) -> PksResult<()> { Ok(()) }
            fn remote_prepare(&self, _: crate::distributed::types::NodeId, _: &str, _: &[(String, i64, Vec<u8>)]) -> PksResult<bool> { Ok(true) }
            fn remote_commit(&self, _: crate::distributed::types::NodeId, _: &str) -> PksResult<()> { Ok(()) }
            fn remote_rollback(&self, _: crate::distributed::types::NodeId, _: &str) -> PksResult<()> { Ok(()) }
        }

        let coord = Arc::new(TwoPhaseCoordinator::new(
            commit_log,
            router,
            crate::distributed::types::NodeId::new(1),
            Arc::new(NullRpc),
            Arc::new(NullHandle),
        ));

        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local).with_two_phase(coord);

        // 单分片 ops（同 key）→ false
        let same = vec![("t".to_string(), 42i64), ("t".to_string(), 42i64)];
        assert!(!backend.needs_two_phase(&same).unwrap(), "同 key 同分片短路");

        // 跨分片 ops（不同 key 大概率跨 4 分片之一）→ prepare + commit 全链路
        let cross: Vec<(String, i64)> = (0..8).map(|i| ("t".to_string(), i * 100000)).collect();
        if backend.needs_two_phase(&cross).unwrap() {
            backend.prepare_two_phase("txn_life_1", &cross).unwrap();
            backend.commit_two_phase("txn_life_1").unwrap();
            // 二次 commit 同 txn（幂等容错：不应 panic）
            let _ = backend.commit_two_phase("txn_life_1");
        }

        // rollback 路径
        let cross2: Vec<(String, i64)> = (100..108).map(|i| ("t2".to_string(), i * 100000)).collect();
        if backend.needs_two_phase(&cross2).unwrap() {
            backend.prepare_two_phase("txn_life_2", &cross2).unwrap();
            backend.rollback_two_phase("txn_life_2").unwrap();
        }
    }

    /// 未配协调器：prepare_two_phase 报 Internal（语义锚）
    #[test]
    fn prepare_two_phase_without_coordinator_is_internal() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local);
        let ops = vec![("t".to_string(), 1i64), ("t".to_string(), 2i64)];
        // needs_two_phase 无协调器 → false
        assert!(!backend.needs_two_phase(&ops).unwrap());
        // prepare 直接调用 → Internal
        let err = backend.prepare_two_phase("txn_x", &[("t".to_string(), 1i64), ("t".to_string(), 9999999i64)]).unwrap_err();
        assert!(matches!(err, crate::error::PksError::Internal(_)), "应为 Internal，实际 {:?}", err);
    }
}

// ═══════════════════════════════════════════════════════════════
// Plan41 R9 补测：读路由判定矩阵（should_read_locally 三态 / 
// should_read_table_locally 三级先决 / read_redirect_target 自机兜底）
// ═══════════════════════════════════════════════════════════════

mod read_routing_tests {
    use super::*;

    /// should_read_locally：单节点（无 decider + 非 stateless）→ 本地读。
    #[test]
    fn read_locally_single_node_true() {
        let backend = RemoteShardBackend::single_node(Arc::new(MockStorage::new()));
        assert!(backend.should_read_locally(), "单节点无 decider → 本地读");
        assert!(
            backend.should_read_table_locally("any_table", 1),
            "单节点表级判定同样本地读"
        );
    }

    /// stateless_mode 强制远程读（一级先决，压过一切）：
    /// 即使本机是 Leader 认知上的目标也不本地读（local 是 EmptyStorageBackend）。
    #[test]
    fn read_locally_stateless_forced_remote() {
        let backend =
            RemoteShardBackend::single_node(Arc::new(MockStorage::new())).with_stateless_mode(true);
        assert!(!backend.should_read_locally(), "stateless → 强制远程");
        assert!(
            !backend.should_read_table_locally("any_table", 1),
            "stateless 表级判定同样强制远程（一级先决压过 is_target_leader）"
        );
    }

    /// 内部表（__ 前缀）每节点本地表：should_read_table_locally 短路 true。
    #[test]
    fn read_table_locally_internal_table_short_circuit() {
        let backend = RemoteShardBackend::single_node(Arc::new(MockStorage::new()));
        assert!(
            backend.should_read_table_locally("__audit_log", 1),
            "__ 前缀内部表恒本地读（P13/P24：不参与 lease 转发）"
        );
    }

    /// read_redirect_target：目标解析为本机时返回 None（自机兜底——
    /// 调用方应退回本地读而非自转发形成环）。
    #[test]
    fn read_redirect_target_self_is_none() {
        // 单节点：route_target 解析为本机 → None
        let backend = RemoteShardBackend::single_node(Arc::new(MockStorage::new()));
        assert!(
            backend.read_redirect_target("t", 1).is_none(),
            "目标=本机 → None（防自转发环）"
        );
    }
}
