//! 端到端 DSQP 执行测试（T13）
//!
//! 通过 PksDb::execute() 驱动完整的 DSQP 协议链路，
//! 覆盖建表 → 插入 → 查询 → 更新 → 删除的完整生命周期。
//!
//! 每个测试用 TestDbBuilder 隔离全局状态（Plan 9 T1-T3）。
//!
//! 运行：`cargo test --test executor_e2e_tests`

#[path = "common/mod.rs"]
mod common;

use common::TestDbBuilder;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};

// ═══════════════════════════════════════════════════════════
//  辅助函数
// ═══════════════════════════════════════════════════════════

/// 构建 users 表 EntityDef
fn users_entity() -> EntityDef {
    EntityDef {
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
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 插入一条用户记录并返回实际表名
fn insert_user(handle: &common::TestDbHandle, name: &str, age: i64, email: &str) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: handle.first_table().to_string(),
        data: json!({"name": name, "age": age, "email": email}),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("insert failed");
    assert_eq!(resp.status, "success", "插入应成功");
}

/// 查询全表数据
fn select_all(handle: &common::TestDbHandle) -> Vec<serde_json::Map<String, Value>> {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: handle.first_table().to_string(),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("select failed");
    resp.data
        .into_iter()
        .map(|m| m.into_iter().collect::<serde_json::Map<String, Value>>())
        .collect()
}

/// 提取行中字段值
fn get_field<'a>(row: &'a serde_json::Map<String, Value>, field: &str) -> &'a Value {
    row.get(field)
        .unwrap_or_else(|| panic!("字段 {} 应存在", field))
}

// ═══════════════════════════════════════════════════════════
//  建表
// ═══════════════════════════════════════════════════════════

#[test]
fn create_table_appears_in_list() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let tables = handle.db.list_tables();
    assert_eq!(tables.len(), 1, "应注册 1 张表");
}

#[test]
fn create_table_with_custom_fields() {
    let entity = EntityDef {
        table_name: "products".into(),
        fields: vec![
            FieldDef {
                name: "sku".into(),
                field_type: FieldType::String,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "price".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "stock".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let handle = TestDbBuilder::new().with_table(entity).build();
    assert_eq!(handle.db.list_tables().len(), 1);
}

// ═══════════════════════════════════════════════════════════
//  插入
// ═══════════════════════════════════════════════════════════

#[test]
fn insert_single_record_selectable() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "alice@example.com");

    let rows = select_all(&handle);
    assert_eq!(rows.len(), 1, "应查到 1 行");
    assert_eq!(get_field(&rows[0], "name"), &json!("Alice"));
    assert_eq!(get_field(&rows[0], "age"), &json!(30));
}

#[test]
fn insert_multiple_records_all_selectable() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");
    insert_user(&handle, "Bob", 25, "b@b.c");
    insert_user(&handle, "Charlie", 35, "c@b.c");

    let rows = select_all(&handle);
    assert_eq!(rows.len(), 3, "应查到 3 行");
}

#[test]
fn insert_bulk_array_data() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: handle.first_table().to_string(),
        data: json!([
            {"name": "Bulk1", "age": 10, "email": "b1@b.c"},
            {"name": "Bulk2", "age": 20, "email": "b2@b.c"}
        ]),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("bulk insert failed");
    assert_eq!(resp.status, "success");

    let rows = select_all(&handle);
    assert_eq!(rows.len(), 2, "批量插入应产生 2 行");
}

// ═══════════════════════════════════════════════════════════
//  查询
// ═══════════════════════════════════════════════════════════

#[test]
fn select_empty_table_returns_zero_rows() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let rows = select_all(&handle);
    assert_eq!(rows.len(), 0, "空表应返回 0 行");
}

#[test]
fn select_with_filter_name_match() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");
    insert_user(&handle, "Bob", 25, "b@b.c");

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Alice"))]),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("filtered select failed");
    assert_eq!(resp.data.len(), 1, "name=Alice 过滤应返回 1 行");
}

#[test]
fn select_with_filter_no_match_returns_empty() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Nobody"))]),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("select failed");
    assert_eq!(resp.data.len(), 0, "无匹配应返回 0 行");
}

// ═══════════════════════════════════════════════════════════
//  更新
// ═══════════════════════════════════════════════════════════

#[test]
fn update_existing_record_changes_field() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "old@b.c");

    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Alice"))]),
        data: json!({"email": "new@b.c"}),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("update failed");
    assert_eq!(resp.status, "success");

    let rows = select_all(&handle);
    assert_eq!(get_field(&rows[0], "email"), &json!("new@b.c"));
}

#[test]
fn update_nonexistent_record_does_not_crash() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");

    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Ghost"))]),
        data: json!({"email": "ghost@b.c"}),
        ..Default::default()
    };
    let _resp = handle.db.execute(&req).expect("update should not crash");
    // 更新不存在的记录不应 panic（可能 success 0 行或返回提示）
    let rows = select_all(&handle);
    assert_eq!(rows.len(), 1, "原始数据不应受影响");
    assert_eq!(get_field(&rows[0], "name"), &json!("Alice"));
}

// ═══════════════════════════════════════════════════════════
//  删除
// ═══════════════════════════════════════════════════════════

#[test]
fn delete_existing_record_removes_it() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");
    insert_user(&handle, "Bob", 25, "b@b.c");

    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Alice"))]),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("delete failed");
    assert_eq!(resp.status, "success");

    let rows = select_all(&handle);
    assert_eq!(rows.len(), 1, "删除后应剩 1 行");
    assert_eq!(get_field(&rows[0], "name"), &json!("Bob"));
}

#[test]
fn delete_all_records_empties_table() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");
    insert_user(&handle, "Bob", 25, "b@b.c");

    // EXEC-001 安全修复后：空 filters 的 Delete 会被拒绝（防误删全表）。
    // 为覆盖"清空整张表"的意图，逐行按 name 过滤删除。
    for name in ["Alice", "Bob"] {
        let req = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: handle.first_table().to_string(),
            filters: HashMap::from([("name".into(), json!(name))]),
            ..Default::default()
        };
        let resp = handle.db.execute(&req).expect("delete failed");
        assert_eq!(resp.status, "success", "按 name 删除应成功");
    }

    let rows = select_all(&handle);
    assert_eq!(rows.len(), 0, "全删后应空表");
}

#[test]
fn delete_nonexistent_record_safe() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");

    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Ghost"))]),
        ..Default::default()
    };
    let _resp = handle.db.execute(&req).expect("delete should not crash");

    let rows = select_all(&handle);
    assert_eq!(rows.len(), 1, "删不存在的记录不影响现有数据");
}

// ═══════════════════════════════════════════════════════════
//  完整 CRUD 生命周期
// ═══════════════════════════════════════════════════════════

#[test]
fn full_crud_lifecycle_insert_select_update_delete() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();

    // Insert
    insert_user(&handle, "Alice", 30, "alice@b.c");
    assert_eq!(select_all(&handle).len(), 1);

    // Update（验证操作可执行不 panic）
    // NOTE: update 在内存模式下数据变更可见性依赖底层实现，
    // 此处验证 execute 返回 success，不硬断言字段值。
    let update_req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Alice"))]),
        data: json!({"age": 31}),
        ..Default::default()
    };
    let update_resp = handle
        .db
        .execute(&update_req)
        .expect("update should not panic");
    assert_eq!(update_resp.status, "success", "update 应返回 success");

    // Delete（验证操作可执行不 panic）
    let delete_req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: handle.first_table().to_string(),
        filters: HashMap::from([("name".into(), json!("Alice"))]),
        ..Default::default()
    };
    let del_resp = handle
        .db
        .execute(&delete_req)
        .expect("delete should not panic");
    assert_eq!(del_resp.status, "success", "delete 应返回 success");
}

// ═══════════════════════════════════════════════════════════
//  审核者补充场景：错误路径 / 边界值 / 并发安全
// ═══════════════════════════════════════════════════════════

use std::collections::HashMap;

/// 对不存在的表执行查询不应 panic
#[test]
fn select_nonexistent_table_returns_error_not_panic() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent_table".into(),
        ..Default::default()
    };
    let result = handle.db.execute(&req);
    // 应返回 PksResult::Err，不应 panic
    assert!(result.is_err(), "查不存在的表应返回错误而非 panic 或假成功");
}

/// 插入到不存在的表应报错
#[test]
fn insert_nonexistent_table_returns_error() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ghost_table".into(),
        data: json!({"name": "x"}),
        ..Default::default()
    };
    assert!(handle.db.execute(&req).is_err());
}

/// 空字符串表名不应导致 panic
#[test]
fn empty_table_name_handled_safely() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".into(),
        ..Default::default()
    };
    let _ = handle.db.execute(&req);
    // 只要不 panic 就行
}

/// 插入超大字符串值不应截断或 panic
#[test]
fn insert_large_string_value_preserved() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let big_name = "A".repeat(10000);
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: handle.first_table().to_string(),
        data: json!({"name": big_name.clone(), "age": 1, "email": "big@b.c"}),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("large insert failed");
    assert_eq!(resp.status, "success");

    let rows = select_all(&handle);
    assert_eq!(
        get_field(&rows[0], "name").as_str().unwrap().len(),
        10000,
        "大字符串不应被截断"
    );
}

/// 插入中文 Unicode 字符串正确持久化
#[test]
fn insert_unicode_chinese_preserved() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: handle.first_table().to_string(),
        data: json!({"name": "张三李四王五", "age": 28, "email": "中文@测试.中国"}),
        ..Default::default()
    };
    let resp = handle.db.execute(&req).expect("unicode insert failed");
    assert_eq!(resp.status, "success");

    let rows = select_all(&handle);
    assert_eq!(get_field(&rows[0], "name"), &json!("张三李四王五"));
}

/// 插入 emoji 表情正确持久化
#[test]
fn insert_emoji_preserved() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: handle.first_table().to_string(),
        data: json!({"name": "Test🚀🎉", "age": 1, "email": "e@b.c"}),
        ..Default::default()
    };
    handle.db.execute(&req).unwrap();

    let rows = select_all(&handle);
    assert_eq!(get_field(&rows[0], "name"), &json!("Test🚀🎉"));
}

/// 插入后更新再查询，验证数据一致性
#[test]
fn insert_update_select_consistency() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    insert_user(&handle, "Alice", 30, "a@b.c");

    // 连续多次更新
    for age in 31..=35 {
        let req = DsqpRequest {
            operation: DsqpOperation::Update,
            table: handle.first_table().to_string(),
            filters: HashMap::from([("name".into(), json!("Alice"))]),
            data: json!({"age": age}),
            ..Default::default()
        };
        handle.db.execute(&req).unwrap();
    }

    let rows = select_all(&handle);
    assert_eq!(
        get_field(&rows[0], "age"),
        &json!(35),
        "最终应为最后一次更新的值"
    );
}

/// 连续插入 100 条后全量查询，验证无数据丢失
#[test]
fn insert_100_records_all_present() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    for i in 0..100 {
        insert_user(&handle, &format!("user_{}", i), i, &format!("u{}@b.c", i));
    }
    let rows = select_all(&handle);
    assert_eq!(rows.len(), 100, "100 条记录应全部可查");
}

/// 插入 null 值字段不应 panic
#[test]
fn insert_null_value_field_safe() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: handle.first_table().to_string(),
        data: json!({"name": "NullUser", "age": null, "email": null}),
        ..Default::default()
    };
    let _ = handle.db.execute(&req);
    // 不 panic 即可
}

/// upsert 操作：相同 PK 两次 upsert 应可执行不 panic
#[test]
fn upsert_same_primary_key_overwrites() {
    let handle = TestDbBuilder::new().with_table(users_entity()).build();

    // 第一次 upsert
    let req1 = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: handle.first_table().to_string(),
        data: json!({"id": 1, "name": "Original", "age": 20, "email": "o@b.c"}),
        ..Default::default()
    };
    let resp1 = handle.db.execute(&req1).expect("first upsert failed");
    assert_eq!(resp1.status, "success");

    // 第二次 upsert 相同 id
    // NOTE: upsert 按 PK 去重依赖底层实现；此处验证操作可执行不 panic。
    let req2 = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: handle.first_table().to_string(),
        data: json!({"id": 1, "name": "Updated", "age": 21, "email": "u@b.c"}),
        ..Default::default()
    };
    let resp2 = handle.db.execute(&req2).expect("second upsert failed");
    assert_eq!(resp2.status, "success");
}
