//! 事务 rollback 后主键点查幻影行——最小复现（plan47 B4/A3 发现，2026-09-05）
//!
//! 现象（A3 场景 `tests/fixtures/llm_e2e/scenarios/a3_transaction_atomicity.json`
//! 两轮重放确定性复现）：
//!   begin → insert(id=3, amount=999, via 事务ID) → rollback 后——
//!   - 全表扫描正确回滚（row_count = 2，只有 id=1/id=2）✓
//!   - 但按主键点查 `filters: {"id": 3}` 仍返回已回滚行（amount=999，
//!     `_pks_uid: Null`）✗ —— 主键索引/扫描路径可见性分裂。
//!
//! 正确语义：rollback 后任何路径都不得返回该行。本测试断言正确语义。
//! 修复 `8e80925e`（execute_rollback 补 invalidate_table+bump_generation，
//! 与 COMMIT 路径对称）验证通过，2026-09-05 摘除 ignore 转正式回归。
//!
//! 复跑方式：
//! ```text
//! cargo test --test txn_rollback_pk_phantom_repro
//! ```
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::{json, Value};
use std::collections::HashMap;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "txn_phantom_repro".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 发请求（可携带 via 事务 ID），Err 映射为 panic（复现要求每步成功）。
fn exec(db: &PksDb, req: DsqpRequest) -> pks_db::protocol::DsqpResponse {
    db.execute(&req).unwrap_or_else(|e| panic!("引擎拒绝请求 {req:?}: {e}"))
}

fn begin(db: &PksDb) -> String {
    let resp = exec(
        db,
        DsqpRequest { operation: DsqpOperation::Begin, ..Default::default() },
    );
    assert_eq!(resp.status, "success");
    resp.data
        .first()
        .and_then(|row| row.get("transaction_id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .expect("begin 响应应携带服务端签发的 transaction_id（M7）")
}

fn with_txn(mut req: DsqpRequest, txn: &str) -> DsqpRequest {
    req.via.insert("transaction_id".into(), txn.to_string());
    req
}

#[test]
fn rollback_must_remove_row_from_pk_lookup() {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(entity()).expect("create_table");

    let rt = tokio::runtime::Runtime::new().expect("tokio");
    rt.block_on(scope_principal(Some(Principal::super_admin("repro")), async {
        // 基线两行（自动提交）
        exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "txn_phantom_repro".into(),
                data: json!([{ "id": 1, "amount": 100 }, { "id": 2, "amount": 50 }]),
                ..Default::default()
            },
        );

        // 事务内插入 id=3，事务内先点查一次（缓存暴露面），然后 rollback
        let txn = begin(&db);
        exec(
            &db,
            with_txn(
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "txn_phantom_repro".into(),
                    data: json!({ "id": 3, "amount": 999 }),
                    ..Default::default()
                },
                &txn,
            ),
        );
        // ★ 关键步骤：事务内点查——无此步时 rollback 后一切正常（独立验证过），
        //   有此步则 rollback 后点查返回幻影行 → 指向"事务内读被缓存、回滚未失效缓存"
        exec(
            &db,
            with_txn(
                DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "txn_phantom_repro".into(),
                    filters: HashMap::new(),
                    ..Default::default()
                },
                &txn,
            ),
        );
        exec(
            &db,
            with_txn(
                DsqpRequest { operation: DsqpOperation::Rollback, ..Default::default() },
                &txn,
            ),
        );

        // 全表扫描：rollback 生效（2 行）——此路径已验证正确
        let scan = exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "txn_phantom_repro".into(),
                ..Default::default()
            },
        );
        assert_eq!(scan.data.len(), 2, "扫描路径 rollback 未生效：{scan:?}");

        // 主键点查：必须同样看不到已回滚行 —— 当前引擎在此返回幻影行（bug）
        let mut filters = HashMap::new();
        filters.insert("id".to_string(), json!(3));
        let point = exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "txn_phantom_repro".into(),
                filters,
                ..Default::default()
            },
        );
        assert_eq!(
            point.data.len(),
            0,
            "rollback 后主键点查仍返回已回滚行（幻影）：{:?}",
            point.data
        );
    }));
}
