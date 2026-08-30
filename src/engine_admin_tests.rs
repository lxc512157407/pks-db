use super::*;
use crate::engine::PksDbBuilder;
use std::sync::Arc;

// =====================================================================
// 11. list_tables 列出表
// =====================================================================
#[test]
fn test_list_tables() {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_memory 自带空 entity_graph
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity_a = EntityDef {
        table_name: "alpha".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let entity_b = EntityDef {
        table_name: "beta".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity_a).expect("create alpha failed");
    db.create_table(entity_b).expect("create beta failed");

    let tables = db.list_tables();
    assert!(tables.contains(&"alpha".to_string()));
    assert!(tables.contains(&"beta".to_string()));
    // open_memory 幂等预注册内置系统表（__audit_log 等）——用户表精确 2 张，
    // 系统表只断存在 __audit_log（内置清单属实现细节，不锁全量）
    let user_tables: Vec<_> = tables.iter()
        .filter(|t| !t.starts_with("__") && !t.starts_with("_pks_"))
        .collect();
    assert_eq!(user_tables.len(), 2, "user tables should be exactly 2, got {tables:?}");
    assert!(tables.iter().any(|t| t == "__audit_log"), "builtin audit table missing");
    drop(guard);
}

// =====================================================================
// 12. cache_stats 缓存统计
// =====================================================================
#[test]
fn test_cache_stats() {
    let (db, _guard) = setup_memory_db();

    // 先清除缓存，确保从干净状态开始
    db.clear_cache();

    let stats = db.cache_stats();
    // 清空后 entries 应为 0
    assert_eq!(stats.entries, 0, "cache should be empty after clear");

    // 执行一次查询以填充缓存
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let _ = db.execute(&req);

    let stats_after = db.cache_stats();
    let _ = stats_after.entries;
    let _ = stats_after.total_hits;
}

// =====================================================================
// 13. clear_cache 清除缓存
// =====================================================================
#[test]
fn test_clear_cache() {
    let (db, _guard) = setup_memory_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let _ = db.execute(&req);

    db.clear_cache();
    let stats = db.cache_stats();
    assert_eq!(stats.entries, 0, "cache should be empty after clear_cache");
}

// =====================================================================
// 14. storage 获取存储后端
// =====================================================================
#[test]
fn test_storage() {
    let (db, _guard) = setup_memory_db();

    let backend = db.storage();
    let entity = EntityDef {
        table_name: "via_storage".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend
        .create_table(&entity)
        .expect("storage.create_table should work");

    let backend2 = db.storage();
    assert!(
        Arc::ptr_eq(&backend, &backend2),
        "multiple storage() calls should return same Arc"
    );
}

// =====================================================================
// 15. flush 刷盘
// =====================================================================
#[test]
fn test_flush() {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_path 自带空 entity_graph
    // Windows 兼容性：Bitcask 在临时目录会遇到 os error 5，改用 target/pks-test-dirs
    let base = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("pks-test-dirs");
    std::fs::create_dir_all(&base).expect("创建基目录失败");
    let dir = base.join(format!(
        "test_flush_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("创建测试目录失败");

    // 用 PAX 引擎避免 Windows Bitcask 权限问题（os error 5）
    let db = PksDbBuilder::persistent(&dir)
        .with_engine("pax")
        .build()
        .expect("open_path failed");

    let entity = EntityDef {
        table_name: "flush_test".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("create table failed");

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "flush_test".into(),
        data: json!({"id": 42}),
        ..Default::default()
    };
    super::exec_as_admin(&db, &req);

    db.flush().expect("flush should succeed");
    drop(guard);
}
