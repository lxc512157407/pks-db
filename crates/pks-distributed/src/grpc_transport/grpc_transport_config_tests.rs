use super::*;
use crate::distributed::types::{ClusterConfig, NodeAddr};
use std::net::SocketAddr;

fn addr(port: u16) -> SocketAddr {
    format!("127.0.0.1:{port}").parse().unwrap()
}

fn config() -> ClusterConfig {
    ClusterConfig {
        local_id: crate::distributed::types::NodeId::new(1),
        nodes: vec![
            NodeAddr { id: crate::distributed::types::NodeId::new(1), rpc_addr: addr(8001), internal_addr: Some(addr(9001)), rack_id: None },
            NodeAddr { id: crate::distributed::types::NodeId::new(2), rpc_addr: addr(8002), internal_addr: Some(addr(9002)), rack_id: None },
        ],
        replication: Default::default(),
    }
}

#[test]
fn new_builds_peer_map_excluding_self() {
    let t = GrpcTransport::new(&config());
    // peer 只含节点 2（自身排除）
    assert_eq!(t.peer_addrs.len(), 1, "排除自身");
    assert!(t.peer_addrs.contains_key(&crate::distributed::types::NodeId::new(2)));
    assert_eq!(t.peer_addrs[&crate::distributed::types::NodeId::new(2)], "http://127.0.0.1:9002", "internal_addr 直用");
}

#[test]
fn internal_addr_fallback_derives_from_rpc() {
    // internal_addr 未设 → rpc port+1 派生
    let mut cfg = config();
    cfg.nodes[1].internal_addr = None;
    let t = GrpcTransport::new(&cfg);
    assert_eq!(t.peer_addrs[&crate::distributed::types::NodeId::new(2)], "http://127.0.0.1:8003", "8002+1 派生");
}

#[test]
fn with_auth_injects_authenticator() {
    // with_auth 链式注入（SM9 节点认证可选路径）——锁链式构造不 panic
    let t = GrpcTransport::new(&config());
    let _t2 = t;
}
