#![allow(clippy::unnecessary_get_then_check)]
//! executor/utils.rs 覆盖率补充测试
//!
//! 覆盖目标：DsqpExecutor::extract_table_filters / has_compound_filters /
//! detect_join_tables — 100% 可达行
//! utils.rs 是私有模块，pub fn 独立函数通过 DsqpExecutor 实例方法间接测试。
//! pub(super) 方法（remove_vector_index/remove_text_index/rebuild_indexes/
//! auto_embed_if_needed）无法从外部 tests/ 直接访问，需通过 executor 集成路径间接覆盖。

use dashmap::DashMap;
use pks_db::entity::EntityDef;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

fn make_executor_with_entities(table_names: Vec<&str>) -> DsqpExecutor {
    let entity_graph = Arc::new(DashMap::new());
    for name in table_names {
        entity_graph.insert(
            name.to_string(),
            EntityDef {
                table_name: name.to_string(),
        cluster_by: None,
                ..Default::default()
            },
        );
    }
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage).with_entity_graph(entity_graph)
}

// ═══════════════════════════════════════════════════════════════════
// extract_table_filters — 多表格式
// ═══════════════════════════════════════════════════════════════════

/// 多表格式：filters 以 table 为 key 包含 Object → 提取子字段
#[test]
fn extract_filters_multi_table_format_extracts_sub_fields() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("users".into(), json!({"name": "alice", "age": 30}));
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result["name"], json!("alice"));
    assert_eq!(result["age"], json!(30));
}

/// 多表格式：filters 以 table 为 key 但值非 Object → 回退单表格式
#[test]
fn extract_filters_multi_table_non_object_falls_back() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("users".into(), json!("not_an_object"));
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    // "users" key 被 filter 排除（k != table），且 "users" 不在 entity_graph 中
    // 所以最终为空
    assert!(result.is_empty(), "非 Object 应回退单表格式，结果为空");
}

// ═══════════════════════════════════════════════════════════════════
// extract_table_filters — 单表格式
// ═══════════════════════════════════════════════════════════════════

/// 单表格式：filters 包含字段名，提取非 table/非 $/非其他 entity 的字段
#[test]
fn extract_filters_single_table_keeps_field_keys() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("name".into(), json!("alice"));
    filters.insert("age".into(), json!(30));
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result["name"], json!("alice"));
    assert_eq!(result["age"], json!(30));
}

/// 单表格式：非逻辑 `$` 键（系统键）被过滤；逻辑键（$or/$and/$not/$nor）保留
///
/// 2026-10-03 语义修正（SLT delete_mixed 实锤）：逻辑键剥掉会让复合谓词
/// DELETE/SELECT 沦为空 filters → 静默零匹配/零删。存储层对逻辑键有专门
/// 求值分支（eval_filter_op_logical），必须原样下传。
#[test]
fn extract_filters_keeps_logical_keys_excludes_system_keys() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("$or".into(), json!([]));
    filters.insert("$req".into(), json!("sys"));
    filters.insert("name".into(), json!("alice"));
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    assert_eq!(result.len(), 2, "{result:?}");
    assert_eq!(result["name"], json!("alice"));
    assert!(result.contains_key("$or"), "逻辑键必须保留（复合谓词求值依赖）");
    assert!(!result.contains_key("$req"), "非逻辑系统键仍应排除");
}

/// 单表格式：与 table 同名的 key 被过滤
#[test]
fn extract_filters_excludes_table_key() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("users".into(), json!("some_value"));
    filters.insert("name".into(), json!("bob"));
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result["name"], json!("bob"));
}

/// 单表格式：空 filters 返回空
#[test]
fn extract_filters_empty_returns_empty() {
    let executor = make_executor();
    let filters: HashMap<String, serde_json::Value> = HashMap::new();
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    assert!(result.is_empty());
}

/// 单表格式：entity_graph 中的已知 entity key + Object value 被过滤
#[test]
fn extract_filters_excludes_known_entity_object_keys() {
    let executor = make_executor_with_entities(vec!["orders"]);
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    // "orders" 在 entity_graph 中且值为 Object → 应被过滤（视为 JOIN 子过滤）
    filters.insert("orders".into(), json!({"status": "paid"}));
    filters.insert("name".into(), json!("alice"));
    let result = executor.extract_table_filters(&filters, "users").unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result["name"], json!("alice"));
}

// ═══════════════════════════════════════════════════════════════════
// has_compound_filters
// ═══════════════════════════════════════════════════════════════════

/// $or 检测为复合查询
#[test]
fn has_compound_filters_detects_or() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("$or".into(), json!([]));
    assert!(executor.has_compound_filters(&filters));
}

/// $and 检测为复合查询
#[test]
fn has_compound_filters_detects_and() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("$and".into(), json!([]));
    assert!(executor.has_compound_filters(&filters));
}

/// $not 检测为复合查询
#[test]
fn has_compound_filters_detects_not() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("$not".into(), json!({}));
    assert!(executor.has_compound_filters(&filters));
}

/// $nor 检测为复合查询
#[test]
fn has_compound_filters_detects_nor() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("$nor".into(), json!([]));
    assert!(executor.has_compound_filters(&filters));
}

/// 无复合操作符返回 false
#[test]
fn has_compound_filters_returns_false_for_simple_filters() {
    let executor = make_executor();
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("name".into(), json!("alice"));
    assert!(!executor.has_compound_filters(&filters));
}

/// 空 filters 返回 false
#[test]
fn has_compound_filters_empty_returns_false() {
    let executor = make_executor();
    let filters: HashMap<String, serde_json::Value> = HashMap::new();
    assert!(!executor.has_compound_filters(&filters));
}

// ═══════════════════════════════════════════════════════════════════
// detect_join_tables
// ═══════════════════════════════════════════════════════════════════

/// 无 JOIN 时返回空 Vec
#[test]
fn detect_join_tables_no_join_returns_empty() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("name".into(), json!("alice"))]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert!(tables.is_empty());
}

/// filters 中包含其他 entity 的 Object 时检测为 JOIN
#[test]
fn detect_join_tables_from_filters_other_table() {
    let executor = make_executor_with_entities(vec!["orders"]);
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("orders".into(), json!({"status": "paid"}))]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert_eq!(tables.len(), 1);
    assert!(tables.contains(&"orders".to_string()));
}

/// filters 中的 $ 前缀 key 不视为 JOIN
#[test]
fn detect_join_tables_excludes_dollar_prefixed() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("$or".into(), json!([])), ("name".into(), json!("alice"))]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert!(tables.is_empty(), "$ 前缀不应视为 JOIN 表");
}

/// filters 中的 key 等于主表不视为 JOIN
#[test]
fn detect_join_tables_excludes_main_table() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "alice"}))]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    // "users" == req.table → 被 first condition 排除 ("key != &req.table")
    assert!(tables.is_empty());
}

/// fields 中包含其他 entity 时检测为 JOIN
#[test]
fn detect_join_tables_from_fields_other_table() {
    let executor = make_executor_with_entities(vec!["orders"]);
    let req = DsqpRequest {
        table: "users".into(),
        fields: HashMap::from([("orders".into(), vec!["status".into()])]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert_eq!(tables.len(), 1);
    assert!(tables.contains(&"orders".to_string()));
}

/// 同一个表在 filters 和 fields 中都出现时不重复
#[test]
fn detect_join_tables_deduplicates() {
    let executor = make_executor_with_entities(vec!["orders"]);
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("orders".into(), json!({"status": "paid"}))]),
        fields: HashMap::from([("orders".into(), vec!["status".into()])]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert_eq!(tables.len(), 1, "同一 JOIN 表不应重复");
}

/// 多表 JOIN 检测
#[test]
fn detect_join_tables_multiple_joins() {
    let executor = make_executor_with_entities(vec!["orders", "payments"]);
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("orders".into(), json!({"status": "paid"}))]),
        fields: HashMap::from([("payments".into(), vec!["amount".into()])]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert_eq!(tables.len(), 2);
    assert!(tables.contains(&"orders".to_string()));
    assert!(tables.contains(&"payments".to_string()));
}

/// entity_graph 中不存在的表不视为 JOIN
#[test]
fn detect_join_tables_unknown_table_not_join() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "users".into(),
        filters: HashMap::from([("nonexistent".into(), json!({"x": 1}))]),
        ..Default::default()
    };
    let tables = executor.detect_join_tables(&req);
    assert!(tables.is_empty(), "未注册的 entity 不应视为 JOIN");
}
