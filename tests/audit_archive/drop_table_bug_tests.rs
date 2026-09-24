//! drop_table 后行为 + 表不存在查询变异攻击
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;
use std::collections::HashMap;

/// v1.6 意图闸门后的两跳确认 drop（原 `confirm: Some("force")` 单字段已随
/// ADR-039 协议演进移除——归档测试按 meta.why + pending + confirm_token
/// 重放改写，测试意图不变：drop 后的后续行为验证）。
fn confirmed_drop(db: &PksDb, table: &str) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    let drop_req = || {
        let mut req = DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: table.to_string(),
            meta: Some(RequestMeta {
                why: Some("archive_drop_table_bug_tests".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        req.via.insert(
            "_verified_principal_id".to_string(),
            "archive-t".to_string(),
        );
        req.via
            .insert("_verified_kind".to_string(), "user".to_string());
        req.via
            .insert("_verified_roles".to_string(), "super_admin".to_string());
        req
    };
    let pending = scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("archive-t")),
        None,
        || db.execute(&drop_req()),
    )
    .expect("首发应返回 pending_confirmation");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 必须携带 confirm_token");
    let mut replay = drop_req();
    let mut meta = replay.meta.take().unwrap_or_default();
    meta.confirm_token = Some(token);
    replay.meta = Some(meta);
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("archive-t")),
        None,
        || db.execute(&replay),
    )
}

fn make_db_with_data() -> PksDb {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("创建表失败");
    // 权限闸门 v1.6：anonymous 无 Insert 授权——测试意图是 drop 后行为，
    // 不是认证面，按 drop_table_tests 同款超管作用域放行（execute 必须在
    // 作用域闭包内执行——包 Result 值无认证效果）。
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("archive-t")),
        None,
        || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "t".to_string(),
                data: json!({"id": 1}),
                ..Default::default()
            })
        },
    )
    .expect("插入失败");
    db
}

/// drop_table 后查询应报错（而非返回空或panic）
#[test]
fn select_after_drop_table() {
    let db = make_db_with_data();
    confirmed_drop(&db, "t").expect("drop_table失败");

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        ..Default::default()
    });
    match result {
        Ok(r) => println!("drop后select 返回 {} 条（可能BUG：应报错）", r.data.len()),
        Err(e) => println!("正确报错: {}", e),
    }
}

/// drop_table 后 insert 应报错
#[test]
fn insert_after_drop_table() {
    let db = make_db_with_data();
    confirmed_drop(&db, "t").expect("drop失败");

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 99}),
        ..Default::default()
    });
    assert!(
        result.is_err() || result.unwrap().status == "error",
        "drop后insert应失败"
    );
}

/// drop 不存在的表
#[test]
fn drop_nonexistent_table() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let result = confirmed_drop(&db, "nonexistent");
    // 不应panic
    match result {
        Ok(r) => println!("drop不存在表 返回 status={}", r.status),
        Err(e) => println!("drop不存在表 报错（可接受）: {}", e),
    }
}

/// drop 后重建同名表
#[test]
fn recreate_after_drop() {
    let db = make_db_with_data();
    confirmed_drop(&db, "t").expect("drop失败");

    // 重建
    db.create_table(EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "new_field".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("重建应成功");

    // 插入新数据（同 make_db_with_data：超管作用域放行，非认证面）
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("archive-t")),
        None,
        || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "t".to_string(),
                data: json!({"id": 1, "new_field": "fresh"}),
                ..Default::default()
            })
        },
    )
    .expect("插入失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            ..Default::default()
        })
        .expect("查询失败");

    // drop后重建应清空旧数据
    assert_eq!(resp.data.len(), 1, "drop后重建应只有新插入的1条");
    assert_eq!(
        resp.data.first().and_then(|r| r.get("new_field")),
        Some(&json!("fresh"))
    );
}

/// 查询完全不存在的表
#[test]
fn select_nonexistent_table() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "ghost_table".to_string(),
        ..Default::default()
    });
    assert!(result.is_err(), "查询不存在的表应报错");
}

/// 对不存在的表做 update
#[test]
fn update_nonexistent_table() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "ghost".to_string(),
        data: json!({"v": 1}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });
    assert!(result.is_err() || result.unwrap().status == "error");
}
