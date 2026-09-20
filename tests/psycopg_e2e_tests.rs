#![cfg(feature = "pg-wire")]
//! 官方驱动（psycopg3）真实客户端 E2E（plan41 §11.2 差距 4 / #22）
//!
//! pgwire_smoke / pgwire_dml_tests / pgwire_matrix_tests 全部是**裸协议手写
//! 帧**——验证了 wire 编解码，但没验证**真实驱动栈**（psycopg 的连接握手/
//! 参数化/prepared/错误处理/类型解码语义）。本测试用 **psycopg3（Python
//! 官方驱动）**经标准 libpq 线协议连真实 pgwire server。
//!
//! 面划分（v1 pgwire 是明示只读协议面，见 handlers.rs classify_read_only）：
//! - **写入旁路**：DDL/DML 不走 pgwire（v1 拒绝 0A000），由 Rust 侧测试
//!   直接经 DSQP 写入（与 SQLancer 战役同口径）。
//! - **pgwire 面**：psycopg 连接/认证/SELECT 回读/参数化/prepared/错误恢复
//!   （psycopg prepare=True 走 Parse/Bind/Execute 扩展协议）。
//!
//! 覆盖（驱动会实际踩的路径）：
//! 1. 连接 + cleartext 认证
//! 2. SELECT 回读 + 类型往返（int/float/text/bool/null）
//! 3. 参数化 SELECT（%s → extended 协议）
//! 4. prepared statement 复用（PREPARE/EXECUTE）
//! 5. 错误恢复（坏 SQL 后连接存活——Sync 重置管道，不重连）
//! 6. 聚合与过滤（驱动解码 int64 聚合结果）
//!
//! 运行：cargo test --test psycopg_e2e_tests --features pg-wire -- --test-threads=1
//! 依赖：本机 python + psycopg[binary]（pip install，实测 3.3.5）

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;

const API_KEY: &str = "psycopg-e2e-key";
const TABLE: &str = "_psycopg_e2e";

/// 起 pgwire server（随机端口）+ 写入种子数据（DSQP 旁路），返回地址。
fn start_server_with_seed() -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());
    if std::env::var("PKS_PSY_NOSEED").is_ok() {
        // 对照模式：不起种子（隔离 schema/数据面变量）
        let db2 = db.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("server rt");
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                ADDR_SLOT.lock().replace(addr.to_string());
                let cfg = PgWireConfig { api_key: Some(Arc::from(API_KEY)), ..Default::default() };
                let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
                serve_listener(db2, cfg, listener).await.ok();
            });
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while ADDR_SLOT.lock().is_none() {
            assert!(std::time::Instant::now() < deadline, "server 5s 未就绪");
            std::thread::sleep(Duration::from_millis(50));
        }
        return ADDR_SLOT.lock().clone().unwrap();
    }

    // 种子数据：DSQP 直写（pgwire v1 只读面）
    let rt = tokio::runtime::Runtime::new().expect("seed rt");
    rt.block_on(async {
        db.create_table(EntityDef {
            table_name: TABLE.into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    nullable: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "score".into(),
                    field_type: FieldType::F64,
                    nullable: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "active".into(),
                    field_type: FieldType::Bool,
                    nullable: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create");

        if std::env::var("PKS_PSY_NOINSERT").is_ok() {
            return;
        }
        scope_principal(Some(Principal::super_admin("psycopg-e2e")), async {
            use serde_json::json;
            for (id, name, score, active) in [
                (1i64, Some("alpha"), Some(1.5f64), Some(true)),
                (2, Some("beta"), Some(2.75), Some(false)),
                (3, None, None, None),
                (4, Some("delta"), Some(-0.125), Some(true)),
            ] {
                let mut data_map = serde_json::json!({ "id": id });
                if let Some(n) = name { data_map["name"] = serde_json::json!(n); }
                if let Some(s) = score { data_map["score"] = serde_json::json!(s); }
                if let Some(a) = active { data_map["active"] = serde_json::json!(a); }
                let req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: TABLE.into(),
                    data: data_map,
                    ..Default::default()
                };
                db.execute(&req).expect("seed insert");
            }
        })
        .await;
    });

    // pgwire server：独立线程 runtime（与 GrpcTransport 同款隔离模式）
    let db_for_server = db.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("server rt");
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            ADDR_SLOT.lock().replace(addr.to_string());
            let cfg = PgWireConfig {
                api_key: Some(Arc::from(API_KEY)),
                ..Default::default()
            };
            let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
            serve_listener(db_for_server, cfg, listener).await.ok();
        });
    });
    // 等 server 就绪（ADDR_SLOT 被填充）
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if ADDR_SLOT.lock().is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pgwire server 5s 未就绪"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    ADDR_SLOT.lock().clone().unwrap()
}

static ADDR_SLOT: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

/// 跑 psycopg3 脚本片段，断言成功退出；返回 stdout 供对账。
fn run_psycopg_script(addr: &str, script: &str) -> String {
    let port: &str = addr.rsplit(':').next().unwrap();
    let full_script = format!(
        r#"
import sys
import psycopg
PORT = "{port}"
API_KEY = "{api_key}"
conn = psycopg.connect(
    "host=127.0.0.1 port=" + PORT + " dbname=pks user=pks password=" + API_KEY,
    connect_timeout=5,
)
conn.autocommit = True
{body}
print("SCRIPT_OK")
conn.close()
"#,
        port = port,
        api_key = API_KEY,
        body = script,
    );
    let out = Command::new("python")
        .args(["-u", "-c", &full_script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("python spawn");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        eprintln!("[psycopg-fail] --- stdout ---\n{stdout}\n--- stderr ---\n{stderr}");
        panic!("psycopg 脚本失败（详情见 eprintln）");
    }
    assert!(stdout.contains("SCRIPT_OK"), "脚本未跑完: {stdout}");
    stdout
}

#[test]
fn psycopg_full_driver_e2e() {
    let addr = start_server_with_seed();

    // ── 面 1+2：连接 + 认证 + SELECT 回读 + 类型往返（int/float/text/bool/null）──
    let out = run_psycopg_script(
        &addr,
        r#"
cur = conn.cursor()
cur.execute("SELECT id, name, score, active FROM _psycopg_e2e ORDER BY id")
rows = cur.fetchall()
assert len(rows) == 4, f"期望4行得到 {len(rows)}: {rows}"
assert rows[0] == (1, "alpha", 1.5, True), f"row0 异常: {rows[0]}"
assert rows[1] == (2, "beta", 2.75, False), f"row1 异常: {rows[1]}"
assert rows[2][0] == 3, f"row2 id 异常: {rows[2]}"
assert rows[3] == (4, "delta", -0.125, True), f"row3 负浮点异常: {rows[3]}"
print("ROWS_OK", rows)
"#,
    );
    assert!(out.contains("ROWS_OK"));

    // ── 面 3：参数化 SELECT（%s → extended 协议 Parse/Bind/Execute）──
    let out = run_psycopg_script(
        &addr,
        r#"
cur = conn.cursor()
cur.execute("SELECT name, score FROM _psycopg_e2e WHERE id = %s", (1,))
row = cur.fetchone()
assert row == ("alpha", 1.5), f"参数化读回异常: {row}"
cur.execute("SELECT count(*) FROM _psycopg_e2e WHERE active = %s", (True,))
n = cur.fetchone()[0]
assert n == 2, f"bool 参数化 count 异常: {n}"
print("PARAM_OK")
"#,
    );
    assert!(out.contains("PARAM_OK"));

    // ── 面 4：prepared statement（prepare=True → 驱动 PREPARE/EXECUTE 复用）──
    let out = run_psycopg_script(
        &addr,
        r#"
cur = conn.cursor()
cur.execute("SELECT name, score FROM _psycopg_e2e WHERE id = %s", (1,), prepare=True)
row = cur.fetchone()
assert row == ("alpha", 1.5), f"prepared 读回异常: {row}"
# 同语句再执行（驱动应复用 prepared statement）
cur.execute("SELECT name, score FROM _psycopg_e2e WHERE id = %s", (4,), prepare=True)
row2 = cur.fetchone()
assert row2 == ("delta", -0.125), f"prepared 复用异常: {row2}"
print("PREPARED_OK")
"#,
    );
    assert!(out.contains("PREPARED_OK"));

    // ── 面 5：错误恢复（坏 SQL 后连接存活——Sync 重置管道，不重连）──
    let out = run_psycopg_script(
        &addr,
        r#"
cur = conn.cursor()
try:
    cur.execute("SELECT * FROM _nonexistent_table_xyz")
    raise AssertionError("坏 SQL 应抛错")
except psycopg.Error as e:
    print("EXPECTED_ERROR", type(e).__name__)
# 错误后连接必须存活（Sync 重置），直接下一条好 SQL 验证
cur.execute("SELECT count(*) FROM _psycopg_e2e")
n = cur.fetchone()[0]
assert n == 4, f"错误恢复后回读 {n} 行"
print("RECOVERY_OK")
"#,
    );
    assert!(out.contains("RECOVERY_OK"));

    // ── 面 6：聚合 + 过滤 + ORDER BY（驱动解码聚合 int64/浮点和多行流）──
    let out = run_psycopg_script(
        &addr,
        r#"
cur = conn.cursor()
cur.execute("SELECT count(*), sum(score), avg(score) FROM _psycopg_e2e WHERE id <= 2")
row = cur.fetchone()
assert row[0] == 2, f"count 异常: {row}"
assert abs(row[1] - 4.25) < 1e-9, f"sum 异常: {row}"
assert abs(row[2] - 2.125) < 1e-9, f"avg 异常: {row}"
print("AGG_OK")
"#,
    );
    assert!(out.contains("AGG_OK"));
}
