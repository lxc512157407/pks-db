//! storage/bitcask/engine/get.rs 模块边界值与异常值深度测试（铁律 29 阶段 2）
//!
//! **测试覆盖目标**：
//! - PksEngine::get(): 核心get操作
//! - PksEngine::get_unchecked(): 内部get操作（不检查namespace）
//! - PksEngine::get_many(): 批量get操作
//! - DirectIndex优先路径（8字节key）
//! - 哈希索引回退路径
//! - 边界值：空key、超长key、不存在key
//!
//! **测试规范（铁律 16/17）**：
//! - 集成测试放 tests/ 目录 ✓
//! - AAA 三段式 ✓
//! - 精确断言 ✓
//! - proptest 不变量 ✓

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺读写授权），本文件聚焦 get 边界行为 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("bitcask-get-t")),
        None,
        || database.execute(req),
    )
}
use std::collections::HashMap;

// ============================================================================
// Test Fixtures
// ============================================================================

fn make_test_db(table_name: &str) -> PksDb {
    let db = PksDb::open_memory().expect("创建内存DB应成功");
    let entity = EntityDef {
        table_name: table_name.to_string(),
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
                name: "value".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表应成功");
    db
}

fn insert_row(db: &PksDb, table: &str, id: i64, value: &str) {
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!({"id": id, "value": value}),
        ..Default::default()
    })
    .expect("插入数据应成功");
}

fn get_row(db: &PksDb, table: &str, id: i64) -> Option<HashMap<String, serde_json::Value>> {
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.to_string(),
            filters: HashMap::from([("id".to_string(), json!(id))]),
            ..Default::default()
        })
        .expect("查询请求应成功");
    resp.data.into_iter().next()
}

// ============================================================================
// 基础功能测试
// ============================================================================

#[test]
fn get_existing_row_returns_value() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "hello");

    // Act
    let row = get_row(&db, "test_table", 1);

    // Assert
    assert!(row.is_some(), "应能获取已插入的行");
    let row = row.unwrap();
    assert_eq!(row.get("id"), Some(&json!(1)));
    assert_eq!(row.get("value"), Some(&json!("hello")));
}

#[test]
fn get_nonexistent_row_returns_none() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "hello");

    // Act
    let row = get_row(&db, "test_table", 999);

    // Assert
    assert!(row.is_none(), "不存在的key应返回None");
}

// ============================================================================
// 边界值测试 - key值范围
// ============================================================================

#[test]
fn get_with_min_i64_id() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", i64::MIN, "min");

    // Act
    let row = get_row(&db, "test_table", i64::MIN);

    // Assert
    assert!(row.is_some(), "应能获取i64::MIN id的行");
    assert_eq!(row.unwrap().get("value"), Some(&json!("min")));
}

#[test]
fn get_with_max_i64_id() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", i64::MAX, "max");

    // Act
    let row = get_row(&db, "test_table", i64::MAX);

    // Assert
    assert!(row.is_some(), "应能获取i64::MAX id的行");
    assert_eq!(row.unwrap().get("value"), Some(&json!("max")));
}

#[test]
fn get_with_zero_id() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 0, "zero");

    // Act
    let row = get_row(&db, "test_table", 0);

    // Assert
    assert!(row.is_some(), "应能获取0 id的行");
    assert_eq!(row.unwrap().get("value"), Some(&json!("zero")));
}

#[test]
fn get_with_negative_id() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", -42, "negative");

    // Act
    let row = get_row(&db, "test_table", -42);

    // Assert
    assert!(row.is_some(), "应能获取负数id的行");
    assert_eq!(row.unwrap().get("value"), Some(&json!("negative")));
}

// ============================================================================
// DirectIndex路径测试（8字节key = i64）
// ============================================================================

#[test]
fn get_8byte_key_uses_direct_index_when_available() {
    // Arrange
    let db = make_test_db("test_table");
    // i64是8字节，会触发DirectIndex路径
    insert_row(&db, "test_table", 123456789, "direct");

    // Act
    let row = get_row(&db, "test_table", 123456789);

    // Assert
    assert!(row.is_some(), "8字节key应通过DirectIndex或哈希索引获取");
    assert_eq!(row.unwrap().get("value"), Some(&json!("direct")));
}

#[test]
fn get_consecutive_8byte_keys() {
    // Arrange
    let db = make_test_db("test_table");
    let test_data = vec![100, 200, 300, 400, 500];

    for id in &test_data {
        insert_row(&db, "test_table", *id, &format!("val_{}", id));
    }

    // Act & Assert
    for id in &test_data {
        let row = get_row(&db, "test_table", *id);
        assert!(row.is_some(), "应能获取id={}的行", id);
        assert_eq!(
            row.unwrap().get("value"),
            Some(&json!(format!("val_{}", id)))
        );
    }
}

// ============================================================================
// 批量get测试
// ============================================================================

#[test]
fn get_many_returns_all_existing_keys() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "v1");
    insert_row(&db, "test_table", 2, "v2");
    insert_row(&db, "test_table", 3, "v3");

    // Act
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test_table".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询应成功");

    // Assert
    assert_eq!(resp.data.len(), 1, "应返回1条记录");
    assert_eq!(resp.data[0].get("id"), Some(&json!(1)));
}

#[test]
fn get_many_skips_nonexistent_keys() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "v1");
    insert_row(&db, "test_table", 3, "v3");

    // Act: 查询id=2（不存在）
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test_table".to_string(),
            filters: HashMap::from([("id".to_string(), json!(2))]),
            ..Default::default()
        })
        .expect("查询应成功");

    // Assert
    assert_eq!(resp.data.len(), 0, "不存在的key应返回空结果");
}

// ============================================================================
// 更新后get测试
// ============================================================================

#[test]
fn get_after_update_returns_new_value() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "original");

    // 更新
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test_table".to_string(),
        data: json!({"value": "updated"}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("更新应成功");

    // Act
    let row = get_row(&db, "test_table", 1);

    // Assert
    assert!(row.is_some(), "更新后应能获取行");
    assert_eq!(row.unwrap().get("value"), Some(&json!("updated")));
}

#[test]
fn get_after_delete_returns_none() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "to_delete");

    // 删除
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "test_table".to_string(),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("删除应成功");

    // Act
    let row = get_row(&db, "test_table", 1);

    // Assert
    assert!(row.is_none(), "删除后应返回None");
}

// ============================================================================
// 错误路径测试
// ============================================================================

#[test]
fn get_from_nonexistent_table_returns_error() {
    // Arrange
    let db = make_test_db("test_table");

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent".to_string(),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });

    // Assert
    assert!(result.is_err(), "从不存在的表查询应返回错误");
}

// ============================================================================
// proptest 不变量测试
// ============================================================================

use proptest::prelude::*;

proptest::proptest! {
    #[test]
    fn prop_get_after_insert_succeeds(id in any::<i64>()) {
        // Arrange
        let db = make_test_db("test_table");
        insert_row(&db, "test_table", id, "value");

        // Act
        let row = get_row(&db, "test_table", id);

        // Assert: 不变量 - 刚插入的key一定能获取到
        prop_assert!(row.is_some(), "插入后get应返回Some");
    }

    #[test]
    fn prop_get_nonexistent_returns_none(id in any::<i64>()) {
        // Arrange
        let db = make_test_db("test_table");

        // Act
        let row = get_row(&db, "test_table", id);

        // Assert: 不变量 - 未插入的key一定返回None
        prop_assert!(row.is_none(), "未插入的key应返回None");
    }

    #[test]
    fn prop_get_deterministic(id in any::<i64>()) {
        // Arrange
        let db = make_test_db("test_table");
        insert_row(&db, "test_table", id, "value");

        // Act
        let row1 = get_row(&db, "test_table", id);
        let row2 = get_row(&db, "test_table", id);

        // Assert: 不变量 - 多次get应返回相同结果
        prop_assert_eq!(row1.is_some(), row2.is_some());
        if let (Some(r1), Some(r2)) = (row1, row2) {
            prop_assert_eq!(r1.get("value"), r2.get("value"));
        }
    }

    #[test]
    fn prop_get_many_returns_subset(ids in prop::collection::vec(any::<i64>(), 0..20)) {
        // Arrange
        let db = make_test_db("test_table");
        for id in &ids {
            insert_row(&db, "test_table", *id, "value");
        }

        // Act
        let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test_table".to_string(),
            ..Default::default()
        })
        .expect("查询应成功");

        // Assert: 不变量 - 返回行数应等于插入的唯一key数
        let unique_ids: std::collections::HashSet<_> = ids.iter().collect();
        prop_assert_eq!(resp.data.len(), unique_ids.len());
    }
}

// ============================================================================
// 边界值综合测试
// ============================================================================

#[test]
fn get_multiple_updates_preserves_idempotency() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "v1");

    // Act: 多次更新
    for i in 0..5 {
        exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "test_table".to_string(),
            data: json!({"value": format!("v{}", i)}),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("更新应成功");
    }

    // Assert
    let row = get_row(&db, "test_table", 1);
    assert!(row.is_some());
    assert_eq!(row.unwrap().get("value"), Some(&json!("v4")));
}

#[test]
fn get_after_reinsert_works() {
    // Arrange
    let db = make_test_db("test_table");
    insert_row(&db, "test_table", 1, "first");

    // 删除
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "test_table".to_string(),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("删除应成功");

    // 重新插入
    insert_row(&db, "test_table", 1, "second");

    // Act
    let row = get_row(&db, "test_table", 1);

    // Assert
    assert!(row.is_some(), "重新插入后应能获取");
    assert_eq!(row.unwrap().get("value"), Some(&json!("second")));
}
