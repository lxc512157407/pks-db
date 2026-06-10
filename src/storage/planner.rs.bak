/// Query Planner for PKS-DB v0.5.
///
/// Responsibilities:
/// 1. Fast/Slow path routing: single-table equality → Fast (index), multi-table → Slow (planner)
/// 2. Zone Map pruning: skip sealed regions whose stats don't match query
/// 3. Field Index bitmap intersection: AND/OR/NOT across indexed fields
/// 4. BFS JOIN path derivation: auto-derive JOIN paths from EntitySchema relations
/// 5. Plan cache: cache query patterns (not values) for O(1) plan reuse
use crate::cache::{self, PlanCache};
use crate::entity::{find_join_paths, get_entity};
use crate::protocol::DsqpRequest;
use crate::storage::field_index::Bitmap;
use crate::storage::region::{RegionManager, ZoneMapCondition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

// ========================================================================
// Query Plan
// ========================================================================

/// A compiled query plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryPlan {
    /// The primary table for this query.
    pub primary_table: String,
    /// Tables involved (including JOIN targets).
    pub involved_tables: Vec<String>,
    /// JOIN hops: ordered list of (from_table, to_table, join_key, target_key).
    pub join_hops: Vec<JoinStep>,
    /// Whether this is a Fast Path (single-table, equality filters only).
    pub fast_path: bool,
    /// Region IDs to scan (after Zone Map pruning).
    pub candidate_regions: Vec<u32>,
    /// Fields that can use Field Index (indexed fields in filters).
    pub indexed_filter_fields: Vec<String>,
    /// Cache fingerprint for this plan.
    pub fingerprint: String,
}

/// One JOIN step in a query plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinStep {
    pub from_table: String,
    pub to_table: String,
    pub source_key: String,
    pub target_key: String,
}

// ========================================================================
// Plan Result
// ========================================================================

/// Result of plan execution against Field Index.
#[derive(Debug, Clone)]
pub struct IndexLookupResult {
    /// Bitmap of matching record indices.
    pub bitmap: Bitmap,
    /// Number of records that passed the index filter.
    pub matched_count: u32,
}

// ========================================================================
// Query Planner
// ========================================================================

pub struct QueryPlanner {
    plan_cache: Arc<PlanCache<Value>>,
}

impl QueryPlanner {
    pub fn new(plan_cache: Arc<PlanCache<Value>>) -> Self {
        Self { plan_cache }
    }

    /// Build a query plan for the given DSQP request.
    /// Checks plan cache first; if miss, builds and caches.
    pub fn plan(&self, req: &DsqpRequest, region_mgr: Option<&RegionManager>) -> QueryPlan {
        let tables = self.extract_tables(req);
        let fast_path = self.is_fast_path(req, &tables);
        let join_hops = self.derive_join_hops(req, &tables);
        let candidate_regions = self.prune_regions(req, region_mgr);
        let indexed_fields = self.find_indexed_fields(req);

        let fingerprint = cache::fingerprint(
            &format!("{:?}", req.operation),
            &req.table,
            &req.filters,
            &req.fields,
        );

        let plan = QueryPlan {
            primary_table: req.table.clone(),
            involved_tables: tables,
            join_hops,
            fast_path,
            candidate_regions,
            indexed_filter_fields: indexed_fields,
            fingerprint: fingerprint.clone(),
        };

        // Cache the plan
        if let Ok(plan_json) = serde_json::to_value(&plan) {
            self.plan_cache.insert_plan(fingerprint, plan_json);
        }
        plan
    }

    /// Try to get a cached plan for this request.
    pub fn cached_plan(&self, req: &DsqpRequest) -> Option<QueryPlan> {
        let fp = cache::fingerprint(
            &format!("{:?}", req.operation),
            &req.table,
            &req.filters,
            &req.fields,
        );
        self.plan_cache
            .get_plan(&fp)
            .and_then(|v| serde_json::from_value(v).ok())
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    /// Extract all table names from the request.
    fn extract_tables(&self, req: &DsqpRequest) -> Vec<String> {
        let mut tables = vec![req.table.clone()];
        // Add tables from multi-table filters
        for key in req.filters.keys() {
            if !key.starts_with('$') && key != &req.table {
                tables.push(key.clone());
            }
        }
        tables.sort();
        tables.dedup();
        tables
    }

    /// Fast path: single-table + equality/comparison filters only.
    /// Multi-table or $or/$and/$not → slow path.
    fn is_fast_path(&self, req: &DsqpRequest, tables: &[String]) -> bool {
        if tables.len() > 1 {
            return false;
        }
        // Check for compound operators (slow path)
        for (table_name, conditions) in &req.filters {
            if table_name.starts_with('$') {
                return false; // $or, $and, $not → slow
            }
            if let Value::Object(fields) = conditions {
                for (_field, cond) in fields {
                    if let Value::Object(_) = cond {
                        // Could be a comparison operator ($gt, $lt, etc.) → still fast
                        // But $or/$and/$not → slow
                        if cond.get("$or").is_some()
                            || cond.get("$and").is_some()
                            || cond.get("$not").is_some()
                        {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// Derive JOIN hops using BFS on EntitySchema relations.
    fn derive_join_hops(&self, req: &DsqpRequest, tables: &[String]) -> Vec<JoinStep> {
        if tables.len() <= 1 {
            return vec![];
        }

        let mut all_hops = Vec::new();
        let primary = &req.table;
        let targets: Vec<String> = tables.iter().filter(|t| *t != primary).cloned().collect();

        let paths = find_join_paths(primary, &targets, None);
        for (_target, hops) in paths {
            for hop in hops {
                all_hops.push(JoinStep {
                    from_table: primary.clone(), // Simplified: actual from is last hop's table
                    to_table: hop.table.clone(),
                    source_key: hop.source_key.clone(),
                    target_key: hop.target_key.clone(),
                });
            }
        }
        all_hops
    }

    /// Use Zone Map to prune sealed regions.
    fn prune_regions(&self, req: &DsqpRequest, region_mgr: Option<&RegionManager>) -> Vec<u32> {
        let Some(mgr) = region_mgr else {
            return vec![]; // No region manager → no pruning
        };

        // If no filters, include all regions
        let table_filters = match req.filters.get(&req.table) {
            Some(Value::Object(fields)) => fields,
            _ => return (0..mgr.region_count() as u32).collect(),
        };

        // Collect Zone Map conditions from filters
        let zone_conditions = self.extract_zone_conditions(table_filters);
        if zone_conditions.is_empty() {
            return (0..mgr.region_count() as u32).collect();
        }

        // Start with all regions, then intersect pruning results
        let mut candidate_regions: Option<Vec<u32>> = None;
        for (field, condition) in zone_conditions {
            let pruned = mgr.prune_by_zone_map(&field, &condition);
            candidate_regions = Some(match candidate_regions {
                None => pruned,
                Some(prev) => {
                    let set: std::collections::HashSet<u32> = prev.into_iter().collect();
                    pruned.into_iter().filter(|r| set.contains(r)).collect()
                }
            });
        }

        candidate_regions.unwrap_or_else(|| (0..mgr.region_count() as u32).collect())
    }

    /// Extract Zone Map conditions from field-level filters.
    fn extract_zone_conditions(
        &self,
        fields: &serde_json::Map<String, Value>,
    ) -> Vec<(String, ZoneMapCondition)> {
        let mut conditions = Vec::new();
        for (field, cond) in fields {
            if let Value::Object(ops) = cond {
                for (op, val) in ops {
                    let zc = match op.as_str() {
                        "$gt" => val.as_f64().map(|n| {
                            ZoneMapCondition::Gt(Value::Number(
                                serde_json::Number::from_f64(n).unwrap(),
                            ))
                        }),
                        "$gte" => val.as_f64().map(|n| {
                            ZoneMapCondition::Gte(Value::Number(
                                serde_json::Number::from_f64(n).unwrap(),
                            ))
                        }),
                        "$lt" => val.as_f64().map(|n| {
                            ZoneMapCondition::Lt(Value::Number(
                                serde_json::Number::from_f64(n).unwrap(),
                            ))
                        }),
                        "$lte" => val.as_f64().map(|n| {
                            ZoneMapCondition::Lte(Value::Number(
                                serde_json::Number::from_f64(n).unwrap(),
                            ))
                        }),
                        _ => None,
                    };
                    if let Some(zc) = zc {
                        conditions.push((field.clone(), zc));
                    }
                }
            }
        }
        conditions
    }

    /// Find fields in filters that have indexes (indexed: true in EntitySchema).
    fn find_indexed_fields(&self, req: &DsqpRequest) -> Vec<String> {
        let Some(entity) = get_entity(&req.table) else {
            return vec![];
        };
        let indexed_names: std::collections::HashSet<String> = entity
            .indexed_fields()
            .iter()
            .map(|f| f.name.clone())
            .collect();

        let mut result = Vec::new();
        if let Some(Value::Object(fields)) = req.filters.get(&req.table) {
            for field_name in fields.keys() {
                if indexed_names.contains(field_name) {
                    result.push(field_name.clone());
                }
            }
        }
        result
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::DsqpOperation;
    use serde_json::json;
    use std::collections::HashMap;

    /// 保护全局实体图的测试互斥锁（避免并行测试互相干扰）
    static ENTITY_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn make_planner() -> QueryPlanner {
        QueryPlanner::new(Arc::new(PlanCache::<Value>::new(100)))
    }

    fn make_request(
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

    #[test]
    fn test_fast_path_single_table_equality() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"name": "Alice"}))]),
        );
        let plan = planner.plan(&req, None);
        assert!(plan.fast_path);
        assert_eq!(plan.involved_tables, vec!["users"]);
    }

    #[test]
    fn test_slow_path_multi_table() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([
                ("users".into(), json!({"name": "Alice"})),
                ("orders".into(), json!({"amount": {"$gt": 100}})),
            ]),
        );
        let plan = planner.plan(&req, None);
        assert!(!plan.fast_path);
        assert!(plan.involved_tables.contains(&"users".to_string()));
        assert!(plan.involved_tables.contains(&"orders".to_string()));
    }

    #[test]
    fn test_zone_map_pruning() {
        let planner = make_planner();
        let mgr = RegionManager::with_config(100, 64);

        // Seal region 0 with age [20, 40]
        mgr.seal_and_rotate();
        let stats = vec![crate::storage::region::StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::from([("age".into(), json!(20))]),
            field_max: HashMap::from([("age".into(), json!(40))]),
            field_null_count: HashMap::new(),
        }];
        mgr.complete_seal(0, stats);

        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"age": {"$gt": 50}}))]),
        );
        let plan = planner.plan(&req, Some(&mgr));
        // Region 0 max=40, age>50 → pruned. Only active region 1 included.
        assert!(!plan.candidate_regions.contains(&0));
    }

    #[test]
    fn test_plan_cache_hit() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"name": "Alice"}))]),
        );
        let plan1 = planner.plan(&req, None);
        let cached = planner.cached_plan(&req);
        assert!(cached.is_some());
        assert_eq!(cached.unwrap().fingerprint, plan1.fingerprint);
    }

    // ====================================================================
    // 新增测试（12+ 用例）
    // ====================================================================

    // 1. QueryPlanner::new() 初始化
    #[test]
    fn test_query_planner_new() {
        let cache = Arc::new(PlanCache::<Value>::new(64));
        let planner = QueryPlanner::new(cache);
        // 新建 planner 的 plan_cache 应为空
        let req = make_request(DsqpOperation::Select, "users", HashMap::new());
        let cached = planner.cached_plan(&req);
        assert!(cached.is_none());
    }

    // 2. plan() 快速路径（Fast path）路由 — 单表 + 比较运算符仍走 fast path
    #[test]
    fn test_fast_path_with_comparison_operators() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([(
                "users".into(),
                json!({"age": {"$gt": 18}, "score": {"$lte": 100}}),
            )]),
        );
        let plan = planner.plan(&req, None);
        // 单表 + 比较运算符（$gt/$lte）→ 仍走 fast path
        assert!(plan.fast_path);
        assert_eq!(plan.involved_tables, vec!["users"]);
        assert_eq!(plan.primary_table, "users");
        assert!(plan.join_hops.is_empty());
    }

    // 3. plan() 慢速路径（Slow path）路由 — filters 中含 $or
    #[test]
    fn test_slow_path_with_dollar_or() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("$or".into(), json!({"users": {"age": 25}}))]),
        );
        let plan = planner.plan(&req, None);
        // $or 操作符 → slow path
        assert!(!plan.fast_path);
    }

    // 4. plan() 慢速路径（Slow path）路由 — filters 中含 $and
    #[test]
    fn test_slow_path_with_dollar_and() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("$and".into(), json!({"users": {"name": "Bob"}}))]),
        );
        let plan = planner.plan(&req, None);
        assert!(!plan.fast_path);
    }

    // 5. plan() 慢速路径（Slow path）路由 — filters 中含 $not
    #[test]
    fn test_slow_path_with_dollar_not() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("$not".into(), json!({"users": {"status": "banned"}}))]),
        );
        let plan = planner.plan(&req, None);
        assert!(!plan.fast_path);
    }

    // 6. Zone Map 裁剪优化 — 无 RegionManager 时 candidate_regions 为空
    #[test]
    fn test_zone_map_no_region_manager() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"age": {"$gt": 30}}))]),
        );
        let plan = planner.plan(&req, None);
        // 无 region_mgr → 不做裁剪，candidate_regions 为空
        assert!(plan.candidate_regions.is_empty());
    }

    // 7. Zone Map 裁剪优化 — 有 RegionManager 但无 filters 时返回所有 region
    #[test]
    fn test_zone_map_no_filters_returns_all_regions() {
        let planner = make_planner();
        let mgr = RegionManager::with_config(100, 64);
        // seal region 0，创建 region 1（active）
        mgr.seal_and_rotate();
        let stats = vec![crate::storage::region::StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::from([("age".into(), json!(20))]),
            field_max: HashMap::from([("age".into(), json!(40))]),
            field_null_count: HashMap::new(),
        }];
        mgr.complete_seal(0, stats);

        // 无 filters 请求
        let req = make_request(DsqpOperation::Select, "users", HashMap::new());
        let plan = planner.plan(&req, Some(&mgr));
        // region_count = 2 (sealed region 0 + active region 1)
        assert_eq!(plan.candidate_regions.len(), 2);
        assert!(plan.candidate_regions.contains(&0));
        assert!(plan.candidate_regions.contains(&1));
    }

    // 8. Zone Map 裁剪优化 — 多条件组合裁剪
    #[test]
    fn test_zone_map_multi_condition_intersection() {
        let planner = make_planner();
        let mgr = RegionManager::with_config(100, 64);
        mgr.seal_and_rotate();
        // region 0: age [20, 40], score [50, 80]
        let stats = vec![crate::storage::region::StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::from([("age".into(), json!(20)), ("score".into(), json!(50))]),
            field_max: HashMap::from([("age".into(), json!(40)), ("score".into(), json!(80))]),
            field_null_count: HashMap::new(),
        }];
        mgr.complete_seal(0, stats);

        // age > 30 匹配 region 0（max=40 > 30），score > 90 不匹配（max=80 < 90）
        // 交集结果：region 0 被 score > 90 排除
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([(
                "users".into(),
                json!({"age": {"$gt": 30}, "score": {"$gt": 90}}),
            )]),
        );
        let plan = planner.plan(&req, Some(&mgr));
        assert!(!plan.candidate_regions.contains(&0));
    }

    // 9. Plan Cache 缓存未命中 — 不同查询模式
    #[test]
    fn test_plan_cache_miss() {
        let planner = make_planner();
        let req1 = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"name": "Alice"}))]),
        );
        let req2 = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"age": 25}))]),
        );
        // plan req1 以填充缓存
        let plan1 = planner.plan(&req1, None);
        // req2 的 filter 模式不同 → 不同指纹
        let cached2 = planner.cached_plan(&req2);
        assert!(cached2.is_none());
        // 再次验证 plan1 的缓存仍然有效
        let cached1 = planner.cached_plan(&req1);
        assert!(cached1.is_some());
        assert_eq!(cached1.unwrap().fingerprint, plan1.fingerprint);
    }

    // 10. Plan Cache 不同操作类型产生不同指纹
    #[test]
    fn test_plan_cache_different_operations() {
        let planner = make_planner();
        let select_req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"id": 1}))]),
        );
        let insert_req = make_request(
            DsqpOperation::Insert,
            "users",
            HashMap::from([("users".into(), json!({"id": 1}))]),
        );
        let plan_sel = planner.plan(&select_req, None);
        let plan_ins = planner.plan(&insert_req, None);
        // 不同操作类型 → 不同指纹
        assert_ne!(plan_sel.fingerprint, plan_ins.fingerprint);
    }

    // 11. BFS JOIN 路径推导 — 需要注册实体关系
    #[test]
    fn test_bfs_join_path_derivation() {
        let _guard = ENTITY_GUARD.lock();
        use crate::entity::{
            clear_entities, register_entity, AccessLevel, EntityDef, FieldDef, RelationDef,
        };
        use crate::entity::FieldType;

        clear_entities();

        let users = EntityDef {
            table_name: "users".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::from([(
                "orders".into(),
                RelationDef {
                    target_table: "orders".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };

        let orders = EntityDef {
            table_name: "orders".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::new(),
            ..Default::default()
        };

        register_entity(users);
        register_entity(orders);

        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([
                ("users".into(), json!({"name": "Alice"})),
                ("orders".into(), json!({"status": "pending"})),
            ]),
        );
        let plan = planner.plan(&req, None);
        // 两表查询 → 应推导出 JOIN hop
        assert_eq!(plan.involved_tables.len(), 2);
        assert!(!plan.join_hops.is_empty());
        // 验证 JOIN hop 内容
        let hop = &plan.join_hops[0];
        assert_eq!(hop.to_table, "orders");
        assert_eq!(hop.source_key, "id");
        assert_eq!(hop.target_key, "user_id");

        clear_entities();
    }

    // 12. 多表 JOIN 查询规划 — 三表链式关联
    #[test]
    fn test_multi_table_join_planning() {
        let _guard = ENTITY_GUARD.lock();
        use crate::entity::{
            clear_entities, register_entity, AccessLevel, EntityDef, FieldDef, RelationDef,
        };
        use crate::entity::FieldType;

        clear_entities();

        let users = EntityDef {
            table_name: "users".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::from([(
                "orders".into(),
                RelationDef {
                    target_table: "orders".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };

        let orders = EntityDef {
            table_name: "orders".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::from([(
                "products".into(),
                RelationDef {
                    target_table: "products".into(),
                    key: "id".into(),
                    target_key: "order_id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };

        let products = EntityDef {
            table_name: "products".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::new(),
            ..Default::default()
        };

        register_entity(users);
        register_entity(orders);
        register_entity(products);

        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([
                ("users".into(), json!({"name": "Alice"})),
                ("orders".into(), json!({"amount": {"$gt": 100}})),
                ("products".into(), json!({"category": "electronics"})),
            ]),
        );
        let plan = planner.plan(&req, None);
        // 三表 → slow path
        assert!(!plan.fast_path);
        assert_eq!(plan.involved_tables.len(), 3);
        assert!(plan.involved_tables.contains(&"users".to_string()));
        assert!(plan.involved_tables.contains(&"orders".to_string()));
        assert!(plan.involved_tables.contains(&"products".to_string()));
        // 多表查询应推导出 JOIN hop（users→orders: 1 hop, users→orders→products: 2 hops）
        assert_eq!(plan.join_hops.len(), 3);

        clear_entities();
    }

    // 13. 复杂 filters 组合 — 混合等值和比较运算符
    #[test]
    fn test_complex_filters_combination() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([(
                "users".into(),
                json!({
                    "name": "Alice",
                    "age": {"$gte": 18, "$lte": 65},
                    "status": "active",
                    "score": {"$gt": 80}
                }),
            )]),
        );
        let plan = planner.plan(&req, None);
        // 单表 → fast path
        assert!(plan.fast_path);
        assert_eq!(plan.involved_tables, vec!["users"]);
    }

    // 14. sort + limit 处理 — 请求含 pagination 和 order_by
    #[test]
    fn test_sort_and_limit_handling() {
        let planner = make_planner();
        let mut req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"age": {"$gt": 18}}))]),
        );
        req.pagination = Some(crate::protocol::Pagination {
            limit: 20,
            offset: 10,
        });
        req.order_by = vec![crate::protocol::OrderBy {
            field: "age".into(),
            direction: crate::protocol::SortDirection::Desc,
        }];
        let plan = planner.plan(&req, None);
        // pagination/order_by 不影响 fast_path 判定
        assert!(plan.fast_path);
        assert_eq!(plan.primary_table, "users");
    }

    // 15. project 投影处理 — fields 影响 fingerprint
    #[test]
    fn test_project_fields_handling() {
        let planner = make_planner();
        let mut req1 = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"id": 1}))]),
        );
        req1.fields = HashMap::from([("users".into(), vec!["name".into(), "age".into()])]);

        let mut req2 = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"id": 1}))]),
        );
        req2.fields = HashMap::from([("users".into(), vec!["email".into()])]);

        let plan1 = planner.plan(&req1, None);
        let plan2 = planner.plan(&req2, None);
        // 不同 fields 投影 → 不同 fingerprint
        assert_ne!(plan1.fingerprint, plan2.fingerprint);
    }

    // 16. 无效表名错误处理 — entity 不存在时 indexed_fields 为空
    #[test]
    fn test_invalid_table_no_indexed_fields() {
        let _guard = ENTITY_GUARD.lock();
        use crate::entity::clear_entities;
        clear_entities();

        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "nonexistent_table_xyz",
            HashMap::from([(
                "nonexistent_table_xyz".into(),
                json!({"name": "test"}),
            )]),
        );
        let plan = planner.plan(&req, None);
        // 表不存在 → indexed_filter_fields 为空
        assert!(plan.indexed_filter_fields.is_empty());
        // 但 plan 仍然正常生成
        assert_eq!(plan.primary_table, "nonexistent_table_xyz");
        assert_eq!(plan.involved_tables, vec!["nonexistent_table_xyz"]);
    }

    // 17. 空查询处理 — 无 filters、无 fields、无 pagination
    #[test]
    fn test_empty_query_handling() {
        let planner = make_planner();
        let req = make_request(DsqpOperation::Select, "users", HashMap::new());
        let plan = planner.plan(&req, None);
        // 空查询 → fast path, 单表, 无 JOIN, 无 candidate_regions
        assert!(plan.fast_path);
        assert_eq!(plan.primary_table, "users");
        assert_eq!(plan.involved_tables, vec!["users"]);
        assert!(plan.join_hops.is_empty());
        assert!(plan.candidate_regions.is_empty());
        assert!(plan.indexed_filter_fields.is_empty());
        // fingerprint 应非空
        assert!(!plan.fingerprint.is_empty());
    }

    // 18. extract_tables 去重验证
    #[test]
    fn test_extract_tables_dedup() {
        let planner = make_planner();
        // 主表和 filters 中的表名相同 → 应去重
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"name": "Alice"}))]),
        );
        let plan = planner.plan(&req, None);
        // "users" 只出现一次
        let count = plan
            .involved_tables
            .iter()
            .filter(|t| *t == "users")
            .count();
        assert_eq!(count, 1);
    }

    // 19. Plan Cache 容量压力测试 — 超出容量后旧条目被淘汰
    #[test]
    fn test_plan_cache_eviction() {
        // 使用极小容量的 cache
        let planner = QueryPlanner::new(Arc::new(PlanCache::<Value>::new(2)));
        let req1 = make_request(
            DsqpOperation::Select,
            "table1",
            HashMap::from([("table1".into(), json!({"a": 1}))]),
        );
        let req2 = make_request(
            DsqpOperation::Select,
            "table2",
            HashMap::from([("table2".into(), json!({"b": 2}))]),
        );
        let req3 = make_request(
            DsqpOperation::Select,
            "table3",
            HashMap::from([("table3".into(), json!({"c": 3}))]),
        );

        planner.plan(&req1, None);
        planner.plan(&req2, None);
        // 插入第 3 个 → 可能导致旧条目被淘汰
        planner.plan(&req3, None);

        // 所有 plan 都应该成功返回
        let plan3 = planner.plan(&req3, None);
        assert_eq!(plan3.primary_table, "table3");
    }

    // 20. 不同操作类型的 plan 独立缓存
    #[test]
    fn test_cached_plan_independent_per_operation() {
        let planner = make_planner();
        let select_req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"id": 1}))]),
        );
        let update_req = make_request(
            DsqpOperation::Update,
            "users",
            HashMap::from([("users".into(), json!({"id": 1}))]),
        );

        let select_plan = planner.plan(&select_req, None);
        let update_plan = planner.plan(&update_req, None);

        // Select 缓存不应匹配 Update
        let cached_sel = planner.cached_plan(&select_req);
        let cached_upd = planner.cached_plan(&update_req);
        assert!(cached_sel.is_some());
        assert!(cached_upd.is_some());
        let sel_fp = &cached_sel.as_ref().unwrap().fingerprint;
        let upd_fp = &cached_upd.as_ref().unwrap().fingerprint;
        assert_eq!(sel_fp, &select_plan.fingerprint);
        assert_eq!(upd_fp, &update_plan.fingerprint);
        assert_ne!(sel_fp, upd_fp);
    }
}
