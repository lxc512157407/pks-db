//! DROP TABLE 集成测试
//!
//! 验证 drop_table 安全检查 + 全链路清理：
//! - 表不存在检查
//! - 意图闸门（v1.6：毁灭性操作走 meta.why + pending + token 两跳确认）
//! - 关系依赖检查
//! - executor 层清理（entity_graph + relation_graph + 衍生索引）

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺 DDL 授权），本文件聚焦 drop_table 流程 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("drop-tbl-t")),
        None,
        || database.execute(req),
    )
}


/// 构造带 super_admin RBAC 的 DropTable 请求（通过 authorize 检查）。
fn drop_req(table: &str, confirmed: bool) -> DsqpRequest {
    let mut req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: table.into(),
        meta: Some(RequestMeta {
            why: Some("test_schema_cleanup".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    req.via
        .insert("_verified_principal_id".to_string(), "test".to_string());
    req.via
        .insert("_verified_kind".to_string(), "user".to_string());
    req.via
        .insert("_verified_roles".to_string(), "super_admin".to_string());
    if !confirmed {
        // 未确认 = 去掉 why（闸门将拦 META_WHY_REQUIRED）
        req.meta = None;
    }
    req
}

/// 两跳确认链：首发拿 token → 重放请求（v1.6 确认客户端行为）。
fn confirmed_drop(db: &PksDb, table: &str) -> DsqpResponseAlias {
    let first = drop_req(table, true);
    let pending = exec_db(&db, &first).expect("首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 必须携带 confirm_token");
    let mut replay = drop_req(table, true);
    req_meta_with_token(&mut replay, &token);
    exec_db(&db, &replay).expect("token 重放应执行删除")
}

/// DsqpResponse 类型别名（缩短签名）。
type DsqpResponseAlias = pks_db::protocol::DsqpResponse;

/// 给请求 meta 注入 confirm_token。
fn req_meta_with_token(req: &mut DsqpRequest, token: &str) {
    let mut meta = req.meta.clone().unwrap_or_default();
    meta.confirm_token = Some(token.to_string());
    req.meta = Some(meta);
}

/// 构造带 super_admin RBAC 的通用请求。
fn with_admin_rbac(mut req: DsqpRequest) -> DsqpRequest {
    req.via
        .insert("_verified_principal_id".to_string(), "test".to_string());
    req.via
        .insert("_verified_kind".to_string(), "user".to_string());
    req.via
        .insert("_verified_roles".to_string(), "super_admin".to_string());
    req
}

/// 构造测试用 entity
fn make_entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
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
        ],
        ..Default::default()
    }
}

// ============================================================================
// PksDb.drop_table 直接调用测试（storage 层清理）
// ============================================================================

/// 验证 drop_table 后表不再可查询
#[test]
fn drop_table_removes_entity_registration() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("users_dt1")).expect("建表失败");

    db.drop_table("users_dt1").expect("drop_table 失败");

    let req = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users_dt1".into(),
        ..Default::default()
    });
    let result = exec_db(&db, &req);
    assert!(
        result.is_err(),
        "删除表后查询应返回 Err，实际: {:?}",
        result
    );
}

/// 验证 drop_table 后可以重新创建同名表
#[test]
fn drop_table_allows_recreate_same_name() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("temp_dt3")).expect("建表失败");
    db.drop_table("temp_dt3").expect("drop_table 失败");

    db.create_table(make_entity("temp_dt3"))
        .expect("重新建表失败");

    let req = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "temp_dt3".into(),
        data: json!({"id": 1, "name": "rebuilt"}),
        ..Default::default()
    });
    let resp = exec_db(&db, &req).expect("execute 失败");
    assert_eq!(resp.status, "success", "重建表后插入应成功");
}

/// 验证 drop_table 不影响其他表
#[test]
fn drop_table_preserves_other_tables() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("keep_dt4"))
        .expect("建表 keep 失败");
    db.create_table(make_entity("drop_dt4"))
        .expect("建表 drop 失败");
    let insert_keep = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "keep_dt4".into(),
        data: json!({"id": 1, "name": "persisted"}),
        ..Default::default()
    });
    exec_db(&db, &insert_keep).expect("写入 keep 失败");

    db.drop_table("drop_dt4").expect("drop_table 失败");

    let select = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Select,
        table: "keep_dt4".into(),
        ..Default::default()
    });
    let resp = exec_db(&db, &select).expect("execute 失败");
    assert_eq!(resp.status, "success", "其他表不受影响");
    assert_eq!(resp.total, Some(1), "keep 表数据应保留");
}

// ============================================================================
// DSQP 协议层测试（execute_drop_table 的安全检查）
// ============================================================================

/// 验证删除不存在的表返回友好错误（不是 panic；v1.6 两跳链路，token 消费后进 handler）
#[test]
fn drop_table_nonexistent_returns_error() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");

    // 首发拿 token（表不存在不影响闸门挑战）
    let first = drop_req("ghost_dt7", true);
    let pending = exec_db(&db, &first).expect("首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 必须携带 token");
    let mut replay = drop_req("ghost_dt7", true);
    req_meta_with_token(&mut replay, &token);
    let resp = exec_db(&db, &replay).expect("execute 失败");

    assert_eq!(resp.status, "error", "删除不存在的表应返回 error");
    assert!(
        resp.error
            .as_ref()
            .map(|e| e.contains("not found"))
            .unwrap_or(false),
        "应提示表不存在，实际 error: {:?}",
        resp.error
    );
}

/// 验证空表删表走两跳确认后成功（v1.6：空表也属毁灭性 DropTable）
#[test]
fn drop_table_empty_succeeds_via_intent_gate() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("empty_dt8")).expect("建表失败");
    // 不插入任何数据

    // 未声明意图 → 拦截
    let req = drop_req("empty_dt8", false);
    let resp = exec_db(&db, &req).expect("execute 失败");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "缺 meta.why 应被意图闸门拦截"
    );

    // 两跳确认 → 成功
    let resp2 = confirmed_drop(&db, "empty_dt8");
    assert_eq!(
        resp2.status, "success",
        "确认后空表应可删除，实际 error: {:?}",
        resp2.error
    );
}

/// 验证有数据的表必须走意图闸门（无 why 拒绝；确认后成功且行数正确）
#[test]
fn drop_table_with_data_requires_intent_confirmation() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("data_dt9")).expect("建表失败");

    // 插入数据
    let insert = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "data_dt9".into(),
        data: json!({"id": 1, "name": "valuable"}),
        ..Default::default()
    });
    exec_db(&db, &insert).expect("插入数据失败");

    // 不带意图声明尝试删除 → 拦截
    let req = drop_req("data_dt9", false);
    let resp = exec_db(&db, &req).expect("execute 失败");

    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "有数据的表删除缺意图声明应被闸门拦截"
    );

    // 两跳确认后成功
    let resp2 = confirmed_drop(&db, "data_dt9");
    assert_eq!(resp2.status, "success", "确认后应成功删除有数据的表");
}

/// 验证有数据的表带 token 确认后成功删除
#[test]
fn drop_table_with_data_and_token_succeeds() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("forced_dt10"))
        .expect("建表失败");

    // 插入 3 条数据
    for i in 1..=3 {
        let insert = with_admin_rbac(DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "forced_dt10".into(),
            data: json!({"id": i, "name": format!("item{}", i)}),
            ..Default::default()
        });
        exec_db(&db, &insert).expect("插入数据失败");
    }

    // 两跳确认删除
    let resp = confirmed_drop(&db, "forced_dt10");

    assert_eq!(resp.status, "success", "token 确认应成功删除有数据的表");

    // 验证返回的删除行数
    let data = &resp.data[0];
    assert_eq!(data["rows_deleted"], json!(3), "应返回删除了 3 条数据");

    // 验证表确实被删除
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "forced_dt10".into(),
        ..Default::default()
    };
    let after = exec_db(&db, &select);
    assert!(after.is_err(), "删除后查询应返回 Err");
}

/// 验证 clear_all_schemas 清空所有表的 schema 定义
#[test]
fn clear_all_schemas_removes_all_entity_registrations() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("t_a")).expect("建表 t_a 失败");
    db.create_table(make_entity("t_b")).expect("建表 t_b 失败");
    db.create_table(make_entity("t_c")).expect("建表 t_c 失败");

    // Act — 清空所有 schema
    db.clear_all_schemas();

    // Assert — 三张表都不再可查询
    for table in &["t_a", "t_b", "t_c"] {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: (*table).into(),
            ..Default::default()
        };
        let result = exec_db(&db, &req);
        assert!(
            result.is_err(),
            "clear_all_schemas 后表 '{}' 应不可查询",
            table
        );
    }
}
