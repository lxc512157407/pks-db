#![cfg(feature = "pg-wire")]
//! JDBC（pgjdbc 42.7.4）官方驱动 E2E 驱动测试（plan41 §11.2 差距 4 / #22 第二台阶）
//!
//! psycopg3（Python 官方）已覆盖；本文件补 Java 生态官方驱动 pgjdbc——
//! Hibernate/JPA 底层全走它。服务器复用 psycopg_e2e_tests 同款骨架：
//! 内存库 + DSQP 种子 + 随机端口 pgwire server；java 进程跑
//! tests/drivers/jdbc/PksJdbcE2E.java（WSL javac 编译 + 运行）。
//!
//! 面覆盖（与 psycopg 版同构，pgjdbc 特有差异已注明）：
//! 1. 连接 + cleartext 认证（DriverManager）
//! 2. 类型往返（int/float/text/bool/null + wasNull）
//! 3. 参数化 SELECT（PreparedStatement setLong → Bind）
//! 4. 错误恢复（坏 SQL SQLException 后同连接存活）
//! 5. 聚合 + 过滤（count/sum/avg 的 JDBC 解码）
//!
//! 运行：cargo test --test jdbc_e2e_tests --features pg-wire -- --test-threads=1
//! 依赖：WSL Ubuntu-22.04 的 javac/java（JDK17，SQLancer 战役已备）；
//!       jar 已随仓库 tests/drivers/jdbc/lib/pgjdbc-42.7.4.jar（1.0MB）。
//! 若无 WSL JDK 则 skip（不 FAIL——环境门控）。

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

const API_KEY: &str = "jdbc-e2e-key";
const TABLE: &str = "_jdbc_e2e";
const JAVA_DIR: &str = "tests/drivers/jdbc";

static ADDR_SLOT: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

fn start_server_with_seed() -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let rt = tokio::runtime::Runtime::new().expect("seed rt");
    rt.block_on(async {
        db.create_table(EntityDef {
            table_name: TABLE.into(),
        cluster_by: None,
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
                FieldDef { name: "score".into(), field_type: FieldType::F64, nullable: true, ..Default::default() },
                FieldDef { name: "active".into(), field_type: FieldType::Bool, nullable: true, ..Default::default() },
            ],
            ..Default::default()
        })
        .expect("create");

        scope_principal(Some(Principal::super_admin("jdbc-e2e")), async {
            for (id, name, score, active) in [
                (1i64, Some("alpha"), Some(1.5f64), Some(true)),
                (2, Some("beta"), Some(2.75), Some(false)),
                (3, None, None, None),
                (4, Some("delta"), Some(-0.125), Some(true)),
            ] {
                let mut data = json!({ "id": id });
                if let Some(n) = name { data["name"] = json!(n); }
                if let Some(s) = score { data["score"] = json!(s); }
                if let Some(a) = active { data["active"] = json!(a); }
                db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: TABLE.into(),
                    data,
                    ..Default::default()
                })
                .expect("seed insert");
            }
        })
        .await;
    });

    let db_for_server = db.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("server rt");
        rt.block_on(async move {
            // bind 127.0.0.1：客户端是宿主本机 java（JDK 便携版）——不需要
            // 0.0.0.0（WSL→宿主被防火墙拦，宿主 java 无此问题）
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
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while ADDR_SLOT.lock().is_none() {
        assert!(std::time::Instant::now() < deadline, "pgwire server 5s 未就绪");
        std::thread::sleep(Duration::from_millis(50));
    }
    ADDR_SLOT.lock().clone().unwrap()
}

/// 宿主机编译+运行 Java。便携 JDK17 路径经 `PKS_JDK17` 环境变量注入
/// （缺省 D:/PKS-CA~1/temp/jdk-17.0.20.1+1，不入库——测试运行时检测，
/// 缺失则 skip）。不走 WSL：WSL→宿主被 Windows 防火墙拦（阻止规则，
/// 不动系统级防火墙）；宿主 java 直连 127.0.0.1 pgwire server。
fn run_jdbc_host(port: &str) -> Option<String> {
    let jdk = std::env::var("PKS_JDK17")
        .unwrap_or_else(|_| "D:/PKS-CA~1/temp/jdk-17.0.20.1+1".to_string());
    let javac = format!("{jdk}/bin/javac.exe");
    let java = format!("{jdk}/bin/java.exe");
    if !std::path::Path::new(&javac).exists() {
        return None; // 便携 JDK 不在（环境门）
    }
    let work = format!("{}/{}", env!("CARGO_MANIFEST_DIR"), JAVA_DIR);
    let jar = format!("{work}/lib/pgjdbc-42.7.4.jar");
    let classes = format!("{work}/classes");

    // 编译（-encoding UTF-8：Windows javac 默认 GBK，中文注释会挂）
    let c = Command::new(&javac)
        .args([
            "-encoding",
            "UTF-8",
            "-cp",
            &jar,
            "-d",
            &classes,
            &format!("{work}/PksJdbcE2E.java"),
        ])
        .output()
        .expect("javac spawn");
    if !c.status.success() {
        panic!("javac 失败\n{}", String::from_utf8_lossy(&c.stderr));
    }

    // 运行（同宿主 loopback）
    let r = Command::new(&java)
        .args([
            "-cp",
            &format!("{classes};{jar}"),
            "PksJdbcE2E",
            &format!("jdbc:postgresql://127.0.0.1:{port}/pks"),
            "pks",
            API_KEY,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("java spawn");
    let stdout = String::from_utf8_lossy(&r.stdout).to_string();
    let stderr = String::from_utf8_lossy(&r.stderr).to_string();
    Some(format!("{stdout}\n--- stderr ---\n{stderr}"))
}

#[test]
fn jdbc_pgjdbc_e2e() {
    let addr = start_server_with_seed();
    let port: String = addr.rsplit(':').next().unwrap().to_string();

    let out = match run_jdbc_host(&port) {
        None => {
            eprintln!("SKIP: 宿主便携 JDK17 不可用（设 PKS_JDK17 或装 D:/PKS-CA~1/temp/jdk-17.0.20.1+1）");
            return;
        }
        Some(o) => o,
    };
    println!("[jdbc-out]\n{out}");
    for marker in ["CONN_OK", "ROWS_OK", "PARAM_OK", "RECOVERY_OK", "AGG_OK", "ALL_OK"] {
        assert!(out.contains(marker), "JDBC 面 {marker} 未通过：\n{out}");
    }
}
