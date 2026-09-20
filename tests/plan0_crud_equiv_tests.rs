#![allow(clippy::cognitive_complexity)]
//! Plan 0 / S0.7 CRUD 等价验证测试
//!
//! 本文件验证 `docs/feature-inventory/crud.md` 中标注 "⚠️ 需等价验证" 的 10 个功能点，
//! 以及审核者补充的 7 个场景。
//!
//! ## 等价验证点（CRUD-01 ~ CRUD-15）
//! - CRUD-01/02: PksBackend::new() / open_memory() → 当前 PksDb::open_memory()
//! - CRUD-03:    open_path() → PksDb::open_path() 持久化打开
//! - CRUD-04:    insert_binary() 二进制插入
//! - CRUD-05:    insert_many_binary() 批量二进制插入
//! - CRUD-08:    get_raw() 获取原始字节
//! - CRUD-10:    update_binary() 二进制更新
//! - CRUD-12:    update_atomic() 事务内原子更新
//! - CRUD-13:    delete_binary() 二进制删除
//! - CRUD-15:    scan_raw() 原始扫描
//!
//! ## 审核者补充场景
//! 1. 二进制 API 与 JSON API 的行为等价
//! 2. get_raw / scan_raw 的字节格式稳定性与错误输入处理
//! 3. count 在插入、重复 key、删除、rollback 后的准确性
//! 4. flush 后重新打开仍能读取
//! 5. eval_filter_op 所有比较符、类型不匹配、null、空字符串、NaN/Inf
//! 6. apply_update_operation_to_value 所有操作符、类型冲突、缺失字段
//! 7. parse_snapshot_key 包含冒号的 table name

use pks_db::PksDb;
use pks_db::PksResult;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{FilterOp, UpdateOperation};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::utils::{
    apply_update_operation_to_value, eval_filter_op, parse_snapshot_key,
};
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};

use serde_json::json;
use std::collections::HashMap;

// ========================================================================
// 辅助函数
// ========================================================================

/// 构建标准用户实体（id + name + age），table_name 由调用方指定以避免全局注册冲突
fn make_user_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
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
        ],
        ..Default::default()
    }
}

/// 创建内存 BitcaskBackend 并注册指定表名的用户实体
/// 注入 entity_graph 是为了修复 P4.R1 根因：storage 层的 get_field_names /
/// deserialize_row_with_graph 依赖 entity_graph 才能读到字段定义。若不注入，
/// create_table 仅创建命名空间，字段 schema 在存储层不可见，get/update 等
/// 依赖字段名查找的操作会走错路径。
fn make_backend(table: &str) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    let entity = make_user_entity(table);
    // 先注入空 graph 再 create_table：create 的防覆盖检查会拒绝已存在的表，
    // 而旧写法"先塞 entity 再注入再 create"等于自己预注册后又被自己拒绝。
    // create_table 内部会把 entity 注册进注入的 graph（P4.R1 同步语义）。
    let entity_graph = std::sync::Arc::new(dashmap::DashMap::new());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).expect("建表失败");
    backend
}

/// 构建一行用户的 CompactValue 列表（按 id/name/age 顺序）
fn user_values(name: &str, age: i64) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(0), // id 占位，实际 key 由 insert 参数指定
        CompactValue::String(name.into()),
        CompactValue::I64(age),
    ]
}

// ========================================================================
// 第一部分：等价验证点（CRUD-01 ~ CRUD-15）
// ========================================================================

/// CRUD-01/02：验证 PksDb::open_memory() 创建的内存后端能正常 CRUD。
/// 原始 API 为 PksBackend::new() / open_memory()，
/// 当前迁移到 PksDb::open_memory()，行为应等价。
#[test]
fn pksdb_open_memory_supports_full_crud_cycle() {
    // Arrange — 通过 PksDb 高层入口创建内存数据库
    let db = PksDb::open_memory().expect("PksDb::open_memory 失败");
    let storage = db.storage();
    // 注入实例级 entity_graph，使存储层能按字段定义反序列化（P4.R1 根因修复）
    let entity = make_user_entity("equiv_users_01");
    // 先注入空 graph 再 create（create 自注册 schema；预插入会被防覆盖检查拒绝）
    let entity_graph = std::sync::Arc::new(dashmap::DashMap::new());
    storage.inject_entity_graph(entity_graph);
    storage.create_table(&entity).expect("建表失败");

    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("alice".into()),
        CompactValue::I64(30),
    ];

    // Act — 插入并读取
    storage
        .insert_binary("equiv_users_01", 1, &values)
        .expect("insert_binary 失败");
    let row = storage
        .get("equiv_users_01", 1)
        .expect("get 失败")
        .expect("行应存在");

    // Assert — 字段值精确匹配
    assert_eq!(row.key, 1, "key 应为 1");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("alice".into()),
        "name 字段值不匹配"
    );
}

/// CRUD-03：验证 PksDb::open_path() 打开持久化数据库后能正常 CRUD。
/// 原始 API 为 open_path(path)，当前由 PksDb::open_path() 承接。
#[test]
fn pksdb_open_path_creates_persistent_database() {
    // Arrange — 临时目录
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_path = dir.path().join("pksdb_data");

    // Act — 通过持久化路径打开
    let db = PksDb::open_path(&data_path).expect("PksDb::open_path 失败");
    let storage = db.storage();
    // 注入实例级 entity_graph，使存储层能按字段定义反序列化（P4.R1 根因修复）
    let entity = make_user_entity("equiv_persist_03");
    let entity_graph = std::sync::Arc::new(dashmap::DashMap::new());
    storage.inject_entity_graph(entity_graph);
    storage.create_table(&entity).expect("建表失败");

    let values = vec![
        CompactValue::I64(10),
        CompactValue::String("bob".into()),
        CompactValue::I64(25),
    ];
    storage
        .insert_binary("equiv_persist_03", 10, &values)
        .expect("insert_binary 失败");

    // Assert — 能读回刚写入的数据
    let row = storage
        .get("equiv_persist_03", 10)
        .expect("get 失败")
        .expect("行应存在");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("bob".into()),
    );
}

/// CRUD-04：验证 insert_binary() 二进制插入后能通过 get() 读回正确值。
#[test]
fn insert_binary_stores_compact_values_correctly() {
    // Arrange
    let backend = make_backend("bin_insert_04");

    // Act
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("charlie".into()),
        CompactValue::I64(42),
    ];
    backend
        .insert_binary("bin_insert_04", 1, &values)
        .expect("insert_binary 失败");

    // Assert
    let row = backend
        .get("bin_insert_04", 1)
        .expect("get 失败")
        .expect("行应存在");
    assert_eq!(row.key, 1);
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("charlie".into()),
        "name 值不匹配"
    );
    assert_eq!(
        *row.get("age").expect("age 字段应存在"),
        CompactValue::I64(42),
        "age 值不匹配"
    );
}

/// CRUD-05：验证 insert_many_binary() 批量插入后能读回全部行。
#[test]
fn insert_many_binary_stores_batch_correctly() {
    // Arrange
    let backend = make_backend("bin_batch_05");

    let row1 = user_values("alice", 30);
    let row2 = user_values("bob", 25);
    let row3 = user_values("carol", 35);
    let rows: Vec<(i64, &[CompactValue])> = vec![(1, &row1), (2, &row2), (3, &row3)];

    // Act
    backend
        .insert_many_binary("bin_batch_05", &rows)
        .expect("insert_many_binary 失败");

    // Assert — 三行全部可读
    for (key, expected_name, expected_age) in [(1, "alice", 30), (2, "bob", 25), (3, "carol", 35)] {
        let row = backend
            .get("bin_batch_05", key)
            .expect("get 失败")
            .expect("行应存在");
        assert_eq!(
            *row.get("name").expect("name 字段应存在"),
            CompactValue::String(expected_name.into()),
            "key={} 的 name 不匹配",
            key
        );
        assert_eq!(
            *row.get("age").expect("age 字段应存在"),
            CompactValue::I64(expected_age),
            "key={} 的 age 不匹配",
            key
        );
    }
}

/// CRUD-08：验证 get_raw() 返回非空字节，且同一数据多次读取结果稳定。
#[test]
fn get_raw_returns_stable_persisted_bytes() {
    // Arrange
    let backend = make_backend("bin_getraw_08");
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("dave".into()),
        CompactValue::I64(50),
    ];
    backend
        .insert_binary("bin_getraw_08", 1, &values)
        .expect("insert_binary 失败");

    // Act — 两次读取原始字节
    let raw1 = backend
        .get_raw("bin_getraw_08", 1)
        .expect("get_raw 失败")
        .expect("原始字节应存在");
    let raw2 = backend
        .get_raw("bin_getraw_08", 1)
        .expect("get_raw 第二次失败")
        .expect("原始字节应存在");

    // Assert — 非空且稳定
    assert!(!raw1.is_empty(), "原始字节不应为空");
    assert_eq!(
        raw1.as_slice(),
        raw2.as_slice(),
        "同一数据两次 get_raw 结果应完全一致"
    );
}

/// CRUD-10：验证 update_binary() 用新值覆盖字段后能读回更新后的值。
#[test]
fn update_binary_overwrites_field_values() {
    // Arrange — 先插入初始行
    let backend = make_backend("bin_update_10");
    let initial = vec![
        CompactValue::I64(1),
        CompactValue::String("eve".into()),
        CompactValue::I64(20),
    ];
    backend
        .insert_binary("bin_update_10", 1, &initial)
        .expect("初始 insert_binary 失败");

    // Act — 二进制更新：改 name 和 age
    let updates = vec![
        CompactValue::I64(1),
        CompactValue::String("eve_updated".into()),
        CompactValue::I64(21),
    ];
    backend
        .update_binary("bin_update_10", 1, &updates)
        .expect("update_binary 失败");

    // Assert
    let row = backend
        .get("bin_update_10", 1)
        .expect("get 失败")
        .expect("行应存在");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("eve_updated".into()),
        "update_binary 后 name 应已更新"
    );
    assert_eq!(
        *row.get("age").expect("age 字段应存在"),
        CompactValue::I64(21),
        "update_binary 后 age 应已更新"
    );
}

/// CRUD-12：验证 update_atomic() 能对数值字段执行 $inc 原子递增。
#[test]
fn update_atomic_applies_increment_operations() {
    // Arrange — 插入初始余额
    let backend = make_backend("bin_atomic_12");
    let mut initial = HashMap::new();
    initial.insert("id".to_string(), json!(1));
    initial.insert("name".to_string(), json!("frank"));
    initial.insert("age".to_string(), json!(30));
    backend
        .insert("bin_atomic_12", 1, initial)
        .expect("初始 insert 失败");

    // Act — 原子递增 age
    let mut atomic_ops = HashMap::new();
    atomic_ops.insert("age".to_string(), json!({"$inc": null}));
    backend
        .update_atomic("bin_atomic_12", 1, &atomic_ops)
        .expect("update_atomic $inc 失败");

    // Assert — age 从 30 变为 31
    let row = backend
        .get("bin_atomic_12", 1)
        .expect("get 失败")
        .expect("行应存在");
    let age = row.get("age").expect("age 字段应存在");
    assert!(
        (age.as_f64().unwrap_or(-999.0) - 31.0).abs() < f64::EPSILON,
        "$inc 后 age 应为 31，实际为 {:?}",
        age
    );
}

/// CRUD-13：验证 delete_binary() 删除后 get() 返回 None。
#[test]
fn delete_binary_removes_row_from_store() {
    // Arrange
    let backend = make_backend("bin_delete_13");
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("grace".into()),
        CompactValue::I64(28),
    ];
    backend
        .insert_binary("bin_delete_13", 1, &values)
        .expect("insert_binary 失败");

    // Act
    backend
        .delete_binary("bin_delete_13", 1)
        .expect("delete_binary 失败");

    // Assert
    let result = backend.get("bin_delete_13", 1).expect("get 不应报错");
    assert!(result.is_none(), "删除后 get 应返回 None");
}

/// CRUD-15：验证 scan_raw() 返回全部行的 (key, bytes) 对。
#[test]
fn scan_raw_returns_all_rows_as_bytes() {
    // Arrange
    let backend = make_backend("bin_scanraw_15");
    let row1 = user_values("alice", 30);
    let row2 = user_values("bob", 25);
    let rows: Vec<(i64, &[CompactValue])> = vec![(1, &row1), (2, &row2)];
    backend
        .insert_many_binary("bin_scanraw_15", &rows)
        .expect("insert_many_binary 失败");

    // Act
    let scanned = backend.scan_raw("bin_scanraw_15").expect("scan_raw 失败");

    // Assert — 两行且每行字节非空
    assert_eq!(scanned.len(), 2, "scan_raw 应返回 2 行");
    let keys: Vec<i64> = scanned.iter().map(|(k, _)| *k).collect();
    assert!(keys.contains(&1), "应包含 key=1");
    assert!(keys.contains(&2), "应包含 key=2");
    for (_, bytes) in &scanned {
        assert!(!bytes.is_empty(), "每行的原始字节不应为空");
    }
}

// ========================================================================
// 第二部分：审核者补充场景
// ========================================================================

// ---- 场景 1：二进制 API 与 JSON API 的行为等价 ----

/// 验证对同一条记录，二进制插入与 JSON 插入产生可互换的读取结果。
#[test]
fn binary_and_json_apis_produce_equivalent_rows() {
    // Arrange
    let backend = make_backend("equiv_json_bin");
    let binary_values = vec![
        CompactValue::I64(1),
        CompactValue::String("hex".into()),
        CompactValue::I64(33),
    ];

    let mut json_values = HashMap::new();
    json_values.insert("id".to_string(), json!(2));
    json_values.insert("name".to_string(), json!("ivy"));
    json_values.insert("age".to_string(), json!(44));

    // Act — 分别用二进制和 JSON 插入不同 key
    backend
        .insert_binary("equiv_json_bin", 1, &binary_values)
        .expect("insert_binary 失败");
    backend
        .insert("equiv_json_bin", 2, json_values)
        .expect("JSON insert 失败");

    // Assert — 两种路径写入的数据都能通过统一的 get() 读回
    let row_bin = backend
        .get("equiv_json_bin", 1)
        .expect("get binary 行失败")
        .expect("binary 行应存在");
    let row_json = backend
        .get("equiv_json_bin", 2)
        .expect("get json 行失败")
        .expect("json 行应存在");

    assert_eq!(
        *row_bin.get("name").expect("name 字段应存在"),
        CompactValue::String("hex".into()),
    );
    assert_eq!(
        *row_json.get("name").expect("name 字段应存在"),
        CompactValue::String("ivy".into()),
    );
}

// ---- 场景 2：get_raw / scan_raw 的错误输入处理 ----

/// 验证 get_raw 对不存在的 key 返回 None（不 panic），scan_raw 对空表返回空 Vec。
#[test]
fn get_raw_and_scan_raw_handle_missing_keys_gracefully() {
    // Arrange
    let backend = make_backend("equiv_raw_missing");

    // Act & Assert — get_raw 对不存在的 key
    let missing_raw = backend
        .get_raw("equiv_raw_missing", 999)
        .expect("get_raw 对缺失 key 不应报错");
    assert!(missing_raw.is_none(), "不存在的 key 的 get_raw 应返回 None");

    // Act & Assert — scan_raw 对空表
    let empty_scan = backend
        .scan_raw("equiv_raw_missing")
        .expect("scan_raw 对空表不应报错");
    assert!(empty_scan.is_empty(), "空表的 scan_raw 应返回空 Vec");
}

// ---- 场景 3：count 在插入、重复 key、删除、rollback 后的准确性 ----

/// 验证 count 在各种 CRUD 操作后的数值准确性。
#[test]
fn count_tracks_insert_duplicate_delete_and_rollback() {
    // Arrange
    let backend = make_backend("equiv_count");

    // 初始 count = 0
    assert_eq!(
        backend.count("equiv_count").expect("初始 count 失败"),
        0,
        "空表 count 应为 0"
    );

    // Act 1 — 插入两行
    let row1 = user_values("a", 1);
    let row2 = user_values("b", 2);
    let rows: Vec<(i64, &[CompactValue])> = vec![(1, &row1), (2, &row2)];
    backend
        .insert_many_binary("equiv_count", &rows)
        .expect("批量插入失败");

    // Assert 1 — count = 2
    assert_eq!(
        backend.count("equiv_count").expect("插入后 count 失败"),
        2,
        "插入 2 行后 count 应为 2"
    );

    // Act 2 — 重复 key 插入（覆盖）
    let row1_overwrite = user_values("a_updated", 10);
    backend
        .insert_binary("equiv_count", 1, &row1_overwrite)
        .expect("重复 key 插入失败");

    // Assert 2 — count 仍为 2（覆盖不新增行）
    assert_eq!(
        backend
            .count("equiv_count")
            .expect("重复 key 后 count 失败"),
        2,
        "重复 key 覆盖后 count 应仍为 2"
    );

    // Act 3 — 删除一行
    backend
        .delete_binary("equiv_count", 2)
        .expect("delete_binary 失败");

    // Assert 3 — count = 1
    assert_eq!(
        backend.count("equiv_count").expect("删除后 count 失败"),
        1,
        "删除 1 行后 count 应为 1"
    );

    // Act 4 — 事务内插入再 rollback
    backend.begin("tx_rollback").expect("begin 失败");
    let row3 = user_values("c", 3);
    pks_db::storage::pks_backend::StorageBackend::insert_binary_with_txn(
        &backend,
        "equiv_count",
        3,
        &row3,
        Some("tx_rollback"),
    )
    .expect("事务内 insert_binary_with_txn 失败");
    backend.rollback("tx_rollback").expect("rollback 失败");

    // Assert 4 — rollback 后 count 恢复为 1
    assert_eq!(
        backend
            .count("equiv_count")
            .expect("rollback 后 count 失败"),
        1,
        "rollback 插入后 count 应恢复为 1"
    );
}

// ---- 场景 4：flush 后重新打开仍能读取 ----

/// 验证 flush 持久化后，重新打开 backend 能读回全部数据。
#[test]
fn flush_and_reopen_preserves_all_data() -> PksResult<()> {
    // Arrange — 持久化目录
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_path = dir.path().join("flush_data");

    let row1 = user_values("alice", 30);
    let row2 = user_values("bob", 25);
    let rows: Vec<(i64, &[CompactValue])> = vec![(1, &row1), (2, &row2)];

    // 实例级 entity_graph：首开注入空表 + create 注册（reopen 侧靠磁盘 schema
    // 恢复或重复注入；预插入会被 create 的防覆盖检查拒绝——同 make_backend 修复）
    let entity = make_user_entity("equiv_flush");
    let entity_graph = std::sync::Arc::new(dashmap::DashMap::new());

    {
        let backend = BitcaskBackend::open_path(&data_path).expect("open_path 失败");
        backend.inject_entity_graph(entity_graph.clone());
        backend.create_table(&entity)?;
        backend.insert_many_binary("equiv_flush", &rows)?;

        // Act — flush 刷盘
        backend.flush().expect("flush 失败");
    }
    // backend drop 后数据应已持久化

    // Assert — 重新打开并验证
    let reopened = BitcaskBackend::open_path(&data_path).expect("重新 open_path 失败");
    // 注入首开注册过的 entity_graph（含 equiv_flush schema）；reopen 侧不再
    // create_table——schema 已在 graph 与磁盘（重复 create 会被防覆盖拒绝）
    reopened.inject_entity_graph(entity_graph);
    if !matches!(reopened.create_table(&entity), Ok(())) {
        // 个别路径磁盘 schema 未自动恢复时补注册（idempotent 容错）
        let _ = reopened.create_table(&entity);
    }

    let row = reopened
        .get("equiv_flush", 1)
        .expect("reopen 后 get 失败")
        .expect("key=1 应在 flush 后存活");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("alice".into()),
        "flush+reopen 后 name 应保持不变"
    );

    let count = reopened.count("equiv_flush").expect("reopen 后 count 失败");
    assert_eq!(count, 2, "flush+reopen 后应有 2 行数据");

    Ok(())
}

// ---- 场景 5：eval_filter_op 所有比较符、类型不匹配、null、NaN/Inf ----

/// 验证 eval_filter_op 对数值类型的全套比较操作符（Eq/Ne/Gt/Gte/Lt/Lte/Between）。
#[test]
fn eval_filter_op_numeric_comparisons_all_operators() {
    // Arrange — 一个数值类型的 CompactValue
    let val = CompactValue::I64(50);

    // Act & Assert — 逐个操作符精确断言
    assert!(
        eval_filter_op(&val, &FilterOp::Eq(json!(50))),
        "Eq(50) 对 I64(50) 应为 true"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Ne(json!(51))),
        "Ne(51) 对 I64(50) 应为 true"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Gt(49.0)),
        "Gt(49) 对 50 应为 true"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Gte(50.0)),
        "Gte(50) 对 50 应为 true"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Lt(51.0)),
        "Lt(51) 对 50 应为 true"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Lte(50.0)),
        "Lte(50) 对 50 应为 true"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Between(10.0, 100.0)),
        "Between(10,100) 对 50 应为 true"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Between(60.0, 100.0)),
        "Between(60,100) 对 50 应为 false"
    );
}

/// 验证 eval_filter_op 对类型不匹配、null、空字符串的处理。
#[test]
fn eval_filter_op_handles_type_mismatch_null_and_empty_string() {
    // Arrange — 字符串值
    let str_val = CompactValue::String("hello".into());
    let null_val = CompactValue::Null;
    let empty_str = CompactValue::String(String::new());

    // Act & Assert — 字符串值对数值比较符应返回 false（as_f64 返回 None）
    assert!(
        !eval_filter_op(&str_val, &FilterOp::Gt(0.0)),
        "字符串对 Gt 应为 false（类型不匹配）"
    );
    assert!(
        !eval_filter_op(&str_val, &FilterOp::Lt(0.0)),
        "字符串对 Lt 应为 false"
    );

    // null 值
    assert!(
        eval_filter_op(&null_val, &FilterOp::IsNull(true)),
        "IsNull(true) 对 Null 应为 true"
    );
    assert!(
        !eval_filter_op(&null_val, &FilterOp::IsNull(false)),
        "IsNull(false) 对 Null 应为 false"
    );
    assert!(
        eval_filter_op(&null_val, &FilterOp::Exists(false)),
        "Exists(false) 对 Null 应为 true"
    );

    // 空字符串
    assert!(
        eval_filter_op(&empty_str, &FilterOp::Eq(json!(""))),
        "Eq(\"\") 对空字符串应为 true"
    );
}

/// 验证 eval_filter_op 对 NaN 和 Infinity 的处理。
/// NaN 与任何数值比较都应返回 false；Infinity 大于任何有限数。
#[test]
fn eval_filter_op_handles_nan_and_infinity() {
    // Arrange
    let nan_val = CompactValue::F64(f64::NAN);
    let inf_val = CompactValue::F64(f64::INFINITY);
    let neg_inf_val = CompactValue::F64(f64::NEG_INFINITY);

    // Act & Assert — NaN 所有比较都为 false
    assert!(
        !eval_filter_op(&nan_val, &FilterOp::Gt(0.0)),
        "NaN 对 Gt(0) 应为 false"
    );
    assert!(
        !eval_filter_op(&nan_val, &FilterOp::Lt(0.0)),
        "NaN 对 Lt(0) 应为 false"
    );
    assert!(
        !eval_filter_op(&nan_val, &FilterOp::Eq(json!(0.0))),
        "NaN 对 Eq(0) 应为 false"
    );

    // Infinity
    assert!(
        eval_filter_op(&inf_val, &FilterOp::Gt(1e308)),
        "+Inf 对 Gt(1e308) 应为 true"
    );
    assert!(
        eval_filter_op(&neg_inf_val, &FilterOp::Lt(-1e308)),
        "-Inf 对 Lt(-1e308) 应为 true"
    );
}

// ---- 场景 6：apply_update_operation_to_value 所有操作符、类型冲突、缺失字段 ----

/// 验证 apply_update_operation_to_value 的算术操作符（Add/Sub/Mul/Div/Inc/Dec）。
#[test]
fn apply_update_operation_arithmetic_ops() -> PksResult<()> {
    // Arrange — 初始值 100.0
    let base = || CompactValue::F64(100.0);

    // Act & Assert — Add
    let mut v = base();
    apply_update_operation_to_value(&mut v, &UpdateOperation::Add(50.0))?;
    assert!(
        (v.as_f64().unwrap_or(-1.0) - 150.0).abs() < f64::EPSILON,
        "Add(50) 后应为 150"
    );

    // Sub
    let mut v = base();
    apply_update_operation_to_value(&mut v, &UpdateOperation::Sub(30.0))?;
    assert!(
        (v.as_f64().unwrap_or(-1.0) - 70.0).abs() < f64::EPSILON,
        "Sub(30) 后应为 70"
    );

    // Mul
    let mut v = base();
    apply_update_operation_to_value(&mut v, &UpdateOperation::Mul(2.0))?;
    assert!(
        (v.as_f64().unwrap_or(-1.0) - 200.0).abs() < f64::EPSILON,
        "Mul(2) 后应为 200"
    );

    // Div
    let mut v = base();
    apply_update_operation_to_value(&mut v, &UpdateOperation::Div(4.0))?;
    assert!(
        (v.as_f64().unwrap_or(-1.0) - 25.0).abs() < f64::EPSILON,
        "Div(4) 后应为 25"
    );

    // Inc
    let mut v = base();
    apply_update_operation_to_value(&mut v, &UpdateOperation::Inc)?;
    assert!(
        (v.as_f64().unwrap_or(-1.0) - 101.0).abs() < f64::EPSILON,
        "Inc 后应为 101"
    );

    // Dec
    let mut v = base();
    apply_update_operation_to_value(&mut v, &UpdateOperation::Dec)?;
    assert!(
        (v.as_f64().unwrap_or(-1.0) - 99.0).abs() < f64::EPSILON,
        "Dec 后应为 99"
    );

    Ok(())
}

/// 验证 apply_update_operation_to_value 的 Set/Unset 操作符及错误路径。
#[test]
fn apply_update_set_unset_and_error_paths() {
    // Arrange
    let mut v = CompactValue::I64(42);

    // Act & Assert — Set 替换值
    let result = apply_update_operation_to_value(&mut v, &UpdateOperation::Set(json!("hello")));
    assert!(result.is_ok(), "Set 不应报错");
    assert_eq!(
        v,
        CompactValue::String("hello".into()),
        "Set 后值应为字符串 hello"
    );

    // Unset 置 null
    let result = apply_update_operation_to_value(&mut v, &UpdateOperation::Unset);
    assert!(result.is_ok(), "Unset 不应报错");
    assert!(v.is_null(), "Unset 后值应为 Null");

    // Div by zero 应返回错误
    let mut num = CompactValue::F64(10.0);
    let result = apply_update_operation_to_value(&mut num, &UpdateOperation::Div(0.0));
    assert!(result.is_err(), "Div(0.0) 必须返回错误，禁止静默成功");

    // Sub 导致负值应返回明确错误，不能伪装成“不支持的原子操作类型”
    let mut small = CompactValue::F64(5.0);
    let result = apply_update_operation_to_value(&mut small, &UpdateOperation::Sub(10.0));
    let err = result.expect_err("Sub 导致负值必须返回错误");
    assert!(
        err.to_string().contains("must not be negative"),
        "Sub 负结果应返回明确的负数错误（i18n 英文化后），实际为 {err}"
    );

    // 类型冲突：对字符串执行 Add 应返回错误
    let mut str_val = CompactValue::String("text".into());
    let result = apply_update_operation_to_value(&mut str_val, &UpdateOperation::Add(1.0));
    assert!(result.is_err(), "对字符串执行 Add 应返回类型冲突错误");
}

// ---- 场景 7：parse_snapshot_key 包含冒号的 table name ----

/// 验证 parse_snapshot_key 对正常 key、含冒号的 table name、格式错误 key 的解析行为。
#[test]
fn parse_snapshot_key_handles_normal_and_colon_in_table_name() {
    // Act & Assert — 正常格式 "table:key"
    let (table, key) = parse_snapshot_key("users:42");
    assert_eq!(table, "users", "table 部分应为 users");
    assert_eq!(key, 42, "key 部分应为 42");

    // 边界：key 为 0
    let (table, key) = parse_snapshot_key("orders:0");
    assert_eq!(table, "orders");
    assert_eq!(key, 0, "key=0 应正确解析");

    // 边界：负数 key
    let (table, key) = parse_snapshot_key("items:-5");
    assert_eq!(table, "items");
    assert_eq!(key, -5, "负数 key 应正确解析");

    // 含冒号的 table name —— 当前实现用 split(':') 取 parts[1] 解析，
    // 因此 "my:table:42" 中 parts[1]="table" 无法 parse 为 i64，回退到 ("", 0)。
    // 这是已知行为边界：table name 含冒号会破坏解析，测试固化此行为以防止意外变更。
    let (table, key) = parse_snapshot_key("my:table:42");
    assert_eq!(
        table, "",
        "含冒号的 table name 会破坏解析，table 回退为空字符串"
    );
    assert_eq!(key, 0, "解析失败时 key 回退为 0");

    // 格式完全错误（无冒号）
    let (table, key) = parse_snapshot_key("invalid_no_colon");
    assert_eq!(table, "", "无冒号的 key 应回退 table 为空");
    assert_eq!(key, 0, "无冒号的 key 应回退 key 为 0");
}
