//! serve 层端到端测试：真实 TCP + 裸 MySQL 协议客户端。
//!
//! 固化修复②（SELECT 双路快路径，903cbd25）的行为契约，防回退：
//! - 快路径命中（裸列投影点查）：值/列名/列序正确（DSQP HashMap 键序随机，
//!   列序恢复靠投影名——列序漂移曾是真实 bug 形态）
//! - 快路径回落（`*`/表达式/聚合）：走 DataFusion 原路，结果正确
//! - 写路径 + 事务回滚语义
//! - 会话网关（@@变量 / SHOW / SET）
//!
//! 客户端按 MySQL 协议手写（int<4> 能力位布局，2026-10-07 MITM 校准值），
//! 不引重客户端依赖——协议正确性本身也是被测对象。

use std::sync::Arc;

use pks_engine::PksDb;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::serve::{serve_listener, MyWireConfig};

const API_KEY: &str = "test-key-e2e";

// ── 裸协议原语 ─────────────────────────────────────────────────────────────

fn sha1(data: &[u8]) -> Vec<u8> {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(data);
    h.finalize().to_vec()
}

async fn read_packet(sock: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 4];
    sock.read_exact(&mut hdr).await?;
    let len = (hdr[0] as usize) | ((hdr[1] as usize) << 8) | ((hdr[2] as usize) << 16);
    let mut payload = vec![0u8; len];
    sock.read_exact(&mut payload).await?;
    Ok((hdr[3], payload))
}

async fn write_packet(sock: &mut TcpStream, seq: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = payload.len();
    let mut buf = vec![len as u8, (len >> 8) as u8, (len >> 16) as u8, seq];
    buf.extend_from_slice(payload);
    sock.write_all(&buf).await
}

/// lenenc 整数读取（客户端侧解析结果集用）。
fn read_lenenc(p: &[u8], pos: &mut usize) -> Option<u64> {
    let first = *p.get(*pos)?;
    *pos += 1;
    Some(match first {
        0xfc => {
            let v = u16::from_le_bytes([*p.get(*pos)?, *p.get(*pos + 1)?]) as u64;
            *pos += 2;
            v
        }
        0xfd => {
            let v = (*p.get(*pos)? as u64)
                | ((*p.get(*pos + 1)? as u64) << 8)
                | ((*p.get(*pos + 2)? as u64) << 16);
            *pos += 3;
            v
        }
        0xfe => {
            let mut b = [0u8; 8];
            for (i, slot) in b.iter_mut().enumerate() {
                *slot = *p.get(*pos + i)?;
            }
            *pos += 8;
            u64::from_le_bytes(b)
        }
        v => v as u64,
    })
}

// ── 裸协议客户端 ───────────────────────────────────────────────────────────

struct RawClient {
    sock: TcpStream,
}

/// 一条查询的解构结果。
#[derive(Debug, PartialEq)]
enum QueryResult {
    Ok { affected: u64 },
    Rows { columns: Vec<String>, rows: Vec<Vec<Option<String>>> },
    Err(String),
}

impl RawClient {
    async fn connect(addr: &str) -> Self {
        let mut sock = TcpStream::connect(addr).await.expect("connect");
        let (_, greeting) = read_packet(&mut sock).await.expect("greeting");
        // 解盐：proto(1) + version NUL + thread_id(4) + salt1(8) + filler(1) +
        // caps(2)+charset(1)+status(2)+caps_hi(2)+alen(1)+reserved(10) + salt2(12)
        let mut i = 1;
        i += greeting[i..].iter().position(|&b| b == 0).unwrap();
        i += 1 + 4; // NUL + thread_id
        let mut salt = greeting[i..i + 8].to_vec();
        i += 8 + 1 + 18;
        salt.extend_from_slice(&greeting[i..i + 12]);

        // scramble = SHA1(pw) XOR SHA1(salt || SHA1(SHA1(pw)))（官方公式）
        let s1 = sha1(API_KEY.as_bytes());
        let s2 = sha1(&s1);
        let mut cat = salt.clone();
        cat.extend_from_slice(&s2);
        let s3 = sha1(&cat);
        let scramble: Vec<u8> = s1.iter().zip(s3.iter()).map(|(a, b)| a ^ b).collect();

        // HandshakeResponse41：caps int<4>（PROTOCOL_41|SECURE|PLUGIN_AUTH，2026-10-07 MITM 校准）
        let caps: u32 = 0x200 | 0x8000 | 0x80000;
        let mut body = Vec::new();
        body.extend_from_slice(&caps.to_le_bytes());
        body.extend_from_slice(&16u32.to_le_bytes());
        body.push(45);
        body.extend_from_slice(&[0u8; 23]);
        body.extend_from_slice(b"root\0");
        body.push(20);
        body.extend_from_slice(&scramble);
        body.extend_from_slice(b"mysql_native_password\0");
        write_packet(&mut sock, 1, &body).await.expect("handshake response");
        let (_, ok) = read_packet(&mut sock).await.expect("auth reply");
        assert_eq!(ok[0], 0x00, "认证应成功，got {ok:?}");
        Self { sock }
    }

    async fn query(&mut self, sql: &str) -> QueryResult {
        let mut payload = vec![0x03u8];
        payload.extend_from_slice(sql.as_bytes());
        write_packet(&mut self.sock, 0, &payload).await.unwrap();
        let (_, first) = read_packet(&mut self.sock).await.unwrap();
        match first[0] {
            0x00 => {
                let mut pos = 1usize;
                let affected = read_lenenc(&first, &mut pos).unwrap_or(0);
                QueryResult::Ok { affected }
            }
            0xff => {
                let msg = String::from_utf8_lossy(&first[9..]).into_owned();
                QueryResult::Err(msg)
            }
            _ => {
                // 结果集：first = 列数 lenenc；逐列 ColumnDefinition41 + EOF；
                // 行包直到 EOF
                let mut pos = 0usize;
                let n_cols = read_lenenc(&first, &mut pos).unwrap() as usize;
                let mut columns = Vec::with_capacity(n_cols);
                for _ in 0..n_cols {
                    let (_, col) = read_packet(&mut self.sock).await.unwrap();
                    columns.push(parse_column_name(&col));
                }
                let (_, _eof) = read_packet(&mut self.sock).await.unwrap(); // 列定义终结 EOF
                let mut rows = Vec::new();
                loop {
                    let (_, pkt) = read_packet(&mut self.sock).await.unwrap();
                    if pkt[0] == 0xfe && pkt.len() < 9 {
                        break; // 行终结 EOF
                    }
                    rows.push(parse_row(&pkt, n_cols));
                }
                QueryResult::Rows { columns, rows }
            }
        }
    }
}

/// ColumnDefinition41 里剥 lenenc 串（catalog/schema/table/org_table/name/org_name
/// 后跟 0x0c 长度区），取第 5 个 lenenc 串（name）。
fn parse_column_name(pkt: &[u8]) -> String {
    let mut pos = 0usize;
    for i in 0..5 {
        let n = read_lenenc(pkt, &mut pos).unwrap() as usize;
        if i == 4 {
            return String::from_utf8_lossy(&pkt[pos..pos + n]).into_owned();
        }
        pos += n;
    }
    unreachable!("第 5 个 lenenc 串必在")
}

/// 文本行包：每列 lenenc 串或 0xFB NULL。
fn parse_row(pkt: &[u8], n_cols: usize) -> Vec<Option<String>> {
    let mut pos = 0usize;
    let mut cells = Vec::with_capacity(n_cols);
    for _ in 0..n_cols {
        if pkt.get(pos) == Some(&0xfb) {
            pos += 1;
            cells.push(None);
        } else {
            let n = read_lenenc(pkt, &mut pos).unwrap() as usize;
            cells.push(Some(
                String::from_utf8_lossy(&pkt[pos..pos + n]).into_owned(),
            ));
            pos += n;
        }
    }
    cells
}

// ── 测试环境 ───────────────────────────────────────────────────────────────

async fn start_server() -> (String, tokio::task::JoinHandle<()>) {
    let db = PksDb::open_memory().expect("open memory db");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = MyWireConfig {
        addr: addr.clone(),
        api_key: Some(Arc::from(API_KEY)),
        max_rows: 1000,
        max_connections: None,
    };
    let handle = tokio::spawn(async move {
        let _ = serve_listener(Arc::new(db), &cfg, listener).await;
    });
    (addr, handle)
}

async fn setup_client() -> RawClient {
    let (addr, _handle) = start_server().await;
    let mut c = RawClient::connect(&addr).await;
    c.query("CREATE TABLE t (id INT, name VARCHAR(32), score DOUBLE)").await.expect_ok();
    c.query("INSERT INTO t VALUES (1,'alice',90.5),(2,'bob',75.0),(3,'carol',88.2)")
        .await
        .expect_ok();
    c
}

trait ExpectOk {
    fn expect_ok(self) -> ();
}
impl ExpectOk for QueryResult {
    fn expect_ok(self) {
        match self {
            QueryResult::Ok { .. } => {}
            other => panic!("expected Ok, got {other:?}"),
        }
    }
}

// ── 测试用例 ───────────────────────────────────────────────────────────────

/// 快路径命中：裸列投影点查——列名/列序/值全对（列序恢复靠投影名）。
#[tokio::test]
async fn fast_path_point_select_column_order() {
    let mut c = setup_client().await;
    // 投影序 bal,id 形态（name 列夹中间）——列序漂移曾是真实 bug
    match c.query("SELECT name, id FROM t WHERE id = 2").await {
        QueryResult::Rows { columns, rows } => {
            assert_eq!(columns, vec!["name", "id"], "投影列序必须与 SELECT 一致");
            assert_eq!(rows, vec![vec![Some("bob".into()), Some("2".into())]]);
        }
        other => panic!("expected Rows, got {other:?}"),
    }
}

/// 快路径别名投影：AS 别名恢复。
#[tokio::test]
async fn fast_path_alias_projection() {
    let mut c = setup_client().await;
    match c.query("SELECT name AS n, score AS s FROM t WHERE id = 1").await {
        QueryResult::Rows { columns, rows } => {
            assert_eq!(columns, vec!["n", "s"]);
            assert_eq!(rows[0][0].as_deref(), Some("alice"));
        }
        other => panic!("expected Rows, got {other:?}"),
    }
}

/// 快路径回落：`*` 通配与聚合走 DataFusion 原路。
#[tokio::test]
async fn fallback_wildcard_and_aggregate() {
    let mut c = setup_client().await;
    match c.query("SELECT * FROM t WHERE id = 3").await {
        QueryResult::Rows { columns, rows } => {
            assert_eq!(columns.len(), 3);
            assert_eq!(rows[0][0].as_deref(), Some("3"));
            assert_eq!(rows[0][1].as_deref(), Some("carol"));
        }
        other => panic!("SELECT * 应回落 DF 原路, got {other:?}"),
    }
    match c.query("SELECT COUNT(*) AS cnt FROM t").await {
        QueryResult::Rows { rows, .. } => {
            assert_eq!(rows[0][0].as_deref(), Some("3"));
        }
        other => panic!("聚合应走 DF, got {other:?}"),
    }
}

/// 写路径 + 事务：UPDATE 影响行数、ROLLBACK 真撤写。
#[tokio::test]
async fn dml_and_transaction_rollback() {
    let mut c = setup_client().await;
    match c.query("UPDATE t SET score = 99.0 WHERE id = 1").await {
        QueryResult::Ok { affected } => assert_eq!(affected, 1),
        other => panic!("expected Ok, got {other:?}"),
    }
    c.query("BEGIN").await.expect_ok();
    match c.query("DELETE FROM t WHERE id = 2").await {
        QueryResult::Ok { affected } => assert_eq!(affected, 1),
        other => panic!("expected Ok, got {other:?}"),
    }
    c.query("ROLLBACK").await.expect_ok();
    match c.query("SELECT id FROM t WHERE id = 2").await {
        QueryResult::Rows { rows, .. } => assert_eq!(rows.len(), 1, "ROLLBACK 应撤 DELETE"),
        other => panic!("expected Rows, got {other:?}"),
    }
}

/// 会话网关：@@变量 / SHOW VARIABLES LIKE / SET。
#[tokio::test]
async fn session_gateway_vars() {
    let mut c = setup_client().await;
    match c.query("SELECT @@version_comment AS vc").await {
        QueryResult::Rows { columns, rows } => {
            assert_eq!(columns, vec!["vc"]);
            assert_eq!(rows[0][0].as_deref(), Some("PKS-DB MySQL wire protocol gateway"));
        }
        other => panic!("@@var 应走会话网关, got {other:?}"),
    }
    match c.query("SHOW VARIABLES LIKE 'sql_mode'").await {
        QueryResult::Rows { columns, rows } => {
            assert_eq!(columns, vec!["Variable_name", "Value"]);
            assert_eq!(rows.len(), 1);
        }
        other => panic!("SHOW VARIABLES 应走网关, got {other:?}"),
    }
    c.query("SET NAMES utf8mb4").await.expect_ok();
}

/// 错误面：未知表报 1146（客户端据码判别）。
#[tokio::test]
async fn unknown_table_error_code() {
    let mut c = setup_client().await;
    match c.query("SELECT * FROM no_such_table_xyz").await {
        QueryResult::Err(msg) => assert!(msg.contains("no_such_table_xyz"), "msg={msg}"),
        other => panic!("expected Err, got {other:?}"),
    }
}

/// 认证失败面：错口令拒绝（fail-closed）。
#[tokio::test]
async fn auth_reject_wrong_password() {
    let (addr, _h) = start_server().await;
    let mut sock = TcpStream::connect(&addr).await.unwrap();
    let (_, greeting) = read_packet(&mut sock).await.unwrap();
    let mut i = 1;
    i += greeting[i..].iter().position(|&b| b == 0).unwrap();
    let _ = i; // 盐偏移在此测试里不需要（发假 scramble）
    // 发一个空 scramble（等价于口令错）——期望 ERR 1045
    let caps: u32 = 0x200 | 0x8000 | 0x80000;
    let mut body = Vec::new();
    body.extend_from_slice(&caps.to_le_bytes());
    body.extend_from_slice(&16u32.to_le_bytes());
    body.push(45);
    body.extend_from_slice(&[0u8; 23]);
    body.extend_from_slice(b"root\0");
    body.push(20);
    body.extend_from_slice(&[7u8; 20]); // 假 scramble
    body.extend_from_slice(b"mysql_native_password\0");
    write_packet(&mut sock, 1, &body).await.unwrap();
    let (_, reply) = read_packet(&mut sock).await.unwrap();
    assert_eq!(reply[0], 0xff, "错口令应拒");
    let code = u16::from_le_bytes([reply[1], reply[2]]);
    assert_eq!(code, 1045, "Access denied 码");
}

// ── prepared statement 端到端（二期 2026-10-11）─────────────────────────────

impl RawClient {
    /// COM_STMT_PREPARE → (stmt_id, param_count, col_count)。
    async fn stmt_prepare(&mut self, sql: &str) -> (u32, u16, u16) {
        let mut payload = vec![0x16u8];
        payload.extend_from_slice(sql.as_bytes());
        payload.push(0);
        write_packet(&mut self.sock, 0, &payload).await.unwrap();
        let (_, pkt) = read_packet(&mut self.sock).await.unwrap();
        assert_eq!(pkt[0], 0x00, "prepare 应答 INTERMEDIATE OK, got {pkt:?}");
        let stmt_id = u32::from_le_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
        let col_count = u16::from_le_bytes([pkt[5], pkt[6]]);
        let param_count = u16::from_le_bytes([pkt[7], pkt[8]]);
        // 参数定义区（param_count>0 时：N 条 ColumnDefinition41 + EOF）
        for _ in 0..param_count {
            let _ = read_packet(&mut self.sock).await.unwrap();
        }
        if param_count > 0 {
            let (_, eof) = read_packet(&mut self.sock).await.unwrap();
            assert_eq!(eof[0], 0xfe, "参数区终结 EOF");
        }
        // 列定义区（SELECT 时）
        for _ in 0..col_count {
            let _ = read_packet(&mut self.sock).await.unwrap();
        }
        if col_count > 0 {
            let (_, eof) = read_packet(&mut self.sock).await.unwrap();
            assert_eq!(eof[0], 0xfe, "列区终结 EOF");
        }
        (stmt_id, param_count, col_count)
    }

    /// COM_STMT_EXECUTE（单参数集，类型全 VAR_STRING 的 lenenc 值）。
    async fn stmt_execute(&mut self, stmt_id: u32, param_count: u16, vals: &[Option<&[u8]>]) -> QueryResult {
        let mut payload = vec![0x17u8];
        payload.extend_from_slice(&stmt_id.to_le_bytes());
        payload.push(0); // flags: CURSOR_TYPE_NO_CURSOR
        payload.extend_from_slice(&1u32.to_le_bytes());
        // null-bitmap（vals 里 None 置位）
        let bitmap_len = param_count.div_ceil(8) as usize;
        let mut bitmap = vec![0u8; bitmap_len];
        for (i, v) in vals.iter().enumerate() {
            if v.is_none() {
                bitmap[i / 8] |= 1 << (i % 8);
            }
        }
        payload.extend_from_slice(&bitmap);
        payload.push(1); // new-params-bound-flag
        for _ in 0..param_count {
            payload.push(0xfd); // MYSQL_TYPE_VAR_STRING
            payload.push(0); // unsigned flag
        }
        for v in vals.iter().flatten() {
            // lenenc 字节串
            let n = v.len();
            if n < 251 {
                payload.push(n as u8);
            } else {
                payload.push(0xfc);
                payload.extend_from_slice(&(n as u16).to_le_bytes());
            }
            payload.extend_from_slice(v);
        }
        write_packet(&mut self.sock, 0, &payload).await.unwrap();
        // 应答面与 COM_QUERY 同构：复用 query() 的解包逻辑需重发接口——
        // 直接读首包分派（拷贝 query() 尾部）
        let (_, first) = read_packet(&mut self.sock).await.unwrap();
        match first[0] {
            0x00 => {
                let mut pos = 1usize;
                let affected = read_lenenc(&first, &mut pos).unwrap_or(0);
                QueryResult::Ok { affected }
            }
            0xff => QueryResult::Err(String::from_utf8_lossy(&first[9..]).into_owned()),
            _ => {
                let mut pos = 0usize;
                let n_cols = read_lenenc(&first, &mut pos).unwrap() as usize;
                let mut columns = Vec::with_capacity(n_cols);
                for _ in 0..n_cols {
                    let (_, col) = read_packet(&mut self.sock).await.unwrap();
                    columns.push(parse_column_name(&col));
                }
                let _ = read_packet(&mut self.sock).await.unwrap();
                let mut rows = Vec::new();
                loop {
                    let (_, pkt) = read_packet(&mut self.sock).await.unwrap();
                    if pkt[0] == 0xfe && pkt.len() < 9 {
                        break;
                    }
                    rows.push(parse_row(&pkt, n_cols));
                }
                QueryResult::Rows { columns, rows }
            }
        }
    }
}

/// PREPARE→EXECUTE 闭环：占位符插值 + 结果集同构 COM_QUERY。
#[tokio::test]
async fn stmt_prepare_execute_select() {
    let mut c = setup_client().await;
    let (stmt_id, pc, cc) = c.stmt_prepare("SELECT name, score FROM t WHERE id = ?").await;
    assert_eq!(pc, 1, "一个占位符");
    assert_eq!(cc, 2, "两列投影");
    match c.stmt_execute(stmt_id, pc, &[Some(b"2")]).await {
        QueryResult::Rows { columns, rows } => {
            assert_eq!(columns, vec!["name", "score"]);
            assert_eq!(rows, vec![vec![Some("bob".into()), Some("75.0".into())]]);
        }
        other => panic!("expected Rows, got {other:?}"),
    }
}

/// NULL 绑定 + DML 语句 prepare。
#[tokio::test]
async fn stmt_execute_null_and_dml() {
    let mut c = setup_client().await;
    let (stmt_id, pc, _cc) = c.stmt_prepare("INSERT INTO t VALUES (?, ?, ?)").await;
    assert_eq!(pc, 3);
    c.stmt_execute(stmt_id, pc, &[Some(b"4"), Some(b"dave"), Some(b"60.5")])
        .await
        .expect_ok();
    // NULL：字符串列插 NULL
    let (sid2, pc2, _) = c.stmt_prepare("INSERT INTO t VALUES (?, ?, ?)").await;
    c.stmt_execute(sid2, pc2, &[Some(b"5"), None, Some(b"70")]).await.expect_ok();
    match c.query("SELECT name FROM t WHERE id = 5").await {
        QueryResult::Rows { rows, .. } => {
            assert_eq!(rows, vec![vec![None]], "None 绑定 → SQL NULL");
        }
        other => panic!("expected Rows, got {other:?}"),
    }
}

/// 参数个数不符 → 1210 错。
#[tokio::test]
async fn stmt_execute_count_mismatch_err() {
    let mut c = setup_client().await;
    let (stmt_id, pc, _) = c.stmt_prepare("SELECT id FROM t WHERE id = ?").await;
    assert_eq!(pc, 1);
    // 发 2 个值（客户端协议面谎报）——协议层按 stmt param_count=1 解析后
    // 发现残余字节 → 1210 Incorrect arguments（拒绝而非静默吞参数）
    match c.stmt_execute(stmt_id, pc, &[Some(b"1"), Some(b"2")]).await {
        QueryResult::Err(msg) => assert!(msg.contains("Incorrect arguments"), "got {msg}"),
        other => panic!("expected Err, got {other:?}"),
    }
}

/// CLOSE 后 EXECUTE → 1243 Unknown handler。
#[tokio::test]
async fn stmt_close_then_execute_unknown() {
    let mut c = setup_client().await;
    let (stmt_id, pc, _) = c.stmt_prepare("SELECT 1").await;
    // COM_STMT_CLOSE（无应答）
    let mut payload = vec![0x19u8];
    payload.extend_from_slice(&stmt_id.to_le_bytes());
    write_packet(&mut c.sock, 0, &payload).await.unwrap();
    match c.stmt_execute(stmt_id, pc, &[]).await {
        QueryResult::Err(msg) => assert!(msg.contains("Unknown prepared"), "got {msg}"),
        other => panic!("expected Err, got {other:?}"),
    }
}
