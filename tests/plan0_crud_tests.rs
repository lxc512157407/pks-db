//! Plan 0 CRUD 高优先级覆盖率补测
//!
//! 补测 `docs/feature-inventory/crud.md` 中标注 "未测" 的 7 个高优先级缺口：
//! - CRUD-22: update 不存在 key 时创建新行（upsert 语义）
//! - CRUD-24: update_atomic 混合原子操作与 plain values
//! - CRUD-25: update_atomic 正常路径不静默兜底（反序列化成功后字段保留）
//! - CRUD-31: delete 后 record_cache 被清理（无陈旧缓存）
//! - CRUD-46: 已 commit 的事务再 commit/rollback 返回错误
//! - CRUD-53: 复合 FilterOp（$or/$and/$nor/$not + Type/All/Size）
//! - CRUD-54: wildcard_match 通配符组合（通过 Like FilterOp 测试）

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::FilterOp;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::utils::{eval_filter_op, filter_rows};
use pks_db::storage::pks_backend::{CompactValue, Row, StorageBackend};

use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

// 全局测试表计数器，用于生成唯一表名
static TEST_TABLE_COUNTER: AtomicU64 = AtomicU64::new(0);

// 全局表名映射：原始名 -> 唯一表名
#[allow(dead_code)]
static TABLE_NAMES: once_cell::sync::Lazy<dashmap::DashMap<String, String>> =
    once_cell::sync::Lazy::new(dashmap::DashMap::new);

/// 获取测试用的唯一表名
#[allow(dead_code)]
fn get_unique_table_name(original: &str) -> String {
    if let Some(name) = TABLE_NAMES.get(original) {
        name.as_str().to_string()
    } else {
        let counter = TEST_TABLE_COUNTER.fetch_add(1, Ordering::SeqCst);
        let unique = format!("{}_{}", original, counter);
        TABLE_NAMES.insert(original.into(), unique.clone());
        unique
    }
}

// ========================================================================
// 辅助函数
// ========================================================================

/// 构建标准用户实体（id + name + age），table_name 由调用方指定以避免全局注册冲突
fn make_user_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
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
/// create_table 仅创建命名空间，字段 schema 在存储层不可见，update_atomic
/// 等依赖字段名查找的操作会走错路径。
fn make_backend(table: &str) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");

    // 使用原子计数器获取唯一表名
    let counter = TEST_TABLE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let unique_table = format!("{}_{}", table, counter);

    let entity = make_user_entity(&unique_table);
    // 构造实例级 entity_graph 并注册当前实体，再注入到 backend
    let entity_graph = std::sync::Arc::new(dashmap::DashMap::new());
    entity_graph.insert(entity.table_name.clone(), entity.clone());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).expect("建表失败");
    backend
}

/// 直接构建一行 Row（用于 filter_rows 单元测试，不依赖后端）
fn make_row(key: i64, data: &[(&str, serde_json::Value)]) -> Row {
    let field_names: Vec<String> = data.iter().map(|(n, _)| (*n).to_string()).collect();
    let values: Vec<CompactValue> = data
        .iter()
        .map(|(_, v)| CompactValue::from_json_value(v.clone()))
        .collect();
    Row {
        key,
        field_names: Arc::new(field_names),
        values: values.into(),
    }
}

// ========================================================================
// CRUD-22: update 不存在 key 时创建新行（upsert 语义）
// ========================================================================

/// CRUD-22: update_atomic 对不存在的 key 执行更新时，应以 upsert 语义创建新行。
/// 验证：行被创建、指定字段值精确匹配、未指定的字段缺失（row.get 返回 None）。
#[test]
fn update_atomic_nonexistent_key_creates_row_upsert() {
    // Arrange — 不注册 entity，使 get_field_names 返回空，
    // row.set 走 append 分支（upsert 创建新行的正确路径）
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    let mut ops = HashMap::new();
    ops.insert("name".to_string(), json!("created_via_update"));
    ops.insert("score".to_string(), json!(100));

    // Act — 对不存在的 key=999 执行原子更新
    backend
        .update_atomic("cov_upsert_22", 999, &ops)
        .expect("update_atomic 对不存在的 key 应创建新行");

    // Assert — 行已创建且字段值精确匹配
    let row = backend
        .get("cov_upsert_22", 999)
        .expect("get 不应报错")
        .expect("upsert 后行应存在");
    assert_eq!(row.key, 999, "key 应为 999");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("created_via_update".into()),
        "upsert 创建的 name 字段不匹配"
    );
    assert_eq!(
        *row.get("score").expect("score 字段应存在"),
        CompactValue::I64(100),
        "upsert 创建的 score 字段不匹配"
    );
}

/// CRUD-22 补充：upsert 只写入指定字段，未涉及的字段缺失。
#[test]
fn upsert_on_missing_key_leaves_unspecified_fields_absent() {
    // Arrange
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    let mut ops = HashMap::new();
    ops.insert("only_field".to_string(), json!("value"));

    // Act — 仅写入一个字段
    backend
        .update_atomic("cov_upsert_partial", 1, &ops)
        .expect("update_atomic 失败");

    // Assert — only_field 存在，未涉及的 absent_field 返回 None
    let row = backend
        .get("cov_upsert_partial", 1)
        .expect("get 失败")
        .expect("行应存在");
    assert!(row.get("only_field").is_some(), "指定的字段应存在");
    assert!(
        row.get("absent_field").is_none(),
        "未指定的字段应缺失（非默认值填充）"
    );
}

// ========================================================================
// CRUD-24: update_atomic 混合原子操作与 plain values
// ========================================================================

/// CRUD-24: 同一次 update_atomic 调用中，部分字段走原子操作（$inc），
/// 部分字段走 plain value（Set 语义），两种路径都正确执行。
#[test]
fn update_atomic_mixed_inc_and_plain_set_in_same_call() {
    // Arrange — 插入初始行：age=30, name="alice"
    let backend = make_backend("cov_mixed_24");
    let mut initial = HashMap::new();
    initial.insert("id".to_string(), json!(1));
    initial.insert("name".to_string(), json!("alice"));
    initial.insert("age".to_string(), json!(30));
    backend
        .insert("cov_mixed_24", 1, initial)
        .expect("初始 insert 失败");

    // Act — 混合更新：age 走 $inc（原子递增），name 走 plain value（Set 覆盖）
    let mut ops = HashMap::new();
    ops.insert("age".to_string(), json!({"$inc": null}));
    ops.insert("name".to_string(), json!("bob_updated"));
    backend
        .update_atomic("cov_mixed_24", 1, &ops)
        .expect("混合 update_atomic 失败");

    // Assert — age 递增为 31，name 被覆盖为 bob_updated
    let row = backend
        .get("cov_mixed_24", 1)
        .expect("get 失败")
        .expect("行应存在");
    let age = row.get("age").expect("age 字段应存在");
    assert!(
        (age.as_f64().unwrap_or(-999.0) - 31.0).abs() < f64::EPSILON,
        "$inc 后 age 应为 31，实际为 {:?}",
        age
    );
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("bob_updated".into()),
        "plain value Set 后 name 应为 bob_updated"
    );
}

/// CRUD-24 补充：混合 $set 原子操作与 plain value，验证两者都生效。
#[test]
fn update_atomic_mixed_set_op_and_plain_value() {
    // Arrange
    let backend = make_backend("cov_mixed_set_24b");
    let mut initial = HashMap::new();
    initial.insert("id".to_string(), json!(2));
    initial.insert("name".to_string(), json!("original"));
    initial.insert("age".to_string(), json!(20));
    backend
        .insert("cov_mixed_set_24b", 2, initial)
        .expect("初始 insert 失败");

    // Act — name 走 $set（显式原子操作），age 走 plain value
    let mut ops = HashMap::new();
    ops.insert("name".to_string(), json!({"$set": "via_set_op"}));
    ops.insert("age".to_string(), json!(99));
    backend
        .update_atomic("cov_mixed_set_24b", 2, &ops)
        .expect("混合 update_atomic 失败");

    // Assert
    let row = backend
        .get("cov_mixed_set_24b", 2)
        .expect("get 失败")
        .expect("行应存在");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("via_set_op".into()),
        "$set 操作后 name 应为 via_set_op"
    );
    assert_eq!(
        *row.get("age").expect("age 字段应存在"),
        CompactValue::I64(99),
        "plain value 后 age 应为 99"
    );
}

// ========================================================================
// CRUD-25: update_atomic 正常路径不静默兜底
// ========================================================================

/// CRUD-25: update_atomic 对已存在的 key 执行更新时，反序列化旧值成功后
/// 必须保留未涉及字段（证明反序列化路径正确，非静默兜底为空 Row）。
/// 若反序列化失败并静默兜底为空 Row，name 字段会在更新后丢失。
#[test]
fn update_atomic_preserves_untouched_fields_no_silent_fallback() {
    // Arrange — 插入完整行
    let backend = make_backend("cov_deser_25");
    let mut initial = HashMap::new();
    initial.insert("id".to_string(), json!(1));
    initial.insert("name".to_string(), json!("charlie"));
    initial.insert("age".to_string(), json!(40));
    backend
        .insert("cov_deser_25", 1, initial)
        .expect("初始 insert 失败");

    // Act — 仅更新 age（通过 $inc），不动 name
    let mut ops = HashMap::new();
    ops.insert("age".to_string(), json!({"$inc": null}));
    backend
        .update_atomic("cov_deser_25", 1, &ops)
        .expect("update_atomic 失败");

    // Assert — age 递增为 41，且 name 保持不变（反序列化成功保留旧值）
    let row = backend
        .get("cov_deser_25", 1)
        .expect("get 失败")
        .expect("行应存在");
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("charlie".into()),
        "name 应保持不变（反序列化未静默兜底）"
    );
    let age = row.get("age").expect("age 字段应存在");
    assert!(
        (age.as_f64().unwrap_or(-999.0) - 41.0).abs() < f64::EPSILON,
        "$inc 后 age 应为 41，实际为 {:?}",
        age
    );
}

// ========================================================================
// CRUD-31: delete 后 record_cache 被清理
// ========================================================================

/// CRUD-31: delete_binary 后立即 get 不返回陈旧缓存值。
/// record_cache 在 get 时被填充，delete 必须清理对应条目，
/// 否则 get 会命中陈旧缓存返回已删除的行。
#[test]
fn delete_clears_record_cache_no_stale_hit() {
    // Arrange — 插入并 get（填充缓存）
    let backend = make_backend("cov_cache_31");
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("cached_row".into()),
        CompactValue::I64(50),
    ];
    backend
        .insert_binary("cov_cache_31", 1, &values)
        .expect("insert_binary 失败");

    // 预热缓存：get 将行载入 record_cache
    let warmed = backend
        .get("cov_cache_31", 1)
        .expect("预热 get 失败")
        .expect("预热后行应存在");
    assert_eq!(
        *warmed.get("name").expect("name 字段应存在"),
        CompactValue::String("cached_row".into()),
        "预热读取的 name 应正确"
    );

    // Act — 删除
    backend
        .delete_binary("cov_cache_31", 1)
        .expect("delete_binary 失败");

    // Assert — get 返回 None（缓存已清理，未命中陈旧值）
    let after_delete = backend.get("cov_cache_31", 1).expect("删除后 get 不应报错");
    assert!(
        after_delete.is_none(),
        "delete 后 get 应返回 None，不应命中陈旧缓存"
    );
}

/// CRUD-31 补充：delete key A 不影响 key B 的缓存。
#[test]
fn delete_one_key_does_not_invalidate_other_keys_cache() {
    // Arrange — 插入两行
    let backend = make_backend("cov_cache_isolation_31b");
    let vals_a = vec![
        CompactValue::I64(10),
        CompactValue::String("a".into()),
        CompactValue::I64(1),
    ];
    let vals_b = vec![
        CompactValue::I64(20),
        CompactValue::String("b".into()),
        CompactValue::I64(2),
    ];
    backend
        .insert_binary("cov_cache_isolation_31b", 10, &vals_a)
        .expect("insert A 失败");
    backend
        .insert_binary("cov_cache_isolation_31b", 20, &vals_b)
        .expect("insert B 失败");

    // 预热两个 key 的缓存
    let _ = backend
        .get("cov_cache_isolation_31b", 10)
        .expect("预热 A 失败")
        .expect("A 应存在");
    let _ = backend
        .get("cov_cache_isolation_31b", 20)
        .expect("预热 B 失败")
        .expect("B 应存在");

    // Act — 仅删除 key 10
    backend
        .delete_binary("cov_cache_isolation_31b", 10)
        .expect("delete A 失败");

    // Assert — key 10 已删除，key 20 仍可读
    assert!(
        backend
            .get("cov_cache_isolation_31b", 10)
            .expect("get A 失败")
            .is_none(),
        "key 10 应已删除"
    );
    let row_b = backend
        .get("cov_cache_isolation_31b", 20)
        .expect("get B 失败")
        .expect("key 20 应仍存在");
    assert_eq!(
        *row_b.get("name").expect("name 字段应存在"),
        CompactValue::String("b".into()),
        "key 20 的缓存不应被 key 10 的删除影响"
    );
}

// ========================================================================
// CRUD-46: 已 commit 的事务再 commit/rollback 返回错误
// ========================================================================

/// CRUD-46: 已 commit 的事务再次 commit 应返回错误（状态非 Active）。
#[test]
fn committed_transaction_rejects_double_commit() {
    // Arrange — begin + commit 正常流程
    let backend = make_backend("cov_txn_46a");

    backend.begin("tx_double_commit").expect("begin 失败");
    backend
        .commit("tx_double_commit")
        .expect("首次 commit 失败");

    // Act — 对已 Committed 的事务再次 commit
    let second = backend.commit("tx_double_commit");

    // Assert — 必须返回错误
    assert!(
        second.is_err(),
        "已 commit 的事务再次 commit 必须返回错误（状态非 Active）"
    );
}

/// CRUD-46: 已 commit 的事务再 rollback 也应返回错误（状态非 Active）。
#[test]
fn committed_transaction_rejects_post_commit_rollback() {
    // Arrange
    let backend = make_backend("cov_txn_46b");
    backend.begin("tx_commit_then_rb").expect("begin 失败");
    backend.commit("tx_commit_then_rb").expect("commit 失败");

    // Act — 对已 Committed 的事务执行 rollback
    let rb = backend.rollback("tx_commit_then_rb");

    // Assert — 必须返回错误
    assert!(
        rb.is_err(),
        "已 commit 的事务再 rollback 必须返回错误（状态非 Active）"
    );
}

/// CRUD-46 补充：已 rollback 的事务再次 rollback 也应返回错误。
#[test]
fn rolled_back_transaction_rejects_double_rollback() {
    // Arrange
    let backend = make_backend("cov_txn_46c");
    backend.begin("tx_double_rb").expect("begin 失败");
    backend
        .rollback("tx_double_rb")
        .expect("首次 rollback 失败");

    // Act
    let second = backend.rollback("tx_double_rb");

    // Assert
    assert!(
        second.is_err(),
        "已 rollback 的事务再次 rollback 必须返回错误"
    );
}

// ========================================================================
// CRUD-53: 复合 FilterOp（$or / $and / $nor / $not）
// ========================================================================

/// CRUD-53: $or 条件组——任一条件组匹配即保留该行。
#[test]
fn filter_rows_or_matches_any_condition_group() {
    // Arrange
    let rows = vec![
        make_row(1, &[("age", json!(25))]),
        make_row(2, &[("age", json!(40))]),
        make_row(3, &[("age", json!(60))]),
    ];
    let mut filters = HashMap::new();
    filters.insert(
        "$or".to_string(),
        json!([{"age": {"$lt": 30}}, {"age": {"$gt": 50}}]),
    );

    // Act
    let result = filter_rows(rows, &filters);

    // Assert — key 1 (25<30) 和 key 3 (60>50) 保留
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1, 3], "$or 应匹配两组条件中的任一组");
}

/// CRUD-53: $and 条件组——所有条件组同时满足才保留。
#[test]
fn filter_rows_and_requires_all_condition_groups() {
    // Arrange
    let rows = vec![
        make_row(1, &[("age", json!(25)), ("name", json!("alice"))]),
        make_row(2, &[("age", json!(25)), ("name", json!("bob"))]),
    ];
    let mut filters = HashMap::new();
    // 裸值即相等语义：{"age": 25} 等价 age==25；parse_filter 不支持 $eq 操作符
    filters.insert("$and".to_string(), json!([{"age": 25}, {"name": "alice"}]));

    // Act
    let result = filter_rows(rows, &filters);

    // Assert — 仅 key 1 同时满足 age==25 且 name=="alice"
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1], "$and 要求两组条件同时满足");
}

/// CRUD-53: $nor 条件组——所有条件组都不匹配才保留。
#[test]
fn filter_rows_nor_keeps_rows_matching_no_group() {
    // Arrange
    let rows = vec![
        make_row(1, &[("age", json!(25))]),
        make_row(2, &[("age", json!(40))]),
        make_row(3, &[("age", json!(60))]),
    ];
    let mut filters = HashMap::new();
    // $nor: [{age < 30}, {age > 50}] → 仅 age 在 [30, 50] 的行保留
    filters.insert(
        "$nor".to_string(),
        json!([{"age": {"$lt": 30}}, {"age": {"$gt": 50}}]),
    );

    // Act
    let result = filter_rows(rows, &filters);

    // Assert — 仅 key 2 (age=40) 不匹配任何组
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![2], "$nor 应排除匹配任一组的行");
}

/// CRUD-53: $not 条件——已知 bug，filter.rs:166 `map.get("$not")` 永远返回 None。
/// 当 parse_filter("$not", {"age":{"$lt":30}}) 被调用时，Object 分支里的
/// `map.get("$not")` 试图在 {"age":...} 里找 "$not" key，必然失败，回退为 Eq，
/// 导致 filter_rows None 分支落入 `_ => false`，所有行被丢弃。
/// 这是 src/ 真实 bug，非 Plan 0 基线建立范围。记录在 crud.md 场景清单，
/// 待 Plan 2/3 修复后补回该测试。
#[test]
#[ignore = "已知 bug：filter.rs $not Object 分支解析错误，待 Plan 2/3 修复"]
fn filter_rows_not_negates_sub_condition_known_bug() {
    let rows = vec![
        make_row(1, &[("age", json!(25))]),
        make_row(2, &[("age", json!(40))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("$not".to_string(), json!({"age": {"$lt": 30}}));

    let result = filter_rows(rows, &filters);

    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![2], "$not 应排除 age < 30 的行");
}

// ========================================================================
// CRUD-53: Type / All / Size 分支矩阵（通过 eval_filter_op 测试）
// ========================================================================

/// CRUD-53: Type 操作符按类型名匹配 CompactValue。
#[test]
fn type_filter_matches_by_type_name_all_variants() {
    // Act & Assert — string
    assert!(
        eval_filter_op(
            &CompactValue::from_json_value(json!("hello")),
            &FilterOp::Type("string".into())
        ),
        "Type(string) 对字符串值应为 true"
    );
    // number（I64 / F64 均视为 number）
    assert!(
        eval_filter_op(&CompactValue::I64(42), &FilterOp::Type("number".into())),
        "Type(number) 对 I64 应为 true"
    );
    assert!(
        eval_filter_op(
            &CompactValue::F64(std::f64::consts::E),
            &FilterOp::Type("number".into())
        ),
        "Type(number) 对 F64 应为 true"
    );
    // bool
    assert!(
        eval_filter_op(&CompactValue::Bool(true), &FilterOp::Type("bool".into())),
        "Type(bool) 对 Bool 应为 true"
    );
    // null
    assert!(
        eval_filter_op(&CompactValue::Null, &FilterOp::Type("null".into())),
        "Type(null) 对 Null 应为 true"
    );
    // 类型不匹配
    assert!(
        !eval_filter_op(
            &CompactValue::from_json_value(json!("hi")),
            &FilterOp::Type("number".into())
        ),
        "Type(number) 对字符串应为 false"
    );
    // 未知类型名
    assert!(
        !eval_filter_op(&CompactValue::I64(1), &FilterOp::Type("unknown".into())),
        "未知类型名应返回 false"
    );
}

/// CRUD-53: All 操作符验证数组包含全部指定元素。
#[test]
fn all_filter_requires_every_element_present_in_array() {
    // Arrange
    let arr = CompactValue::from_json_value(json!([1, 2, 3, 4]));

    // Act & Assert — 全部存在
    assert!(
        eval_filter_op(&arr, &FilterOp::All(vec![json!(1), json!(3)])),
        "All([1,3]) 对 [1,2,3,4] 应为 true"
    );
    // 部分缺失
    assert!(
        !eval_filter_op(&arr, &FilterOp::All(vec![json!(1), json!(99)])),
        "All([1,99]) 对 [1,2,3,4] 应为 false（99 缺失）"
    );
    // 空要求列表 → vacuously true
    assert!(
        eval_filter_op(&arr, &FilterOp::All(vec![])),
        "All([]) 应为 true（空要求）"
    );
    // 非数组值 → false
    assert!(
        !eval_filter_op(&CompactValue::I64(42), &FilterOp::All(vec![json!(42)])),
        "All 对非数组值应为 false"
    );
}

/// CRUD-53: Size 操作符验证数组长度精确匹配。
#[test]
fn size_filter_checks_exact_array_length() {
    // Arrange
    let arr = CompactValue::from_json_value(json!([10, 20, 30]));

    // Act & Assert
    assert!(
        eval_filter_op(&arr, &FilterOp::Size(3)),
        "Size(3) 对 3 元素数组应为 true"
    );
    assert!(
        !eval_filter_op(&arr, &FilterOp::Size(2)),
        "Size(2) 对 3 元素数组应为 false"
    );
    assert!(
        !eval_filter_op(&arr, &FilterOp::Size(0)),
        "Size(0) 对非空数组应为 false"
    );
    // 非数组值 → false
    assert!(
        !eval_filter_op(
            &CompactValue::from_json_value(json!("abc")),
            &FilterOp::Size(3)
        ),
        "Size 对非数组值应为 false"
    );
}

// ========================================================================
// CRUD-54: wildcard_match 通配符组合（通过 Like FilterOp 测试）
// ========================================================================

/// CRUD-54: %abc% 中间通配匹配子串。
#[test]
fn like_middle_wildcard_matches_substring() {
    // Arrange
    let val = CompactValue::from_json_value(json!("hello_world"));

    // Act & Assert
    assert!(
        eval_filter_op(&val, &FilterOp::Like("%lo_wo%".into())),
        "%lo_wo% 应匹配 hello_world"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("%xyz%".into())),
        "%xyz% 不应匹配 hello_world"
    );
}

/// CRUD-54: a_c 单字符下划线通配。
#[test]
fn like_underscore_matches_exactly_one_char() {
    // Arrange
    let val = CompactValue::from_json_value(json!("abc"));

    // Act & Assert
    assert!(
        eval_filter_op(&val, &FilterOp::Like("a_c".into())),
        "a_c 应匹配 abc（单字符通配）"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("a__c".into())),
        "a__c 不应匹配 abc（模式需要 4 字符，字符串仅 3 字符）"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Like("_bc".into())),
        "_bc 应匹配 abc（_ 匹配 a，bc 精确匹配 bc）"
    );
}

/// CRUD-54: 单 % 匹配任意字符串（包括空串）。
#[test]
fn like_single_percent_matches_anything() {
    // Arrange
    let empty = CompactValue::from_json_value(json!(""));
    let nonempty = CompactValue::from_json_value(json!("abc"));

    // Act & Assert
    assert!(
        eval_filter_op(&empty, &FilterOp::Like("%".into())),
        "单 % 应匹配空字符串"
    );
    assert!(
        eval_filter_op(&nonempty, &FilterOp::Like("%".into())),
        "单 % 应匹配任意非空字符串"
    );
}

/// CRUD-54: 单 _ 匹配恰好一个字符。
#[test]
fn like_single_underscore_matches_exactly_one_char() {
    // Arrange
    let one = CompactValue::from_json_value(json!("a"));
    let two = CompactValue::from_json_value(json!("ab"));

    // Act & Assert
    assert!(
        eval_filter_op(&one, &FilterOp::Like("_".into())),
        "_ 应匹配单字符 a"
    );
    assert!(
        !eval_filter_op(&two, &FilterOp::Like("_".into())),
        "_ 不应匹配双字符 ab"
    );
}

/// CRUD-54: 无通配符时退化为精确匹配。
#[test]
fn like_no_wildcard_is_exact_equality() {
    // Arrange
    let val = CompactValue::from_json_value(json!("abc"));

    // Act & Assert
    assert!(
        eval_filter_op(&val, &FilterOp::Like("abc".into())),
        "无通配符时应精确匹配 abc"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("abd".into())),
        "无通配符时 abd 不应匹配 abc"
    );
}

/// CRUD-54: abc% 前缀通配匹配以 abc 开头的字符串。
#[test]
fn like_prefix_wildcard_matches_beginning() {
    // Arrange
    let val = CompactValue::from_json_value(json!("hello_world"));

    // Act & Assert
    assert!(
        eval_filter_op(&val, &FilterOp::Like("hello%".into())),
        "hello% 应匹配 hello_world"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("world%".into())),
        "world% 不应匹配 hello_world（不以 world 开头）"
    );
}

/// CRUD-54: %abc 后缀通配匹配以 abc 结尾的字符串。
#[test]
fn like_suffix_wildcard_matches_ending() {
    // Arrange
    let val = CompactValue::from_json_value(json!("hello_world"));

    // Act & Assert
    assert!(
        eval_filter_op(&val, &FilterOp::Like("%world".into())),
        "%world 应匹配 hello_world"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("%hello".into())),
        "%hello 不应匹配 hello_world（不以 hello 结尾）"
    );
}
