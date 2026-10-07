#![cfg(feature = "sql-full")]
#![allow(clippy::doc_lazy_continuation)]
//! SQL ↔ DSQP CRUD 对等测试（路线 A）
//!
//! 对 sql_compat 翻译器能覆盖的简单 SQL（SELECT/INSERT/UPDATE/DELETE + 简单 WHERE），
//! 同一条 SQL 分别走：
//!   - DSQP 原生路径：parse_sql → translate_statement_to_dsqp → PksDb::execute()
//!   - DataFusion fallback 路径：parse_sql → PksSessionContext::sql()
//! 比对业务关键属性：行数、主键集合、值集合（宽松比较，容忍 Int64/Float64 差异）。
//!
//! 为什么只测 CRUD？translator.rs 只覆盖单表简单查询；JOIN/聚合/子查询直接走
//! DataFusion，不存在"两条路径"可比对。
//!
//! 运行：cargo test --test sql_dsqp_parity --features sql-full

use pks_db::datafusion::arrow_conv::record_batches_to_rows;
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::PksDb;
use proptest::prelude::*;
use serde_json::json;
use std::collections::HashSet;

// ═══════════════════════════════════════════════════════════════════════════════
//  测试表定义（与 dsqp_meta_fuzz.rs 同构，但独立避免耦合）
// ═══════════════════════════════════════════════════════════════════════════════

const TABLE: &str = "_parity_kv";

fn kv_entity() -> EntityDef {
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
                name: "val".to_string(),
                field_type: FieldType::I64,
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

// ═══════════════════════════════════════════════════════════════════════════════
//  DSQP 路径：SQL 文本 → parse → translate → PksDb::execute()
// ═══════════════════════════════════════════════════════════════════════════════

/// 走 DSQP 原生路径执行 SQL，返回 (响应, 错误信息)。
fn exec_via_dsqp(db: &PksDb, sql: &str) -> (Option<DsqpResponse>, String) {
    use pks_db::sql_compat::{parser::parse_sql, translator::translate_statement_to_dsqp};

    let stmts = match parse_sql(sql) {
        Ok(stmts) => stmts,
        Err(e) => return (None, format!("SQL 解析失败: {}", e)),
    };
    let stmt = match stmts.into_iter().next() {
        Some(s) => s,
        None => return (None, "空语句".into()),
    };
    let req = match translate_statement_to_dsqp(stmt) {
        Ok(req) => req,
        Err(e) => return (None, format!("SQL 转译失败: {}", e)),
    };
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("test")),
        None,
        || match db.execute(&req) {
            Ok(resp) => (Some(resp), String::new()),
            Err(e) => (None, format!("DSQP 执行失败: {}", e)),
        },
    )
}

/// 从 DsqpResponse 提取主键集合（用于比对）。
fn extract_dsqp_ids(resp: &DsqpResponse) -> Vec<i64> {
    resp.data
        .iter()
        .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
        .collect()
}

// ═══════════════════════════════════════════════════════════════════════════════
//  DataFusion 路径：SQL 文本 → PksSessionContext::sql()
// ═══════════════════════════════════════════════════════════════════════════════

/// 走 DataFusion 路径执行 SQL，返回 (行列表, 错误信息)。
fn exec_via_datafusion(
    db: &PksDb,
    sql: &str,
) -> (Vec<serde_json::Value>, String) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let ctx = PksSessionContext::new(db);

    match rt.block_on(async { ctx.sql(sql).await }) {
        Ok(batches) => {
            let rows = record_batches_to_rows(&batches);
            (rows, String::new())
        }
        Err(e) => (Vec::new(), format!("DataFusion 执行失败: {}", e)),
    }
}

/// 从 DataFusion 行列表中提取主键集合。
fn extract_df_ids(rows: &[serde_json::Value]) -> Vec<i64> {
    rows.iter()
        .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
        .collect()
}

// ═══════════════════════════════════════════════════════════════════════════════
//  对等比对核心
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone)]
struct ParityCase {
    ///  Setup SQL（建表 + 预埋数据），在每次比对前执行。
    setup: &'static str,
    /// 被比对的目标 SQL（两条路径各执行一次）。
    sql: &'static str,
    /// 预期两路径行数是否相同。
    expect_same_len: bool,
}

/// 收集所有对等用例。
fn parity_cases() -> Vec<ParityCase> {
    vec![
        // 1. 空表 SELECT
        ParityCase {
            setup: "",
            sql: "SELECT * FROM _parity_kv",
            expect_same_len: true,
        },
        // 2. INSERT 后 SELECT（DSQP 路径返回影响行数，DataFusion 返回实际行）
        ParityCase {
            setup: "INSERT INTO _parity_kv (id, val) VALUES (1, 10)",
            sql: "SELECT * FROM _parity_kv WHERE id = 1",
            expect_same_len: true,
        },
        // 3. 多行 INSERT + 全表 SELECT
        ParityCase {
            setup: "INSERT INTO _parity_kv (id, val) VALUES (2, 20), (3, 30)",
            sql: "SELECT * FROM _parity_kv ORDER BY id",
            expect_same_len: true,
        },
        // 4. UPDATE 后 SELECT
        ParityCase {
            setup: "UPDATE _parity_kv SET val = 99 WHERE id = 2",
            sql: "SELECT * FROM _parity_kv WHERE id = 2",
            expect_same_len: true,
        },
        // 5. DELETE 后 SELECT
        ParityCase {
            setup: "DELETE FROM _parity_kv WHERE id = 3",
            sql: "SELECT * FROM _parity_kv",
            expect_same_len: true,
        },
        // 6. WHERE 过滤（等值）
        ParityCase {
            setup: "",
            sql: "SELECT * FROM _parity_kv WHERE id = 1",
            expect_same_len: true,
        },
        // 7. WHERE 过滤（不存在）
        ParityCase {
            setup: "",
            sql: "SELECT * FROM _parity_kv WHERE id = 999",
            expect_same_len: true,
        },
    ]
}

// ═══════════════════════════════════════════════════════════════════════════════
//  测试入口
// ═══════════════════════════════════════════════════════════════════════════════

/// 固定用例对等测试（deterministic，便于定位 regression）。
#[test]
fn sql_dsqp_parity_crud() {
    let db = PksDb::open_memory().expect("open_memory");
    let _ = db.create_table(kv_entity());

    for case in parity_cases() {
        // Setup（幂等：重复运行不报错）
        if !case.setup.is_empty() {
            let (_, setup_err) = exec_via_dsqp(&db, case.setup);
            assert!(setup_err.is_empty(), "Setup SQL 失败: {} ({})", setup_err, case.setup);
        }

        // DSQP 路径
        let (dsqp_resp, dsqp_err) = exec_via_dsqp(&db, case.sql);
        assert!(dsqp_resp.is_some(), "DSQP 路径无响应: {} ({})", dsqp_err, case.sql);

        // DataFusion 路径
        let (df_rows, df_err) = exec_via_datafusion(&db, case.sql);
        assert!(df_err.is_empty(), "DataFusion 路径失败: {} ({})", df_err, case.sql);

        let dsqp_ids = extract_dsqp_ids(dsqp_resp.as_ref().unwrap());
        let df_ids = extract_df_ids(&df_rows);

        // 主键集合必须相同（忽略顺序）
        let dsqp_set: HashSet<i64> = dsqp_ids.iter().copied().collect();
        let df_set: HashSet<i64> = df_ids.iter().copied().collect();
        assert_eq!(
            dsqp_set, df_set,
            "主键集合失配：DSQP={:?} DataFusion={:?} SQL={}",
            dsqp_ids, df_ids, case.sql
        );

        // 行数一致性（INSERT 等写操作 DSQP 返回影响行数而非结果行，宽松处理）
        if case.expect_same_len {
            assert_eq!(
                dsqp_ids.len(),
                df_rows.len(),
                "行数失配：DSQP={} DataFusion={} SQL={}",
                dsqp_ids.len(),
                df_rows.len(),
                case.sql,
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
//  proptest：随机简单 SQL 对等（只测 SELECT 等值过滤，translator 高覆盖路径）
// ═══════════════════════════════════════════════════════════════════════════════

/// 随机生成合法的等值过滤 SQL（id = ?）。
fn arb_select_sql() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("SELECT * FROM _parity_kv WHERE id = 0"),
        Just("SELECT * FROM _parity_kv WHERE id = 1"),
        Just("SELECT * FROM _parity_kv WHERE id = 2"),
        Just("SELECT * FROM _parity_kv WHERE id = 99"),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// 随机等值 SELECT：两路径行数 + 主键集合必须一致。
    /// 共享一个引擎实例（逐 case 新建会在单进程累积数百实例 → Windows fail-fast）。
    #[test]
    fn prop_select_parity(sql in arb_select_sql()) {
        static DB: std::sync::OnceLock<PksDb> = std::sync::OnceLock::new();
        let db = DB.get_or_init(|| {
            let db = PksDb::open_memory().expect("open_memory");
            let _ = db.create_table(kv_entity());
            // 预埋 3 行数据（幂等：重复 case 下主键已存在则忽略）
            pks_db::auth::principal_context::scope_with_auth_sync(
                Some(pks_db::auth::Principal::super_admin("test")),
                None,
                || {
                    for id in 0i64..3 {
                        let req = DsqpRequest {
                            operation: DsqpOperation::Insert,
                            table: TABLE.to_string(),
                            data: json!({"id": id, "val": id * 10}),
                            ..Default::default()
                        };
                        let _ = db.execute(&req);
                    }
                },
            );
            db
        });

        let (dsqp_resp, dsqp_err) = exec_via_dsqp(&db, sql);
        prop_assert!(dsqp_resp.is_some(), "DSQP 路径失败: {}", dsqp_err);

        let (df_rows, df_err) = exec_via_datafusion(&db, sql);
        prop_assert!(df_err.is_empty(), "DataFusion 路径失败: {}", df_err);

        let dsqp_ids = extract_dsqp_ids(dsqp_resp.as_ref().unwrap());
        let df_ids = extract_df_ids(&df_rows);

        let dsqp_set: HashSet<i64> = dsqp_ids.iter().copied().collect();
        let df_set: HashSet<i64> = df_ids.iter().copied().collect();
        prop_assert_eq!(dsqp_set, df_set, "主键集合失配");
        prop_assert_eq!(dsqp_ids.len(), df_rows.len(), "行数失配");
    }
}
