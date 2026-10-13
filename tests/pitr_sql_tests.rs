//! PITR SQL 集成测试（Phase 3-A+: `SELECT ... FOR SYSTEM_TIME AS OF <lsn>`）
//!
//! 验证 WAL 回放 → 历史快照重建 → DSQP/SQL 查询的完整链路。
//! 覆盖：
//! 1. pitr_scan_as_of 存储层方法（PaxBackend + WAL）
//! 2. DataFusion 原生解析：PksDialect 把 `FOR SYSTEM_TIME AS OF <lsn>` 解析进
//!    `TableFactor::Table.version`，无需文本预处理
//! 3. extract_pitr_version 从 AST 提取 (table, lsn)
//! 4. AS OF LSN 语义：返回指定 LSN 时刻的状态（不含后续变更）
//! 5. plan64 双轴：`TIMESTAMP AS OF <n>` = commit_ts 轴（文件快照代际），
//!    裸数字 FOR SYSTEM_TIME AS OF 保持 LSN 轴零变更

use std::collections::HashMap;

use pks_db::entity::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;

/// 辅助：构造测试用 PaxBackend（带 WAL）+ 建表
fn make_pax_with_table(dir: &std::path::Path, table: &str) -> PaxBackend {
    let pax = PaxBackend::new_with_wal(dir).expect("new_with_wal failed");
    let entity = EntityDef {
        table_name: table.into(),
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
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    pax.create_table(&entity).expect("create_table");
    pax
}

fn json_fields(pairs: &[(&str, serde_json::Value)]) -> HashMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ─── 存储层测试：pitr_scan_as_of ────────────────────────────────────────────

#[test]
fn test_pitr_scan_as_of_returns_old_state() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pax = make_pax_with_table(tmp.path(), "users");

    // 插入前记录 LSN 计数器值（insert 的 WAL 条目将分到此 LSN）
    let lsn_insert = pax.wal_current_lsn();

    // 插入 age=30（此 insert 的 WAL entry.lsn = lsn_insert）
    pax.insert(
        "users",
        1,
        json_fields(&[("name", json!("Alice")), ("age", json!(30))]),
    )
    .expect("insert");

    // 更新 age → 31（update 的 WAL entry.lsn = lsn_insert + 1）
    pax.update(
        "users",
        1,
        json_fields(&[("name", json!("Alice")), ("age", json!(31))]),
    )
    .expect("update");

    // PITR 回放到 insert 的 LSN：只含 insert，不含 update → age=30
    let rows = pax.pitr_scan_as_of("users", lsn_insert).expect("pitr");
    assert_eq!(rows.len(), 1, "应返回 1 行");
    let row = &rows[0];
    let age = row.get("age").expect("age 字段存在");
    assert_eq!(
        age.to_json_value(),
        json!(30),
        "AS OF insert LSN 应看到旧值 age=30（不含 update）"
    );

    // 当前态应看到 age=31
    let current = pax.scan("users").expect("scan");
    assert_eq!(current.len(), 1);
    let cur_age = current[0].get("age").expect("age");
    assert_eq!(cur_age.to_json_value(), json!(31), "当前态应为 age=31");
}

#[test]
fn test_pitr_scan_as_of_excludes_future_deletes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pax = make_pax_with_table(tmp.path(), "products");

    // 插入 3 条
    for i in 1..=3 {
        pax.insert(
            "products",
            i,
            json_fields(&[("name", json!(format!("item{i}")))]),
        )
        .expect("insert");
    }
    // wal_current_lsn 返回下一个待分配的 LSN，最后一条 insert 的 LSN = 当前值 - 1
    let lsn_last_insert = pax.wal_current_lsn() - 1;

    // 删除 key=2
    pax.delete("products", 2).expect("delete");

    // PITR 回放到最后一条 insert（含），不含 delete：应看到 3 行
    let rows = pax
        .pitr_scan_as_of("products", lsn_last_insert)
        .expect("pitr");
    assert_eq!(rows.len(), 3, "AS OF 删除前应看到 3 行（key=2 尚未删除）");

    // 当前态应只有 2 行
    let current = pax.scan("products").expect("scan");
    assert_eq!(current.len(), 2, "当前态应只有 2 行");
}

#[test]
fn test_pitr_scan_as_of_empty_wal_returns_empty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pax = make_pax_with_table(tmp.path(), "empty");

    // WAL 启用但无数据文件 → 应返回空 Vec（不报错）
    let rows = pax.pitr_scan_as_of("nonexistent", 999).expect("pitr");
    assert!(rows.is_empty(), "空 WAL 应返回空");
}

#[test]
fn test_pitr_scan_as_of_memory_backend_errors() {
    // 内存模式（无 WAL）应返回 Err
    let pax = PaxBackend::new();
    let result = pax.pitr_scan_as_of("any", 1);
    assert!(result.is_err(), "内存模式（无 WAL）应返回 Err");
}

// ─── DataFusion 原生解析测试：PksDialect + extract_pitr_version ─────────────
//
// PksDialect override supports_table_versioning → sqlparser 把
// `FOR SYSTEM_TIME AS OF <n>` / `VERSION AS OF <n>` 原生解析进
// TableFactor::Table.version；extract_pitr_version 提取 (table, lsn)。
// 不做任何文本预处理——这是用户明确要求用 DataFusion/sqlparser 原生机制而非造轮子。
//
// 门控说明：parse_sql/PksDialect 在 sql-compat，extract_pitr_version 在
// datafusion::router_utils（门控 datafusion-integration）。datafusion-integration
// 传递依赖 sql-compat，故本模块门控 datafusion-integration 即两者皆可用。

#[cfg(feature = "datafusion-integration")]
mod sql_tests {
    use pks_db::datafusion::router_utils::extract_pitr_version;
    use pks_db::sql_compat::parser::parse_sql;

    /// 取首个 Statement（断言是单条且解析成功）。
    fn first_stmt(sql: &str) -> sqlparser::ast::Statement {
        let stmts = parse_sql(sql).expect("parse_sql 应成功");
        assert_eq!(stmts.len(), 1, "期望单条语句: {sql}");
        stmts.into_iter().next().unwrap()
    }

    #[test]
    fn pks_dialect_parses_for_system_time_without_error() {
        // PksDialect 必须把 FOR SYSTEM_TIME AS OF 解析成功（PG 方言默认
        // supports_table_versioning=false 会报语法错误）。这是 DataFusion
        // 原生路径的前提：sqlparser 能吃下这个子句。
        let stmts = parse_sql("SELECT * FROM users FOR SYSTEM_TIME AS OF 1234");
        assert!(stmts.is_ok(), "PksDialect 应解析 FOR SYSTEM_TIME AS OF");
        assert_eq!(stmts.unwrap().len(), 1);
    }

    #[test]
    fn extract_pitr_version_basic() {
        let stmt = first_stmt("SELECT * FROM users FOR SYSTEM_TIME AS OF 1234");
        let (table, lsn, commit_ts) = extract_pitr_version(&stmt).expect("应提取出 (table, lsn, axis)");
        assert_eq!(table, "users");
        assert_eq!(lsn, 1234);
        assert!(!commit_ts, "裸数字 = LSN 轴");
    }

    #[test]
    fn extract_pitr_version_preserves_where() {
        // WHERE 子句由 translator 处理，extract_pitr_version 只关心 version
        let stmt = first_stmt("SELECT * FROM users FOR SYSTEM_TIME AS OF 500 WHERE age > 20");
        let (table, lsn, _) = extract_pitr_version(&stmt).expect("应提取出 (table, lsn, axis)");
        assert_eq!(table, "users");
        assert_eq!(lsn, 500);
    }

    #[test]
    fn extract_pitr_version_version_as_of_databricks() {
        // Databricks 语法 VERSION AS OF <n> 也应被识别（LSN 轴）
        let stmt = first_stmt("SELECT * FROM t VERSION AS OF 99");
        let (table, lsn, commit_ts) = extract_pitr_version(&stmt).expect("VERSION AS OF 也应被提取");
        assert_eq!(table, "t");
        assert_eq!(lsn, 99);
        assert!(!commit_ts);
    }

    #[test]
    fn extract_pitr_version_timestamp_as_of_is_commit_ts_axis() {
        // plan64：Databricks 语法 TIMESTAMP AS OF <n> = commit_ts 轴
        // （文件快照代际水位）
        let stmt = first_stmt("SELECT * FROM t TIMESTAMP AS OF 77");
        let (table, v, commit_ts) =
            extract_pitr_version(&stmt).expect("TIMESTAMP AS OF 应被提取为 commit_ts 轴");
        assert_eq!(table, "t");
        assert_eq!(v, 77);
        assert!(commit_ts, "TIMESTAMP AS OF = commit_ts 轴（plan64）");
    }

    #[test]
    fn extract_pitr_version_no_clause_returns_none() {
        // 无 FOR SYSTEM_TIME 子句 → None
        let stmt = first_stmt("SELECT * FROM users WHERE age > 20");
        assert!(extract_pitr_version(&stmt).is_none());
    }

    #[test]
    fn extract_pitr_version_non_select_returns_none() {
        // 非 SELECT 语句 → None
        let stmt = first_stmt("INSERT INTO users VALUES (1)");
        assert!(extract_pitr_version(&stmt).is_none());
    }

    // ── plan64 路由级 e2e：SQL → route_pitr → executor 双轴分支 ────────────
    // （落本文件不落 datafusion_integration_tests：彼处同事 WIP 编译红，
    //  实证 = stash 裸树 4×E0004 依旧；此处门控独立可跑。）

    use pks_db::PksDb;
    use pks_db::auth::Principal;
    use pks_db::auth::principal_context::scope_with_auth_sync;
    use pks_db::datafusion::{PksSqlRouter, RouteResult};
    use pks_db::entity::EntityDef;
    use pks_db::entity::field::{FieldDef, FieldType};
    use pks_db::engine::PksDbBuilder;
    use pks_db::protocol::{DsqpOperation, DsqpRequest};

    /// 建 PksDb 持久化实例（pax 引擎 + users 表）——快照采集需要 data_dir。
    async fn persisted_users_db(tag: &str) -> (tempfile::TempDir, PksDb, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = PksDbBuilder::persistent(dir.path().join(tag))
            .build()
            .expect("build pax db failed");
        let entity = EntityDef {
            table_name: "users".into(),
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
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        db.create_table(entity).expect("create_table");
        (dir, db, "users".to_string())
    }

    /// super_admin 身份下 DSQP Insert（S23.0 fail-closed：anonymous DML 被拒）
    fn insert_user(db: &PksDb, table: &str, id: i64, name: &str) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.to_string(),
            data: serde_json::json!({"id": id, "name": name}),
            ..Default::default()
        };
        let resp = scope_with_auth_sync(Some(Principal::super_admin("pitr-test")), None, || {
            db.execute(&req)
        })
        .expect("insert");
        assert_eq!(resp.status, "success", "insert error: {:?}", resp.error);
    }


    #[tokio::test]
    async fn router_timestamp_as_of_reads_snapshot_generation() {
        let (_dir, db, table) = persisted_users_db("ts_asof").await;
        insert_user(&db, &table, 1, "Alice");
        insert_user(&db, &table, 2, "Bob");

        // 采集快照代（水位 = SNAPSHOT TABLE 返回值）
        let wm = db.snapshot_table(&table, None).await.expect("snapshot_table");

        // 快照后写入（commit_ts > 水位）——TIMESTAMP AS OF 视图不可见
        insert_user(&db, &table, 3, "Carol");

        let router = PksSqlRouter::new(std::sync::Arc::new(db));
        // TIMESTAMP AS OF <水位>：文件快照代际轴 → 快照时点 2 行
        let res = router
            .execute(&format!("SELECT * FROM {table} TIMESTAMP AS OF {wm}"))
            .await
            .expect("TIMESTAMP AS OF select failed");
        match res {
            RouteResult::Dsqp(resp) => {
                assert_eq!(resp.data.len(), 2, "AS OF 快照水位应见 2 行（Carol 不可见）");
            }
            RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) | RouteResult::Multi(_) => {
                panic!("TIMESTAMP AS OF 应被 route_pitr 拦截走 DSQP 快照轴")
            }
        }

        // 早于首代：显式拒绝（不静默降级为当前态全表）
        let err = router
            .execute(&format!("SELECT * FROM {table} TIMESTAMP AS OF {}", wm.saturating_sub(1)))
            .await;
        assert!(err.is_err(), "早于首代必须显式报错");
    }

    /// 裸数字 FOR SYSTEM_TIME AS OF <n> 保持 LSN 轴（WAL 回放）——零行为变更回归。
    #[tokio::test]
    async fn router_bare_number_system_time_stays_lsn_axis() {
        let (_dir, db, table) = persisted_users_db("lsn_axis").await;
        insert_user(&db, &table, 1, "Alice");

        // 新库 WAL LSN 从小值起步；大上界 = 全量回放可见
        let router = PksSqlRouter::new(std::sync::Arc::new(db));
        let res = router
            .execute(&format!("SELECT * FROM {table} FOR SYSTEM_TIME AS OF {}", u64::MAX / 4))
            .await
            .expect("FOR SYSTEM_TIME AS OF select failed");
        match res {
            RouteResult::Dsqp(resp) => {
                assert_eq!(resp.data.len(), 1, "LSN 轴大上界回放应见 1 行");
            }
            RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) | RouteResult::Multi(_) => {
                panic!("FOR SYSTEM_TIME AS OF 应走 DSQP（LSN 轴，原语义）")
            }
        }
    }

    // ── plan64：SNAPSHOT TABLE 语句面（sql-compat raw-SQL 拦截分支）────────
    // 语句实现是 ddl.rs 的前缀拦截（sqlparser 无原生 Statement），解析
    // （表名/AS 名/大小写/无表名拒绝）必须锁测试——raw 解析最怕静默坏。

    use pks_db::mcp::sql_http_handler::handle_sql_post;
    use pks_db::sql_compat::SqlRequest;

    async fn exec_sql(db: &std::sync::Arc<PksDb>, sql: &str) -> pks_db::sql_compat::SqlResponse {
        handle_sql_post(
            SqlRequest {
                sql: sql.to_string(),
                transaction_id: None,
            },
            db,
        )
        .await
    }

    /// 从 SNAPSHOT TABLE 响应 message 提取水位（"...commit watermark = <n> ..."）。
    fn watermark_of(resp: &pks_db::sql_compat::SqlResponse) -> u64 {
        let msg = resp.message.as_deref().unwrap_or_default();
        let marker = "commit watermark = ";
        let start = msg.find(marker).expect("message 含水位") + marker.len();
        let digits: String = msg[start..].chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().expect("水位是数字")
    }

    #[tokio::test]
    async fn snapshot_table_statement_e2e() {
        let (_dir, db, table) = persisted_users_db("snap_stmt").await;
        insert_user(&db, &table, 1, "Alice");
        insert_user(&db, &table, 2, "Bob");

        // 基本形态：水位可从响应提取，随后 TIMESTAMP AS OF 读到该时点
        let adb = std::sync::Arc::new(db);
        let resp = exec_sql(&adb, &format!("SNAPSHOT TABLE {table}")).await;
        assert!(resp.success, "SNAPSHOT TABLE 失败: {:?}", resp.message);
        let wm = watermark_of(&resp);

        insert_user(&adb, &table, 3, "Carol");

        let router = PksSqlRouter::new(std::sync::Arc::clone(&adb));
        let res = router
            .execute(&format!("SELECT * FROM {table} TIMESTAMP AS OF {wm}"))
            .await
            .expect("as of failed");
        match res {
            RouteResult::Dsqp(r) => assert_eq!(r.data.len(), 2, "语句水位 = 快照轴水位"),
            _ => panic!("应走 DSQP"),
        }
    }

    #[tokio::test]
    async fn snapshot_table_as_name_registers_named_generation() {
        let (_dir, db, table) = persisted_users_db("snap_named").await;
        insert_user(&db, &table, 1, "Alice");
        let adb = std::sync::Arc::new(db);

        // AS 名形态（小写 as 也应命中）
        let resp = exec_sql(&adb, &format!("SNAPSHOT TABLE {table} as daily")).await;
        assert!(resp.success, "AS 名形态失败: {:?}", resp.message);

        let gens = adb.snapshot_generations(&table).await.expect("generations");
        assert_eq!(gens.len(), 1, "一条显名代");
        assert_eq!(gens[0].name.as_deref(), Some("daily"));

        // 同名重登幂等（覆盖不追加）
        insert_user(&adb, &table, 2, "Bob");
        let resp = exec_sql(&adb, &format!("SNAPSHOT TABLE {table} AS daily")).await;
        assert!(resp.success);
        let gens = adb.snapshot_generations(&table).await.expect("generations");
        assert_eq!(
            gens.iter().filter(|g| g.name.as_deref() == Some("daily")).count(),
            1,
            "daily 只有一条（幂等取新）"
        );
    }

    #[tokio::test]
    async fn snapshot_table_without_name_rejected() {
        let (_dir, db, _table) = persisted_users_db("snap_reject").await;
        let resp = exec_sql(&std::sync::Arc::new(db), "SNAPSHOT TABLE").await;
        assert!(!resp.success, "无表名必须拒绝");
        assert!(
            resp.message.as_deref().unwrap_or_default().contains("table name"),
            "拒绝消息指向表名缺失: {:?}",
            resp.message
        );
    }
}
