#![cfg(feature = "distributed")]
//! SQL/引擎层分布式 E2E（差距 #1 收口，CR-2026-09-08）。
//!
//! 覆盖此前零验证的生产链路：`PksDbBuilder::persistent` + `with_cluster_config`
//! （多节点自动 4 分片 + GrpcTransport + RemoteShardBackend 包装）→ DSQP 写
//! （超管身份）→ wal_hook Multi-Raft 分发复制 → Follower 真引擎 apply →
//! DSQP 读。集群选举/心跳由测试显式驱动（engine builder 不启动背景线程，
//! 生产由入口层负责——与 raft-node 先例同构）。
//!
//! 运行：cargo test -p pks-engine --test distributed_sql_e2e --features distributed -- --test-threads=1

use pks_common::principal::Principal;
use pks_distributed::distributed::grpc_transport::{
    CoordinatorRpcHandler, GrpcTransport, MultiShardRpcHandler, RaftGrpcServer,
};
use pks_distributed::distributed::replication::ReplicationCoordinator;
use pks_distributed::distributed::transport::{RequestVoteRequest, ReplicationTransport};
use pks_distributed::distributed::shard_router::{
    build_default_shard_map, ShardConfig, ShardRouter,
};
use pks_distributed::distributed::types::{ClusterConfig, NodeAddr, NodeId};
use pks_engine::auth::principal_context::scope_with_auth_sync;
use pks_engine::engine::{PksDb, PksDbBuilder};
use pks_engine::entity::{EntityDef, FieldDef, FieldType};
use pks_engine::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 进程级原子端口段（同 three_node_cluster_tests 规约：每测试独占 16 端口）
static SEGMENT: AtomicU16 = AtomicU16::new(40);

fn next_segment() -> u16 {
    SEGMENT.fetch_add(1, Ordering::SeqCst) * 16
}

fn node_addr(id: u64, port: u16) -> NodeAddr {
    NodeAddr {
        id: NodeId::new(id),
        rpc_addr: format!("127.0.0.1:{port}").parse().unwrap(),
        internal_addr: None,
        rack_id: None,
    }
}

fn entity_user() -> EntityDef {
    EntityDef {
        table_name: "users_dist".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn exec_as_admin(
    db: &PksDb,
    req: DsqpRequest,
) -> pks_engine::error::PksResult<pks_engine::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("e2e")), None, || db.execute(&req))
}

fn insert_req(table: &str, id: i64, val: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data: json!([{ "id": id, "val": val }]),
        ..Default::default()
    }
}

fn select_all(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.into(),
        ..Default::default()
    }
}

struct NodeRig {
    db: PksDb,
    coordinator: Arc<ReplicationCoordinator>,
    shard_coordinators: Vec<(
        pks_distributed::distributed::shard_router::ShardId,
        Arc<ReplicationCoordinator>,
    )>,
    transport: Arc<dyn ReplicationTransport>,
    /// 建表阶段保持 None（is_local_leader 的 None 语义 = 本地执行，无转发干扰）；
    /// 选举前 take 出并启动。
    server: Option<RaftGrpcServer>,
}

/// 组装单节点：持久化 PksDb + 分布式 runtime（多节点自动 4 分片）
/// + MultiShard 入站 server（默认 coordinator shard 0 + 各分片，监听 rpc_port+1）。
fn build_node(id: u64, segment: u16, dir: &std::path::Path) -> NodeRig {
    let base = 19701 + segment;
    let addrs = vec![
        node_addr(1, base),
        node_addr(2, base + 2),
        node_addr(3, base + 4),
    ];
    let config = ClusterConfig::three_node(id, addrs);
    let db = PksDbBuilder::persistent(dir)
        .with_cluster_config(config.clone())
        .build()
        .expect("PksDb 分布式构建应成功");
    let runtime = db
        .distributed()
        .expect("分布式 runtime 应存在")
        .clone();

    let coordinator = runtime.coordinator.clone();
    let shard_coordinators = runtime.shard_coordinators_snapshot();

    let shard_map: HashMap<u32, Arc<ReplicationCoordinator>> = shard_coordinators
        .iter()
        .map(|(sid, c)| (sid.0, c.clone()))
        .collect();
    let handler = Arc::new(MultiShardRpcHandler::new(coordinator.clone(), shard_map));
    let listen_addr: SocketAddr = format!("127.0.0.1:{}", base + (id as u16 - 1) * 2 + 1).parse().unwrap();
    let server = RaftGrpcServer::new(handler, listen_addr);

    // 出站 transport（选举拉票/心跳）：独立 GrpcTransport（同 config 拓扑）
    let transport: Arc<dyn ReplicationTransport> = Arc::new(GrpcTransport::new(&config));

    NodeRig {
        db,
        coordinator,
        shard_coordinators,
        transport,
        server: Some(server),
    }
}

/// 选举：本实例的全部 coordinator（默认 shard 0 + 各分片）成为 Leader，
/// 对两个 peer 的对应 shard 逐一拉票（Multi-Raft 各 shard 组独立选主）。
fn elect_all_shards(leader: &NodeRig, term: u64) {
    // 每个 shard 的 (coordinator, 候选者真实日志水位)——RequestVote 必须携带
    // 候选人真实 last_log (term,index)（Raft §5.4.1 Election Restriction，
    // Follower 会据此拒绝日志更旧的候选人）。
    let mut cand: Vec<(u32, Arc<ReplicationCoordinator>, u64, u64)> = Vec::new();
    {
        let s = leader.coordinator.stats();
        cand.push((
            0,
            leader.coordinator.clone(),
            s.next_log_index.saturating_sub(1),
            s.current_term,
        ));
    }
    for (sid, c) in &leader.shard_coordinators {
        let s = c.stats();
        cand.push((
            sid.0,
            c.clone(),
            s.next_log_index.saturating_sub(1),
            s.current_term,
        ));
    }

    for peer in [NodeId::new(2), NodeId::new(3)] {
        for &(sid, _, last_index, last_term) in &cand {
            let resp = leader
                .transport
                .request_vote(
                    peer,
                    RequestVoteRequest {
                        shard_id: sid,
                        term,
                        candidate_id: NodeId::new(1),
                        last_log_index: last_index,
                        last_log_term: last_term,
                        pre_vote: false,
                    },
                )
                .unwrap_or_else(|e| panic!("shard {sid} 向 {peer:?} 拉票应送达: {e}"));
            eprintln!("[E2E诊断] vote shard={sid} peer={peer:?} granted={} resp_term={}", resp.vote_granted, resp.term);
            assert!(resp.vote_granted, "shard {sid}: peer 应投给 term={term} 候选者");
        }
    }
    leader.coordinator.become_leader(term);
    for (_, c) in &leader.shard_coordinators {
        c.become_leader(term);
    }
}

/// Blocker（2026-09-08）：跨分片写（key 路由到非本节点 leader 的 shard）经
/// GrpcNodeClient 转发到目标节点控制面 `/dsqp`（rpc 端口），测试装配内尚无该
/// 服务——需先补控制面测试基建（对齐 raft-node ctrl 形态）。已打通并验证的部分：
/// 分布式 build（4 分片自动注入）、MultiShard 入站、Multi-Raft 逐 shard 拉票选举
/// （候选者须携带真实日志水位，否则触发 Election Restriction 拒绝）、DDL 复制。
/// 同时本测试抓出并促成 P9 修复（批量写盖章递归栈溢出）。
#[test]
#[ignore = "blocked: 需控制面 /dsqp 测试服务（跨分片写转发目标）"]
fn sql_layer_three_node_end_to_end() {
    let segment = next_segment();
    let dir1 = tempfile::tempdir().unwrap();
    let dir2 = tempfile::tempdir().unwrap();
    let dir3 = tempfile::tempdir().unwrap();
    let mut n1 = build_node(1, segment, dir1.path());
    let mut n2 = build_node(2, segment, dir2.path());
    let mut n3 = build_node(3, segment, dir3.path());

    // server 先启动：create_table 的 DDL 同样经 Raft 复制（多数派确认），
    // 无在线 Follower 时会正确报"未达多数派"——顺序不可颠倒。
    let mut h1 = ServerHandle::spawn(n1.server.take().unwrap());
    let mut h2 = ServerHandle::spawn(n2.server.take().unwrap());
    let mut h3 = ServerHandle::spawn(n3.server.take().unwrap());
    std::thread::sleep(Duration::from_millis(200));

    // [诊断] 连通性探针：向 N2/N3 的 shard 0 发 RequestVote（term=1）
    for peer in [NodeId::new(2), NodeId::new(3)] {
        match n1.transport.request_vote(
            peer,
            RequestVoteRequest {
                shard_id: 0,
                term: 1,
                candidate_id: NodeId::new(1),
                last_log_index: 0,
                last_log_term: 0,
                pre_vote: false,
            },
        ) {
            Ok(r) => eprintln!("[E2E诊断] vote {peer:?}: granted={}", r.vote_granted),
            Err(e) => eprintln!(
                "[E2E诊断] vote {peer:?}: Err={}",
                pks_common::i18n::msg("vote request to peer failed: {0}", &[&e.to_string()])
            ),
        }
    }

    // 建表：仅在 N1 执行一次——DDL 经 Raft 复制到 N2/N3（apply 端 CreateTable
    // 语义，重复建表会被 Follower 正确拒绝并破坏多数派）。这同时验证 DDL 复制。
    scope_with_auth_sync(Some(Principal::super_admin("e2e")), None, || {
        n1.db.create_table(entity_user())
    })
    .expect("N1 建表（含 DDL 复制）应成功");

    // 选举全部 shard（N1 为各 shard Leader，term=2）
    elect_all_shards(&n1, 2);

    eprintln!("[E2E] 选举完成，开始 SQL Select 探针（无写）");
    let _ = exec_as_admin(&n1.db, select_all("users_dist"));
    eprintln!("[E2E] Select 探针存活");
    eprintln!("[E2E] 开始 SQL Insert");
    // SQL 写（超管身份）：按 ShardMap 路由，从各分片的 leader 节点直接发——
    // 静态 leader 规则 = shard i → nodes[i % 3]（build_default_shard_map）。
    // 跨节点转发（非 leader 节点发写 → 控制面 /dsqp）属控制面部署层，本 E2E
    // 从正确 leader 发写（与 raft-node 控制面转发的目标行为一致）。
    let nodes_list = vec![
        node_addr(1, 19701 + segment),
        node_addr(2, 19701 + segment + 2),
        node_addr(3, 19701 + segment + 4),
    ];
    let shard_map = build_default_shard_map(4, &nodes_list, 3);
    let router = ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    );
    let leader_dbs: HashMap<u64, &PksDb> = HashMap::from([
        (1u64, &n1.db),
        (2u64, &n2.db),
        (3u64, &n3.db),
    ]);
    for (id, val) in [(1i64, 100i64), (2, 200), (3, 300)] {
        let sid = router
            .compute_shard_id("users_dist", id)
            .expect("users_dist 应可路由");
        let leader_node_id = 1 + (sid.0 % 3) as u64;
        eprintln!("[E2E] Insert {id} → shard {} → leader N{leader_node_id}", sid.0);
        exec_as_admin(leader_dbs[&leader_node_id], insert_req("users_dist", id, val))
            .unwrap_or_else(|e| panic!("SQL Insert({id}) 经 shard {} leader 应成功: {e}", sid.0));
    }

    // 驱动 commit 传播
    let _ = n1.coordinator.send_heartbeat();
    for (_, c) in &n1.shard_coordinators {
        let _ = c.send_heartbeat();
    }
    std::thread::sleep(Duration::from_millis(800));

    // SQL 读（N1 Leader 本地）：3 行可见
    let resp = exec_as_admin(&n1.db, select_all("users_dist"))
        .expect("Leader SQL Select 应成功");
    let rows_dbg = format!("{:?}", resp.data);
    assert_eq!(resp.data.len(), 3, "Leader 读应见 3 行: {rows_dbg}");
    let ids: Vec<i64> = resp
        .data
        .iter()
        .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
        .collect();
    assert!(ids.contains(&1) && ids.contains(&3), "Leader 读应含 id=1/3: {ids:?}");

    // Follower 数据可见性（复制最终收敛：真引擎 apply 后 DSQP Select 读回）
    std::thread::sleep(Duration::from_millis(400));
    for (label, node) in [("N2", &n2), ("N3", &n3)] {
        match exec_as_admin(&node.db, select_all("users_dist")) {
            Ok(resp) => {
                let rows_dbg = format!("{:?}", resp.data);
                assert_eq!(
                    resp.data.len(),
                    3,
                    "{label} Follower SQL 读应见复制来的 3 行: {rows_dbg}"
                );
                let ids: Vec<i64> = resp
                    .data
                    .iter()
                    .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
                    .collect();
                assert!(
                    ids.contains(&1) && ids.contains(&2) && ids.contains(&3),
                    "{label} Follower 读应含 id=1/2/3: {ids:?}"
                );
            }
            Err(e) => panic!("{}", pks_common::i18n::msg(
                "{0} Follower SQL read failed (replication apply or read path abnormal): {1}",
                &[label, &e.to_string()]
            )),
        }
    }

    h1.shutdown();
    h2.shutdown();
    h3.shutdown();
}


/// 后台 tokio 线程驱动 RaftGrpcServer（对齐 three_node_cluster_tests 的 ServerHandle）
struct ServerHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ServerHandle {
    fn spawn(server: RaftGrpcServer) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = stop.clone();
        let join = std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("server rt");
            rt.block_on(async move {
                tokio::select! {
                    _ = server.serve() => {},
                    _ = async {
                        while !stop_clone.load(Ordering::Relaxed) {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    } => {}
                }
            });
        });
        std::thread::sleep(Duration::from_millis(200));
        Self { stop, join: Some(join) }
    }

    fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}
