#![cfg(feature = "distributed")]
//! SQL/引擎层分布式 E2E（含控制面，CR-2026-09-08）。
//!
//! 与 crates/pks-engine/tests/distributed_sql_e2e.rs 的分工：那份是手工选举
//! 的装配验证；本文件是**纯生产形态**（与 src/main.rs 同款装配：
//! start_background_tasks + start_raft_server，真选举自组织）——位于 root
//! package tests/ 是因为控制面实现在 pks-mcp（依赖 pks-engine，engine tests
//! 反向依赖会成环）。
//!
//! 覆盖链路：PksDbBuilder::persistent + with_cluster_config（多节点自动 4 分片）
//! → 三节点各起 MCP 控制面 HTTP server（/dsqp，随机端口）→ 任意节点发 DSQP 写
//! → 非目标 shard 由 GrpcNodeClient 转发到目标 leader 的 /dsqp → DDL/DML 经
//! Multi-Raft 复制 → 各节点 DSQP 读验证收敛。
//!
//! 运行：cargo test --test distributed_sql_control_plane_e2e --features distributed -- --test-threads=1

use pks_common::principal::Principal;
use pks_distributed::distributed::grpc_transport::{
    GrpcTransport, MultiShardRpcHandler, RaftGrpcServer,
};
use pks_distributed::distributed::replication::ReplicationCoordinator;
use pks_distributed::distributed::shard_router::{build_default_shard_map, ShardConfig, ShardRouter};
use pks_distributed::distributed::transport::{RequestVoteRequest, ReplicationTransport};
use pks_distributed::distributed::types::{ClusterConfig, NodeAddr, NodeId};
use pks_engine::auth::principal_context::scope_with_auth_sync;
use pks_engine::engine::{PksDb, PksDbBuilder};
use pks_engine::entity::{EntityDef, FieldDef, FieldType};
use pks_engine::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use serde_json::{json, Value};
use std::error::Error as _;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 进程级原子端口段（每测试 32 端口：Raft 16 + 控制面 16，与既有段不重叠）
static SEGMENT: AtomicU16 = AtomicU16::new(80);

fn next_segment() -> u16 {
    SEGMENT.fetch_add(1, Ordering::SeqCst) * 32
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
        table_name: "users_cp".into(),
        cluster_by: None,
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

fn insert_req(table: &str, id: i64, val: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data: json!([{ "id": id, "val": val }]),
        ..Default::default()
    }
}

/// DSQP 写（超管身份，本地 db）
fn exec_insert(db: &PksDb, table: &str, id: i64, val: i64) {
    scope_with_auth_sync(Some(Principal::super_admin("e2e")), None, || {
        db.execute(&insert_req(table, id, val))
    })
    .unwrap_or_else(|e| panic!("SQL Insert({id}) 应成功: {e}"));
}

/// DSQP Select（超管身份，本地 db）
fn exec_select(db: &PksDb, table: &str) -> Vec<HashMap<String, Value>> {
    scope_with_auth_sync(Some(Principal::super_admin("e2e")), None, || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            ..Default::default()
        })
    })
    .unwrap_or_else(|e| panic!("SQL Select 应成功: {e}"))
    .data
}

struct NodeRig {
    db: PksDb,
    runtime: Arc<pks_distributed::distributed::runtime::DistributedRuntime>,
    /// 控制面 server 线程（进程退出即回收）
    ctrl_port: u16,
}

/// 组装单节点：持久化 PksDb（多节点自动 4 分片）+ 生产形态启动——
/// start_background_tasks（真选举/心跳/压缩）+ start_raft_server
///（MultiShard 入站，与 src/main.rs 同款装配）+ MCP 控制面（/dsqp）。
fn build_node(id: u64, segment: u16, dir: &std::path::Path) -> NodeRig {
    let base = 20801 + segment;
    let addrs = vec![
        node_addr(1, base),
        node_addr(2, base + 2),
        node_addr(3, base + 4),
    ];
    let config = ClusterConfig::three_node(id, addrs);
    // P21：调高限流（选举风暴期转发密集，默认限流会 429 饿死用户请求）
    let mut cfg = pks_engine::config::PksConfig::default();
    cfg.rate_limit.max_requests = 1_000_000;
    cfg.rate_limit.window_secs = 1;
    let db = PksDbBuilder::persistent(dir)
        .with_pks_config(cfg)
        .with_cluster_config(config.clone())
        .build()
        .expect("PksDb 分布式构建应成功");
    let runtime = db.distributed().expect("分布式 runtime 应存在").clone();

    // 生产装配对（src/main.rs:298-304 同款）
    runtime.start_background_tasks();
    runtime.start_raft_server();

    // 等 Raft 入站端口就绪（bind 异步；未就绪时选举广播全部 connect refused，
    // 会拖出重选风暴——P17 修复的连带场景）
    let raft_port = base + (id as u16 - 1) * 2 + 1;
    wait_port_listening(raft_port);

    // 控制面：MCP HTTP server 监听本节点 rpc 端口（GrpcNodeClient 转发目标）。
    let ctrl_port = base + (id as u16 - 1) * 2;
    let db_for_ctrl = db.clone();
    std::thread::spawn(move || {
        // enable_all：hyper 的 header_read_timeout 需要 time 驱动
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("ctrl rt");
        rt.block_on(async move {
            let addr: SocketAddr = format!("127.0.0.1:{ctrl_port}").parse().unwrap();
            if let Err(e) = pks_mcp::http::serve_http(db_for_ctrl, addr).await {
                eprintln!("[CTRL] serve_http 退出: {e}");
            }
        });
        // 泄漏 runtime，防 drop panic 杀线程（测试进程退出即回收）
        std::mem::forget(rt);
    });

    NodeRig {
        db,
        runtime,
        ctrl_port,
    }
}

/// 生产形态 E2E：真选举自组织（start_background_tasks）+ 真入站
///（start_raft_server，MultiShard）+ 真控制面（/dsqp + 鉴权）。
/// 覆盖：DDL 经 Raft 分片复制 → 跨分片写转发（GrpcNodeClient → 目标 leader
/// 控制面）→ Follower 复制收敛 → 各节点 SQL 读。
///
/// 2026-09-08 P20~P28 批次修复后转绿（详见 plan50 台账）：
/// - P20a/b/c：路由 TOCTOU 单次 resolve + 自转发熔断 + hop limit 防环
/// - P22：replicate_batch 的 block_in_place（HTTP worker 不再被阻塞）
/// - P23：内部表写豁免（审计/策略表本地写，与读侧 P13b 对称）
/// - P24：读路径表级判定（本机 shard leader / 内部表 → 本地读；
///   lease 过期转发目标从全局 leader 改为表所在 shard leader）
/// - P25：compute_shard_id 去 key 混入（表级分片）——同表不同 key 恒同
///   shard；scan（key=0）与点查（key=N）路由不再分裂（ping-pong 环根因）
/// - P26：merge_remote_scan 对本机为 shard 组成员的场景跳过远端合并
///   （全量副本拓扑下避免同一份数据合并两遍）
/// - P27：remote_insert/update 转发 body 改命名字段格式（协议标准）——
///   原 {key, values} 位置数组对端 data_array 把 key/values 当字段名，
///   主键缺失触发 auto_id 回退（id 变大数 + 值错位的根因）
/// - P28：批量 insert 的 compact 展开改 schema 序（HashMap 随机序与
///   apply 侧 schema 位置对齐冲突 = 每次运行随机的字段互换）
///
/// 残余窗口（收敛判定后 → 写入间 Leader 退位的 TOCTOU）：insert 侧 3×500ms
/// 重试兜底；DDL 同款重试（共识幂等：replicate 失败重做共识，已 apply 则
/// 本地 ValidationError 被吞，见 ddl.rs create_table__shell 幂等容错）。
#[test]
fn sql_layer_control_plane_three_node_e2e() {
    // 控制面强制鉴权（铁律 20）：测试进程内设集群共享 key——GrpcNodeClient
    // 读同一 env 自动画 Bearer 头，转发链路以真实鉴权形态跑通
    //（safer than ALLOW_INSECURE：不放松鉴权，而是配置真实 key）。
    // SAFETY: 进程启动期、--test-threads=1 单测试内设置；本测试独占进程生命周期，
    // 无并发读者（serve_http 在其后才启动）。测试 crate 不是 lib，无其他消费者。
    unsafe { std::env::set_var("PKS_SERVER_API_KEY", "e2e-cluster-test-key") };

    let segment = next_segment();
    let dir1 = tempfile::tempdir().unwrap();
    let dir2 = tempfile::tempdir().unwrap();
    let dir3 = tempfile::tempdir().unwrap();
    let n1 = build_node(1, segment, dir1.path());
    let n2 = build_node(2, segment, dir2.path());
    let n3 = build_node(3, segment, dir3.path());

    // 控制面就绪探针
    wait_ctrl_ready(n1.ctrl_port);
    wait_ctrl_ready(n2.ctrl_port);
    wait_ctrl_ready(n3.ctrl_port);

    // 真选举自组织：等待各 shard 组选出 Leader（election timeout 量级，留足余量）
    wait_leaders_elected(&[&n1, &n2, &n3]);

    // DDL：嵌入路径语义 = DDL 由 Leader 的 coordinator 发起共识（DML 有 P20a
    // 自动转发，DDL 各层无自动转发——控制面/嵌入 API 同口径，调用方须发给
    // Leader）。解析当前全局 Leader 并在其上建表；重试（3 次 × 500ms）容忍
    // 选举瞬态（Leader 退位重选后 known_leader 更新前的窗口）。
    let mut ddl_ok = false;
    for attempt in 0..3 {
        let leader_id = n1
            .runtime
            .coordinator
            .known_leader()
            .expect("选举已收敛，known_leader 应非 None");
        // rig 与节点 id 一一对应（build_node(1/2/3)）
        let leader_rig = match leader_id.0 {
            1 => &n1,
            2 => &n2,
            _ => &n3,
        };
        match scope_with_auth_sync(Some(Principal::super_admin("e2e")), None, || {
            leader_rig.db.create_table(entity_user())
        }) {
            Ok(_) => {
                ddl_ok = true;
                break;
            }
            Err(e) => {
                eprintln!("[E2E] create_table 第 {attempt} 次失败: {e}，重试");
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    assert!(ddl_ok, "建表（含 DDL 复制）3 次重试后仍失败");

    // DDL 复制最终一致窗口：第三节点 apply 完成前的 insert 到达会 not found
    //（replicate 返回 = 多数派已 apply，不保证全员；重选后的 shard 还需
    // 心跳补齐日志）。轮询等待三节点 graph 全部就绪（上限 10s）。
    for _ in 0..50 {
        let ready = [&n1, &n2, &n3]
            .iter()
            .all(|rig| rig.db.entity_graph().contains_key("users_cp"));
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // 跨分片写：全部从 N1 发（3 个 key 覆盖 ≥2 个 shard，非 N1 领导的 shard
    // 经 GrpcNodeClient 转发到目标 leader 的 /dsqp 控制面——本 E2E 的核心断言面）。
    // 失败重试（3 次 × 500ms）：容忍 DDL apply 的最终一致窗口与选举重选抖动。
    for (id, val) in [(1i64, 100i64), (2, 200), (3, 300)] {
        let mut ok = false;
        for attempt in 0..3 {
            match scope_with_auth_sync(Some(Principal::super_admin("e2e")), None, || {
                n1.db.execute(&insert_req("users_cp", id, val))
            }) {
                Ok(_) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    eprintln!("[E2E] Insert({id}) 第 {attempt} 次失败: {e}，重试");
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
        assert!(ok, "SQL Insert({id}) 3 次重试后仍失败");
    }

    // 背景心跳线程驱动 commit 传播（生产形态）
    std::thread::sleep(Duration::from_millis(1200));

    // Leader 读：3 行可见
    let rows = exec_select(&n1.db, "users_cp");
    assert_eq!(rows.len(), 3, "Leader（N1）读应见 3 行: {rows:?}");

    // Follower 读：复制收敛后各节点均可见（分布式读一致性）
    std::thread::sleep(Duration::from_millis(400));
    for (label, rig) in [("N2", &n2), ("N3", &n3)] {
        let rows = exec_select(&rig.db, "users_cp");
        assert_eq!(
            rows.len(),
            3,
            "{label} Follower SQL 读应见复制来的 3 行: {rows:?}"
        );
        let ids: Vec<i64> = rows
            .iter()
            .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
            .collect();
        if !(ids.contains(&1) && ids.contains(&2) && ids.contains(&3)) {
            // 诊断转正前先打印完整行（归因用）
            for (i, r) in rows.iter().enumerate() {
                eprintln!("[ROWS诊断] {label} row[{i}] = {r:?}");
            }
            panic!("{label} ids={ids:?}");
        }
    }
}

fn wait_ctrl_ready(port: u16) {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        // 本机代理会劫持 127.0.0.1 流量（Raft transport 同坑，见其注释）
        .no_proxy()
        .build()
        .unwrap();
    // 任何 HTTP 响应（含 4xx）都证明 server 已监听——服务未起时是连接错误
    for _ in 0..25 {
        let probe = client
            .post(format!("http://127.0.0.1:{port}/dsqp"))
            .header("authorization", "Bearer e2e-cluster-test-key")
            .json(&serde_json::json!({
                "operation": "select", "table": "__nonexistent_probe__"
            }))
            .send();
        match &probe {
            Ok(r) => {
                eprintln!("[CTRL诊断] 探针有响应: status={}", r.status());
                return;
            }
            Err(e) => eprintln!(
                "[CTRL诊断] 探针连接失败: {e} (source: {:?})",
                e.source().map(|s| s.to_string())
            ),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!("控制面 {port} 未就绪");
}

/// 等待集群各 shard 组选举收敛。判据 = **每个节点** × (全局 + 各 shard) 的
/// coordinator 均满足「本机是 Leader **或** 已认知 Leader（known_leader 非
/// None，即收到过合法心跳/选票）」。
///
/// 历史：旧判据 B 用「任一节点的全局 coordinator 有 known_leader」近似放行
/// 全部组——term=0 且非 Leader 的 coordinator（从未参与任何选举）会被放过，
/// 后续 DDL/写路由无法解析目标 Leader，直接落本地 replicate_batch 撞
/// 「非 Leader 拒写」（生产形态快速失败，P20 语义正确，测试就绪判据错了）。
/// 表现为偶发：DDL 无重试直接炸（~1/5），或 insert 3 次重试全撞窗口。
fn wait_leaders_elected(rigs: &[&NodeRig]) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let mut resolved = 0usize;
        let mut total = 0usize;
        for rig in rigs {
            let rt = rig.runtime.clone();
            // 全局组
            total += 1;
            if group_converged(&rt.coordinator) {
                resolved += 1;
            }
            // 各 shard 组（与全局同类型 coordinator，同一判据）
            for (_, c) in rt.shard_coordinators_snapshot() {
                total += 1;
                if group_converged(&c) {
                    resolved += 1;
                }
            }
        }
        if total > 0 && resolved >= total {
            eprintln!("[E2E] 选举收敛（{resolved}/{total} 组全员视角满足）");
            return;
        }
        if std::time::Instant::now() > deadline {
            for rig in rigs {
                let rt = rig.runtime.clone();
                let st = rt.coordinator.stats();
                if !group_converged(&rt.coordinator) {
                    eprintln!(
                        "[E2E诊断] 全局组未收敛: role={:?} term={} known={:?} contact={:?}",
                        st.role,
                        st.current_term,
                        rt.coordinator.known_leader(),
                        rt.coordinator.millis_since_leader_contact()
                    );
                }
                for (sid, c) in rt.shard_coordinators_snapshot() {
                    let st = c.stats();
                    if !group_converged(&c) {
                        eprintln!(
                            "[E2E诊断] shard{sid} 未收敛: role={:?} term={} known={:?} contact={:?}",
                            st.role,
                            st.current_term,
                            c.known_leader(),
                            c.millis_since_leader_contact()
                        );
                    }
                }
            }
            panic!("背景选举超时：{resolved}/{total} 组未全员收敛");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 单组收敛判据：本机是 Leader，或已认知本组合法 Leader（心跳/选票已到）
fn group_converged(c: &ReplicationCoordinator) -> bool {
    c.stats().role.is_leader() || c.known_leader().is_some()
}

/// TCP 探测本机端口可连（Raft server 就绪探针）
fn wait_port_listening(port: u16) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        if std::time::Instant::now() > deadline {
            panic!("Raft 入站端口 {port} 10s 未就绪");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
