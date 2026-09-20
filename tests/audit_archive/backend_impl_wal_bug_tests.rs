//! pax_backend/backend_impl.rs WAL 持久化 bug 验证测试
//!
//! 核心验证：update_binary 的 WAL 记录修复后，崩溃恢复（WAL replay）能正确恢复更新。
//!
//! Bug：update_binary 原代码 `wal_append(table, key, PaxWalOp::Update(HashMap::new()))`
//! 写入空 HashMap 到 WAL，导致崩溃恢复时 `update_row(key, &empty_map)` 不恢复任何字段。
//! 修复：先 compact_values_to_map 转 HashMap，再 `wal_append(Update(values.clone()))`。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::StorageBackend;
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::CompactValue;
use serde_json::Value;
use std::collections::HashMap;

/// 构造测试 entity：users(id I64 PK, name String, age I64, salary F64, status String)
fn make_test_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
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
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
    }
}

/// 按 entity 字段顺序构造完整 CompactValue 数组
fn row_values(id: i64, name: &str, age: i64, salary: f64, status: &str) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(id),
        CompactValue::String(name.into()),
        CompactValue::I64(age),
        CompactValue::F64(salary),
        CompactValue::String(status.into()),
    ]
}

/// 从 Row 中按字段名提取值，转成 serde_json::Value 比较
fn field_val<'a>(row: &'a pks_db::storage::pks_backend::Row, name: &str) -> &'a CompactValue {
    let idx = row
        .field_names
        .iter()
        .position(|f| f == name)
        .unwrap_or_else(|| panic!("字段 {} 不存在", name));
    &row.values[idx]
}

/// **核心 bug 验证**：update_binary 后崩溃恢复（WAL replay），更新必须被恢复。
/// 修复前：WAL 写空 HashMap → replay 后 name 仍为 "old_name"（更新丢失）
/// 修复后：WAL 写实际 values → replay 后 name 为 "new_name"（更新恢复）
#[test]
fn update_binary_wal_replay_restores_update() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path();

    // Phase 1：写入 + 更新
    {
        let backend = PaxBackend::new_with_wal(dir).expect("创建 WAL 后端失败");
        backend.create_table(&make_test_entity()).expect("建表失败");

        // 插入初始行
        backend
            .insert_binary(
                "users",
                1,
                &row_values(1, "old_name", 20, 1000.0, "inactive"),
            )
            .expect("插入失败");

        // 更新行（触发 update_binary → WAL 记录）
        backend
            .update_binary("users", 1, &row_values(1, "new_name", 25, 2000.0, "active"))
            .expect("更新失败");
    }
    // backend drop 后 WAL 文件保留在 dir

    // Phase 2：重新打开 → WAL replay
    {
        let backend = PaxBackend::new_with_wal(dir).expect("重新创建 WAL 后端失败");
        backend.open(dir).expect("open 失败");

        let row = backend
            .get("users", 1)
            .expect("查询失败")
            .expect("WAL replay 后应存在 key=1");

        // 验证更新被恢复（修复前这里会是 "old_name"）
        assert_eq!(
            field_val(&row, "name"),
            &CompactValue::String("new_name".into()),
            "WAL replay 后 name 应为 new_name（修复前为 old_name，更新丢失）"
        );
    }
}

/// 对照组：insert_binary 的 WAL replay 正确恢复插入（验证测试基础设施有效）。
#[test]
fn insert_binary_wal_replay_restores_insert() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path();

    {
        let backend = PaxBackend::new_with_wal(dir).expect("创建 WAL 后端失败");
        backend.create_table(&make_test_entity()).expect("建表失败");
        backend
            .insert_binary("users", 1, &row_values(1, "alice", 30, 5000.0, "active"))
            .expect("插入失败");
    }

    {
        let backend = PaxBackend::new_with_wal(dir).expect("重新创建失败");
        backend.open(dir).expect("open 失败");

        let row = backend
            .get("users", 1)
            .expect("查询失败")
            .expect("应存在 key=1");

        assert_eq!(
            field_val(&row, "name"),
            &CompactValue::String("alice".into()),
            "insert WAL replay 应恢复 name"
        );
    }
}

/// 对照组：update（HashMap 版本）的 WAL replay 正确恢复更新。
/// 对比 update_binary 的修复——两者应行为一致。
#[test]
fn update_hashmap_wal_replay_restores_update() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path();

    {
        let backend = PaxBackend::new_with_wal(dir).expect("创建 WAL 后端失败");
        backend.create_table(&make_test_entity()).expect("建表失败");
        backend
            .insert_binary("users", 1, &row_values(1, "before", 20, 1000.0, "x"))
            .expect("插入失败");

        let mut updates = HashMap::new();
        updates.insert("name".into(), Value::String("after".into()));
        backend.update("users", 1, updates).expect("更新失败");
    }

    {
        let backend = PaxBackend::new_with_wal(dir).expect("重新创建失败");
        backend.open(dir).expect("open 失败");

        let row = backend.get("users", 1).expect("查询失败").expect("应存在");
        assert_eq!(
            field_val(&row, "name"),
            &CompactValue::String("after".into()),
            "update HashMap 版本的 WAL replay 应恢复更新"
        );
    }
}

/// 内存模式（无持久化）update_binary 直接生效（对照，不涉及 WAL replay）。
#[test]
fn update_binary_in_memory_works_directly() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).expect("建表失败");

    backend
        .insert_binary("users", 1, &row_values(1, "old", 20, 1000.0, "x"))
        .expect("插入失败");
    backend
        .update_binary("users", 1, &row_values(1, "new", 25, 2000.0, "y"))
        .expect("更新失败");

    let row = backend.get("users", 1).expect("查询失败").expect("应存在");
    assert_eq!(
        field_val(&row, "name"),
        &CompactValue::String("new".into()),
        "内存模式 update_binary 应直接生效"
    );
}

/// delete 后 WAL replay 应恢复删除。
#[test]
fn delete_wal_replay_restores_delete() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path();

    {
        let backend = PaxBackend::new_with_wal(dir).expect("创建失败");
        backend.create_table(&make_test_entity()).expect("建表失败");
        backend
            .insert_binary("users", 1, &row_values(1, "to_delete", 20, 1000.0, "x"))
            .expect("插入失败");
        backend.delete_binary("users", 1).expect("删除失败");
    }

    {
        let backend = PaxBackend::new_with_wal(dir).expect("重新创建失败");
        backend.open(dir).expect("open 失败");
        let row = backend.get("users", 1).expect("查询失败");
        assert!(row.is_none(), "WAL replay 后删除的行不应存在");
    }
}
