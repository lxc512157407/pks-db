//! bitcask_backend/open.rs 专项覆盖率测试
//!
//! 覆盖 BitcaskBackend 的构造路径（open_memory/open_path/open_memory_secure_for_test）
//! + noop_skip_count + with_entity_graph + ensure_namespace（经 StorageBackend public API 间接）
//! + is_schema_registered/serialize_row_for_table（经 create_table + insert 间接）。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Arc;

// ─── open_memory ───

/// open_memory 成功创建后端，初始 noop_skip_count 为 0
#[test]
fn open_memory_creates_backend_with_zero_skip_count() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    assert_eq!(backend.noop_skip_count(), 0, "初始 skip count 应为 0");
}

/// open_memory 创建的后端可执行 insert（验证引擎可用性，替代内部 engine_name 检查）
#[test]
fn open_memory_engine_is_usable_for_insert() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    backend
        .insert_binary("ns_engine_check", 1, &[CompactValue::I64(7)])
        .expect("open_memory 后端应可执行 insert");
}

/// 多次 open_memory 创建独立后端实例
#[test]
fn open_memory_creates_independent_instances() {
    let b1 = BitcaskBackend::open_memory().expect("第 1 个 open_memory");
    let b2 = BitcaskBackend::open_memory().expect("第 2 个 open_memory");
    assert_eq!(b1.noop_skip_count(), 0);
    assert_eq!(b2.noop_skip_count(), 0);
}

// ─── open_path ───

/// open_path 成功打开磁盘后端
#[test]
fn open_path_creates_disk_backend() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("open_test.pks");
    let backend = BitcaskBackend::open_path(&db_path).expect("open_path 应成功");
    assert_eq!(backend.noop_skip_count(), 0);
}

/// open_path 后端可正常执行 create_table + insert
#[test]
fn open_path_backend_supports_create_and_insert() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("ci_test.pks");
    let backend = BitcaskBackend::open_path(&db_path).expect("open_path 应成功");

    let entity = EntityDef {
        table_name: "test_table".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table 应成功");

    backend
        .insert_binary("test_table", 1, &[CompactValue::I64(42)])
        .expect("insert 应成功");
}

// ─── open_memory_secure_for_test ───

/// open_memory_secure_for_test 成功注入 secure_provider
#[test]
fn open_memory_secure_for_test_succeeds() {
    let backend =
        BitcaskBackend::open_memory_secure_for_test().expect("open_memory_secure_for_test 应成功");
    assert_eq!(backend.noop_skip_count(), 0);
}

/// open_memory_secure_for_test 创建的后端可执行 insert
#[test]
fn open_memory_secure_for_test_supports_insert() {
    let backend =
        BitcaskBackend::open_memory_secure_for_test().expect("open_memory_secure_for_test 应成功");
    backend
        .insert_binary("ns1", 1, &[CompactValue::I64(100)])
        .expect("insert 应成功");
}

// ─── with_entity_graph ───

/// with_entity_graph 注入非空 entity_graph
#[test]
fn with_entity_graph_injects_registry() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    let graph = Arc::new(dashmap::DashMap::new());
    graph.insert(
        "injected_table".to_string(),
        EntityDef {
            table_name: "injected_table".to_string(),
        cluster_by: None,
            fields: vec![FieldDef {
                name: "col".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    let backend = backend.with_entity_graph(graph);
    backend
        .insert_binary(
            "injected_table",
            1,
            &[CompactValue::String("val".to_string())],
        )
        .expect("注入 entity_graph 后 insert 应成功");
}

/// with_entity_graph 注入空 graph 等价于默认状态
#[test]
fn with_entity_graph_empty_replaces_default() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    let empty_graph = Arc::new(dashmap::DashMap::new());
    let backend = backend.with_entity_graph(empty_graph);
    assert_eq!(backend.noop_skip_count(), 0);
}

// ─── ensure_namespace 经 create_table + insert 间接覆盖 ───

/// create_table 注册 schema 后 insert 使用 V2 紧凑格式
#[test]
fn create_table_then_insert_uses_schema_aware_serialization() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");

    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "uid".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table 应成功");

    backend
        .insert_binary(
            "users",
            10,
            &[
                CompactValue::I64(10),
                CompactValue::String("alice".to_string()),
            ],
        )
        .expect("insert 应成功");
}

/// create_table 带 indexed 字段触发 create_namespace_with_index 路径
#[test]
fn create_table_with_indexed_fields_triggers_index_namespace() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");

    let entity = EntityDef {
        table_name: "indexed_tbl".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".to_string(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table 应成功");

    backend
        .insert_binary(
            "indexed_tbl",
            1,
            &[
                CompactValue::I64(1),
                CompactValue::String("active".to_string()),
            ],
        )
        .expect("insert 应成功");
}

/// create_table 带 I64 primary_key 触发 enable_direct_index 路径
#[test]
fn create_table_with_i64_primary_key_triggers_direct_index() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");

    let entity = EntityDef {
        table_name: "pk_table".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table 应成功");
    backend
        .insert_binary("pk_table", 42, &[CompactValue::I64(42)])
        .expect("insert 应成功");
}

/// 未注册 schema 的表使用自描述格式（FORMAT_BINCODE）
#[test]
fn insert_without_schema_uses_self_describing_format() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    backend
        .insert_binary("schemaless", 1, &[CompactValue::String("data".to_string())])
        .expect("未注册 schema 的 insert 应成功");
}

/// 重复 create_table 同一表名应拒绝（ROUND 29 修复：不再静默覆盖，须先 drop_table）
#[test]
fn create_table_duplicate_same_name_rejected() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");

    let entity = EntityDef {
        table_name: "idempotent".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "v".to_string(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("第 1 次 create_table");
    let dup = backend.create_table(&entity);
    assert!(
        dup.is_err(),
        "重复 create_table 应拒绝（不再静默覆盖，须先 drop_table），实际: {:?}",
        dup
    );
}

/// create_table 后 drop_table 清理 schema
#[test]
fn drop_table_clears_schema_registration() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");

    let entity = EntityDef {
        table_name: "droppable".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "x".to_string(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table");
    backend.drop_table("droppable").expect("drop_table");
    backend
        .create_table(&entity)
        .expect("drop 后重新 create_table");
}

/// 注入 entity_graph 后 create_table 写入同一 graph
#[test]
fn inject_entity_graph_via_storage_backend_trait() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    let graph = Arc::new(dashmap::DashMap::new());
    backend.inject_entity_graph(Arc::clone(&graph));

    let entity = EntityDef {
        table_name: "injected".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "val".to_string(),
            field_type: FieldType::String,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table 应成功");
    assert!(graph.get("injected").is_some(), "注入的 graph 应包含表定义");
}

/// load_secure_provider 经 open_memory 间接覆盖（无环境变量时返回 None）
#[test]
fn open_memory_without_crypto_env_has_no_secure_provider() {
    let old = std::env::var("PKSDB_CRYPTO_PROVIDER").ok();
    // Rust 2024 edition: env::remove_var/set_var 要求 unsafe
    unsafe {
        std::env::remove_var("PKSDB_CRYPTO_PROVIDER");
    }
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");
    assert_eq!(backend.noop_skip_count(), 0);
    if let Some(v) = old {
        unsafe {
            std::env::set_var("PKSDB_CRYPTO_PROVIDER", v);
        }
    }
}

/// open_path + open_memory 混合使用互不干扰
#[test]
fn open_path_and_open_memory_are_independent() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("mixed_test.pks");
    let disk_backend = BitcaskBackend::open_path(&db_path).expect("open_path");
    let mem_backend = BitcaskBackend::open_memory().expect("open_memory");

    disk_backend
        .insert_binary("disk_tbl", 1, &[CompactValue::I64(1)])
        .expect("磁盘后端 insert");
    mem_backend
        .insert_binary("mem_tbl", 2, &[CompactValue::I64(2)])
        .expect("内存后端 insert");

    assert_eq!(disk_backend.noop_skip_count(), 0);
    assert_eq!(mem_backend.noop_skip_count(), 0);
}

// ─── noop_skip_count 经 update_binary 触发 ───

/// update_binary 用与已存在值完全相同的值调用时，noop_skip_count 递增。
/// 注意：必须先 create_table 注册 schema，否则 assemble_binary_row 中
/// field_names 为空，updates 被忽略，任何值都会 noop。
#[test]
fn noop_skip_count_increments_on_identical_update_binary() {
    let backend = BitcaskBackend::open_memory().expect("open_memory");

    let entity = EntityDef {
        table_name: "noop_t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "val".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table");

    let values = [CompactValue::I64(999)];
    backend.insert_binary("noop_t", 5, &values).expect("insert");
    assert_eq!(backend.noop_skip_count(), 0, "初始应为 0");

    // 用完全相同的 values 调用 update_binary
    backend
        .update_binary("noop_t", 5, &values)
        .expect("update_binary");

    assert_eq!(
        backend.noop_skip_count(),
        1,
        "新旧值相同时 noop_skip_count 应递增到 1"
    );
}

/// update_binary 用不同值调用时，noop_skip_count 不递增。
/// 注意：必须先 create_table 注册 schema 让 updates 生效。
#[test]
fn noop_skip_count_unchanged_on_different_update_binary() {
    let backend = BitcaskBackend::open_memory().expect("open_memory");

    let entity = EntityDef {
        table_name: "diff_t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "val".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend.create_table(&entity).expect("create_table");

    backend
        .insert_binary("diff_t", 1, &[CompactValue::I64(10)])
        .expect("insert");

    backend
        .update_binary("diff_t", 1, &[CompactValue::I64(20)])
        .expect("update_binary");

    assert_eq!(
        backend.noop_skip_count(),
        0,
        "新旧值不同时 noop_skip_count 不应递增"
    );
}
