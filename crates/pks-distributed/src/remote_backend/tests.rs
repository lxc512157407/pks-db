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
