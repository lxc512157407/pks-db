#![cfg(feature = "pg-wire")]
//! Go（lib/pq）官方生态驱动 E2E 驱动测试（plan41 §11.2 差距 4 / #22 第三台阶）
//!
//! psycopg3（Python）+ pgjdbc（Java）之后的第三生态：Go 的 lib/pq
//! （database/sql 标准接口，pgx 之外的默认选择）。server 骨架与
//! psycopg/jdbc 版同构；go run 经宿主 Go 工具链（C:\Go，环境门控缺失 skip）。
//!
//! 面覆盖（三生态同构五面）：连接认证/类型往返（sql.Null* 三件套）/
//! 参数化（$1 占位符）/错误恢复（database/sql 池存活）/聚合解码。
//!
//! 运行：cargo test --test go_e2e_tests --features pg-wire -- --test-threads=1
//! 依赖：宿主 Go（C:\Go\bin\go.exe 或 PATH）；驱动源码随仓库 vendor
//! （tests/drivers/go/vendor，389KB——离线 CI 无需网络）。

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

const API_KEY: &str = "go-e2e-key";
const TABLE: &str = "_go_e2e";
const GO_DIR: &str = "tests/drivers/go";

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

        scope_principal(Some(Principal::super_admin("go-e2e")), async {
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

/// 宿主 go run（vendor 模式离线）。返回 None = Go 工具链不可用 → skip。
fn run_go_e2e(port: &str) -> Option<String> {
    let go = if std::path::Path::new("C:/Go/bin/go.exe").exists() {
        "C:/Go/bin/go.exe".to_string()
    } else {
        // PATH 里找
        let found = Command::new("where").arg("go").output().ok()?.status.success().then(|| "go".to_string())?;
        found
    };
    let work = format!("{}/{}", env!("CARGO_MANIFEST_DIR"), GO_DIR);
    let r = Command::new(&go)
        .args(["run", "."])
        .arg(port)
        .arg(API_KEY)
        .current_dir(&work)
        .env("GOFLAGS", "-mod=vendor")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("go spawn");
    let stdout = String::from_utf8_lossy(&r.stdout).to_string();
    let stderr = String::from_utf8_lossy(&r.stderr).to_string();
    Some(format!("{stdout}\n--- stderr ---\n{stderr}"))
}

#[test]
fn go_libpq_e2e() {
    let addr = start_server_with_seed();
    let port: String = addr.rsplit(':').next().unwrap().to_string();

    let out = match run_go_e2e(&port) {
        None => {
            eprintln!("SKIP: 宿主 Go 工具链不可用（装 C:\\Go 或入 PATH）");
            return;
        }
        Some(o) => o,
    };
    println!("[go-out]\n{out}");
    for marker in ["CONN_OK", "ROWS_OK", "PARAM_OK", "RECOVERY_OK", "AGG_OK", "ALL_OK"] {
        assert!(out.contains(marker), "Go 面 {marker} 未通过：\n{out}");
    }
}
