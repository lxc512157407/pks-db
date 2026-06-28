//! planner/planner_core.rs 专项覆盖测试
//!
//! 覆盖 QueryPlanner 全部 public API + pub(crate) 方法的主要分支，
//! 全部通过 public API `plan()` 间接覆盖并精确断言 QueryPlan 各字段：
//!   - new / plan / cached_plan / clear_plan_cache（缓存生命周期）
//!   - extract_tables（filters / data / query_text SQL 提取 + 关键字过滤）
//!   - is_fast_path（单表 fast / 多表 slow / $or $and $not slow）
//!   - derive_join_hops（单表空 / 多表 BFS）
//!   - prune_regions（无 mgr / 有 mgr 无 filter）
//!   - find_indexed_fields（有 entity indexed / 无 entity）

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::{json, Value};

use pks_db::cache::PlanCache;
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::graph::{RelationEdge, RelationGraph};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::planner::planner_core::QueryPlanner;
use pks_db::storage::region::RegionManager;

// ════════════════════════════════════════════════════════════════════════
// Fixture 构造
// ════════════════════════════════════════════════════════════════════════

/// 空 entity_graph + 空 relation_graph 的 planner
fn make_planner() -> QueryPlanner {
    QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(64)),
        Arc::new(DashMap::new()),
        Arc::new(RelationGraph::new()),
    )
}

/// 注入单个 EntityDef（含 indexed 字段）的 planner
fn make_planner_with_indexed_entity(table: &str, indexed_field: &str) -> QueryPlanner {
    let entity_graph = Arc::new(DashMap::new());
    entity_graph.insert(
        table.to_string(),
        EntityDef {
            table_name: table.to_string(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: indexed_field.into(),
                    indexed: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(64)),
        entity_graph,
        Arc::new(RelationGraph::new()),
    )
}

/// 注入 relation_graph 边的 planner（边格式：from, source_key, to, target_key）
fn make_planner_with_relations(edges: &[(&str, &str, &str, &str)]) -> QueryPlanner {
    let graph = RelationGraph::new();
    {
        let mut adj = graph.adjacency.write();
        for (from, source_key, to, target_key) in edges {
            adj.entry((*from).to_string())
                .or_default()
                .push(RelationEdge {
                    target_table: (*to).to_string(),
                    source_key: (*source_key).to_string(),
                    target_key: (*target_key).to_string(),
                });
        }
    }
    QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(64)),
        Arc::new(DashMap::new()),
        Arc::new(graph),
    )
}

/// 构造最小 DsqpRequest
fn make_req(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        ..Default::default()
    }
}

/// 构造带 filters 的 DsqpRequest
fn make_req_filters(
    op: DsqpOperation,
    table: &str,
    filters: HashMap<String, Value>,
) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// ════════════════════════════════════════════════════════════════════════
// 缓存生命周期：new / plan / cached_plan / clear_plan_cache
// ════════════════════════════════════════════════════════════════════════

/// 新建 planner 缓存为空，cached_plan 返回 None
#[test]
fn new_planner_cache_is_empty() {
    let planner = make_planner();
    let req = make_req(DsqpOperation::Select, "users");
    assert!(planner.cached_plan(&req).is_none());
}

/// plan 后 cached_plan 命中，fingerprint 一致
#[test]
fn plan_then_cached_plan_hits_with_matching_fingerprint() {
    let planner = make_planner();
    let req = make_req(DsqpOperation::Select, "users");
    let plan = planner.plan(&req, None);

    let cached = planner.cached_plan(&req).expect("plan 后应有缓存");
    assert_eq!(cached.primary_table, plan.primary_table);
    assert_eq!(cached.fingerprint, plan.fingerprint);
    assert_eq!(cached.fast_path, plan.fast_path);
}

/// clear_plan_cache 后缓存失效
#[test]
fn clear_plan_cache_invalidates_all_entries() {
    let planner = make_planner();
    let req = make_req(DsqpOperation::Select, "users");
    planner.plan(&req, None);
    assert!(planner.cached_plan(&req).is_some());

    planner.clear_plan_cache();
    assert!(planner.cached_plan(&req).is_none());
}

/// 不同请求的 fingerprint 不同，缓存互不干扰
#[test]
fn different_requests_get_different_cache_entries() {
    let planner = make_planner();
    let req_a = make_req(DsqpOperation::Select, "users");
    let req_b = make_req(DsqpOperation::Select, "orders");
    planner.plan(&req_a, None);

    assert!(planner.cached_plan(&req_a).is_some());
    assert!(planner.cached_plan(&req_b).is_none());
}

// ════════════════════════════════════════════════════════════════════════
// extract_tables — 通过 plan.involved_tables 断言
// ════════════════════════════════════════════════════════════════════════

/// 默认请求只含主表
#[test]
fn extract_tables_single_table_default() {
    let planner = make_planner();
    let req = make_req(DsqpOperation::Select, "users");
    let plan = planner.plan(&req, None);
    assert_eq!(plan.involved_tables, vec!["users".to_string()]);
}

/// filters 中含其他表名 → 提取到 involved_tables
#[test]
fn extract_tables_from_filters_other_table_key() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([
            ("users".into(), json!({"name": "Alice"})),
            ("orders".into(), json!({"status": "paid"})),
        ]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.contains(&"orders".to_string()));
    assert!(plan.involved_tables.contains(&"users".to_string()));
}

/// filters 中 $ 前缀的 key 不被提取为表名
#[test]
fn extract_tables_skips_dollar_prefix_filter_keys() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("$or".into(), json!({"users": {"age": 25}}))]),
    );
    let plan = planner.plan(&req, None);
    assert_eq!(plan.involved_tables, vec!["users".to_string()]);
}

/// data 中含 "table" / "from" 字段 → 提取为表名
#[test]
fn extract_tables_from_data_table_and_from_fields() {
    let planner = make_planner();
    let mut req = make_req(DsqpOperation::Select, "users");
    req.data = json!({"table": "orders", "from": "items"});
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.contains(&"orders".to_string()));
    assert!(plan.involved_tables.contains(&"items".to_string()));
}

/// data 中含嵌套 "query"/"source" 对象 → 递归提取内部 "from"
#[test]
fn extract_tables_from_data_nested_query_source() {
    let planner = make_planner();
    let mut req = make_req(DsqpOperation::Select, "users");
    req.data = json!({"query": {"from": "deep_table"}});
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.contains(&"deep_table".to_string()));
}

/// data 为数组 → 递归提取元素中的 SQL 表名
#[test]
fn extract_tables_from_data_array_with_sql_string() {
    let planner = make_planner();
    let mut req = make_req(DsqpOperation::Select, "users");
    req.data = json!(["SELECT * FROM array_tbl"]);
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.contains(&"array_tbl".to_string()));
}

/// query_text 含 SQL "FROM x JOIN y" → 提取两张表
#[test]
fn extract_tables_from_query_text_from_and_join() {
    let planner = make_planner();
    let mut req = make_req(DsqpOperation::Select, "users");
    req.query_text =
        Some("SELECT * FROM orders JOIN items ON orders.id = items.oid".into());
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.contains(&"orders".to_string()));
    assert!(plan.involved_tables.contains(&"items".to_string()));
}

/// SQL 中 FROM/JOIN 后跟关键字（WHERE/SELECT）→ 不提取为表名
#[test]
fn extract_tables_sql_keyword_after_from_not_extracted() {
    let planner = make_planner();
    let mut req = make_req(DsqpOperation::Select, "users");
    req.query_text = Some("x FROM where y JOIN select".into());
    let plan = planner.plan(&req, None);
    // "where" 和 "select" 是关键字，不应出现在 involved_tables
    assert!(
        !plan.involved_tables.contains(&"where".to_string()),
        "WHERE 不应被提取为表名"
    );
    assert!(
        !plan.involved_tables.contains(&"select".to_string()),
        "SELECT 不应被提取为表名"
    );
}

/// query_text 含 SQL 但表名被逗号包裹 → trim_matches 清理后提取
/// 注意：trim_matches 保留 '.'（用于 schema.table），故用逗号测试清理行为
#[test]
fn extract_tables_sql_table_name_with_trailing_comma() {
    let planner = make_planner();
    let mut req = make_req(DsqpOperation::Select, "users");
    req.query_text = Some("FROM my_table,".into());
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.contains(&"my_table".to_string()));
}

// ════════════════════════════════════════════════════════════════════════
// is_fast_path — 通过 plan.fast_path 断言
// ════════════════════════════════════════════════════════════════════════

/// 单表 + 等值过滤 → fast_path = true
#[test]
fn fast_path_single_table_equality_filters() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"name": "Alice", "age": 25}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path, "单表 + 等值过滤应走 fast path");
}

/// 单表 + 比较运算符（$gt/$lte）→ 仍为 fast_path
#[test]
fn fast_path_single_table_comparison_operators() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({"age": {"$gt": 18}, "score": {"$lte": 100}}),
        )]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path, "比较运算符不触发 slow path");
}

/// 多表 → slow path
#[test]
fn slow_path_multi_tables() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("orders".into(), json!({"status": "paid"}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path, "多表应走 slow path");
}

/// filters key 以 $ 开头（$or）→ slow path
#[test]
fn slow_path_dollar_prefix_filter_key() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("$or".into(), json!({"users": {"age": 25}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path, "$ 前缀 key 应走 slow path");
}

/// 字段条件值中嵌套 $or → slow path
#[test]
fn slow_path_nested_dollar_or_in_field_condition() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"age": {"$or": [1, 2]}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path, "字段条件含 $or 应走 slow path");
}

/// 字段条件值中嵌套 $not → slow path
#[test]
fn slow_path_nested_dollar_not_in_field_condition() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"status": {"$not": 5}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path, "字段条件含 $not 应走 slow path");
}

// ════════════════════════════════════════════════════════════════════════
// derive_join_hops — 通过 plan.join_hops 断言
// ════════════════════════════════════════════════════════════════════════

/// 单表 → join_hops 为空
#[test]
fn join_hops_empty_for_single_table() {
    let planner = make_planner();
    let req = make_req(DsqpOperation::Select, "users");
    let plan = planner.plan(&req, None);
    assert!(plan.join_hops.is_empty());
}

/// 多表 + relation_graph 有边 → join_hops 非空
#[test]
fn join_hops_found_for_multi_table_with_relation_edge() {
    let planner = make_planner_with_relations(&[("users", "id", "orders", "user_id")]);
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("orders".into(), json!({"status": "paid"}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.join_hops.is_empty(), "多表 + 有关系应有 join_hops");
    let hop = &plan.join_hops[0];
    assert_eq!(hop.from_table, "users");
    assert_eq!(hop.to_table, "orders");
}

/// 多表但 relation_graph 无边 → join_hops 为空（不可达）
#[test]
fn join_hops_empty_when_no_relation_edge() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("orders".into(), json!({"status": "paid"}))]),
    );
    let plan = planner.plan(&req, None);
    // 多表但无边 → find_join_paths 返回空
    assert!(plan.join_hops.is_empty());
}

// ════════════════════════════════════════════════════════════════════════
// prune_regions — 通过 plan.candidate_regions 断言
// ════════════════════════════════════════════════════════════════════════

/// 无 region_mgr → candidate_regions 为空
#[test]
fn prune_regions_empty_when_no_region_mgr() {
    let planner = make_planner();
    let req = make_req(DsqpOperation::Select, "users");
    let plan = planner.plan(&req, None);
    assert!(plan.candidate_regions.is_empty());
}

/// 有 region_mgr（0 region）+ 无 zone filter → 全部 region（空集）
#[test]
fn prune_regions_all_when_no_zone_filter() {
    let planner = make_planner();
    let region_mgr = RegionManager::new();
    let req = make_req(DsqpOperation::Select, "users");
    let plan = planner.plan(&req, Some(&region_mgr));
    // 无 filter → 返回 0..region_count（空 RegionManager → 空 vec）
    assert_eq!(plan.candidate_regions.len(), region_mgr.region_count());
}

/// 有 region_mgr + 有非 Object filter → 返回全部 region
#[test]
fn prune_regions_all_when_filter_not_object() {
    let planner = make_planner();
    let region_mgr = RegionManager::new();
    // filter 值非 Object（如字符串）→ 走 else 分支返回全部
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!("not_an_object"))]),
    );
    let plan = planner.plan(&req, Some(&region_mgr));
    assert_eq!(plan.candidate_regions.len(), region_mgr.region_count());
}

// ════════════════════════════════════════════════════════════════════════
// find_indexed_fields — 通过 plan.indexed_filter_fields 断言
// ════════════════════════════════════════════════════════════════════════

/// entity_graph 有 indexed 字段 + filter 引用该字段 → 命中
#[test]
fn indexed_fields_found_when_entity_has_indexed_field_in_filter() {
    let planner = make_planner_with_indexed_entity("users", "email");
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({"email": "a@b.com", "name": "Alice"}),
        )]),
    );
    let plan = planner.plan(&req, None);
    assert!(
        plan.indexed_filter_fields.contains(&"email".to_string()),
        "email 是 indexed 字段，应在 indexed_filter_fields 中"
    );
    assert!(
        !plan.indexed_filter_fields.contains(&"name".to_string()),
        "name 非 indexed，不应出现"
    );
}

/// entity_graph 无该表的 EntityDef → indexed_filter_fields 为空
#[test]
fn indexed_fields_empty_when_no_entity_registered() {
    let planner = make_planner();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"email": "a@b.com"}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.indexed_filter_fields.is_empty());
}

/// entity_graph 有 EntityDef 但 filter 中无该字段 → 空
#[test]
fn indexed_fields_empty_when_filter_does_not_reference_indexed_field() {
    let planner = make_planner_with_indexed_entity("users", "email");
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"name": "Alice"}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(
        plan.indexed_filter_fields.is_empty(),
        "filter 未引用 indexed 字段 email"
    );
}

// ════════════════════════════════════════════════════════════════════════
// extract_zone_conditions — 通过有 region_mgr + zone filter 间接覆盖
// ════════════════════════════════════════════════════════════════════════

/// zone filter（$gt/$gte/$lt/$lte）+ region_mgr → 触发 extract_zone_conditions 路径
#[test]
fn zone_conditions_path_exercised_with_comparison_operators() {
    let planner = make_planner();
    let region_mgr = RegionManager::new();
    // RegionManager::new() 创建 1 个初始 Active region（id=0）
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({
                "age": {"$gt": 18, "$lte": 65},
                "score": {"$gte": 0, "$lt": 100}
            }),
        )]),
    );
    let plan = planner.plan(&req, Some(&region_mgr));
    // 有 zone conditions → 走 prune_by_zone_map 路径
    // Active region 总被包含；裁剪后 region 数 ≤ 总数
    assert!(
        plan.candidate_regions.len() <= region_mgr.region_count(),
        "裁剪后 region 数应 ≤ 总数"
    );
    assert!(
        plan.candidate_regions.contains(&0u32),
        "Active region 0 应总在候选中（无论 zone 条件）"
    );
}

/// zone filter 中含未知操作符（$ne）→ 不产生 zone condition
#[test]
fn zone_conditions_ignores_unknown_operator() {
    let planner = make_planner();
    let region_mgr = RegionManager::new();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({"age": {"$ne": 18}}),
        )]),
    );
    let plan = planner.plan(&req, Some(&region_mgr));
    // $ne 不在 $gt/$gte/$lt/$lte 中 → 无 zone condition → 返回全部 region
    assert_eq!(plan.candidate_regions.len(), region_mgr.region_count());
}

/// zone filter 值非数字（字符串）→ as_f64 返回 None → 无 zone condition
#[test]
fn zone_conditions_ignores_non_numeric_values() {
    let planner = make_planner();
    let region_mgr = RegionManager::new();
    let req = make_req_filters(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({"name": {"$gt": "Alice"}}),
        )]),
    );
    let plan = planner.plan(&req, Some(&region_mgr));
    // 字符串值 as_f64 → None → 无 zone condition
    assert_eq!(plan.candidate_regions.len(), region_mgr.region_count());
}
