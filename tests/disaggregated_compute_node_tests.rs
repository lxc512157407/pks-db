//! Phase 3 存算分离集成测试：计算节点经 RPC 透明访问存储节点
//!
//! 端到端验证：
//! 1. 存储节点 = PaxBackend（有状态，本地冷层）
//! 2. 计算节点 = StatelessComputeNode（无状态，RemoteShardBackend 转发）
//! 3. InMemoryRpc 桥接两节点的 StorageBackend
//! 4. 计算节点写 → RPC → 存储节点存；计算节点读 → RPC → 存储节点取
//!
//! 这验证"计算节点无状态、数据在存储节点、经 RPC 透明访问"成立——Phase 3 的核心承诺。
#![cfg(feature = "distributed")]

use std::collections::HashMap;
use std::sync::Arc;

use pks_db::distributed::remote_backend::{InMemoryRpc, NodeRpcClient};
use pks_db::distributed::scaler::{ClusterScaler, ComputeNodeDesc};
use pks_db::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
use pks_db::distributed::shared_wal::{PalfWal, SharedWal};
use pks_db::distributed::stateless_compute::StatelessComputeNode;
use pks_db::distributed::types::{NodeAddr, NodeId};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::StorageBackend;
use tempfile::TempDir;

/// 构造测试用 shard router（单存储节点 = NodeId(1)，计算节点 = NodeId(2)）
fn make_router() -> Arc<ShardRouter> {
    let nodes = vec![NodeAddr {
        id: NodeId(1),
        rpc_addr: "127.0.0.1:8001".parse().unwrap(),
        internal_addr: None,
        rack_id: None,
    }];
    let shard_map = build_default_shard_map(4, &nodes, 1);
    Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ))
}

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 计算节点经 RPC 向存储节点写，再经 RPC 读回。
#[test]
fn compute_node_write_read_via_rpc() {
    let tmp = TempDir::new().unwrap();

    // ── 存储节点（NodeId(1)）：PaxBackend + 本地冷层 ──
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new_with_wal(tmp.path()).unwrap());
    storage.create_table(&make_entity()).unwrap();
    // 存储节点写入两条数据
    let mut vals1 = HashMap::new();
    vals1.insert("id".to_string(), serde_json::json!(1));
    vals1.insert("name".to_string(), serde_json::json!("alice"));
    storage.insert("users", 1, vals1).unwrap();
    let mut vals2 = HashMap::new();
    vals2.insert("id".to_string(), serde_json::json!(2));
    vals2.insert("name".to_string(), serde_json::json!("bob"));
    storage.insert("users", 2, vals2).unwrap();

    // ── InMemoryRpc：把 NodeId(1) 映射到存储节点 backend ──
    let mut backends: HashMap<NodeId, Arc<dyn StorageBackend>> = HashMap::new();
    backends.insert(NodeId(1), storage.clone());
    let rpc: Arc<dyn NodeRpcClient> = Arc::new(InMemoryRpc::new(backends));

    // ── 计算节点（NodeId(2)）：StatelessComputeNode ──
    let wal = Arc::new(PalfWal::new(2, true));
    let node = StatelessComputeNode::new(NodeId(2), wal, rpc, make_router());
    let compute_storage = node.storage_backend(); // RemoteShardBackend

    // 计算节点读存储节点的数据（经 RPC）
    let row = compute_storage.get("users", 1).unwrap().unwrap();
    assert_eq!(row.key, 1);

    // 计算节点经 RPC 读第二条
    let row2 = compute_storage.get("users", 2).unwrap().unwrap();
    assert_eq!(row2.key, 2);

    // 计算节点经 RPC 写新行 → 落到存储节点
    let mut vals3 = HashMap::new();
    vals3.insert("id".to_string(), serde_json::json!(3));
    vals3.insert("name".to_string(), serde_json::json!("carol"));
    compute_storage.insert("users", 3, vals3).unwrap();

    // 直接从存储节点验证数据真的落过去了
    let row3 = storage.get("users", 3).unwrap().unwrap();
    assert_eq!(row3.key, 3);
}

/// 计算节点重启（重建 StatelessComputeNode）后，仍能经 RPC 读到存储节点的数据。
/// 验证"计算节点无状态、数据持久在存储节点"——计算节点丢弃后数据不丢。
#[test]
fn compute_node_restart_still_reads() {
    let tmp = TempDir::new().unwrap();
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new_with_wal(tmp.path()).unwrap());
    storage.create_table(&make_entity()).unwrap();
    let mut vals = HashMap::new();
    vals.insert("id".to_string(), serde_json::json!(100));
    vals.insert("name".to_string(), serde_json::json!("dave"));
    storage.insert("users", 100, vals).unwrap();

    let mut backends: HashMap<NodeId, Arc<dyn StorageBackend>> = HashMap::new();
    backends.insert(NodeId(1), storage.clone());
    let rpc: Arc<dyn NodeRpcClient> = Arc::new(InMemoryRpc::new(backends));
    let router = make_router();

    // 第一个计算节点实例
    let wal1 = Arc::new(PalfWal::new(2, true));
    let node1 = StatelessComputeNode::new(NodeId(2), wal1, rpc.clone(), router.clone());
    assert!(node1.storage_backend().get("users", 100).unwrap().is_some());
    node1.stop();
    drop(node1); // 丢弃（模拟崩溃/缩容）

    // 第二个计算节点实例（新 node，无任何本地状态）
    let wal2 = Arc::new(PalfWal::new(3, true));
    let node2 = StatelessComputeNode::new(NodeId(3), wal2, rpc, router);
    // 数据仍在存储节点，新计算节点经 RPC 读到
    let row = node2.storage_backend().get("users", 100).unwrap().unwrap();
    assert_eq!(row.key, 100);
}

/// StatelessComputeNode::start 增量重放：有 local_cache 时真应用 WAL entries。
#[test]
fn compute_node_start_replays_to_local_cache() {
    let tmp = TempDir::new().unwrap();
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new_with_wal(tmp.path()).unwrap());
    storage.create_table(&make_entity()).unwrap();

    let mut backends: HashMap<NodeId, Arc<dyn StorageBackend>> = HashMap::new();
    backends.insert(NodeId(1), storage.clone());
    let rpc: Arc<dyn NodeRpcClient> = Arc::new(InMemoryRpc::new(backends));

    // 用 SharedWal 写入一些 entries（模拟已存在的日志）
    use pks_db::distributed::shared_wal::SharedWal;
    use pks_db::distributed::types::AckLevel;
    use pks_db::storage::pax_backend::wal_codec::{PaxWalEntry, PaxWalOp};
    use pks_db::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    let wal: Arc<dyn SharedWal + Send + Sync> = Arc::new(PalfWal::new(2, true));
    let mut fields = HashMap::new();
    fields.insert("id".to_string(), serde_json::json!(42));
    fields.insert("name".to_string(), serde_json::json!("eve"));
    let entry = WalEntry::new(
        WalLsn::new(0),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Insert,
        "users".to_string(),
        42,
        PaxWalEntry {
            table: "users".to_string(),
            key: 42,
            op: PaxWalOp::Insert(fields),
        }
        .encode(),
    );
    wal.append(&[entry], AckLevel::LeaderOnly).unwrap();

    // local_cache = 一个独立 PaxBackend（内存）
    let cache: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
    cache.create_table(&make_entity()).unwrap();

    let node = StatelessComputeNode::new(NodeId(2), wal.clone(), rpc, make_router())
        .with_local_cache(cache.clone());

    node.start().unwrap();

    // 增量重放后，local_cache 应有 key=42
    let row = cache.get("users", 42).unwrap().unwrap();
    assert_eq!(row.key, 42);
}

/// Phase 2c: 计算节点启动后自动注册到 ClusterScaler，serving_nodes 包含本节点。
#[test]
fn compute_node_auto_registers_with_scaler() {
    let tmp = TempDir::new().unwrap();
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new_with_wal(tmp.path()).unwrap());
    storage.create_table(&make_entity()).unwrap();

    let mut backends: HashMap<NodeId, Arc<dyn StorageBackend>> = HashMap::new();
    backends.insert(NodeId(1), storage.clone());
    let rpc: Arc<dyn NodeRpcClient> = Arc::new(InMemoryRpc::new(backends));

    let wal: Arc<dyn SharedWal> = Arc::new(PalfWal::new(2, true));
    let scaler = Arc::new(ClusterScaler::new());

    let node = StatelessComputeNode::new(NodeId(2), wal, rpc, make_router())
        .with_cluster_scaler(scaler.clone())
        // start() 的 scaler 注册分支要求 rpc_addr 同时存在（stateless_compute.rs:340
        // 的 if let (Some(scaler), Some(rpc_addr))），缺 rpc_addr 会静默跳过注册
        .with_rpc_addr("127.0.0.1:8002".parse().unwrap());

    node.start().unwrap();

    // 启动后 scaler.serving_nodes() 应包含 NodeId(2)
    let serving = scaler.serving_nodes();
    assert!(serving.iter().any(|d| d.node_id == NodeId(2)));
}

/// Phase 2c: set_target_count + auto_scale_check 触发 ScaleOut。
#[test]
fn scale_out_trigger_rebalance() {
    let scaler = Arc::new(ClusterScaler::new());

    // 先注册一个 serving 节点
    let mut desc = ComputeNodeDesc::new(NodeId(1), "127.0.0.1:8001".parse().unwrap());
    desc.state = pks_db::distributed::scaler::ComputeNodeState::Serving;
    scaler.register(desc);

    // 目标设为 2 → 应触发 ScaleOut
    scaler.set_target_count(2);
    let action = scaler.auto_scale_check();
    match action {
        pks_db::distributed::scaler::AutoScaleAction::ScaleOut { count, .. } => {
            assert_eq!(count, 1);
        }
        _ => panic!("应返回 ScaleOut"),
    }
}
