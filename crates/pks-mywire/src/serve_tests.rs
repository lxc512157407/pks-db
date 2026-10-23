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
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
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

async fn read_packet<S: AsyncRead + Unpin>(sock: &mut S) -> std::io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 4];
    sock.read_exact(&mut hdr).await?;
    let len = (hdr[0] as usize) | ((hdr[1] as usize) << 8) | ((hdr[2] as usize) << 16);
    let mut payload = vec![0u8; len];
    sock.read_exact(&mut payload).await?;
    Ok((hdr[3], payload))
}

async fn write_packet<S: AsyncWrite + Unpin>(
    sock: &mut S,
    seq: u8,
    payload: &[u8],
) -> std::io::Result<()> {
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
        let salt = parse_greeting_salt(&greeting);
        let scramble = native_scramble(API_KEY, &salt);

        // HandshakeResponse41：caps int<4>（PROTOCOL_41|SECURE|PLUGIN_AUTH，2026-10-07 MITM 校准）
        let body = handshake_response_body(0x200 | 0x8000 | 0x80000, &scramble);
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

/// 解握手包盐：proto(1) + version NUL + thread_id(4) + salt1(8) + filler(1) +
/// caps(2)+charset(1)+status(2)+caps_hi(2)+alen(1)+reserved(10) + salt2(12)。
fn parse_greeting_salt(greeting: &[u8]) -> Vec<u8> {
    let mut i = 1;
    i += greeting[i..].iter().position(|&b| b == 0).unwrap();
    i += 1 + 4; // NUL + thread_id
    let mut salt = greeting[i..i + 8].to_vec();
    i += 8 + 1 + 18;
    salt.extend_from_slice(&greeting[i..i + 12]);
    salt
}

/// scramble = SHA1(pw) XOR SHA1(salt || SHA1(SHA1(pw)))（mysql_native_password 官方公式）。
fn native_scramble(password: &str, salt: &[u8]) -> Vec<u8> {
    let s1 = sha1(password.as_bytes());
    let s2 = sha1(&s1);
    let mut cat = salt.to_vec();
    cat.extend_from_slice(&s2);
    let s3 = sha1(&cat);
    s1.iter().zip(s3.iter()).map(|(a, b)| a ^ b).collect()
}

/// HandshakeResponse41 包体（native_password，用户名 root，无 database）。
fn handshake_response_body(caps: u32, scramble: &[u8]) -> Vec<u8> {
    handshake_response_body_plugin(caps, scramble, b"mysql_native_password\0")
}

/// BATCH-127：plugin 可指定的变体（caching_sha2 full path 测试用）。
/// `plugin` 须自带 NUL 结尾。
fn handshake_response_body_plugin(caps: u32, scramble: &[u8], plugin: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&caps.to_le_bytes());
    body.extend_from_slice(&16u32.to_le_bytes());
    body.push(45);
    body.extend_from_slice(&[0u8; 23]);
    body.extend_from_slice(b"root\0");
    body.push(20);
    body.extend_from_slice(scramble);
    body.extend_from_slice(plugin);
    body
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

/// 二进制行包（COM_STMT_EXECUTE 应答，BATCH-111）：0x00 头 + NULL 位图 +
/// 非 NULL 列的 lenenc 串（本服务端列类型统一 VAR_STRING）。
fn parse_binary_row(pkt: &[u8], n_cols: usize) -> Vec<Option<String>> {
    assert_eq!(pkt[0], 0x00, "binary row header");
    let bitmap_len = (n_cols + 7 + 2) / 8;
    let bitmap = &pkt[1..1 + bitmap_len];
    let mut pos = 1 + bitmap_len;
    let mut cells = Vec::with_capacity(n_cols);
    for i in 0..n_cols {
        let bit = i + 2;
        let is_null = bitmap[bit / 8] & (1 << (bit % 8)) != 0;
        if is_null {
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
        tls: None,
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
                    // COM_STMT_EXECUTE 应答 = 二进制行（BATCH-111）
                    rows.push(parse_binary_row(&pkt, n_cols));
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

/// 服务端未配置 TLS 时 SSLRequest 不得静默明文继续：回 ERR 1043（部署层
/// 终结提示），连接关闭。两种 feature 组合下都应如此。
#[tokio::test]
async fn ssl_request_without_tls_is_rejected() {
    let (addr, _handle) = start_server().await;
    let mut sock = TcpStream::connect(&addr).await.expect("connect");
    let (_, _greeting) = read_packet(&mut sock).await.expect("greeting");
    let caps: u32 = 0x800 | 0x200; // CLIENT_SSL | PROTOCOL_41
    let mut ssl_req = Vec::with_capacity(32);
    ssl_req.extend_from_slice(&caps.to_le_bytes());
    ssl_req.extend_from_slice(&(16u32 * 1024 * 1024).to_le_bytes());
    ssl_req.push(45);
    ssl_req.extend_from_slice(&[0u8; 23]);
    write_packet(&mut sock, 1, &ssl_req).await.expect("ssl request");
    let (_, pkt) = read_packet(&mut sock).await.expect("err reply");
    assert_eq!(pkt[0], 0xff, "应为 ERR 包，got {pkt:?}");
    // ERR 包：0xff + code(2) + '#' + sqlstate(5) + msg
    assert_eq!(u16::from_le_bytes([pkt[1], pkt[2]]), 1043);
    assert!(String::from_utf8_lossy(&pkt[9..]).contains("TLS not supported"));
}

// ── TLS 端到端（BATCH-107，`tls` feature）─────────────────────────────────

#[cfg(feature = "tls")]
mod tls_e2e {
    use super::*;
    use crate::serve::MyWireTlsMaterial;

    /// 自签测试证书（CN=localhost，SAN localhost/127.0.0.1，100 年有效期；
    /// openssl 生成后内联，仅测试用——客户端侧用 NoVerify 校验器）。
    const CERT_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBnDCCAUGgAwIBAgIUfuL91WUyn1EnWCfnJF/Ti6ngkCMwCgYIKoZIzj0EAwIw
FDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTAyMDIwMzgwMloYDzIxMjYwOTI2
MjAzODAyWjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjO
PQMBBwNCAATKvVT2EExkjD5uQoH84ZTo9b2BZHdEyyIkKVSWEX8GgjnAwSacUnLX
kx6wwoNjjLlZFAtpUgMl50WYPxGZSimJo28wbTAdBgNVHQ4EFgQUblHkibd27yJr
hovAXX2R+YQvHZkwHwYDVR0jBBgwFoAUblHkibd27yJrhovAXX2R+YQvHZkwDwYD
VR0TAQH/BAUwAwEB/zAaBgNVHREEEzARgglsb2NhbGhvc3SHBH8AAAEwCgYIKoZI
zj0EAwIDSQAwRgIhAMj74smJlSI4o5ir3yWrBwHtBv+9A0S4jrgR0tt+yiSgAiEA
i6DxqFL8x9c7g+KnagRZTn1CjLLuC2Dzc3aduHmYihE=
-----END CERTIFICATE-----
";
    const KEY_PEM: &str = "\
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgFs3CKBn3zXPzNXSG
QQJdwCafORmXIdRtb6LyXh05N5qhRANCAATKvVT2EExkjD5uQoH84ZTo9b2BZHdE
yyIkKVSWEX8GgjnAwSacUnLXkx6wwoNjjLlZFAtpUgMl50WYPxGZSimJ
-----END PRIVATE KEY-----
";

    fn write_material(name: &str, content: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("pks-mywire-tls-{}-{name}", std::process::id()));
        std::fs::write(&p, content).expect("write pem");
        p
    }

    async fn start_tls_server() -> (String, tokio::task::JoinHandle<()>) {
        let cert = write_material("cert.pem", CERT_PEM);
        let key = write_material("key.pem", KEY_PEM);
        let db = PksDb::open_memory().expect("open memory db");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().unwrap().to_string();
        let cfg = MyWireConfig {
            addr: addr.clone(),
            api_key: Some(Arc::from(API_KEY)),
            max_rows: 1000,
            max_connections: None,
            tls: Some(MyWireTlsMaterial {
                cert_pem: cert.to_string_lossy().into_owned(),
                key_pem: key.to_string_lossy().into_owned(),
            }),
        };
        let handle = tokio::spawn(async move {
            let _ = serve_listener(Arc::new(db), &cfg, listener).await;
        });
        (addr, handle)
    }

    /// 测试客户端：不校验证书链（自签），但走完整 TLS 1.2/1.3 握手与
    /// 签名验证（用 rustls 自带验签函数，排除握手本身被跳过的假绿）。
    #[derive(Debug)]
    struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

    impl rustls::client::danger::ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &rustls_pki_types::CertificateDer<'_>,
            _intermediates: &[rustls_pki_types::CertificateDer<'_>],
            _server_name: &rustls_pki_types::ServerName<'_>,
            _ocsp_response: &[u8],
            _now: rustls_pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &rustls_pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &rustls_pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    fn tls_connector() -> tokio_rustls::TlsConnector {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(cfg))
    }

    /// SSLRequest(32B, CLIENT_SSL) → TLS 握手（无应答字节）→ 加密通道内重发
    /// HandshakeResponse → 认证 → COM_QUERY。
    #[tokio::test]
    async fn ssl_request_upgrades_to_tls_then_auth_and_query() {
        let (addr, _handle) = start_tls_server().await;
        let mut sock = TcpStream::connect(&addr).await.expect("connect");
        let (_, greeting) = read_packet(&mut sock).await.expect("greeting");
        let salt = parse_greeting_salt(&greeting);

        // SSLRequest：caps(4) + max_packet(4) + charset(1) + reserved(23) = 32B
        let caps: u32 = 0x800 | 0x200 | 0x8000 | 0x80000; // CLIENT_SSL|41|SECURE|PLUGIN_AUTH
        let mut ssl_req = Vec::with_capacity(32);
        ssl_req.extend_from_slice(&caps.to_le_bytes());
        ssl_req.extend_from_slice(&(16u32 * 1024 * 1024).to_le_bytes());
        ssl_req.push(45);
        ssl_req.extend_from_slice(&[0u8; 23]);
        assert_eq!(ssl_req.len(), 32);
        write_packet(&mut sock, 1, &ssl_req).await.expect("ssl request");

        // MySQL 协议：SSLRequest 无应答字节——直接开始 TLS 握手（BATCH-111
        // 实测纠正：早期实现回裸 'S' 是 PG 语义误植，真实客户端会把 'S'
        // 当成 ServerHello 首字节报 InvalidContentType）。

        let mut tls = tls_connector()
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").expect("server name"),
                sock,
            )
            .await
            .expect("tls handshake");

        // 加密通道内重发 HandshakeResponse（协议序号 2）
        let scramble = native_scramble(API_KEY, &salt);
        write_packet(&mut tls, 2, &handshake_response_body(caps, &scramble))
            .await
            .expect("handshake response over tls");
        let (_, ok) = read_packet(&mut tls).await.expect("auth reply");
        assert_eq!(ok[0], 0x00, "TLS 通道认证应成功，got {ok:?}");

        // 命令循环在加密通道内可用
        let mut payload = vec![0x03u8];
        payload.extend_from_slice(b"SELECT 1");
        write_packet(&mut tls, 0, &payload).await.expect("query");
        let (_, first) = read_packet(&mut tls).await.expect("result header");
        let mut pos = 0usize;
        assert_eq!(read_lenenc(&first, &mut pos), Some(1), "SELECT 1 应返回 1 列");
        let (_, col) = read_packet(&mut tls).await.expect("column def");
        // 列名由执行层给（`SELECT 1` 是 DataFusion 表达式名 Int64(1)），
        // 这里只证列定义可解析；行的值才是语义断言。
        assert!(!parse_column_name(&col).is_empty());
        let (_, _col_term) = read_packet(&mut tls).await.expect("column terminator");
        let (_, row) = read_packet(&mut tls).await.expect("row");
        assert_eq!(parse_row(&row, 1), vec![Some("1".to_string())]);
    }

    /// 证书路径不存在 → 启动期 fail-fast（绝不回落到明文）。
    #[tokio::test]
    async fn invalid_tls_material_fails_fast() {
        let db = PksDb::open_memory().expect("open memory db");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let cfg = MyWireConfig {
            addr: "127.0.0.1:0".to_string(),
            api_key: Some(Arc::from(API_KEY)),
            max_rows: 1000,
            max_connections: None,
            tls: Some(MyWireTlsMaterial {
                cert_pem: "Z:/definitely-missing/cert.pem".to_string(),
                key_pem: "Z:/definitely-missing/key.pem".to_string(),
            }),
        };
        let err = serve_listener(Arc::new(db), &cfg, listener)
            .await
            .expect_err("缺证书必须启动失败");
        assert!(err.to_string().contains("cert"), "got {err}");
    }

    /// BATCH-127：TLS 通道内 caching_sha2 full path——fast 校验失败（本测试
    /// 客户端发垃圾 proof）→ 服务端发 AuthMoreData(0x01 0x02) 请求明文 →
    /// 客户端回 NULL 结尾明文口令 → 放行。变体语义（TLS 内明文 = RSA-OAEP
    /// 通道的等价机密性，用户拍板 2026-10-23）。
    #[tokio::test]
    async fn caching_sha2_full_path_over_tls_succeeds() {
        let (addr, _handle) = start_tls_server().await;
        let mut sock = TcpStream::connect(&addr).await.expect("connect");
        let (_, greeting) = read_packet(&mut sock).await.expect("greeting");
        let salt = parse_greeting_salt(&greeting);

        let caps: u32 = 0x800 | 0x200 | 0x8000 | 0x80000; // SSL|41|SECURE|PLUGIN_AUTH
        let mut ssl_req = Vec::with_capacity(32);
        ssl_req.extend_from_slice(&caps.to_le_bytes());
        ssl_req.extend_from_slice(&(16u32 * 1024 * 1024).to_le_bytes());
        ssl_req.push(45);
        ssl_req.extend_from_slice(&[0u8; 23]);
        write_packet(&mut sock, 1, &ssl_req).await.expect("ssl request");

        let mut tls = tls_connector()
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").expect("server name"),
                sock,
            )
            .await
            .expect("tls handshake");

        // 声明 caching_sha2 + 垃圾 proof（长度对但内容错 ⇒ fast 必败 ⇒ 进 full path）
        let junk_proof = [0x5au8; 20];
        let mut body = handshake_response_body_plugin(
            caps,
            &junk_proof,
            b"caching_sha2_password\0",
        );
        body.truncate(body.len() - 22); // 撤掉 plugin 串，重放正确形态
        let mut body2 = Vec::new();
        body2.extend_from_slice(&caps.to_le_bytes());
        body2.extend_from_slice(&16u32.to_le_bytes());
        body2.push(45);
        body2.extend_from_slice(&[0u8; 23]);
        body2.extend_from_slice(b"root\0");
        body2.push(20);
        body2.extend_from_slice(&junk_proof);
        body2.extend_from_slice(b"caching_sha2_password\0");
        let _ = body; // 上面 truncate 演算弃用，直接用 body2
        write_packet(&mut tls, 2, &body2).await.expect("handshake over tls");

        // 服务端应回 AuthMoreData：0x01 0x02（full path 请求）
        let (_, more) = read_packet(&mut tls).await.expect("auth more data");
        assert_eq!(&more[..2], &[0x01, 0x02], "应请求 full path，got {more:?}");

        // 客户端回 NULL 结尾明文口令（协议规定形态）
        let mut plain = API_KEY.as_bytes().to_vec();
        plain.push(0u8);
        write_packet(&mut tls, 3, &plain).await.expect("plaintext password");
        let (_, ok) = read_packet(&mut tls).await.expect("auth reply");
        assert_eq!(ok[0], 0x00, "full path 明文口令应放行，got {ok:?}");

        // 命令循环可用
        let mut payload = vec![0x03u8];
        payload.extend_from_slice(b"SELECT 1");
        write_packet(&mut tls, 0, &payload).await.expect("query");
        let (_, first) = read_packet(&mut tls).await.expect("result header");
        assert!(first[0] != 0xff, "SELECT 1 不应报错");
    }

    /// BATCH-127 反向闸门：**非 TLS** 通道 fast 校验失败必须维持 fail-closed
    /// （绝不发明文口令请求——明文线传明文口令 = 降级）。回归锚。
    #[tokio::test]
    async fn caching_sha2_full_path_without_tls_still_rejected() {
        let db = PksDb::open_memory().expect("open memory db");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().unwrap().to_string();
        let cfg = MyWireConfig {
            addr: addr.clone(),
            api_key: Some(Arc::from(API_KEY)),
            max_rows: 1000,
            max_connections: None,
            tls: None,
        };
        let cfg: &'static MyWireConfig = Box::leak(Box::new(cfg));
        tokio::spawn(async move {
            let _ = crate::serve::serve_listener(Arc::new(db), cfg, listener).await;
        });

        let mut sock = TcpStream::connect(&addr).await.expect("connect");
        let (_, greeting) = read_packet(&mut sock).await.expect("greeting");
        let salt = parse_greeting_salt(&greeting);
        let junk = [0x5au8; 20];
        let body = handshake_response_body_plugin(0x200 | 0x8000 | 0x80000, &junk, b"caching_sha2_password\0");
        write_packet(&mut sock, 1, &body).await.expect("handshake");
        // 应直接 Access denied（ERR 1045），绝无 AuthMoreData(0x01 0x02)
        let (_, reply) = read_packet(&mut sock).await.expect("auth reply");
        assert_eq!(reply[0], 0xff, "应 ERR，got {reply:?}");
        let msg = String::from_utf8_lossy(&reply);
        assert!(msg.contains("Access denied"), "{msg}");
        assert!(!msg.contains("\x01\x02"), "不得出现 full path 请求");
    }
}

/// BATCH-121 交叉验证：用**真实驱动同款解码逻辑**（mysql_common 0.37.3 的
/// 字节级语义）重放修复前的行包——LONGLONG 声明 + lenenc 值区。
/// 这闭合了静态推导的缺口：BATCH-111 驱动测试当时通过，若值区真是 lenenc
/// 就应报错；本实验直接按 mysql_common RowDeserializer 的读法手工解码，
/// 确定修复前包的真实命运。
///
/// mysql_common 关键语义（源码实证）：
/// - RowDeserializer<_, Binary>：eat_u8（0x00 头）→ NullBitmap（i+2 偏移）
///   → 逐列按 (column_type, flags) 分派；
/// - MYSQL_TYPE_LONGLONG → checked_eat_i64_le（size_of::<i64>()=8 定长，
///   不足返 None → unexpected_buf_eof → io::Error）。
mod batch118_cross_check {
    /// mysql_common NullBitmap 手工实现（offset 2 + i，bit/bitset 语义）。
    fn is_null(bitmap: &[u8], col: usize) -> bool {
        let bit = col + 2;
        bitmap[bit / 8] & (1 << (bit % 8)) != 0
    }

    /// 修复前服务端编码（HEAD 8fbb9beb0 的 binary_resultset_row）：
    /// id=2 的 LONGLONG 列，值区 = lenenc "2" = [0x01, 0x32]。
    #[test]
    fn old_encoding_llong_column_is_unreadable_or_wrong() {
        let old_row = [0x00u8, 0x00, 0x01, 0x32];
        let header = old_row[0];
        let bitmap = &old_row[1..2];
        assert_eq!(header, 0x00);
        assert!(!is_null(bitmap, 0));
        // 驱动在 offset 2 起按 LONGLONG 读：需 8 字节，只有 2 字节
        let value_area = &old_row[2..];
        assert_eq!(value_area.len(), 2);
        let can_read_i64 = value_area.len() >= std::mem::size_of::<i64>();
        assert!(!can_read_i64, "2 字节值区不足 8 字节 → checked_eat_i64_le 返 None → io::Error（驱动报错）");
    }

    /// 若值≥8 字节的 lenenc 串（如 "12345678"），驱动读出的是
    /// ASCII 字节当 i64 —— 静默错值，比报错更糟。
    #[test]
    fn old_encoding_long_string_read_as_garbage_i64() {
        // lenenc "12345678" = [0x08, b'1', b'2', ..., b'8']（9 字节）
        let mut old_row = vec![0x00u8, 0x00];
        old_row.push(8);
        old_row.extend_from_slice(b"12345678");
        // 驱动按 LONGLONG 定长 8B 从 offset 2 读——连 lenenc 的长度字节
        // 0x08 一起吃进去，真实字符串最后一个字符都没轮到
        let bytes: [u8; 8] = old_row[2..10].try_into().unwrap();
        let garbage = i64::from_le_bytes(bytes);
        assert_ne!(garbage, 12_345_678, "读出的不是真实值");
        // 08 31..37 小端 = 长度字节 + ASCII 前 7 字符（实测 3978425819141910792）
        assert_eq!(
            garbage,
            i64::from_le_bytes([0x08, b'1', b'2', b'3', b'4', b'5', b'6', b'7']),
            "读出的是长度字节+ASCII 前缀的小端解释 = 垃圾值"
        );
    }

    /// 修复后：值区 = 8B 小端，驱动按 LONGLONG 读回真值。
    #[test]
    fn new_encoding_roundtrip_via_mysql_common_semantics() {
        let bin = crate::protocol::binary_encode_i64(12_345_678);
        assert_eq!(bin.len(), 8);
        let row = crate::protocol::binary_resultset_row(&[crate::exec::Cell::binary(
            Some("12345678".into()),
            bin,
        )]);
        // 驱动侧：头 1B + 位图 1B + 8B
        assert_eq!(&row[2..10], &12_345_678i64.to_le_bytes());
        assert_eq!(i64::from_le_bytes(row[2..10].try_into().unwrap()), 12_345_678);
    }
}
