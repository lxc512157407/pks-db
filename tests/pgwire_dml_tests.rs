#![cfg(feature = "pg-wire")]
//! PG wire DML 测试（v1.1 写面）：INSERT/UPDATE/DELETE/CREATE TABLE/DROP TABLE
//! 走 simple + extended 两条协议路径，回读对账验证写真的落了。
//!
//! 背景（plan41 #11 差异/对拍谱系）：SQLancer 对打前置——pgwire v1 只读面
//! （classify_read_only 只放 SELECT）升级为分型放行（Query→DF / DML→DSQP /
//! DDL→handle_ddl，复用 SqlCompatPlugin 既有路由，零新执行路径）。
//!
//! 断言口径：
//! - DML 返回 CommandComplete（'C'）带 `INSERT n`/`UPDATE n`/`DELETE n` 标签
//! - 写后 SELECT 回读对账（行数 + 值）——写路径正确性的唯一可信证据
//! - extended 路径（Parse/Bind/Execute）与 simple 同语义——JDBC/psycopg3 走这条
//!
//! 运行：cargo test --test pgwire_dml_tests --features pg-wire -- --test-threads=1

use std::sync::Arc;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use pks_db::PksDb;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TABLE: &str = "_pgwire_dml";
const API_KEY: &str = "pgwire-dml-key";

// ─── 裸协议客户端（与 pgwire_smoke 同款，独立成文件避免测试间耦合）──────────

struct PgClient {
    stream: TcpStream,
}

impl PgClient {
    async fn connect(addr: &str, user: &str, password: &str) -> Self {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(&196608u32.to_be_bytes());
        body.extend_from_slice(b"user\0");
        body.extend_from_slice(user.as_bytes());
        body.push(0);
        body.push(0);
        let len = body.len() as u32;
        body[0..4].copy_from_slice(&len.to_be_bytes());
        stream.write_all(&body).await.unwrap();

        let (tag, payload) = read_message(&mut stream).await;
        assert_eq!(tag, b'R', "期望 AuthenticationRequest，得到 {tag}");
        let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
        assert_eq!(code, 3, "期望 cleartext(3)");

        let mut msg = vec![0, 0, 0, 0];
        msg.extend_from_slice(password.as_bytes());
        msg.push(0);
        let len = msg.len() as u32;
        msg[0..4].copy_from_slice(&len.to_be_bytes());
        stream.write_all(&[b'p']).await.unwrap();
        stream.write_all(&msg).await.unwrap();

        loop {
            let (tag, _) = read_message(&mut stream).await;
            match tag {
                b'Z' => break,
                b'E' => panic!("认证阶段收到 ErrorResponse"),
                _ => {}
            }
        }
        Self { stream }
    }

    async fn simple_query(&mut self, sql: &str) -> Vec<PgMessage> {
        let mut msg = vec![0, 0, 0, 0];
        msg.extend_from_slice(sql.as_bytes());
        msg.push(0);
        let len = msg.len() as u32;
        msg[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'Q']).await.unwrap();
        self.stream.write_all(&msg).await.unwrap();

        let mut out = Vec::new();
        loop {
            let m = read_message_owned(&mut self.stream).await;
            let done = m.tag == b'Z';
            let err = m.tag == b'E';
            out.push(m);
            // 'E' 后框架还会补 'Z'——必须吞掉，否则下条查询首读到遗留 'Z' 误判完成
            if done || err {
                if err {
                    let _ = read_message_owned(&mut self.stream).await; // 吞 'Z'
                }
                return out;
            }
        }
    }

    async fn extended_query(&mut self, sql: &str) -> Vec<PgMessage> {
        // Parse（unnamed, 0 参数）+ Bind + Describe portal + Execute + Sync
        let mut parse = vec![0, 0, 0, 0];
        parse.push(0);
        parse.extend_from_slice(sql.as_bytes());
        parse.push(0);
        parse.extend_from_slice(&0i16.to_be_bytes());
        let len = parse.len() as u32;
        parse[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'P']).await.unwrap();
        self.stream.write_all(&parse).await.unwrap();

        let mut bind = vec![0, 0, 0, 0];
        bind.push(0);
        bind.push(0);
        bind.extend_from_slice(&0i16.to_be_bytes());
        bind.extend_from_slice(&0i16.to_be_bytes());
        bind.extend_from_slice(&0i16.to_be_bytes());
        let len = bind.len() as u32;
        bind[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'B']).await.unwrap();
        self.stream.write_all(&bind).await.unwrap();

        let mut desc = vec![0, 0, 0, 0, b'P', 0];
        let len = desc.len() as u32;
        desc[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'D']).await.unwrap();
        self.stream.write_all(&desc).await.unwrap();

        let mut exec = vec![0, 0, 0, 0, 0];
        exec.extend_from_slice(&0i32.to_be_bytes());
        let len = exec.len() as u32;
        exec[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'E']).await.unwrap();
        self.stream.write_all(&exec).await.unwrap();

        self.stream.write_all(&[b'S', 0, 0, 0, 4]).await.unwrap();

        let mut out = Vec::new();
        loop {
            let m = read_message_owned(&mut self.stream).await;
            let done = m.tag == b'Z';
            let err = m.tag == b'E';
            out.push(m);
            // 'E'（ErrorResponse）后框架还会补一个 'Z'（ReadyForQuery）——
            // 必须吞掉，否则下一条查询第一条读到的是上条遗留的 'Z'，
            // 立刻误判"完成"且看不到错误（EXPLAIN 泄漏假象的根因）
            if done || err {
                if err {
                    let _ = read_message_owned(&mut self.stream).await; // 吞 'Z'
                }
                return out;
            }
        }
    }
}

#[derive(Debug)]
struct PgMessage {
    tag: u8,
    payload: Vec<u8>,
}

impl PgMessage {
    /// CommandComplete → 命令标签（"INSERT 3" 等）
    fn command_tag(&self) -> String {
        assert_eq!(self.tag, b'C', "期望 CommandComplete，得到 {}", self.tag as char);
        let end = self.payload.iter().position(|&b| b == 0).unwrap_or(self.payload.len());
        String::from_utf8_lossy(&self.payload[..end]).into_owned()
    }

    /// ErrorResponse → (sqlstate, message)
    fn error_fields(&self) -> (String, String) {
        assert_eq!(self.tag, b'E');
        let mut code = String::new();
        let mut msg = String::new();
        let mut pos = 0;
        while self.payload[pos] != 0 {
            let ftype = self.payload[pos];
            pos += 1;
            let start = pos;
            while self.payload[pos] != 0 {
                pos += 1;
            }
            let val = String::from_utf8_lossy(&self.payload[start..pos]).into_owned();
            match ftype {
                b'C' => code = val,
                b'M' => msg = val,
                _ => {}
            }
            pos += 1;
        }
        (code, msg)
    }

    /// DataRow → 列文本值
    fn row_values(&self) -> Vec<Option<String>> {
        assert_eq!(self.tag, b'D');
        let n = i16::from_be_bytes(self.payload[0..2].try_into().unwrap());
        let mut vals = Vec::new();
        let mut pos = 2;
        for _ in 0..n {
            let len = i32::from_be_bytes(self.payload[pos..pos + 4].try_into().unwrap());
            pos += 4;
            if len < 0 {
                vals.push(None);
            } else {
                let len = len as usize;
                vals.push(Some(
                    String::from_utf8_lossy(&self.payload[pos..pos + len]).into_owned(),
                ));
                pos += len;
            }
        }
        vals
    }
}

async fn read_message(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let m = read_message_owned(stream).await;
    (m.tag, m.payload)
}

async fn read_message_owned(stream: &mut TcpStream) -> PgMessage {
    let mut header = [0u8; 5];
    stream.read_exact(&mut header).await.unwrap();
    let len = u32::from_be_bytes(header[1..5].try_into().unwrap()) as usize;
    let mut payload = vec![0u8; len - 4];
    stream.read_exact(&mut payload).await.unwrap();
    PgMessage {
        tag: header[0],
        payload,
    }
}

// ─── fixture ────────────────────────────────────────────────────────────────

async fn spawn_server() -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: Some(Arc::from(API_KEY)),
        ..Default::default()
    };
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(serve_listener(db, cfg, listener));
    addr
}

/// 建表走 SQL（CREATE TABLE DDL 面本身就是要测的路径）
async fn create_table(client: &mut PgClient) {
    let msgs = client
        .simple_query(&format!(
            "CREATE TABLE {TABLE} (id BIGINT PRIMARY KEY, name VARCHAR(100), score DOUBLE)"
        ))
        .await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("CommandComplete");
    assert!(
        cc.command_tag().starts_with("CREATE TABLE"),
        "CREATE TABLE 标签异常：{}",
        cc.command_tag()
    );
}

/// 回读全部 (id, name, score)，排序后返回——对账基准
async fn read_all(client: &mut PgClient) -> Vec<(i64, Option<String>, Option<f64>)> {
    let msgs = client
        .simple_query(&format!("SELECT id, name, score FROM {TABLE} ORDER BY id"))
        .await;
    let mut rows = Vec::new();
    for m in &msgs {
        if m.tag == b'D' {
            let vals = m.row_values();
            let id = vals[0].as_deref().and_then(|v| v.parse().ok()).unwrap_or(-1);
            let name = vals[1].clone();
            let score = vals[2].as_deref().and_then(|v| v.parse().ok());
            rows.push((id, name, score));
        }
    }
    rows
}

// ─── 测试 ───────────────────────────────────────────────────────────────────

/// simple query 全链路：CREATE → INSERT → 回读 → UPDATE → 回读 → DELETE → 回读
#[tokio::test]
async fn simple_query_dml_roundtrip() {
    let addr = spawn_server().await;
    let mut c = PgClient::connect(&addr, "postgres", API_KEY).await;

    create_table(&mut c).await;

    // INSERT 3 行
    for (id, name, score) in [(1i64, "alice", 9.5f64), (2, "bob", 8.0), (3, "carol", 7.5)] {
        let msgs = c
            .simple_query(&format!(
                "INSERT INTO {TABLE} (id, name, score) VALUES ({id}, '{name}', {score})"
            ))
            .await;
        let cc = msgs.iter().find(|m| m.tag == b'C').expect("INSERT CommandComplete");
        assert_eq!(cc.command_tag(), "INSERT 1", "单行 INSERT 标签");
    }
    let rows = read_all(&mut c).await;
    assert_eq!(rows.len(), 3, "INSERT 后应 3 行");
    assert_eq!(rows[0], (1, Some("alice".into()), Some(9.5)), "行值对账");

    // UPDATE
    let msgs = c
        .simple_query(&format!("UPDATE {TABLE} SET score = 10.0 WHERE id = 2"))
        .await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("UPDATE CommandComplete");
    assert_eq!(cc.command_tag(), "UPDATE 1", "单行 UPDATE 标签");
    let rows = read_all(&mut c).await;
    assert_eq!(rows[1].2, Some(10.0), "UPDATE 后值对账");

    // DELETE
    let msgs = c
        .simple_query(&format!("DELETE FROM {TABLE} WHERE id = 3"))
        .await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("DELETE CommandComplete");
    assert_eq!(cc.command_tag(), "DELETE 1", "单行 DELETE 标签");
    let rows = read_all(&mut c).await;
    assert_eq!(rows.len(), 2, "DELETE 后应 2 行");
}

/// extended query（JDBC/psycopg3 同款路径）DML 与 simple 同语义
#[tokio::test]
async fn extended_query_dml_roundtrip() {
    let addr = spawn_server().await;
    let mut c = PgClient::connect(&addr, "postgres", API_KEY).await;

    create_table(&mut c).await;

    // extended INSERT
    let msgs = c
        .extended_query(&format!(
            "INSERT INTO {TABLE} (id, name, score) VALUES (10, 'dave', 6.0)"
        ))
        .await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("INSERT CommandComplete");
    assert_eq!(cc.command_tag(), "INSERT 1");

    // extended UPDATE
    let msgs = c
        .extended_query(&format!("UPDATE {TABLE} SET name = 'dave2' WHERE id = 10"))
        .await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("UPDATE CommandComplete");
    assert_eq!(cc.command_tag(), "UPDATE 1");

    // 回读对账（simple 读，验跨路径一致）
    let rows = read_all(&mut c).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0], (10, Some("dave2".into()), Some(6.0)));
}

/// 仍然拒绝的面：EXPLAIN / SHOW（v1.2 起事务命令 BEGIN/COMMIT/ROLLBACK 与
/// SET 协议面兼容接受——sqlsmith/pqxx 生态门，见 handlers.rs is_session_command；
/// EXPLAIN/SHOW 仍拒：v1 无执行计划面/无会话变量系统）
#[tokio::test]
async fn unsupported_statements_still_rejected() {
    let addr = spawn_server().await;
    let mut c = PgClient::connect(&addr, "postgres", API_KEY).await;

    for sql in ["EXPLAIN SELECT 1", "SHOW server_version", "SET search_path TO public"] {
        let msgs = c.simple_query(sql).await;
        // 诊断输出：消息 tag 序列（'C'=CommandComplete 成功收尾 'E'=ErrorResponse）
        let tags: String = msgs.iter().map(|m| m.tag as char).collect();
        let err = msgs.iter().find(|m| m.tag == b'E');
        assert!(
            err.is_some(),
            "{sql} 应被拒绝（v1 放行面不含 EXPLAIN/SHOW/SET search_path），实际消息序列：{tags}"
        );
    }
}

/// DROP TABLE 闭环（DDL 第二面）
#[tokio::test]
async fn drop_table_roundtrip() {
    let addr = spawn_server().await;
    let mut c = PgClient::connect(&addr, "postgres", API_KEY).await;

    create_table(&mut c).await;
    c.simple_query(&format!(
        "INSERT INTO {TABLE} (id, name, score) VALUES (1, 'x', 1.0)"
    ))
    .await;

    let msgs = c.simple_query(&format!("DROP TABLE {TABLE}")).await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("DROP CommandComplete");
    assert!(
        cc.command_tag().starts_with("DROP TABLE"),
        "DROP 标签异常：{}",
        cc.command_tag()
    );

    // 掉了以后 SELECT 应报错（表不存在）
    let msgs = c
        .simple_query(&format!("SELECT id FROM {TABLE}"))
        .await;
    assert!(
        msgs.iter().any(|m| m.tag == b'E'),
        "DROP 后 SELECT 应报 table not found"
    );
}
