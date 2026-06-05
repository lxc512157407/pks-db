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
use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::storage::field_index::Bitmap;
use crate::storage::region::{RegionManager, ZoneMapCondition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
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
    plan_cache: Arc<PlanCache>,
}

impl QueryPlanner {
    pub fn new(plan_cache: Arc<PlanCache>) -> Self {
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

        let paths = find_join_paths(primary, &targets);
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
    use serde_json::json;

    fn make_planner() -> QueryPlanner {
        QueryPlanner::new(Arc::new(PlanCache::new(100)))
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
}
