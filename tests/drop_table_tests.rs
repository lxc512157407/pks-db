//! DROP TABLE 集成测试
//!
//! 验证 drop_table 安全检查 + 全链路清理：
//! - 表不存在检查
//! - 数据量检查（有数据需 confirm="force"）
//! - 关系依赖检查
//! - executor 层清理（entity_graph + relation_graph + 衍生索引）

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// 构造测试用 entity
fn make_entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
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

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users_dt1".into(),
        ..Default::default()
    };
    let result = db.execute(&req);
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

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "temp_dt3".into(),
        data: json!({"id": 1, "name": "rebuilt"}),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("execute 失败");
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
    let insert_keep = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "keep_dt4".into(),
        data: json!({"id": 1, "name": "persisted"}),
        ..Default::default()
    };
    db.execute(&insert_keep).expect("写入 keep 失败");

    db.drop_table("drop_dt4").expect("drop_table 失败");

    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "keep_dt4".into(),
        ..Default::default()
    };
    let resp = db.execute(&select).expect("execute 失败");
    assert_eq!(resp.status, "success", "其他表不受影响");
    assert_eq!(resp.total, Some(1), "keep 表数据应保留");
}

// ============================================================================
// DSQP 协议层测试（execute_drop_table 的安全检查）
// ============================================================================

/// 验证删除不存在的表返回友好错误（不是 panic）
#[test]
fn drop_table_nonexistent_returns_error() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");

    let req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "ghost_dt7".into(),
        confirm: Some("force".into()),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("execute 失败");

    assert_eq!(resp.status, "error", "删除不存在的表应返回 error");
    assert!(
        resp.error
            .as_ref()
            .map(|e| e.contains("不存在"))
            .unwrap_or(false),
        "应提示表不存在，实际 error: {:?}",
        resp.error
    );
}

/// 验证空表可以直接删除（不需要 force）
#[test]
fn drop_table_empty_succeeds_without_force() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("empty_dt8")).expect("建表失败");
    // 不插入任何数据

    let req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "empty_dt8".into(),
        // 不设 confirm
        ..Default::default()
    };
    let resp = db.execute(&req).expect("execute 失败");

    assert_eq!(
        resp.status, "success",
        "空表应可直接删除，实际 error: {:?}",
        resp.error
    );
}

/// 验证有数据的表不带 force 时被拒绝
#[test]
fn drop_table_with_data_requires_force() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("data_dt9")).expect("建表失败");

    // 插入数据
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "data_dt9".into(),
        data: json!({"id": 1, "name": "valuable"}),
        ..Default::default()
    };
    db.execute(&insert).expect("插入数据失败");

    // 不带 force 尝试删除
    let req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "data_dt9".into(),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("execute 失败");

    assert_eq!(resp.status, "error", "有数据的表不应被直接删除");
    assert!(
        resp.error
            .as_ref()
            .map(|e| e.contains("1 条数据"))
            .unwrap_or(false),
        "应提示数据量，实际 error: {:?}",
        resp.error
    );
    assert_eq!(resp.total, Some(1), "应返回表中的数据行数");
}

/// 验证有数据的表带 force 时成功删除
#[test]
fn drop_table_with_data_and_force_succeeds() {
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_entity("forced_dt10"))
        .expect("建表失败");

    // 插入 3 条数据
    for i in 1..=3 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "forced_dt10".into(),
            data: json!({"id": i, "name": format!("item{}", i)}),
            ..Default::default()
        };
        db.execute(&insert).expect("插入数据失败");
    }

    // 带 force 删除
    let req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "forced_dt10".into(),
        confirm: Some("force".into()),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("execute 失败");

    assert_eq!(resp.status, "success", "带 force 应成功删除有数据的表");

    // 验证返回的删除行数
    let data = &resp.data[0];
    assert_eq!(data["rows_deleted"], json!(3), "应返回删除了 3 条数据");

    // 验证表确实被删除
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "forced_dt10".into(),
        ..Default::default()
    };
    let after = db.execute(&select);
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
        let result = db.execute(&req);
        assert!(
            result.is_err(),
            "clear_all_schemas 后表 '{}' 应不可查询",
            table
        );
    }
}
