//! BATCH-111：**真实驱动**端到端（redis-rs = Redis 生态 Rust 侧主流客户端）。
//!
//! 与 BATCH-107 的手写 RESP3 客户端互补：redis-rs 自己发 `HELLO 3`、自己
//! 按 RESP3 帧型解析（Map/Set/Double/Boolean/Nil），并带客户端层的类型转换
//! ——协议/帧型任何一处不自洽都会被真实客户端暴露。
//!
//! 覆盖：RESP3 协商（HELLO proto=3）+ 字符串/Hash 往返 + CONFIG maxmemory
//! 真实驱动读写 + INFO memory；RESP2 默认连接回归。
//!
//! 运行：cargo test -p pks-resp --test resp_real_driver_tests -- --test-threads=1

use std::collections::HashMap;
use std::sync::Arc;

use pks_bitcask::bitcask::engine::PksEngine;
use pks_resp::{RespHandler, RespServer};
use redis::{AsyncCommands, Client, ConnectionAddr, ConnectionInfo, ProtocolVersion};
use tokio::net::TcpListener;

async fn spawn_server() -> (String, u16) {
    let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
    let handler = RespHandler::new(engine);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(RespServer::serve_listener(handler, listener));
    (addr.ip().to_string(), addr.port())
}

fn conn_info(host: &str, port: u16, proto: ProtocolVersion) -> ConnectionInfo {
    ConnectionInfo {
        addr: ConnectionAddr::Tcp(host.to_string(), port),
        redis: redis::RedisConnectionInfo {
            db: 0,
            username: None,
            password: None,
            protocol: proto,
        },
    }
}

/// RESP3：真实客户端自动 HELLO 3，SET/GET/INCR/HSET 往返 + HELLO 回读 proto=3。
#[tokio::test]
async fn redis_rs_resp3_handshake_and_commands() {
    let (host, port) = spawn_server().await;
    let client = Client::open(conn_info(&host, port, ProtocolVersion::RESP3)).expect("client");
    let mut conn = client
        .get_multiplexed_async_connection()
        .await
        .expect("RESP3 connect (HELLO 3)");

    let _: () = conn.set("k", "v").await.expect("SET");
    let got: String = conn.get("k").await.expect("GET");
    assert_eq!(got, "v");

    let n: i64 = conn.incr("counter", 3).await.expect("INCRBY");
    assert_eq!(n, 3);

    let _: () = conn.hset("h", "a", "1").await.expect("HSET a");
    let _: () = conn.hset("h", "b", "2").await.expect("HSET b");
    let all: HashMap<String, String> = conn.hgetall("h").await.expect("HGETALL");
    assert_eq!(all.get("a").map(String::as_str), Some("1"));
    assert_eq!(all.get("b").map(String::as_str), Some("2"));

    // HELLO 回读：真实客户端按 RESP3 Map 帧解析出 proto=3
    let hello: redis::Value = redis::cmd("HELLO")
        .query_async(&mut conn)
        .await
        .expect("HELLO");
    let proto = match hello {
        redis::Value::Map(entries) => entries.into_iter().find_map(|(k, v)| match (k, v) {
            (redis::Value::BulkString(k), redis::Value::Int(v)) if k == b"proto" => Some(v),
            (redis::Value::SimpleString(k), redis::Value::Int(v)) if k == "proto" => Some(v),
            _ => None,
        }),
        other => panic!("HELLO 应为 Map 帧，got {other:?}"),
    };
    assert_eq!(proto, Some(3), "HELLO 应协商到 RESP3");
}

/// RESP2 默认连接：老客户端不受 RESP3 改动影响（回归门）。
#[tokio::test]
async fn redis_rs_resp2_default_works() {
    let (host, port) = spawn_server().await;
    let client = Client::open(conn_info(&host, port, ProtocolVersion::RESP2)).expect("client");
    let mut conn = client
        .get_multiplexed_async_connection()
        .await
        .expect("RESP2 connect");
    let _: () = conn.set("r2", "ok").await.expect("SET");
    let got: String = conn.get("r2").await.expect("GET");
    assert_eq!(got, "ok");
}

/// BATCH-108 的 maxmemory 配置面经真实客户端往返（CONFIG SET/GET + INFO）。
#[tokio::test]
async fn redis_rs_config_maxmemory_roundtrip() {
    let (host, port) = spawn_server().await;
    let client = Client::open(conn_info(&host, port, ProtocolVersion::RESP3)).expect("client");
    let mut conn = client.get_multiplexed_async_connection().await.expect("connect");

    let ok: String = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory")
        .arg("100mb")
        .query_async(&mut conn)
        .await
        .expect("CONFIG SET maxmemory");
    assert_eq!(ok, "OK");

    let got: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("maxmemory")
        .query_async(&mut conn)
        .await
        .expect("CONFIG GET maxmemory");
    assert_eq!(got, vec!["maxmemory".to_string(), (100u64 * 1024 * 1024).to_string()]);

    let ok: String = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory-policy")
        .arg("allkeys-random")
        .query_async(&mut conn)
        .await
        .expect("CONFIG SET policy");
    assert_eq!(ok, "OK");

    let info: String = redis::cmd("INFO")
        .arg("memory")
        .query_async(&mut conn)
        .await
        .expect("INFO memory");
    assert!(info.contains("maxmemory:104857600"), "INFO: {info}");
    assert!(info.contains("maxmemory_policy:allkeys-random"), "INFO: {info}");
}
