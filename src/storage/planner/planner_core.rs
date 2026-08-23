use crate::cache;
use crate::cache::PlanCache;
use crate::entity::{EntityDef, RelationGraph, find_join_paths};
use crate::protocol::DsqpRequest;
use crate::storage::region::{RegionManager, ZoneMapCondition};
use dashmap::DashMap;
use serde_json::Value;
use std::sync::Arc;

use super::types::{JoinStep, QueryPlan};

/// 查询规划器 — 将 DSQP 请求编译为最优执行计划
///
/// v0.6（Plan 4 P4.R1）：持有实例级 `entity_graph` / `relation_graph`，
/// 替代原全局 ENTITY_GRAPH / RELATION_GRAPH，支持多实例隔离。
pub struct QueryPlanner {
    pub(crate) plan_cache: Arc<PlanCache<Value>>,
    pub(crate) entity_graph: Arc<DashMap<String, EntityDef>>,
    pub(crate) relation_graph: Arc<RelationGraph>,
}

impl QueryPlanner {
    /// 创建查询规划器，注入实例级 entity / relation 图（Plan 4 P4.R1）
    pub fn new(
        plan_cache: Arc<PlanCache<Value>>,
        entity_graph: Arc<DashMap<String, EntityDef>>,
        relation_graph: Arc<RelationGraph>,
    ) -> Self {
        Self {
            plan_cache,
            entity_graph,
            relation_graph,
        }
    }

    /// Build a query plan for the given DSQP request.
    /// Checks plan cache first; if miss, builds and caches.
    pub fn plan(&self, req: &DsqpRequest, region_mgr: Option<&RegionManager>) -> QueryPlan {
        // 工作项4：先查计划缓存，命中则直接复用，跳过 extract_tables / fast_path /
        // join_hops / region 剪枝的重建。计划缓存经工作项3（executor 复用）已跨请求
        // 共享——此前 plan() 只写不读（cached_plan() 从未被调用），现在激活读取。
        if let Some(cached) = self.cached_plan(req) {
            tracing::debug!("query plan cache hit, skipping rebuild");
            return cached;
        }
        let tables = self.extract_tables(req);
        let fast_path = self.is_fast_path(req, &tables);
        let join_hops = self.derive_join_hops(req, &tables);
        let candidate_regions = self.prune_regions(req, region_mgr);
        let indexed_fields = self.find_indexed_fields(req);
        tracing::debug!(
            operation = %req.operation,
            table = %req.table,
            filter_count = req.filters.len(),
            field_count = req.fields.values().map(Vec::len).sum::<usize>(),
            "query-planning request summary"
        );

        let fingerprint = cache::fingerprint(
            &req.operation.to_string(),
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

        // Cache the plan — 缓存键必须纳入 query_text：extract_tables 会解析
        // query_text 中的 SQL 提取涉及的表，两个 operation/table/filters/fields
        // 相同但 query_text 不同的请求会算出不同的 involved_tables / join_hops，
        // 若共享缓存键，cached_plan 会返回错误计划。
        let cache_key: Arc<str> = Self::cache_key(req, &fingerprint).into();
        if let Ok(plan_json) = serde_json::to_value(&plan) {
            self.plan_cache.insert_plan(cache_key, plan_json);
        }
        plan
    }

    /// Try to get a cached plan for this request.
    pub fn cached_plan(&self, req: &DsqpRequest) -> Option<QueryPlan> {
        let fingerprint = cache::fingerprint(
            &req.operation.to_string(),
            &req.table,
            &req.filters,
            &req.fields,
        );
        let cache_key = Self::cache_key(req, &fingerprint);
        self.plan_cache
            .get_plan(&cache_key)
            .and_then(|v| serde_json::from_value(v).ok())
    }

    /// 构造缓存键：在结构指纹基础上追加 query_text，避免不同 SQL 共享缓存。
    /// query_text 为空时退化为纯结构指纹（与旧行为兼容）。
    fn cache_key(req: &DsqpRequest, fingerprint: &str) -> String {
        match req.query_text.as_deref() {
            Some(qt) if !qt.is_empty() => format!("{}|qt:{}", fingerprint, qt),
            _ => fingerprint.to_string(),
        }
    }

    /// Clear all cached plans. Must be called after schema/table changes to avoid stale plans.
    pub fn clear_plan_cache(&self) {
        self.plan_cache.clear();
    }

    /// Extract all table names from the request.
    pub(crate) fn extract_tables(&self, req: &DsqpRequest) -> Vec<String> {
        let mut tables = vec![req.table.clone()];
        for key in req.filters.keys() {
            if !key.starts_with('$') && key != &req.table {
                tables.push(key.clone());
            }
        }
        self.extract_tables_from_value(&req.data, &mut tables);
        self.extract_tables_from_value(
            &Value::Object(req.filters.clone().into_iter().collect()),
            &mut tables,
        );
        if let Some(query_text) = &req.query_text {
            self.extract_tables_from_sql(query_text, &mut tables);
        }
        tables.sort();
        tables.dedup();
        tables
    }

    fn extract_tables_from_value(&self, value: &Value, tables: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(table) = map.get("table").and_then(Value::as_str) {
                    tables.push(table.to_string());
                }
                if let Some(table) = map.get("from").and_then(Value::as_str) {
                    tables.push(table.to_string());
                }
                for key in ["query", "subquery", "select", "source"] {
                    if let Some(nested) = map.get(key) {
                        self.extract_tables_from_value(nested, tables);
                    }
                }
                for value in map.values() {
                    if let Some(sql) = value.as_str() {
                        self.extract_tables_from_sql(sql, tables);
                    } else {
                        self.extract_tables_from_value(value, tables);
                    }
                }
            }
            Value::Array(values) => {
                for value in values {
                    self.extract_tables_from_value(value, tables);
                }
            }
            Value::String(sql) => self.extract_tables_from_sql(sql, tables),
            _ => {}
        }
    }

    fn extract_tables_from_sql(&self, sql: &str, tables: &mut Vec<String>) {
        // 规范化：把逗号/括号/分号前后加空格，使逗号成为独立 token，
        // 以支持 `FROM a, b, c` 多表语法（旧实现把逗号当分隔符切掉，
        // 导致逗号后的表全部漏提取，进而漏掉 JOIN 路径推导）。
        let normalized = sql
            .replace(',', " , ")
            .replace('(', " ( ")
            .replace(')', " ) ")
            .replace(';', " ; ");
        let tokens: Vec<&str> = normalized.split_whitespace().collect();

        let mut expect_table = false;
        let mut last_was_table = false;
        for tok in tokens {
            let lower = tok.to_ascii_lowercase();
            if lower == "from" || lower == "join" {
                expect_table = true;
                last_was_table = false;
            } else if tok == "," {
                // 逗号延续多表列表：前一个 token 是表名 → 下一个期待表名
                if last_was_table {
                    expect_table = true;
                }
                last_was_table = false;
            } else if expect_table {
                let table =
                    tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '.');
                if !table.is_empty() && !Self::is_sql_keyword(table) {
                    tables.push(table.to_string());
                    last_was_table = true;
                } else {
                    last_was_table = false;
                }
                expect_table = false;
            } else {
                last_was_table = false;
            }
        }
    }

    fn is_sql_keyword(token: &str) -> bool {
        matches!(
            token.to_ascii_lowercase().as_str(),
            "select" | "where" | "on" | "inner" | "left" | "right" | "full" | "outer" | "join"
        )
    }

    /// Fast path: single-table + equality/comparison filters only.
    /// Multi-table or $or/$and/$not → slow path.
    pub(crate) fn is_fast_path(&self, req: &DsqpRequest, tables: &[String]) -> bool {
        if tables.len() > 1 {
            return false;
        }
        for (table_name, conditions) in &req.filters {
            if table_name.starts_with('$') {
                return false;
            }
            if let Value::Object(fields) = conditions {
                for (_field, cond) in fields {
                    if let Value::Object(_) = cond
                        && (cond.get("$or").is_some()
                            || cond.get("$and").is_some()
                            || cond.get("$not").is_some())
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Derive JOIN hops using BFS on EntitySchema relations.
    pub(crate) fn derive_join_hops(&self, req: &DsqpRequest, tables: &[String]) -> Vec<JoinStep> {
        if tables.len() <= 1 {
            return vec![];
        }

        let mut all_hops = Vec::new();
        let primary = &req.table;
        let targets: Vec<String> = tables.iter().filter(|t| *t != primary).cloned().collect();

        let paths = find_join_paths(&self.relation_graph, primary, &targets, None);
        for (_target, hops) in paths {
            for hop in hops {
                all_hops.push(JoinStep {
                    from_table: primary.clone(),
                    to_table: hop.table.clone(),
                    source_key: hop.source_key.clone(),
                    target_key: hop.target_key.clone(),
                });
            }
        }
        all_hops
    }

    /// Use Zone Map to prune sealed regions.
    pub(crate) fn prune_regions(
        &self,
        req: &DsqpRequest,
        region_mgr: Option<&RegionManager>,
    ) -> Vec<u32> {
        let Some(mgr) = region_mgr else {
            return vec![];
        };

        let table_filters = match req.filters.get(&req.table) {
            Some(Value::Object(fields)) => fields,
            _ => return (0..mgr.region_count() as u32).collect(),
        };

        let zone_conditions = self.extract_zone_conditions(table_filters);
        if zone_conditions.is_empty() {
            return (0..mgr.region_count() as u32).collect();
        }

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
    pub(crate) fn extract_zone_conditions(
        &self,
        fields: &serde_json::Map<String, Value>,
    ) -> Vec<(String, ZoneMapCondition)> {
        let mut conditions = Vec::new();
        for (field, cond) in fields {
            if let Value::Object(ops) = cond {
                for (op, val) in ops {
                    // 过滤 NaN/Infinity：serde_json::Number 不支持这些值，
                    // from_f64 会返回 None。原代码 unwrap 会导致 panic（A-66 修复）。
                    // 语义：非有限数值的条件直接视为无 ZoneMap 约束（不裁剪区域）。
                    let zc = match op.as_str() {
                        "$gt" => val.as_f64().filter(|n| n.is_finite()).and_then(|n| {
                            serde_json::Number::from_f64(n)
                                .map(|num| ZoneMapCondition::Gt(Value::Number(num)))
                        }),
                        "$gte" => val.as_f64().filter(|n| n.is_finite()).and_then(|n| {
                            serde_json::Number::from_f64(n)
                                .map(|num| ZoneMapCondition::Gte(Value::Number(num)))
                        }),
                        "$lt" => val.as_f64().filter(|n| n.is_finite()).and_then(|n| {
                            serde_json::Number::from_f64(n)
                                .map(|num| ZoneMapCondition::Lt(Value::Number(num)))
                        }),
                        "$lte" => val.as_f64().filter(|n| n.is_finite()).and_then(|n| {
                            serde_json::Number::from_f64(n)
                                .map(|num| ZoneMapCondition::Lte(Value::Number(num)))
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
    pub(crate) fn find_indexed_fields(&self, req: &DsqpRequest) -> Vec<String> {
        let Some(entity) = self.entity_graph.get(&req.table) else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::RelationGraph;
    use crate::protocol::DsqpOperation;
    use dashmap::DashMap;

    fn make_planner() -> QueryPlanner {
        QueryPlanner::new(
            Arc::new(PlanCache::<Value>::new(64)),
            Arc::new(DashMap::new()),
            Arc::new(RelationGraph::new()),
        )
    }

    /// 工作项5：锁死 `plan()` 用 `req.operation.to_string()`（Display）而非
    /// `format!("{:?}", ...)`（Debug）。`dispatch.rs:121` 的结果缓存键同样用
    /// `to_string()`（dispatch.rs:116）—— 两套缓存的 operation 序列化必须一致，
    /// 否则同一查询算出不同指纹，跨缓存关联（计划缓存 ↔ 结果缓存）失效。
    #[test]
    fn plan_fingerprint_uses_operation_display_not_debug() {
        let planner = make_planner();
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        };
        let plan = planner.plan(&req, None);
        let expected = cache::fingerprint(
            &req.operation.to_string(),
            &req.table,
            &req.filters,
            &req.fields,
        );
        assert_eq!(
            plan.fingerprint, expected,
            "plan() 必须用 to_string() 序列化 operation，与 dispatch 结果缓存键保持一致"
        );
    }

    /// 工作项4：验证计划缓存激活——首次 plan() 写缓存，再次 plan() 命中缓存路径。
    #[test]
    fn plan_cache_hit_on_second_plan_call() {
        use serde_json::json;
        let planner = make_planner();
        let mut filters = std::collections::HashMap::new();
        filters.insert("users".to_string(), json!({"id": {"$eq": 1}}));
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters,
            ..Default::default()
        };
        let plan1 = planner.plan(&req, None);
        assert!(
            planner.cached_plan(&req).is_some(),
            "首次 plan() 后 cached_plan 应命中"
        );
        // 第二次 plan() 应走缓存命中路径（plan 首行 cached_plan 返回 Some 直接 return）
        let plan2 = planner.plan(&req, None);
        assert_eq!(plan1.fingerprint, plan2.fingerprint);
        assert_eq!(plan1.fast_path, plan2.fast_path);
        assert_eq!(plan1.involved_tables, plan2.involved_tables);
    }
}
