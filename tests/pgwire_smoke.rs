#![cfg(feature = "pg-wire")]
//! PG wire 协议冒烟测试：裸协议客户端（手编 PG v3 帧），零额外依赖。
//!
//! 覆盖：
//! 1. cleartext 认证（对/错密码）
//! 2. simple query：RowDescription 列名 + DataRow 值 + CommandComplete
//! 3. DML 写面（v1.1 分型放行）：INSERT 落库 + 回读对账
//! 4. extended query（Parse/Bind/Execute/Sync）：tokio-postgres/psycopg3 同款路径
//!
//! 运行：cargo test --test pgwire_smoke --features pg-wire -- --test-threads=1

use std::sync::Arc;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TABLE: &str = "_pgwire_smoke";
const API_KEY: &str = "pgwire-smoke-key";

// ─── 裸协议客户端 ─────────────────────────────────────────────────────────────

struct PgClient {
    stream: TcpStream,
}

impl PgClient {
    async fn connect(addr: &str, user: &str, password: &str) -> Self {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        // StartupMessage：len + protocol 3.0 + "user\0<user>\0\0"
        let mut body = vec![0, 0, 0, 0]; // len 占位
        body.extend_from_slice(&196608u32.to_be_bytes());
        body.extend_from_slice(b"user\0");
        body.extend_from_slice(user.as_bytes());
        body.push(0);
        body.push(0);
        let len = body.len() as u32;
        body[0..4].copy_from_slice(&len.to_be_bytes());
        stream.write_all(&body).await.unwrap();

        // 服务器要求 cleartext 密码
        let (tag, payload) = read_message(&mut stream).await;
        assert_eq!(tag, b'R', "期望 AuthenticationRequest，得到 {tag}");
        let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
        assert_eq!(code, 3, "期望 cleartext(3)，得到 {code}");

        // PasswordMessage 'p'：len + password\0
        let mut msg = vec![0, 0, 0, 0];
        msg.extend_from_slice(password.as_bytes());
        msg.push(0);
        let len = msg.len() as u32;
        msg[0..4].copy_from_slice(&len.to_be_bytes());
        stream.write_all(&[b'p']).await.unwrap();
        stream.write_all(&msg).await.unwrap();

        Self { stream }
    }

    /// 认证后读到 ReadyForQuery 'Z'（吞掉中间 ParameterStatus 'S' / BackendKeyData 'K'）
    async fn wait_ready(&mut self) {
        loop {
            let (tag, _) = read_message(&mut self.stream).await;
            match tag {
                b'Z' => return,
                b'E' => panic!("认证/启动阶段收到 ErrorResponse"),
                _ => {} // S/K/R(0)
            }
        }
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
            if done || err {
                return out;
            }
        }
    }

    /// extended query：Parse + Bind + Execute + Sync（无参数）
    async fn extended_query(&mut self, sql: &str) -> Vec<PgMessage> {
        // Parse：name="" sql statement_count=0
        let mut parse = vec![0, 0, 0, 0];
        parse.push(0); // unnamed statement
        parse.extend_from_slice(sql.as_bytes());
        parse.push(0);
        parse.extend_from_slice(&0i16.to_be_bytes()); // 0 参数类型
        let len = parse.len() as u32;
        parse[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'P']).await.unwrap();
        self.stream.write_all(&parse).await.unwrap();

        // Bind：portal="" statement="" formats=0 params=0 result_formats=0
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

        // Describe portal ""
        let mut desc = vec![0, 0, 0, 0, b'P', 0];
        let len = desc.len() as u32;
        desc[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'D']).await.unwrap();
        self.stream.write_all(&desc).await.unwrap();

        // Execute portal "" max_rows=0
        let mut exec = vec![0, 0, 0, 0, 0];
        exec.extend_from_slice(&0i32.to_be_bytes());
        let len = exec.len() as u32;
        exec[0..4].copy_from_slice(&len.to_be_bytes());
        self.stream.write_all(&[b'E']).await.unwrap();
        self.stream.write_all(&exec).await.unwrap();

        // Sync
        self.stream
            .write_all(&[b'S', 0, 0, 0, 4])
            .await
            .unwrap();

        let mut out = Vec::new();
        loop {
            let m = read_message_owned(&mut self.stream).await;
            let done = m.tag == b'Z';
            let err = m.tag == b'E';
            out.push(m);
            if done || err {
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
    /// RowDescription → 列名列表
    fn field_names(&self) -> Vec<String> {
        assert_eq!(self.tag, b'T');
        let n = i16::from_be_bytes(self.payload[0..2].try_into().unwrap());
        let mut names = Vec::new();
        let mut pos = 2;
        for _ in 0..n {
            let start = pos;
            while self.payload[pos] != 0 {
                pos += 1;
            }
            names.push(String::from_utf8_lossy(&self.payload[start..pos]).into_owned());
            pos += 1;                      // NUL
            pos += 4 + 2 + 4 + 2 + 4 + 2;  // table_oid/col/oid/size/mod/format
        }
        names
    }

    /// DataRow → 列文本值（None = NULL）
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

/// super_admin 同步 scope（F1 fail-closed 后测试 fixture 标配）
fn crate_scope<F: FnOnce(&PksDb)>(db: Arc<PksDb>, f: F) {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pgwire-smoke")),
        None,
        || f(&db),
    );
}

fn smoke_entity() -> EntityDef {
    EntityDef {
        table_name: TABLE.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: true,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

                            default_expr: None,
},
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

                            default_expr: None,
},
        ],
        ..Default::default()
    }
}

async fn spawn_server() -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());
    // F1 fail-closed 后 anonymous 无写权：种子数据以 super_admin 身份写入
    // （task-local 不跨 await/spawn 传播，故用同步 scope 包裹建表+插入）
    {
        let db = Arc::clone(&db);
        crate_scope(db, |db| {
            db.create_table(smoke_entity()).expect("create table");
            for (id, name) in [(1i64, "alice"), (2, "bob"), (3, "carol")] {
                let req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: TABLE.to_string(),
                    data: json!({"id": id, "name": name}),
                    ..Default::default()
                };
                let resp = db.execute(&req).expect("seed insert");
                assert_eq!(resp.status, "success");
            }
        });
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: Some(Arc::from(API_KEY)),
        ..Default::default()
    };
    // serve_listener 收 &PgWireConfig；spawn 需要 'static → Box::leak（测试进程
    // 生命周期内 server 常驻，泄漏无实际影响）
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(serve_listener(db, cfg, listener));
    addr
}

// ─── 测试 ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn simple_query_roundtrip() {
    let addr = spawn_server().await;
    let mut client = PgClient::connect(&addr, "postgres", API_KEY).await;
    client.wait_ready().await;

    let msgs = client
        .simple_query(&format!("SELECT id, name FROM {TABLE} ORDER BY id"))
        .await;
    assert!(!msgs.iter().any(|m| m.tag == b'E'), "查询不应报错: {msgs:?}");

    let fields = msgs
        .iter()
        .find(|m| m.tag == b'T')
        .expect("RowDescription")
        .field_names();
    assert_eq!(fields, vec!["id", "name"]);

    let rows: Vec<_> = msgs
        .iter()
        .filter(|m| m.tag == b'D')
        .map(|m| m.row_values())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], vec![Some("1".into()), Some("alice".into())]);
    assert_eq!(rows[2], vec![Some("3".into()), Some("carol".into())]);

    let complete = msgs.iter().find(|m| m.tag == b'C').expect("CommandComplete");
    let tag_text = String::from_utf8_lossy(&complete.payload[..complete.payload.len() - 1]);
    assert!(tag_text.starts_with("SELECT 3"), "tag={tag_text}");
}

#[tokio::test]
async fn wrong_password_rejected() {
    let addr = spawn_server().await;
    let mut stream = TcpStream::connect(&addr).await.unwrap();
    // 发 startup，读 auth request，发错密码
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(&196608u32.to_be_bytes());
    body.extend_from_slice(b"user\0postgres\0\0");
    let len = body.len() as u32;
    body[0..4].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&body).await.unwrap();

    let (tag, _) = read_message(&mut stream).await;
    assert_eq!(tag, b'R');

    let mut msg = vec![0, 0, 0, 0];
    msg.extend_from_slice(b"wrong-password");
    msg.push(0);
    let len = msg.len() as u32;
    msg[0..4].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&[b'p']).await.unwrap();
    stream.write_all(&msg).await.unwrap();

    let (tag, payload) = read_message(&mut stream).await;
    assert_eq!(tag, b'E', "错密码必须收到 ErrorResponse");
    let m = PgMessage { tag, payload };
    let (code, _) = m.error_fields();
    assert_eq!(code, "28P01", "invalid_password");
}

/// v1.1 写面（plan41 #11 SQLancer 前置）：INSERT 走 DSQP 分型放行并真实落库，
/// 回读对账。旧 v1 只读门（0A000 read-only 拒绝）由 unsupported 面测试承担
/// （EXPLAIN/SHOW/BEGIN 仍拒，见 pgwire_dml_tests::unsupported_statements_still_rejected）。
#[tokio::test]
async fn write_statement_dml_roundtrip() {
    let addr = spawn_server().await;
    let mut client = PgClient::connect(&addr, "postgres", API_KEY).await;
    client.wait_ready().await;

    let msgs = client
        .simple_query(&format!("INSERT INTO {TABLE} (id, name) VALUES (4, 'dave')"))
        .await;
    let cc = msgs.iter().find(|m| m.tag == b'C').expect("INSERT CommandComplete");
    let tag_text = String::from_utf8_lossy(&cc.payload[..cc.payload.len().saturating_sub(1)]);
    assert!(tag_text.starts_with("INSERT"), "tag={tag_text}");

    // 回读对账：4 行（3 行种子 + dave）
    let msgs = client
        .simple_query(&format!("SELECT id FROM {TABLE} ORDER BY id"))
        .await;
    let rows: Vec<_> = msgs.iter().filter(|m| m.tag == b'D').collect();
    assert_eq!(rows.len(), 4, "INSERT 后应 4 行");
}

#[tokio::test]
async fn extended_query_roundtrip() {
    let addr = spawn_server().await;
    let mut client = PgClient::connect(&addr, "postgres", API_KEY).await;
    client.wait_ready().await;

    let msgs = client
        .extended_query(&format!(
            "SELECT name FROM {TABLE} WHERE id = 2"
        ))
        .await;
    assert!(!msgs.iter().any(|m| m.tag == b'E'), "extended 不应报错");
    let rows: Vec<_> = msgs
        .iter()
        .filter(|m| m.tag == b'D')
        .map(|m| m.row_values())
        .collect();
    assert_eq!(rows, vec![vec![Some("bob".into())]]);
}
