/// Query Planner for PKS-DB v0.5.
///
/// Responsibilities:
/// 1. Fast/Slow path routing: single-table equality 鈫?Fast (index), multi-table 鈫?Slow (planner)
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
    /// Multi-table or $or/$and/$not 鈫?slow path.
    fn is_fast_path(&self, req: &DsqpRequest, tables: &[String]) -> bool {
        if tables.len() > 1 {
            return false;
        }
        // Check for compound operators (slow path)
        for (table_name, conditions) in &req.filters {
            if table_name.starts_with('$') {
                return false; // $or, $and, $not 鈫?slow
            }
            if let Value::Object(fields) = conditions {
                for (_field, cond) in fields {
                    if let Value::Object(_) = cond {
                        // Could be a comparison operator ($gt, $lt, etc.) 鈫?still fast
                        // But $or/$and/$not 鈫?slow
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
            return vec![]; // No region manager 鈫?no pruning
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

    /// 淇濇姢鍏ㄥ眬瀹炰綋鍥剧殑娴嬭瘯浜掓枼閿侊紙閬垮厤骞惰娴嬭瘯浜掔浉骞叉壈锛?    static ENTITY_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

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
        // Region 0 max=40, age>50 鈫?pruned. Only active region 1 included.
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
    // 鏂板娴嬭瘯锛?2+ 鐢ㄤ緥锛?    // ====================================================================

    // 1. QueryPlanner::new() 鍒濆鍖?    #[test]
    fn test_query_planner_new() {
        let cache = Arc::new(PlanCache::<Value>::new(64));
        let planner = QueryPlanner::new(cache);
        // 鏂板缓 planner 鐨?plan_cache 搴斾负绌?        let req = make_request(DsqpOperation::Select, "users", HashMap::new());
        let cached = planner.cached_plan(&req);
        assert!(cached.is_none());
    }

    // 2. plan() 蹇€熻矾寰勶紙Fast path锛夎矾鐢?鈥?鍗曡〃 + 姣旇緝杩愮畻绗︿粛璧?fast path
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
        // 鍗曡〃 + 姣旇緝杩愮畻绗︼紙$gt/$lte锛夆啋 浠嶈蛋 fast path
        assert!(plan.fast_path);
        assert_eq!(plan.involved_tables, vec!["users"]);
        assert_eq!(plan.primary_table, "users");
        assert!(plan.join_hops.is_empty());
    }

    // 3. plan() 鎱㈤€熻矾寰勶紙Slow path锛夎矾鐢?鈥?filters 涓惈 $or
    #[test]
    fn test_slow_path_with_dollar_or() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("$or".into(), json!({"users": {"age": 25}}))]),
        );
        let plan = planner.plan(&req, None);
        // $or 鎿嶄綔绗?鈫?slow path
        assert!(!plan.fast_path);
    }

    // 4. plan() 鎱㈤€熻矾寰勶紙Slow path锛夎矾鐢?鈥?filters 涓惈 $and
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

    // 5. plan() 鎱㈤€熻矾寰勶紙Slow path锛夎矾鐢?鈥?filters 涓惈 $not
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

    // 6. Zone Map 瑁佸壀浼樺寲 鈥?鏃?RegionManager 鏃?candidate_regions 涓虹┖
    #[test]
    fn test_zone_map_no_region_manager() {
        let planner = make_planner();
        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"age": {"$gt": 30}}))]),
        );
        let plan = planner.plan(&req, None);
        // 鏃?region_mgr 鈫?涓嶅仛瑁佸壀锛宑andidate_regions 涓虹┖
        assert!(plan.candidate_regions.is_empty());
    }

    // 7. Zone Map 瑁佸壀浼樺寲 鈥?鏈?RegionManager 浣嗘棤 filters 鏃惰繑鍥炴墍鏈?region
    #[test]
    fn test_zone_map_no_filters_returns_all_regions() {
        let planner = make_planner();
        let mgr = RegionManager::with_config(100, 64);
        // seal region 0锛屽垱寤?region 1锛坅ctive锛?        mgr.seal_and_rotate();
        let stats = vec![crate::storage::region::StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::from([("age".into(), json!(20))]),
            field_max: HashMap::from([("age".into(), json!(40))]),
            field_null_count: HashMap::new(),
        }];
        mgr.complete_seal(0, stats);

        // 鏃?filters 璇锋眰
        let req = make_request(DsqpOperation::Select, "users", HashMap::new());
        let plan = planner.plan(&req, Some(&mgr));
        // region_count = 2 (sealed region 0 + active region 1)
        assert_eq!(plan.candidate_regions.len(), 2);
        assert!(plan.candidate_regions.contains(&0));
        assert!(plan.candidate_regions.contains(&1));
    }

    // 8. Zone Map 瑁佸壀浼樺寲 鈥?澶氭潯浠剁粍鍚堣鍓?    #[test]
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

        // age > 30 鍖归厤 region 0锛坢ax=40 > 30锛夛紝score > 90 涓嶅尮閰嶏紙max=80 < 90锛?        // 浜ら泦缁撴灉锛歳egion 0 琚?score > 90 鎺掗櫎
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

    // 9. Plan Cache 缂撳瓨鏈懡涓?鈥?涓嶅悓鏌ヨ妯″紡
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
        // plan req1 浠ュ～鍏呯紦瀛?        let plan1 = planner.plan(&req1, None);
        // req2 鐨?filter 妯″紡涓嶅悓 鈫?涓嶅悓鎸囩汗
        let cached2 = planner.cached_plan(&req2);
        assert!(cached2.is_none());
        // 鍐嶆楠岃瘉 plan1 鐨勭紦瀛樹粛鐒舵湁鏁?        let cached1 = planner.cached_plan(&req1);
        assert!(cached1.is_some());
        assert_eq!(cached1.unwrap().fingerprint, plan1.fingerprint);
    }

    // 10. Plan Cache 涓嶅悓鎿嶄綔绫诲瀷浜х敓涓嶅悓鎸囩汗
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
        // 涓嶅悓鎿嶄綔绫诲瀷 鈫?涓嶅悓鎸囩汗
        assert_ne!(plan_sel.fingerprint, plan_ins.fingerprint);
    }

    // 11. BFS JOIN 璺緞鎺ㄥ 鈥?闇€瑕佹敞鍐屽疄浣撳叧绯?    #[test]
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
        // 涓よ〃鏌ヨ 鈫?搴旀帹瀵煎嚭 JOIN hop
        assert_eq!(plan.involved_tables.len(), 2);
        assert!(!plan.join_hops.is_empty());
        // 楠岃瘉 JOIN hop 鍐呭
        let hop = &plan.join_hops[0];
        assert_eq!(hop.to_table, "orders");
        assert_eq!(hop.source_key, "id");
        assert_eq!(hop.target_key, "user_id");

        clear_entities();
    }

    // 12. 澶氳〃 JOIN 鏌ヨ瑙勫垝 鈥?涓夎〃閾惧紡鍏宠仈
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
        // 涓夎〃 鈫?slow path
        assert!(!plan.fast_path);
        assert_eq!(plan.involved_tables.len(), 3);
        assert!(plan.involved_tables.contains(&"users".to_string()));
        assert!(plan.involved_tables.contains(&"orders".to_string()));
        assert!(plan.involved_tables.contains(&"products".to_string()));
        // 澶氳〃鏌ヨ搴旀帹瀵煎嚭 JOIN hop锛坲sers鈫抩rders: 1 hop, users鈫抩rders鈫抪roducts: 2 hops锛?        assert_eq!(plan.join_hops.len(), 3);

        clear_entities();
    }

    // 13. 澶嶆潅 filters 缁勫悎 鈥?娣峰悎绛夊€煎拰姣旇緝杩愮畻绗?    #[test]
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
        // 鍗曡〃 鈫?fast path
        assert!(plan.fast_path);
        assert_eq!(plan.involved_tables, vec!["users"]);
    }

    // 14. sort + limit 澶勭悊 鈥?璇锋眰鍚?pagination 鍜?order_by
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
        // pagination/order_by 涓嶅奖鍝?fast_path 鍒ゅ畾
        assert!(plan.fast_path);
        assert_eq!(plan.primary_table, "users");
    }

    // 15. project 鎶曞奖澶勭悊 鈥?fields 褰卞搷 fingerprint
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
        // 涓嶅悓 fields 鎶曞奖 鈫?涓嶅悓 fingerprint
        assert_ne!(plan1.fingerprint, plan2.fingerprint);
    }

    // 16. 鏃犳晥琛ㄥ悕閿欒澶勭悊 鈥?entity 涓嶅瓨鍦ㄦ椂 indexed_fields 涓虹┖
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
        // 琛ㄤ笉瀛樺湪 鈫?indexed_filter_fields 涓虹┖
        assert!(plan.indexed_filter_fields.is_empty());
        // 浣?plan 浠嶇劧姝ｅ父鐢熸垚
        assert_eq!(plan.primary_table, "nonexistent_table_xyz");
        assert_eq!(plan.involved_tables, vec!["nonexistent_table_xyz"]);
    }

    // 17. 绌烘煡璇㈠鐞?鈥?鏃?filters銆佹棤 fields銆佹棤 pagination
    #[test]
    fn test_empty_query_handling() {
        let planner = make_planner();
        let req = make_request(DsqpOperation::Select, "users", HashMap::new());
        let plan = planner.plan(&req, None);
        // 绌烘煡璇?鈫?fast path, 鍗曡〃, 鏃?JOIN, 鏃?candidate_regions
        assert!(plan.fast_path);
        assert_eq!(plan.primary_table, "users");
        assert_eq!(plan.involved_tables, vec!["users"]);
        assert!(plan.join_hops.is_empty());
        assert!(plan.candidate_regions.is_empty());
        assert!(plan.indexed_filter_fields.is_empty());
        // fingerprint 搴旈潪绌?        assert!(!plan.fingerprint.is_empty());
    }

    // 18. extract_tables 鍘婚噸楠岃瘉
    #[test]
    fn test_extract_tables_dedup() {
        let planner = make_planner();
        // 涓昏〃鍜?filters 涓殑琛ㄥ悕鐩稿悓 鈫?搴斿幓閲?        let req = make_request(
            DsqpOperation::Select,
            "users",
            HashMap::from([("users".into(), json!({"name": "Alice"}))]),
        );
        let plan = planner.plan(&req, None);
        // "users" 鍙嚭鐜颁竴娆?        let count = plan
            .involved_tables
            .iter()
            .filter(|t| *t == "users")
            .count();
        assert_eq!(count, 1);
    }

    // 19. Plan Cache 瀹归噺鍘嬪姏娴嬭瘯 鈥?瓒呭嚭瀹归噺鍚庢棫鏉＄洰琚窐姹?    #[test]
    fn test_plan_cache_eviction() {
        // 浣跨敤鏋佸皬瀹归噺鐨?cache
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
        // 鎻掑叆绗?3 涓?鈫?鍙兘瀵艰嚧鏃ф潯鐩娣樻卑
        planner.plan(&req3, None);

        // 鎵€鏈?plan 閮藉簲璇ユ垚鍔熻繑鍥?        let plan3 = planner.plan(&req3, None);
        assert_eq!(plan3.primary_table, "table3");
    }

    // 20. 涓嶅悓鎿嶄綔绫诲瀷鐨?plan 鐙珛缂撳瓨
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

        // Select 缂撳瓨涓嶅簲鍖归厤 Update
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
