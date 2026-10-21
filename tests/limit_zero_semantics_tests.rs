//! BATCH-114 探针固化：SQL LIMIT 语义端到端（含 MySQL 逗号分页归一）。
//!
//! 探针实测（s4_limit_full_probe）：修复前 `LIMIT 2, 2` 返回全表 4/4 行
//!（逗号形态静默丢 limit 子句）。本测试钉正确语义：`LIMIT o, c` ≡
//! `LIMIT c OFFSET o`；`LIMIT 0` 恒空集（MySQL/PG 口径——limit 优先于
//! offset，protocol validate.rs "limit=0 是合法查询" 注记的语义边界）。

#![cfg(feature = "sql-full")]

mod common;

use common::TestDbBuilder;
use pks_db::auth::Principal;
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::PksDb;
use serde_json::json;

fn exec(db: &PksDb, sql: &str) -> usize {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("limit-zero")),
        None,
        || {
            let ctx = PksSessionContext::new(db);
            let batches = futures::executor::block_on(ctx.sql(sql)).expect("sql failed");
            batches.iter().map(|b| b.num_rows()).sum::<usize>()
        },
    )
}

#[tokio::test]
async fn limit_zero_semantics_end_to_end() {
    let handle = TestDbBuilder::new()
        .with_table(EntityDef {
            table_name: "lz".into(),
            cluster_by: None,
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        })
        .build();
    let db = &handle.db;
    let t = handle.tables[0].clone();
    for i in 1..=5i64 {
        let req = pks_db::protocol::DsqpRequest {
            operation: pks_db::protocol::DsqpOperation::Insert,
            table: t.clone(),
            data: json!({"id": i}),
            ..Default::default()
        };
        let resp = pks_db::auth::principal_context::scope_with_auth_sync(
            Some(Principal::super_admin("limit-zero")),
            None,
            || db.execute(&req),
        )
        .expect("insert");
        assert_eq!(resp.status, "success");
    }

    // LIMIT n 正常
    assert_eq!(exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 3")), 3);
    // LIMIT 0：空集（无 OFFSET）
    assert_eq!(exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 0")), 0);
    // LIMIT 0 OFFSET 3：limit 优先于 offset，仍空集
    assert_eq!(
        exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 0 OFFSET 3")),
        0,
        "LIMIT 0 恒空集（MySQL/PG 口径）"
    );
    // LIMIT 3 OFFSET 3：跳 3 取 3 → 剩 2 行
    assert_eq!(exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 3 OFFSET 3")), 2);
    // MySQL 逗号分页：LIMIT o, c ≡ LIMIT c OFFSET o
    assert_eq!(exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 0, 3")), 3);
    assert_eq!(exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 3, 0")), 0);
    assert_eq!(exec(db, &format!("SELECT id FROM \"{t}\" ORDER BY id LIMIT 2, 2")), 2);
}
