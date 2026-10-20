//! plan64 切片6c 测试：只读副本形态（open_readonly + 写拒绝门）。

use pks_engine::entity::{EntityDef, FieldDef, FieldType};
use pks_engine::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_engine::PksDb;
use std::sync::Arc;

use pks_auth::principal_context;
use pks_auth::Principal;

fn two_col_table(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn exec(
    db: &Arc<PksDb>,
    req: DsqpRequest,
) -> Result<DsqpResponse, pks_common::PksError> {
    principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("ro-test")),
        None,
        || db.execute(&req),
    )
}

#[test]
fn readonly_rejects_writes_allows_reads() {
    // 先用普通模式建库写数据
    let dir = tempfile::tempdir().expect("tempdir");
    {
        let db = PksDb::open_path(dir.path()).expect("open rw");
        db.create_table(two_col_table("t")).expect("create table");
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".into(),
            key: Some(1),
            data: serde_json::json!({"id": 1, "v": 1}),
            ..Default::default()
        };
        exec(&Arc::new(db), req).expect("rw insert");
    }
    // 只读打开
    let db = Arc::new(PksDb::open_readonly(dir.path()).expect("open readonly"));
    assert!(db.executor.is_read_only(), "read_only 标志置位");

    // 写拒绝（Insert）
    let ins = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        key: Some(2),
        data: serde_json::json!({"id": 2, "v": "y"}),
        ..Default::default()
    };
    let err = exec(&db, ins).expect_err("insert must be rejected");
    assert!(
        err.to_string().contains("read-only"),
        "错误消息须含 read-only：{err}"
    );

    // 事务拒绝（Begin）
    let begin = DsqpRequest {
        operation: DsqpOperation::Begin,
        ..Default::default()
    };
    assert!(exec(&db, begin).is_err(), "BEGIN 必须拒绝");

    // 读放行（Select 能查到 rw 期写入的行）
    let sel = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".into(),
        ..Default::default()
    };
    let resp = exec(&db, sel).expect("select must pass");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1, "只读副本必须能读到持久化数据");
}
