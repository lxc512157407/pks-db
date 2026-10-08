//! raft-node：单节点独立进程（plan41 #24 WSL2 双进程隔离的节点二进制）。
//!
//! 与 tests/two_node_network_tests.rs 的进程内 TestNode 同构，但**独立进程**：
//! 独立地址空间 + 独立 WAL 目录（RaftLogStore with_persistence）+ 可被杀
//! （kill -9）后重启验证持久化恢复——这是同进程测试无法覆盖的面。
//!
//! 用法（WSL2 内跑）：
//!   raft-node --id 1 --rpc-port 19101 --ctrl-port 19102 --wal-dir /tmp/pks-raft/n1 \
//!             --peer "2:19103"
//!   --id           本节点 id（集群 two-node：1 或 2）
//!   --rpc-port     Raft gRPC 服务端口（对等节点连此口）
//!   --ctrl-port    控制 HTTP 端口（编排器健康探针/驱动操作）
//!   --wal-dir      WAL 持久化目录（RaftLogStore::open）
//!   --peer         对等节点（可多个，逗号分隔），两种形态：
//!                  "id:rpc_port"——同机，IP 用本机 advertise；
//!                  "id@ip:rpc_port"——跨机/跨 OS，peer 真实 IP（如 Windows 节点
//!                  从 WSL 视角的 gateway IP 172.28.x.1）
//!   --rpc-bind     gRPC 监听地址（默认 127.0.0.1；跨 OS 测试用 0.0.0.0）
//!   --ctrl-bind    控制 HTTP 监听地址（默认 127.0.0.1；跨 OS 测试用 0.0.0.0）
//!   --advertise-ip 对等互连地址（默认=rpc-bind；bind 0.0.0.0 时须给真实 IP，
//!                  如 WSL eth0——0.0.0.0 不能作为拨号目标）
//!
//! 控制 HTTP 面（纯 std，无框架——保持依赖薄）：
//!   GET  /health          → "OK"（进程存活探针）
//!   GET  /commit_index    → JSON {"commit_index": n}
//!   POST /leader?term=T   → become_leader(T)，返回 "OK"
//!   POST /replicate?n=N   → 复制 N 条 noop 数据（AckLevel::Majority），
//!                           返回 JSON {"committed": k}
//!   GET  /storage_count   → {"count": n}（已应用条目数——恢复验证面）

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;

use pks_distributed::distributed::hlc::HlcClock;
use pks_distributed::distributed::state_machine::PksDbStateMachine;
use pks_distributed::distributed::types::{AckLevel, ClusterConfig, NodeAddr, NodeId};
use pks_distributed::grpc_transport::{CoordinatorRpcHandler, GrpcTransport, RaftGrpcServer};
use pks_distributed::raft_log::RaftLogStore;
use pks_distributed::replication::ReplicationCoordinator;

// ── MockStorage（与 two_node_network_tests 同构：表内内存 KV，PksDbStateMachine 的 apply 目标）──
// 说明：RaftLogStore 持久化 WAL 是测点（kill 重启恢复）；MockStorage 的 apply
// 数据在内存即可（重启后从 WAL replay 重建——PksDbStateMachine 的 apply 语义）。

mod mock_storage {
    use parking_lot::Mutex;
    use pks_common::error::PksResult;
    use pks_distributed::storage::pks_backend::{CompactValue, Row, StorageBackend};
    use std::sync::Arc;

    pub struct MockStorage {
        pub data: Mutex<std::collections::HashMap<String, std::collections::HashMap<i64, Vec<CompactValue>>>>,
    }

    impl MockStorage {
        pub fn new() -> Self {
            Self { data: Mutex::new(std::collections::HashMap::new()) }
        }
        pub fn count_all(&self) -> u64 {
            self.data.lock().values().map(|t| t.len() as u64).sum()
        }
    }

    impl StorageBackend for MockStorage {
        fn open(&self, _: &std::path::Path) -> PksResult<()> { Ok(()) }
        fn create_table(&self, _: &pks_common::entity::EntityDef) -> PksResult<()> { Ok(()) }
        fn drop_table(&self, _: &str) -> PksResult<()> { Ok(()) }
        fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
            self.data.lock().entry(table.to_string()).or_default().insert(key, values.to_vec());
            Ok(())
        }
        fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> { Ok(None) }
        fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> { Ok(None) }
        fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
            self.insert_binary(table, key, updates)
        }
        fn update(&self, table: &str, key: i64, values: std::collections::HashMap<String, serde_json::Value>) -> PksResult<()> {
            let compact: Vec<CompactValue> = values.values().filter_map(|v| v.as_i64().map(CompactValue::I64)).collect();
            self.insert_binary(table, key, &compact)
        }
        fn update_atomic(&self, table: &str, key: i64, data: &std::collections::HashMap<String, serde_json::Value>) -> PksResult<()> {
            self.update(table, key, data.clone())
        }
        fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> { Ok(()) }
        fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> { Ok(Vec::new()) }
        fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
            let data = self.data.lock();
            Ok(data.get(table).map(|t| {
                t.keys().map(|k| Row {
                    key: *k,
                    field_names: Arc::new(Vec::new()),
                    values: smallvec::smallvec![],
                 system_values: std::collections::HashMap::new()}).collect()
            }).unwrap_or_default())
        }
        fn scan_projected(&self, table: &str, _: &[String]) -> PksResult<Vec<Row>> { self.scan(table) }
        fn scan_filtered(&self, table: &str, _: &std::collections::HashMap<String, serde_json::Value>) -> PksResult<Vec<Row>> {
            self.scan(table)
        }
        fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
            let data = self.data.lock();
            Ok(data.get(table).map(|t| {
                t.keys().filter(|k| **k >= start && **k <= end).map(|k| Row {
                    key: *k, field_names: Arc::new(Vec::new()), values: smallvec::smallvec![],
                 system_values: std::collections::HashMap::new()}).collect()
            }).unwrap_or_default())
        }
        fn count(&self, table: &str) -> PksResult<u64> {
            Ok(self.data.lock().get(table).map(|t| t.len() as u64).unwrap_or(0))
        }
        fn flush(&self) -> PksResult<()> { Ok(()) }
        fn begin(&self, _: &str) -> PksResult<pks_distributed::storage::pks_backend::Transaction> {
            use pks_distributed::storage::pks_backend::{Transaction, TransactionStatus};
            Ok(Transaction { txn_id: String::new(), status: TransactionStatus::Active, snapshot: std::collections::HashMap::new(), begin_ts: 0, commit_ts: None, isolation_level: Default::default() })
        }
        fn commit(&self, _: &str) -> PksResult<()> { Ok(()) }
        fn rollback(&self, _: &str) -> PksResult<()> { Ok(()) }
        fn as_any(&self) -> &dyn std::any::Any { self }
    }
}

struct Args {
    id: u64,
    rpc_port: u16,
    ctrl_port: u16,
    wal_dir: String,
    peers: Vec<(u64, String)>, // (id, advertise_ip:rpc_port)——跨 OS 时 peer IP 与本机不同
    // 跨 OS/多机测试：bind 地址参数化（默认 127.0.0.1 保持现有测试兼容）
    rpc_bind: String,   // gRPC 服务监听地址（默认 127.0.0.1）
    ctrl_bind: String,  // 控制 HTTP 监听地址（默认 127.0.0.1）
    // advertise：对等节点互连地址（ClusterConfig.nodes 里的 rpc_addr）。
    // 与监听解耦：bind 0.0.0.0 时 peer 拨号不能也用 0.0.0.0（依赖 OS
    // 把 0.0.0.0 当 localhost 的巧合），须告知对端真实可达 IP（如 WSL
    // eth0）。默认 = rpc_bind（单机回环场景监听即互连，行为不变）。
    advertise_ip: String,
}

fn parse_args() -> Args {
    let mut id = 0u64;
    let mut rpc_port = 0u16;
    let mut ctrl_port = 0u16;
    let mut wal_dir = String::new();
    let mut peers = Vec::new();
    let mut rpc_bind = "127.0.0.1".to_string();
    let mut ctrl_bind = "127.0.0.1".to_string();
    let mut advertise_ip = String::new(); // 空 = 跟随 rpc_bind
    let argv: Vec<String> = std::env::args().collect();
    // 取第 i 个参数值；缺失/不可解析时 eprintln + exit(1)（bin 入口惯用法）
    let arg_or_die = |i: usize, flag: &str| -> String {
        match argv.get(i) {
            Some(v) => v.clone(),
            None => {
                eprintln!("missing value for {flag}");
                std::process::exit(2);
            }
        }
    };
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--id" => {
                id = arg_or_die(i + 1, "--id").parse().unwrap_or_else(|_| { eprintln!("--id 需为 u64"); std::process::exit(2) });
                i += 2;
            }
            "--rpc-port" => {
                rpc_port = arg_or_die(i + 1, "--rpc-port").parse().unwrap_or_else(|_| { eprintln!("--rpc-port 需为 u16"); std::process::exit(2) });
                i += 2;
            }
            "--ctrl-port" => {
                ctrl_port = arg_or_die(i + 1, "--ctrl-port").parse().unwrap_or_else(|_| { eprintln!("--ctrl-port 需为 u16"); std::process::exit(2) });
                i += 2;
            }
            "--wal-dir" => { wal_dir = arg_or_die(i + 1, "--wal-dir"); i += 2; }
            "--rpc-bind" => { rpc_bind = arg_or_die(i + 1, "--rpc-bind"); i += 2; }
            "--ctrl-bind" => { ctrl_bind = arg_or_die(i + 1, "--ctrl-bind"); i += 2; }
            "--advertise-ip" => { advertise_ip = arg_or_die(i + 1, "--advertise-ip"); i += 2; }
            "--peer" => {
                // "2:19103"（同机：IP 用本机 advertise）或 "2@172.28.116.163:19103"
                // （跨机/跨 OS：peer 真实 IP）。多个逗号分隔。
                for p in arg_or_die(i + 1, "--peer").split(',') {
                    let (pid_str, addr_str) = match p.split_once('@') {
                        Some((pid, addr)) => (pid, addr.to_string()),
                        None => {
                            let Some((pid, port)) = p.split_once(':') else {
                                eprintln!("--peer 需为 id:port 或 id@ip:port，实际: {p}");
                                std::process::exit(2);
                            };
                            (pid, format!("__SELF__:{port}")) // 占位：解析后替换为 advertise_ip
                        }
                    };
                    peers.push((pid_str.parse().unwrap_or_else(|_| { eprintln!("--peer id 需为 u64，实际: {pid_str}"); std::process::exit(2) }), addr_str));
                }
                i += 2;
            }
            other => { eprintln!("unknown arg: {other}"); std::process::exit(2); }
        }
    }
    assert!(id != 0 && rpc_port != 0 && ctrl_port != 0 && !wal_dir.is_empty(),
            "--id/--rpc-port/--ctrl-port/--wal-dir 必填");
    let advertise_ip = if advertise_ip.is_empty() { rpc_bind.clone() } else { advertise_ip };
    Args { id, rpc_port, ctrl_port, wal_dir, peers, rpc_bind, ctrl_bind, advertise_ip }
}

fn self_node_addr(id: u64, advertise_ip: &str, rpc_port: u16) -> Result<NodeAddr, String> {
    Ok(NodeAddr {
        id: NodeId::new(id),
        // 互连地址用 advertise（对端真实可达 IP）；监听是另一回事（rpc_bind）
        rpc_addr: format!("{}:{rpc_port}", advertise_ip)
            .parse()
            .map_err(|e| format!("advertise 地址 {}:{rpc_port} 无效: {}", advertise_ip, e))?,
        internal_addr: None,
        rack_id: None,
    })
}

/// 极简 HTTP 控制面（无框架，单连接处理循环）。
fn serve_ctrl(
    ctrl_bind: &str,
    ctrl_port: u16,
    coordinator: Arc<ReplicationCoordinator>,
    storage: Arc<mock_storage::MockStorage>,
) {
    let listener = match TcpListener::bind((ctrl_bind, ctrl_port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[raft-node] ctrl bind {ctrl_bind}:{ctrl_port} 失败: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("[raft-node] ctrl listening {ctrl_bind}:{ctrl_port}");
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let mut buf = vec![0u8; 4096];
        let n = match stream.read(&mut buf) { Ok(n) => n, Err(_) => continue };
        let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])).to_string();
        let line = req.lines().next().unwrap_or("").to_string();
        let (method, path) = {
            let mut it = line.split_whitespace();
            (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string())
        };

        let (code, body) = handle_ctrl(&method, &path, &coordinator, &storage);
        let resp = format!(
            "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(), body
        );
        let _ = stream.write_all(resp.as_bytes());
    }
}

fn handle_ctrl(
    method: &str,
    path: &str,
    coordinator: &Arc<ReplicationCoordinator>,
    storage: &Arc<mock_storage::MockStorage>,
) -> (&'static str, String) {
    let (p, query) = match path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path, ""),
    };
    let qparam = |key: &str| -> Option<String> {
        query.split('&').find_map(|kv| kv.split_once('=').and_then(|(k, v)| (k == key).then(|| v.to_string())))
    };

    match (method, p) {
        ("GET", "/health") => ("200", "OK".into()),
        ("GET", "/commit_index") => ("200", format!("{{\"commit_index\":{}}}", coordinator.commit_index())),
        ("GET", "/storage_count") => ("200", format!("{{\"count\":{}}}", storage.count_all())),
        ("POST", "/leader") => {
            let term: u64 = qparam("term").and_then(|s| s.parse().ok()).unwrap_or(2);
            coordinator.become_leader(term);
            ("200", "OK".into())
        }
        ("POST", "/replicate") => {
            let n: usize = qparam("n").and_then(|s| s.parse().ok()).unwrap_or(3);
            let start = coordinator.commit_index() + 1;
            let entries: Vec<pks_common::wal::WalEntry> = (start..start + n as u64)
                .map(|i| pks_common::wal::WalEntry::new(
                    pks_common::wal::WalLsn(i),
                    pks_common::wal::TxnId(0),
                    pks_common::wal::WalLsn(0),
                    pks_common::wal::WalOpType::Insert,
                    "wsl_two_proc".into(),
                    i as i64,
                    vec![],
                ))
                .collect();
            match coordinator.replicate_batch(entries, AckLevel::Majority) {
                Ok(committed) => ("200", format!("{{\"committed\":{}}}", committed.len())),
                Err(e) => ("500", format!("{{\"error\":\"{}\"}}", e.to_string().replace('"', "'"))),
            }
        }
        _ => ("404", "{\"error\":\"not found\"}".into()),
    }
}

fn main() {
    // plan41 §11.22：跨进程 failpoint 布防（FAILPOINTS 环境变量，wsl_failpoint_tests 消费）
    pks_distributed::setup_failpoints();

    let args = parse_args();
    eprintln!("[raft-node] id={} rpc={}:{} ctrl={}:{} advertise={} wal={} peers={:?}",
              args.id, args.rpc_bind, args.rpc_port, args.ctrl_bind, args.ctrl_port,
              args.advertise_ip, args.wal_dir, args.peers);

    // 集群配置：本节点 + peers（three_node 构造器覆写 node_count）。
    // peer 互连地址全部用本机 advertise_ip 口径——同机编排假设（现有测试
    // 均如此）；peer 的 rpc_port 取其自身端口。
    let mut nodes = vec![match self_node_addr(args.id, &args.advertise_ip, args.rpc_port) {
        Ok(addr) => addr,
        Err(e) => { eprintln!("[raft-node] {e}"); std::process::exit(1); }
    }];
    for (pid, addr_str) in &args.peers {
        let resolved = addr_str.replace("__SELF__", &args.advertise_ip);
        let Some((ip, port)) = resolved.rsplit_once(':') else {
            eprintln!("[raft-node] peer 地址缺端口: {resolved}");
            std::process::exit(1);
        };
        let port: u16 = match port.parse() {
            Ok(p) => p,
            Err(e) => { eprintln!("[raft-node] peer 端口 {port} 无效: {e}"); std::process::exit(1); }
        };
        let rpc_addr = match format!("{}:{}", ip, port).parse() {
            Ok(a) => a,
            Err(e) => { eprintln!("[raft-node] peer 地址 {ip}:{port} 无效: {e}"); std::process::exit(1); }
        };
        nodes.push(NodeAddr {
            id: NodeId::new(*pid),
            rpc_addr,
            internal_addr: None,
            rack_id: None,
        });
    }
    let config = ClusterConfig::three_node(args.id, nodes);

    let storage = Arc::new(mock_storage::MockStorage::new());
    let sm = Arc::new(PksDbStateMachine::new(storage.clone() as _));
    let hlc = Arc::new(HlcClock::new(NodeId::new(args.id)));
    let transport = Arc::new(GrpcTransport::new(&config));

    // 持久化：RaftLogStore 落 wal_dir（kill 重启恢复的测点）
    std::fs::create_dir_all(&args.wal_dir).expect("wal dir");
    let log_store = RaftLogStore::open(std::path::Path::new(&args.wal_dir)).expect("RaftLogStore open");
    let coordinator = Arc::new(ReplicationCoordinator::with_persistence(
        config.clone(),
        transport.clone(),
        sm,
        hlc,
        Some(log_store),
        None,
    ));

    // 控制 HTTP 线程
    let coord_c = coordinator.clone();
    let storage_c = storage.clone();
    let ctrl_bind = args.ctrl_bind.clone();
    let ctrl_port = args.ctrl_port;
    std::thread::spawn(move || serve_ctrl(&ctrl_bind, ctrl_port, coord_c, storage_c));

    // Raft gRPC server（主线程阻塞）
    let handler = Arc::new(CoordinatorRpcHandler::new(coordinator));
    // GrpcTransport 内部派生 rpc+1（与 two_node_network_tests 同构）
    let listen_addr: SocketAddr = format!("{}:{}", args.rpc_bind, args.rpc_port + 1)
        .parse()
        .unwrap_or_else(|e| { eprintln!("[raft-node] 监听地址无效: {e}"); std::process::exit(1) });
    eprintln!("[raft-node] raft gRPC listening {listen_addr}");
    let server = RaftGrpcServer::new(handler, listen_addr);
    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(server.serve()).expect("raft serve");
}
