//! Plan 0 CRUD 剩余功能点补测
//!
//! 补测 `docs/feature-inventory/crud.md` 中剩余 7 个未测功能点：
//! - CRUD-04: open_memory() 作为 Default 的等价替代入口
//! - CRUD-06: open_value_bytes 密文损坏错误路径（跳过，见注释）
//! - CRUD-13: get_field_names 字段顺序对齐 entity 定义
//! - CRUD-37: find_range_sorted 默认行为（无学习索引）
//! - CRUD-41: scan_projected 空 fields 返回全部字段
//! - CRUD-60: Regex 预编译缓存匹配正确性
//! - CRUD-25 补充: 反序列化失败返回带 key 的错误（跳过，见注释）

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::utils::filter_rows;
use pks_db::storage::pks_backend::{CompactValue, Row, StorageBackend};

use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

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
///
/// 注入 entity_graph 是为了修复 P4.R1 根因：storage 层的 get_field_names /
/// deserialize_row_with_graph 依赖 entity_graph 才能读到字段定义。若不注入，
/// create_table 仅创建命名空间，字段 schema 在存储层不可见，get/scan_projected
/// 等依赖字段名查找的操作会走错路径。
fn make_backend(table: &str) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    let entity = make_user_entity(table);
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
// CRUD-04: open_memory() 作为 Default 的等价替代
// ========================================================================

/// CRUD-04: open_memory 是 BitcaskBackend 的无参构造入口（未实现 Default trait）。
///
/// 验证：返回的实例立即可用，list_tables 返回空 Vec（无预置命名空间）。
#[test]
fn open_memory_provides_default_equivalent_entry_point() {
    // Act
    let backend = BitcaskBackend::open_memory().expect("open_memory 应成功");

    // Assert — 实例可用，list_tables 返回空（无表注册）
    let tables = backend.list_tables().expect("list_tables 不应报错");
    assert!(tables.is_empty(), "新实例不应有预置表，实际: {:?}", tables);
}

// ========================================================================
// CRUD-06: open_value_bytes 密文损坏错误路径
// ========================================================================
//
// 跳过原因：无法通过 public API 触发该错误路径（铁律 13 诚实原则）。
//
// 1. seal_value_bytes / open_value_bytes 均为 pub(crate)，集成测试不可直接调用。
// 2. BitcaskBackend.engine 字段为 pub(crate)，无法通过 public API 向 engine
//    写入任意损坏字节——所有 insert 路径都经过 seal_value_bytes 封装。
// 3. 默认模式下（PKSDB_SECURE_RECORD 环境变量未设为 "1"），secure_provider 为
//    None，open_value_bytes 退化为透传，不会对损坏字节报错。
// 4. open_memory_secure_for_test() 标记为 #[cfg(test)]，仅在 lib 内嵌测试可用，
//    集成测试（独立 crate）无法调用。
//
// 结论：该错误路径只能通过 src/ 内嵌测试（需 cfg(test) 辅助函数）或未来暴露的
// #[doc(hidden)] pub 接口测试。当前集成测试层无法覆盖。

// ========================================================================
// CRUD-13: get_field_names 字段顺序对齐 entity 定义
// ========================================================================

/// CRUD-13: 当表注册了 entity 时，get_field_names 返回的顺序应与 entity
/// fields 定义顺序一致，而非 HashMap 插入顺序。
///
/// 间接测试 pub(crate) 的 get_field_names：通过 insert + get 验证存储行的
/// field_names 与 entity 定义对齐。
#[test]
fn get_field_names_aligns_with_entity_definition_order() {
    // Arrange — 注册字段顺序为 [id, name, age] 的 entity
    let table = "cov_field_order_13";
    let backend = make_backend(table);

    // HashMap 插入顺序故意与 entity 定义顺序不同
    let mut values = HashMap::new();
    values.insert("age".to_string(), json!(30));
    values.insert("name".to_string(), json!("alice"));
    values.insert("id".to_string(), json!(1));

    // Act
    backend.insert(table, 1, values).expect("insert 失败");
    let row = backend.get(table, 1).expect("get 失败").expect("行应存在");

    // Assert — field_names 按 entity 定义顺序 [id, name, age]，非 HashMap 顺序
    let names: Vec<&str> = row.field_names.iter().map(|s| s.as_str()).collect();
    assert_eq!(
        names,
        vec!["id", "name", "age"],
        "字段顺序应与 entity 定义一致，非 HashMap 顺序"
    );
}

// ========================================================================
// CRUD-37: find_range_sorted 默认行为
// ========================================================================

/// CRUD-37: find_range_sorted 在无训练过的学习索引时应返回空 Vec。
///
/// 验证 API 可调用且默认行为安全（不 panic、返回空候选集）。
#[test]
fn find_range_sorted_returns_empty_without_trained_index() {
    // Arrange
    let backend = make_backend("cov_range_37");
    let mut values = HashMap::new();
    values.insert("id".to_string(), json!(1));
    values.insert("name".to_string(), json!("alice"));
    values.insert("age".to_string(), json!(25));
    backend
        .insert("cov_range_37", 1, values)
        .expect("insert 失败");

    // Act — 查询 age 在 [20, 30] 范围内的候选指针
    let ptrs = backend.find_range_sorted("age", 20.0, 30.0);

    // Assert — 无学习索引时返回空 Vec（默认安全行为，不 panic）
    assert!(
        ptrs.is_empty(),
        "无训练学习索引时 find_range_sorted 应返回空 Vec，实际: {:?}",
        ptrs
    );
}

// ========================================================================
// CRUD-41: scan_projected 空 fields 返回全部字段
// ========================================================================

/// CRUD-41: scan_projected 传入空 fields 切片时，应退化为全表扫描，
/// 返回所有行的全部字段（非空投影）。
#[test]
fn scan_projected_empty_fields_returns_all_columns() {
    // Arrange
    let backend = make_backend("cov_proj_41");
    let mut values = HashMap::new();
    values.insert("id".to_string(), json!(1));
    values.insert("name".to_string(), json!("alice"));
    values.insert("age".to_string(), json!(30));
    backend
        .insert("cov_proj_41", 1, values)
        .expect("insert 失败");

    // Act — 传空 fields 切片
    let rows = backend
        .scan_projected("cov_proj_41", &[])
        .expect("scan_projected 失败");

    // Assert — 返回全部字段（等价于 scan 全表）
    assert_eq!(rows.len(), 1, "应返回 1 行");
    let row = &rows[0];
    assert_eq!(row.key, 1, "key 应为 1");
    // 验证全部 3 个字段都存在且值正确
    assert_eq!(
        *row.get("name").expect("name 字段应存在"),
        CompactValue::String("alice".into()),
        "空 fields 投影应保留 name 字段"
    );
    let age = row.get("age").expect("age 字段应存在");
    assert!(
        (age.as_f64().unwrap_or(-999.0) - 30.0).abs() < f64::EPSILON,
        "空 fields 投影应保留 age 字段，实际: {:?}",
        age
    );
}

// ========================================================================
// CRUD-60: Regex 预编译缓存匹配
// ========================================================================

/// CRUD-60: filter_rows 中 $regex 过滤器正确匹配正则模式。
///
/// 预编译缓存是内部行为，此处验证匹配结果正确性（缓存命中与未命中行为一致）。
#[test]
fn filter_rows_regex_matches_prefix_pattern() {
    // Arrange
    let rows = vec![
        make_row(1, &[("name", json!("alice"))]),
        make_row(2, &[("name", json!("bob"))]),
        make_row(3, &[("name", json!("alex"))]),
    ];
    let mut filters = HashMap::new();
    // ^al 匹配以 "al" 开头的名字
    filters.insert("name".to_string(), json!({"$regex": "^al"}));

    // Act
    let result = filter_rows(rows, &filters);

    // Assert — key 1 (alice) 和 key 3 (alex) 匹配 ^al
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1, 3], "$regex ^al 应匹配 alice 和 alex");
}

/// CRUD-60 补充: $regex 后缀匹配，验证不同正则特性。
#[test]
fn filter_rows_regex_matches_suffix_pattern() {
    // Arrange
    let rows = vec![
        make_row(1, &[("name", json!("alice"))]),
        make_row(2, &[("name", json!("bob"))]),
        make_row(3, &[("name", json!("rob"))]),
    ];
    let mut filters = HashMap::new();
    // ob$ 匹配以 "ob" 结尾的名字
    filters.insert("name".to_string(), json!({"$regex": "ob$"}));

    // Act
    let result = filter_rows(rows, &filters);

    // Assert — key 2 (bob) 和 key 3 (rob) 匹配 ob$
    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![2, 3], "$regex ob$ 应匹配 bob 和 rob");
}

// ========================================================================
// CRUD-25 补充: 反序列化失败返回带 key 的错误
// ========================================================================
//
// 跳过原因：无法通过 public API 触发反序列化失败（铁律 13 诚实原则）。
//
// 1. 触发条件：update_binary / update 读取底层字节后调用 deserialize_row，
//    当字节损坏导致反序列化返回 None 时应返回 DatabaseError。
// 2. BitcaskBackend.engine 为 pub(crate)，集成测试无法直接写入损坏字节。
// 3. 所有 insert 路径都经过 serialize_row + seal_value_bytes，产出的字节可被
//    deserialize_row 正常解析，无法通过 public API 制造损坏数据。
// 4. assemble_binary_row 当前对反序列化失败使用 unwrap_or_else 兜底为空 Row
//    （不返回错误）；update_with_txn_impl / update_atomic_with_txn_impl 则使用
//    .ok_or_else(|| PksError::DatabaseError(format!("反序列化失败 key={}: table={}",
//    key, table))) 返回带 key 的错误，但需要字节损坏才能触发。
//
// 结论：该错误路径需要直接操作 engine 写入损坏字节才能触发，集成测试层无法覆盖。
// 已有 CRUD-25 正向测试（update_atomic_preserves_untouched_fields_no_silent_fallback
// 在 plan0_crud_coverage_tests.rs）验证了反序列化成功路径的正确性。
