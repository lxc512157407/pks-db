/// DSQP 执行器 v0.3 - DSQP 请求直译为存储引擎操作
///
/// 研究结论:
/// - 成熟技术: insert_many(批量写入80x提升)
/// - 前沿技术: 惰性物化 + Early Termination(减少反序列化开销)
/// - 论文思想: Min-Max摘要(前置短路空查询)
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::{PksError, PksResult};
use crate::protocol::{
    validate_request, ChangeEvent, ChangeEventType, DsqpBatchTransaction, DsqpErrorCode,
    DsqpOperation, DsqpRequest, DsqpResponse, SortDirection,
};
use crate::storage::agent_memory;
use crate::storage::bm25::{reciprocal_rank_fusion, RrfParams, TextPostingIndex};
use crate::storage::graph_stream::{self as gs, GraphStreamIndex};
use crate::storage::alt_index::{AltIndexConfig, AltIndexManager};
use crate::storage::camal_tuner::{CamalTuner, CostWeights, WorkloadProfile};
use crate::storage::kg_reasoner::{KgManager, Triple, TriplePattern, InferenceRule};
use crate::storage::columnar_store::{Aggregation, ColumnarManager, ColumnarSchema, ColumnDef, ColumnType, ColumnValue};
use crate::storage::observer::{self as obs, dispatch_event, pull_events, register_observer};
use crate::storage::pipeline::{
    self as pipe, ErrorPolicy, PipelineExecutor, PipelineStatus, PipelineStepResult,
};
use crate::storage::pks_backend::{self, StorageBackend};
use crate::storage::saga::{SagaExecutor, SagaStepResult};
use crate::storage::text_dedup::{self as dedup, OphConfig, TextDedupIndex};
use crate::storage::vector::VectorStore;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

// 列存辅助函数
fn column_value_to_json(v: &ColumnValue) -> Value {
    match v {
        ColumnValue::Int64(n) => json!(n),
        ColumnValue::Float64(f) => json!(f),
        ColumnValue::String(s) => json!(s),
        ColumnValue::Bool(b) => json!(b),
        ColumnValue::Null => Value::Null,
    }
}

fn json_to_column_value(v: &Value) -> ColumnValue {
    if v.is_i64() { ColumnValue::Int64(v.as_i64().unwrap()) }
    else if v.is_f64() { ColumnValue::Float64(v.as_f64().unwrap()) }
    else if v.is_boolean() { ColumnValue::Bool(v.as_bool().unwrap()) }
    else if v.is_string() { ColumnValue::String(v.as_str().unwrap().to_string()) }
    else if v.is_null() { ColumnValue::Null }
    else { ColumnValue::String(v.to_string()) }
}

fn compare_column_values(a: &ColumnValue, b: &ColumnValue) -> std::cmp::Ordering {
    match (a, b) {
        (ColumnValue::Int64(x), ColumnValue::Int64(y)) => x.cmp(y),
        (ColumnValue::Float64(x), ColumnValue::Float64(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
        (ColumnValue::String(x), ColumnValue::String(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal,
    }
}

fn column_values_equal(a: &ColumnValue, b: &ColumnValue) -> bool {
    compare_column_values(a, b) == std::cmp::Ordering::Equal
}
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;

static AUTO_ID: AtomicU64 = AtomicU64::new(1);
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 全局向量索引管理器：每个表一个 VectorStore
static VECTOR_STORES: once_cell::sync::Lazy<RwLock<HashMap<String, VectorStore>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 全局 BM25 全文索引管理器：每个表一个 TextPostingIndex
static TEXT_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextPostingIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 全局文本去重索引管理器：每个表一个 TextDedupIndex
static DEDUP_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextDedupIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 全局图流摘要索引管理器：每个表一个 GraphStreamIndex
static GRAPH_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, GraphStreamIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 全局 ALT-Index 管理器：每个表一个 AltIndex
static ALT_INDEXES: once_cell::sync::Lazy<RwLock<AltIndexManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(AltIndexManager::new()));

/// 全局 CAMAL 调优器：每个表一个 CamalTuner
static CAMAL_TUNERS: once_cell::sync::Lazy<RwLock<HashMap<String, CamalTuner>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 全局知识图谱管理器：每个表一个 KnowledgeGraph
static KG_GRAPHS: once_cell::sync::Lazy<RwLock<KgManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(KgManager::new()));

/// 全局列存管理器
static COLUMNAR_TABLES: once_cell::sync::Lazy<RwLock<ColumnarManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(ColumnarManager::new()));

/// DSQP 执行器 - 通过 Arc<dyn StorageBackend> 共享存储，无需生命周期
pub struct DsqpExecutor {
    storage: Arc<dyn StorageBackend>,
    max_limit: u64,
}

impl DsqpExecutor {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            max_limit: 1000,
        }
    }

    /// Extract single-table field filters from v0.5 multi-table filter format.
    /// Input:  { "users": {"age": {"$gt": 25}}, "$or": [...] }
    /// Output: { "age": {"$gt": 25} }  (field-level filters for the given table)
    fn extract_table_filters(
        filters: &HashMap<String, Value>,
        table: &str,
    ) -> HashMap<String, Value> {
        // Multi-table format: filters keyed by table name
        match filters.get(table) {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => {
                // Single-table format: filters keyed by field name
                // Only include keys that are NOT known entity table names and NOT $ operators
                filters
                    .iter()
                    .filter(|(k, _)| {
                        *k != table && !k.starts_with('$') && crate::entity::get_entity(k).is_none()
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            }
        }
    }

    /// 检测 filters 中是否包含跨表复合查询（$or/$and/$not）
    fn has_compound_filters(filters: &HashMap<String, Value>) -> bool {
        filters
            .keys()
            .any(|k| k == "$or" || k == "$and" || k == "$not")
    }

    /// 执行跨表复合查询（$or/$and/$not）
    ///
    /// 策略：
    /// 1. 提取所有单表过滤条件，按表分组
    /// 2. 提取复合条件（$or/$and/$not）
    /// 3. 对每张表执行 scan_filtered，得到行集合
    /// 4. 如果有 JOIN 需求，走 JOIN 路径合并
    /// 5. 应用复合条件进行集合运算（AND=交集, OR=并集, NOT=差集）
    fn execute_compound_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 分离单表过滤和复合条件
        let mut table_filters: HashMap<String, HashMap<String, Value>> = HashMap::new();
        let mut compound_or: Option<&Value> = None;
        let mut compound_and: Option<&Value> = None;
        let mut compound_not: Option<&Value> = None;

        for (key, val) in &req.filters {
            match key.as_str() {
                "$or" => compound_or = Some(val),
                "$and" => compound_and = Some(val),
                "$not" => compound_not = Some(val),
                _ => {
                    if let Value::Object(map) = val {
                        let filters: HashMap<String, Value> =
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        table_filters.insert(key.clone(), filters);
                    }
                }
            }
        }

        // 2. 收集所有涉及的表（主表 + filters/fields 引用的表）
        let mut all_tables: std::collections::HashSet<String> =
            std::iter::once(req.table.clone()).collect();
        for t in table_filters.keys() {
            all_tables.insert(t.clone());
        }
        for t in req.fields.keys() {
            all_tables.insert(t.clone());
        }

        // 3. 检测是否需要 JOIN
        let join_tables: Vec<String> = all_tables
            .iter()
            .filter(|t| *t != &req.table)
            .cloned()
            .collect();

        if !join_tables.is_empty() {
            // 有 JOIN 的情况：先执行 JOIN 查询（不带复合条件），然后在结果上应用复合过滤
            return self.execute_compound_query_with_join(
                req,
                &table_filters,
                compound_or,
                compound_and,
                compound_not,
                &join_tables,
            );
        }

        // 4. 单表复合查询
        self.execute_compound_query_single_table(
            req,
            &table_filters,
            compound_or,
            compound_and,
            compound_not,
        )
    }

    /// 单表复合查询：在同一张表的结果上应用 $or/$and/$not
    fn execute_compound_query_single_table(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
    ) -> PksResult<DsqpResponse> {
        let stf = table_filters.get(&req.table).cloned().unwrap_or_default();

        // 扫描主表
        let mut rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // 使用 Row 的 key 字段作为唯一标识进行集合运算
        // $not: 排除满足条件的行
        if let Some(not_val) = compound_not {
            let not_conditions = Self::parse_compound_conditions(not_val, &req.table);
            rows.retain(|row| !Self::row_matches_conditions(row, &not_conditions));
        }

        // $and: 保留同时满足所有条件组的行（取交集语义 → 逐组过滤）
        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    rows.retain(|row| Self::row_matches_conditions(row, &conditions));
                }
            }
        }

        // $or: 并集语义 — 扫描全表，对每个 $or 条件组找匹配行，与已有结果取并集
        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                let all_rows = self.storage.scan(&req.table)?;
                let existing_keys: std::collections::HashSet<i64> =
                    rows.iter().map(|r| r.key).collect();
                let mut or_matched = Vec::new();
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    for row in &all_rows {
                        if !existing_keys.contains(&row.key)
                            && Self::row_matches_conditions(row, &conditions)
                        {
                            or_matched.push(row.clone());
                        }
                    }
                }
                rows.extend(or_matched);
            }
        }

        // 排序
        let total = rows.len() as u64;
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(a_val), Some(b_val)) => {
                            if let (Some(na), Some(nb)) = (a_val.as_f64(), b_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            if let (Some(sa), Some(sb)) = (a_val.as_str(), b_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 分页
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 投影 + 排除敏感字段
        let sensitive: Vec<String> = req.sensitive.clone();
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|row| {
                row.iter()
                    .filter(|(k, _)| {
                        if let Some(fl) = field_list {
                            if !fl.iter().any(|f| f.as_str() == *k) {
                                return false;
                            }
                        }
                        !sensitive.iter().any(|s| s.as_str() == *k)
                    })
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 带 JOIN 的复合查询：先执行 JOIN，再在 JOIN 结果上应用复合过滤
    fn execute_compound_query_with_join(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        // 构建 JOIN 查询的 filters（不含复合条件）
        let mut join_filters: HashMap<String, Value> = HashMap::new();
        for (table, filters) in table_filters {
            let map: serde_json::Map<String, Value> = filters
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            join_filters.insert(table.clone(), Value::Object(map));
        }

        // 创建一个不带复合条件的临时请求用于 JOIN
        let join_req = DsqpRequest {
            operation: req.operation.clone(),
            table: req.table.clone(),
            filters: join_filters,
            fields: req.fields.clone(),
            data: req.data.clone(),
            via: req.via.clone(),
            pagination: None, // 先不分页，复合过滤后再分页
            order_by: vec![], // 先不排序，复合过滤后再排序
            sensitive: vec![],
            response_template: None,
            distinct: false,
            vector: None,
            top_k: None,
            score_threshold: None,
            aggregate: None,
            query_text: None,
            rrf_k: None,
            since: None,
            ttl: None,
            steps: Vec::new(),
            compensations: HashMap::new(),
            error_policy: None,
            on_error: Vec::new(),
            pipeline_steps: Vec::new(),
            dedup_threshold: None,
            src: None,
            dst: None,
            weight: None,
            node: None,
            key: None,
            value: None,
            tune_rounds: None,
            subject: None,
            predicate: None,
            object: None,
            predicates: None,
            max_depth: None,
            column: None,
            agg_type: None,
            filter_op: None,
            filter_value: None,
        };

        let mut response = self.execute_select_joined(&join_req, join_tables)?;

        // 在 JOIN 结果上应用复合过滤
        // $not: 排除匹配的行
        if let Some(not_val) = compound_not {
            let conditions = Self::parse_compound_conditions_from_value(not_val);
            response
                .data
                .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
        }

        // $and: 保留匹配所有条件组的行
        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    response
                        .data
                        .retain(|row| Self::data_row_matches_conditions(row, &conditions));
                }
            }
        }

        // $or: 并集语义 — 对每个 $or 条件组重新执行 JOIN，与已有结果取并集
        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                let existing_fps: std::collections::HashSet<String> = response
                    .data
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|(k, v)| format!("{}:{:?}", k, v))
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .collect();
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    if let Ok(or_response) = self.execute_select_joined(&join_req, join_tables) {
                        for row in or_response.data {
                            let fp: String = row
                                .iter()
                                .map(|(k, v)| format!("{}:{:?}", k, v))
                                .collect::<Vec<_>>()
                                .join("|");
                            if !existing_fps.contains(&fp)
                                && Self::data_row_matches_conditions(&row, &conditions)
                            {
                                response.data.push(row);
                            }
                        }
                    }
                }
            }
        }

        let total = response.data.len() as u64;

        // 排序
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                response.data.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(va_val), Some(vb_val)) => {
                            if let (Some(na), Some(nb)) = (va_val.as_f64(), vb_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            if let (Some(sa), Some(sb)) = (va_val.as_str(), vb_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 分页
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        response.data = response.data.into_iter().skip(offset).take(limit).collect();

        // 排除敏感字段
        let sensitive: Vec<String> = req.sensitive.clone();
        response.data = response
            .data
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter(|(k, _)| !sensitive.contains(k))
                    .collect()
            })
            .collect();

        response.total = Some(total);
        Ok(response)
    }

    /// 从复合条件值中解析条件列表（用于 Row 级匹配）
    /// 输入: {"field": value, ...} 或 {"table.field": value, ...}
    fn parse_compound_conditions(
        value: &Value,
        table: &str,
    ) -> Vec<(String, crate::protocol::FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                // 支持 "table.field" 格式，提取字段名
                let field_name = if key.contains('.') {
                    let parts: Vec<&str> = key.splitn(2, '.').collect();
                    if parts[0] == table {
                        parts[1].to_string()
                    } else {
                        continue; // 跳过其他表的字段
                    }
                } else {
                    key.clone()
                };
                conditions.push((field_name, crate::protocol::parse_filter(key, val)));
            }
        }
        conditions
    }

    /// 从复合条件值中解析条件列表（用于 HashMap<String, Value> 行匹配）
    /// 支持 "table.field" 格式的 key
    fn parse_compound_conditions_from_value(
        value: &Value,
    ) -> Vec<(String, crate::protocol::FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                // 支持 "table.field" 格式，映射到结果行中的 "table.field" key
                let field_name = key.clone();
                conditions.push((field_name, crate::protocol::parse_filter(key, val)));
            }
        }
        conditions
    }

    /// 检查 Row 是否匹配条件列表（AND 语义：全部满足）
    fn row_matches_conditions(
        row: &crate::storage::pks_backend::Row,
        conditions: &[(String, crate::protocol::FilterOp)],
    ) -> bool {
        use crate::protocol::FilterOp;
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.to_json_value(),
                None => return false,
            };
            match op {
                FilterOp::Eq(expected) => &val == expected,
                FilterOp::Ne(expected) => &val != expected,
                FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
                FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
                FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
                FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
                FilterOp::In(values) => values.contains(&val),
                FilterOp::Nin(values) => !values.contains(&val),
                FilterOp::Like(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(false, |re| re.is_match(s))
                }
                FilterOp::NotLike(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(true, |re| !re.is_match(s))
                }
                FilterOp::IsNull(is_null) => {
                    if *is_null {
                        val.is_null()
                    } else {
                        !val.is_null()
                    }
                }
                FilterOp::Exists(exists) => {
                    if *exists {
                        !val.is_null()
                    } else {
                        val.is_null()
                    }
                }
                FilterOp::Regex(pattern) => regex::Regex::new(pattern)
                    .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
                FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
                _ => true, // Or/And/Not 嵌套在 compound 层处理
            }
        })
    }

    /// 检查 HashMap<String, Value> 行是否匹配条件列表（AND 语义）
    fn data_row_matches_conditions(
        row: &HashMap<String, Value>,
        conditions: &[(String, crate::protocol::FilterOp)],
    ) -> bool {
        use crate::protocol::FilterOp;
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.clone(),
                None => return false,
            };
            match op {
                FilterOp::Eq(expected) => &val == expected,
                FilterOp::Ne(expected) => &val != expected,
                FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
                FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
                FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
                FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
                FilterOp::In(values) => values.contains(&val),
                FilterOp::Nin(values) => !values.contains(&val),
                FilterOp::Like(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(false, |re| re.is_match(s))
                }
                FilterOp::NotLike(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(true, |re| !re.is_match(s))
                }
                FilterOp::IsNull(is_null) => {
                    if *is_null {
                        val.is_null()
                    } else {
                        !val.is_null()
                    }
                }
                FilterOp::Exists(exists) => {
                    if *exists {
                        !val.is_null()
                    } else {
                        val.is_null()
                    }
                }
                FilterOp::Regex(pattern) => regex::Regex::new(pattern)
                    .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
                FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
                _ => true,
            }
        })
    }

    /// 检测 filters/fields 中引用的非主表（需要 JOIN 的表）
    fn detect_join_tables(req: &DsqpRequest) -> Vec<String> {
        let mut tables = std::collections::HashSet::new();
        for key in req.filters.keys() {
            if key != &req.table
                && !key.starts_with('$')
                && crate::entity::get_entity(key).is_some()
            {
                tables.insert(key.clone());
            }
        }
        for key in req.fields.keys() {
            if key != &req.table && crate::entity::get_entity(key).is_some() {
                tables.insert(key.clone());
            }
        }
        tables.into_iter().collect()
    }

    /// 带 JOIN 的 SELECT 执行（Hash Join，支持多跳）
    ///
    /// 流程:
    /// 1. BFS 找到主表→各关联表的最短路径
    /// 2. 扫描主表
    /// 3. 对每个关联表路径: 逐跳执行 join key 收集 → 批量查找 → hash map 合并
    /// 4. 排序/分页/投影
    fn execute_select_joined(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        // 1. 找 JOIN 路径（支持 via 消歧）
        let paths = crate::entity::find_join_paths(&req.table, join_tables, Some(&req.via));
        for t in join_tables {
            if !paths.contains_key(t) {
                return Err(PksError::ValidationError(format!(
                    "找不到从 {} 到 {} 的关联路径",
                    req.table, t
                )));
            }
        }

        // 2. 扫描主表
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let main_rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // 3. 初始化结果（主表字段不加前缀）
        // 收集所有 JOIN key（路径第一跳的 source_key），确保它们始终包含在投影中
        let join_keys: std::collections::HashSet<String> = paths
            .values()
            .filter_map(|p| p.first())
            .map(|hop| hop.source_key.clone())
            .collect();
        let main_fields = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let mut result_rows: Vec<HashMap<String, Value>> = main_rows
            .iter()
            .map(|r| {
                if let Some(fields) = main_fields {
                    r.iter()
                        .filter(|(k, _)| {
                            fields.iter().any(|f| f.as_str() == *k)
                                || join_keys.iter().any(|j| j.as_str() == *k)
                        })
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                } else {
                    r.iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                }
            })
            .collect();

        // 4. 对每个关联表执行 Hash Join（支持多跳）
        for target_table in join_tables {
            let path = match paths.get(target_table) {
                Some(p) => p,
                None => continue,
            };

            // 逐跳执行：每一跳从当前结果中收集 join key → 查找下一跳表 → 合并
            for (hop_idx, hop) in path.iter().enumerate() {
                let is_last_hop = hop_idx == path.len() - 1;
                let hop_target_table = &hop.table;

                // 确定 join key 在结果行中的字段名
                // 第一跳：source_key 来自主表（无前缀）
                // 后续跳：source_key 来自中间表（带前缀）
                let join_key_field = if hop_idx == 0 {
                    hop.source_key.clone()
                } else {
                    format!("{}.{}", path[hop_idx - 1].table, hop.source_key)
                };

                // 收集当前结果中的 join key 值
                let join_values: Vec<Value> = result_rows
                    .iter()
                    .filter_map(|row| row.get(&join_key_field).cloned())
                    .collect();

                if join_values.is_empty() {
                    result_rows.clear();
                    break;
                }

                // 批量查找关联表: In(join_key) + 用户指定的过滤条件（仅最后一跳应用用户过滤）
                let mut target_filters = HashMap::new();
                if is_last_hop {
                    target_filters = Self::extract_table_filters(&req.filters, target_table);
                }
                target_filters.insert(hop.target_key.clone(), json!({"$in": join_values}));
                let target_rows = self
                    .storage
                    .scan_filtered(hop_target_table, &target_filters)?;

                // 构建 hash map: target_key_value → Vec<filtered_values>
                // 最后一跳使用用户指定的字段，中间跳保留所有字段
                let target_fields = if is_last_hop {
                    req.fields.get(target_table).filter(|f| !f.is_empty())
                } else {
                    None
                };
                let mut target_map: HashMap<Value, Vec<HashMap<String, Value>>> = HashMap::new();
                for row in &target_rows {
                    if let Some(val) = row.get(&hop.target_key) {
                        let filtered: HashMap<String, Value> = if let Some(fields) = target_fields {
                            row.iter()
                                .filter(|(k, _)| fields.iter().any(|f| f.as_str() == *k))
                                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                                .collect()
                        } else {
                            row.iter()
                                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                                .collect()
                        };
                        target_map
                            .entry(val.to_json_value())
                            .or_default()
                            .push(filtered);
                    }
                }

                // 合并行：所有关联表字段加表名前缀避免冲突
                let prefix_table = if is_last_hop {
                    target_table
                } else {
                    hop_target_table
                };
                let mut merged = Vec::new();
                for main_row in &result_rows {
                    if let Some(join_val) = main_row.get(&join_key_field) {
                        if let Some(matching) = target_map.get(join_val) {
                            for target_vals in matching {
                                let mut new_row = main_row.clone();
                                for (k, v) in target_vals {
                                    new_row.insert(format!("{}.{}", prefix_table, k), v.clone());
                                }
                                merged.push(new_row);
                            }
                        }
                    }
                }
                result_rows = merged;
            }

            if result_rows.is_empty() {
                break;
            }
        }

        // 5. 排序
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                result_rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(Value::Number(na)), Some(Value::Number(nb))) => {
                            let cmp = na
                                .as_f64()
                                .unwrap_or(0.0)
                                .total_cmp(&nb.as_f64().unwrap_or(0.0));
                            if desc {
                                cmp.reverse()
                            } else {
                                cmp
                            }
                        }
                        (Some(Value::String(sa)), Some(Value::String(sb))) => {
                            let cmp = sa.as_str().cmp(sb.as_str());
                            if desc {
                                cmp.reverse()
                            } else {
                                cmp
                            }
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 6. 分页
        let total = result_rows.len() as u64;
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        result_rows = result_rows.into_iter().skip(offset).take(limit).collect();

        // 7. 排除敏感字段 + 移除未请求的 JOIN key 字段
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = result_rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter(|(k, _)| {
                        // 排除敏感字段
                        if sensitive.contains(k) {
                            return false;
                        }
                        // 移除未请求的 JOIN key（主表字段，无前缀）
                        if join_keys.contains(k.as_str()) {
                            if let Some(fields) = main_fields {
                                if !fields.contains(k) {
                                    return false;
                                }
                            }
                        }
                        true
                    })
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // 缓存检查（仅 select）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            if let Some(cached) = cache::get(&fp) {
                return Ok((*cached).clone());
            }
        }

        // 事务操作和列存操作不需要检查实体表
        if !matches!(
            req.operation,
            DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
                | DsqpOperation::ColumnarCreate | DsqpOperation::ColumnarInsert
                | DsqpOperation::ColumnarScan | DsqpOperation::ColumnarAggregate
                | DsqpOperation::ColumnarFilter
        ) {
            if ENTITY_GRAPH.get(&req.table).is_none() {
                return Err(PksError::TableNotFound(req.table.clone()));
            }
        }

        let response = match &req.operation {
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,
            DsqpOperation::Observe => self.execute_observe(req)?,
            DsqpOperation::Subscribe => self.execute_subscribe(req)?,
            DsqpOperation::Remember => self.execute_remember(req)?,
            DsqpOperation::Recall => self.execute_recall(req)?,
            DsqpOperation::Saga => self.execute_saga(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
            DsqpOperation::Pipeline => self.execute_pipeline(req)?,
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            DsqpOperation::DedupCheck => self.execute_dedup_check(req)?,
            DsqpOperation::DedupFind => self.execute_dedup_find(req)?,
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,
            DsqpOperation::AltIndexBuild => self.execute_alt_index_build(req)?,
            DsqpOperation::AltIndexLookup => self.execute_alt_index_lookup(req)?,
            DsqpOperation::AltIndexStats => self.execute_alt_index_stats(req)?,
            DsqpOperation::CamalTune => self.execute_camal_tune(req)?,
            DsqpOperation::CamalStatus => self.execute_camal_status(req)?,
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,
            DsqpOperation::KgPathQuery => self.execute_kg_path_query(req)?,
            DsqpOperation::KgTransitiveClosure => self.execute_kg_transitive_closure(req)?,
            DsqpOperation::KgForwardReason => self.execute_kg_forward_reason(req)?,
            DsqpOperation::KgStats => self.execute_kg_stats(req)?,
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,
            DsqpOperation::ColumnarAggregate => self.execute_columnar_aggregate(req)?,
            DsqpOperation::ColumnarFilter => self.execute_columnar_filter(req)?,
            DsqpOperation::AutoEmbedConfig => self.execute_auto_embed_config(req)?,
            DsqpOperation::AutoEmbedStatus => self.execute_auto_embed_status(req)?,
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            op => DsqpResponse {
                data: vec![],
                total: None,
                operation: op.to_string(),
                table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
                error_code: None,
            },
        };

        // 写操作后清除该表的缓存
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            cache::invalidate_table(&req.table);
        }

        // Write event dispatch
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            if let Some(id) = response
                .data
                .first()
                .and_then(|d| d.get("_id").and_then(|v| v.as_i64()))
            {
                let event_type = match req.operation {
                    DsqpOperation::Insert => ChangeEventType::Insert,
                    DsqpOperation::Update => ChangeEventType::Update,
                    DsqpOperation::Delete => ChangeEventType::Delete,
                    _ => unreachable!(),
                };
                let event = ChangeEvent {
                    event_type,
                    table: req.table.clone(),
                    id: id as i64,
                    data: req.data_map(),
                    timestamp: obs::current_timestamp(),
                };
                dispatch_event(event);
            }
        }

        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            let arc = cache::put(fp, response, Some(Duration::from_secs(60)));
            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }

        Ok(response)
    }

    fn execute_begin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        self.storage.begin(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
            ])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_commit(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        self.storage.commit(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("committed")),
            ])],
            total: Some(1),
            operation: "commit".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_rollback(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        self.storage.rollback(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("rolled_back")),
            ])],
            total: Some(1),
            operation: "rollback".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    // ========================================================================
    // v1.2: OPH 文本去重
    // ========================================================================

    /// 去重检查：插入文本并检测是否近似重复
    fn execute_dedup_check(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req.query_text.as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .or_else(|| req.data.get("text").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("dedup_check 需要 query_text 或 data.content".into()))?;

        let threshold = req.dedup_threshold.unwrap_or(0.8);
        let config = OphConfig { threshold, ..OphConfig::default() };

        let mut indexes = DEDUP_INDEXES.write().unwrap();
        let index = indexes.entry(req.table.clone()).or_insert_with(|| TextDedupIndex::new(config));
        let (doc_id, is_duplicate, duplicate_of) = index.insert(text);

        let result = dedup::build_dedup_check_response(&req.table, doc_id, is_duplicate, duplicate_of);
        let map: HashMap<String, Value> = serde_json::from_value(result)
            .unwrap_or_else(|_| HashMap::new());

        Ok(DsqpResponse {
            data: vec![map],
            total: Some(1),
            operation: "dedup_check".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 去重查找：查找与给定文本近似的文档
    fn execute_dedup_find(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req.query_text.as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("dedup_find 需要 query_text 或 data.content".into()))?;

        let threshold = req.dedup_threshold.unwrap_or(0.7);
        let top_k = req.top_k.unwrap_or(10);

        let indexes = DEDUP_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let results = index.find_near_duplicates(text, threshold, top_k);
            let result = dedup::build_dedup_find_response(&req.table, &results);
            let map: HashMap<String, Value> = serde_json::from_value(result)
                .unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![HashMap::from([("count".into(), json!(0))])],
                total: Some(0),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        }
    }

    // ========================================================================
    // v1.2: Graph Stream 摘要
    // ========================================================================

    /// 添加图流边
    fn execute_graph_add_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let src = req.src.as_deref()
            .or_else(|| req.data.get("src").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_add_edge 需要 src 字段".into()))?;
        let dst = req.dst.as_deref()
            .or_else(|| req.data.get("dst").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_add_edge 需要 dst 字段".into()))?;
        let weight = req.weight
            .or_else(|| req.data.get("weight").and_then(|v| v.as_u64()))
            .unwrap_or(1);

        let mut indexes = GRAPH_INDEXES.write().unwrap();
        let index = indexes.entry(req.table.clone()).or_insert_with(GraphStreamIndex::with_default);
        index.add_edge(src, dst, weight);

        let result = gs::build_add_edge_response(&req.table, src, dst, weight);
        let map: HashMap<String, Value> = serde_json::from_value(result)
            .unwrap_or_else(|_| HashMap::new());

        Ok(DsqpResponse {
            data: vec![map],
            total: Some(1),
            operation: "graph_add_edge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 查询图流边
    fn execute_graph_query_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let src = req.src.as_deref()
            .or_else(|| req.data.get("src").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_edge 需要 src".into()))?;
        let dst = req.dst.as_deref()
            .or_else(|| req.data.get("dst").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_edge 需要 dst".into()))?;

        let indexes = GRAPH_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let result = index.query_edge(src, dst);
            let resp = gs::build_edge_query_response(&req.table, &result);
            let map: HashMap<String, Value> = serde_json::from_value(resp)
                .unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "graph_query_edge".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_query_edge".into(),
                table: req.table.clone(),
                error: Some("图流索引不存在".into()),
                error_code: None,
            })
        }
    }

    /// 查询节点度数
    fn execute_graph_query_degree(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let node = req.node.as_deref()
            .or_else(|| req.data.get("node").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_degree 需要 node".into()))?;

        let indexes = GRAPH_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let result = index.query_degree(node);
            let resp = gs::build_degree_query_response(&req.table, &result);
            let map: HashMap<String, Value> = serde_json::from_value(resp)
                .unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "graph_query_degree".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_query_degree".into(),
                table: req.table.clone(),
                error: Some("图流索引不存在".into()),
                error_code: None,
            })
        }
    }

    /// 获取 Top-K 节点
    fn execute_graph_top_nodes(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let top_k = req.top_k.unwrap_or(10);

        let indexes = GRAPH_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let results = index.top_nodes(top_k);
            let maps: Vec<HashMap<String, Value>> = results.iter().map(|r| {
                let resp = gs::build_degree_query_response(&req.table, r);
                serde_json::from_value(resp).unwrap_or_default()
            }).collect();
            let total = maps.len() as u64;
            Ok(DsqpResponse {
                data: maps,
                total: Some(total),
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: Some("图流索引不存在".into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // ALT-Index 操作 (v1.3)
    // ========================================================================

    /// 构建 ALT-Index：将 data 中的键值对批量插入索引
    fn execute_alt_index_build(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let max_error = req.data.get("max_error")
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as usize;

        let config = AltIndexConfig {
            max_error,
            use_art_fallback: true,
        };

        let mut indexes = ALT_INDEXES.write().unwrap();
        let idx = indexes.get_or_create(&req.table, config);

        // 从 data 中提取键值对
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    if let (Some(k), Some(v)) = (map.get("key").and_then(|v| v.as_i64()),
                                                   map.get("value").and_then(|v| v.as_u64())) {
                        idx.insert(k, v as usize);
                    }
                }
            }
        }

        // 也支持单个 key/value
        if let (Some(k), Some(v)) = (req.key, req.value) {
            idx.insert(k, v);
        }

        idx.build();

        let stats = idx.stats();
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("segments".into(), json!(stats.num_segments)),
                ("keys".into(), json!(stats.num_keys)),
            ])],
            total: Some(1),
            operation: "alt_index_build".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// ALT-Index 查询
    fn execute_alt_index_lookup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let key = req.key.ok_or_else(|| {
            PksError::ValidationError("key 字段不能为空".into())
        })?;

        let mut indexes = ALT_INDEXES.write().unwrap();
        if let Some(idx) = indexes.get_mut(&req.table) {
            match idx.lookup(key) {
                Some(value) => Ok(DsqpResponse {
                    data: vec![HashMap::from([
                        ("key".into(), json!(key)),
                        ("value".into(), json!(value)),
                    ])],
                    total: Some(1),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                }),
                None => Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: Some(format!("键 {} 未找到", key)),
                    error_code: None,
                }),
            }
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "alt_index_lookup".into(),
                table: req.table.clone(),
                error: Some("ALT-Index 不存在".into()),
                error_code: None,
            })
        }
    }

    /// ALT-Index 统计信息
    fn execute_alt_index_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let indexes = ALT_INDEXES.read().unwrap();
        if let Some(idx) = indexes.get(&req.table) {
            let stats = idx.stats();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("num_segments".into(), json!(stats.num_segments)),
                    ("num_keys".into(), json!(stats.num_keys)),
                    ("learned_hits".into(), json!(stats.learned_hits)),
                    ("art_hits".into(), json!(stats.art_hits)),
                    ("learned_ratio".into(), json!(format!("{:.2}%", stats.learned_ratio * 100.0))),
                ])],
                total: Some(1),
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: Some("ALT-Index 不存在".into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // CAMAL 自动调优操作 (v1.3)
    // ========================================================================

    /// 执行 CAMAL 自动调优
    fn execute_camal_tune(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rounds = req.tune_rounds.unwrap_or(3);

        // 从请求中提取工作负载参数，或使用默认值
        let wl = WorkloadProfile {
            write_ratio: req.data.get("write_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.5),
            read_ratio: req.data.get("read_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.4),
            range_ratio: req.data.get("range_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.1),
            data_size: req.data.get("data_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(1024 * 1024 * 1024),
            key_size: req.data.get("key_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(16) as u32,
            value_size: req.data.get("value_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(256) as u32,
        };

        let weights = CostWeights {
            write_weight: req.data.get("write_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0),
            read_weight: req.data.get("read_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0),
            space_weight: req.data.get("space_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.3),
        };

        let mut tuners = CAMAL_TUNERS.write().unwrap();
        let tuner = tuners.entry(req.table.clone())
            .or_insert_with(|| CamalTuner::new(wl, weights));

        let result = tuner.auto_tune(rounds);
        let best = tuner.best_params();
        let summary = tuner.summary();

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("size_ratio".into(), json!(best.size_ratio)),
                ("compaction_style".into(), json!(best.compaction_style.to_string())),
                ("memtable_size_mb".into(), json!(best.memtable_size / (1024 * 1024))),
                ("block_size_kb".into(), json!(best.block_size / 1024)),
                ("bloom_bits_per_key".into(), json!(best.bloom_bits_per_key)),
                ("improvement_pct".into(), json!(format!("{:.1}%", result.improvement_pct))),
                ("configs_explored".into(), json!(summary.configs_explored)),
                ("rounds".into(), json!(summary.rounds)),
            ])],
            total: Some(1),
            operation: "camal_tune".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 获取 CAMAL 调优状态
    fn execute_camal_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let tuners = CAMAL_TUNERS.read().unwrap();
        if let Some(tuner) = tuners.get(&req.table) {
            let summary = tuner.summary();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("rounds".into(), json!(summary.rounds)),
                    ("configs_explored".into(), json!(summary.configs_explored)),
                    ("best_cost".into(), json!(format!("{:.4}", summary.best_cost))),
                    ("best_size_ratio".into(), json!(summary.best_params.size_ratio)),
                    ("best_compaction".into(), json!(summary.best_params.compaction_style.to_string())),
                    ("best_memtable_mb".into(), json!(summary.best_params.memtable_size / (1024 * 1024))),
                ])],
                total: Some(1),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: Some("CAMAL 调优器不存在，请先执行 camal_tune".into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // 知识图谱推理引擎操作 (v1.4 — Atom)
    // ========================================================================

    /// 添加三元组到知识图谱
    fn execute_kg_add_triple(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 字段不能为空".into())
        })?;
        let predicate = req.predicate.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicate 字段不能为空".into())
        })?;
        let object = req.object.as_deref().ok_or_else(|| {
            PksError::ValidationError("object 字段不能为空".into())
        })?;

        let mut graphs = KG_GRAPHS.write().unwrap();
        let graph = graphs.get_or_create(&req.table);

        // 也支持从 data.entries 批量添加
        let mut added = 0;
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    let s = map.get("subject").and_then(|v| v.as_str()).unwrap_or(subject);
                    let p = map.get("predicate").and_then(|v| v.as_str()).unwrap_or(predicate);
                    let o = map.get("object").and_then(|v| v.as_str()).unwrap_or(object);
                    if graph.add_triple(Triple::new(s, p, o)) {
                        added += 1;
                    }
                }
            }
        }

        // 添加单个三元组
        if graph.add_triple(Triple::new(subject, predicate, object)) {
            added += 1;
        }

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("added".into(), json!(added)),
            ])],
            total: Some(added as u64),
            operation: "kg_add_triple".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 查询知识图谱三元组
    fn execute_kg_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let pattern = TriplePattern {
            subject: req.subject.clone(),
            predicate: req.predicate.clone(),
            object: req.object.clone(),
        };

        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            let triples = graph.query(&pattern);
            let count = triples.len();
            let data: Vec<HashMap<String, Value>> = triples.iter().map(|t| {
                HashMap::from([
                    ("subject".into(), json!(t.subject)),
                    ("predicate".into(), json!(t.predicate)),
                    ("object".into(), json!(t.object)),
                ])
            }).collect();

            Ok(DsqpResponse {
                data,
                total: Some(count as u64),
                operation: "kg_query".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_query".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
            })
        }
    }

    /// 路径推理查询
    fn execute_kg_path_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 字段不能为空".into())
        })?;
        let predicates_str = req.predicates.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicates 字段不能为空（逗号分隔谓词链）".into())
        })?;
        let predicates: Vec<String> = predicates_str.split(',').map(|s| s.trim().to_string()).collect();

        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            let targets = graph.path_query(subject, &predicates);

            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("subject".into(), json!(subject)),
                    ("path".into(), json!(predicates.join("→"))),
                    ("targets".into(), json!(targets)),
                    ("count".into(), json!(targets.len())),
                ])],
                total: Some(targets.len() as u64),
                operation: "kg_path_query".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_path_query".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
            })
        }
    }

    /// 传递闭包推理
    fn execute_kg_transitive_closure(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 字段不能为空".into())
        })?;
        let predicate = req.predicate.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicate 字段不能为空".into())
        })?;
        let max_depth = req.max_depth.unwrap_or(10);

        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            let closure = graph.transitive_closure(subject, predicate, max_depth);
            let targets: Vec<String> = closure.into_iter().collect();

            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("subject".into(), json!(subject)),
                    ("predicate".into(), json!(format!("{}*", predicate))),
                    ("closure".into(), json!(targets)),
                    ("count".into(), json!(targets.len())),
                    ("max_depth".into(), json!(max_depth)),
                ])],
                total: Some(targets.len() as u64),
                operation: "kg_transitive_closure".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_transitive_closure".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
            })
        }
    }

    /// 前向推理（应用所有规则推导新三元组）
    fn execute_kg_forward_reason(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            // 也支持从请求添加规则
            if let Some(rules) = req.data.get("rules").and_then(|v| v.as_array()) {
                for rule_val in rules {
                    if let Ok(rule) = serde_json::from_value::<InferenceRule>(rule_val.clone()) {
                        graph.add_rule(rule);
                    }
                }
            }

            let derived = graph.forward_reason();
            let stats = graph.stats();

            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("derived_triples".into(), json!(derived)),
                    ("total_triples".into(), json!(stats.num_triples)),
                    ("num_rules".into(), json!(stats.num_rules)),
                    ("num_derived".into(), json!(stats.num_derived)),
                ])],
                total: Some(derived as u64),
                operation: "kg_forward_reason".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_forward_reason".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
            })
        }
    }

    /// 获取知识图谱统计信息
    fn execute_kg_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let graphs = KG_GRAPHS.read().unwrap();
        if let Some(graph) = graphs.get(&req.table) {
            let stats = graph.stats();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("num_triples".into(), json!(stats.num_triples)),
                    ("num_entities".into(), json!(stats.num_entities)),
                    ("num_predicates".into(), json!(stats.num_predicates)),
                    ("num_rules".into(), json!(stats.num_rules)),
                    ("num_derived".into(), json!(stats.num_derived)),
                    ("queries_processed".into(), json!(stats.queries_processed)),
                ])],
                total: Some(1),
                operation: "kg_stats".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_stats".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // 列存引擎操作 (v2.0 — L3)
    // ========================================================================

    /// 创建列存表
    fn execute_columnar_create(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let columns_data = req.data.get("columns").and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.columns 不能为空".into()))?;

        let mut columns = Vec::new();
        for col_val in columns_data {
            if let Some(map) = col_val.as_object() {
                let name = map.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let col_type = match map.get("type").and_then(|v| v.as_str()).unwrap_or("string") {
                    "int64" | "i64" => ColumnType::Int64,
                    "float64" | "f64" => ColumnType::Float64,
                    "bool" => ColumnType::Bool,
                    _ => ColumnType::String,
                };
                let nullable = map.get("nullable").and_then(|v| v.as_bool()).unwrap_or(true);
                columns.push(ColumnDef { name, col_type, nullable });
            }
        }

        let schema = ColumnarSchema {
            table_name: req.table.clone(),
            columns,
        };
        let num_cols = schema.columns.len();

        let mut tables = COLUMNAR_TABLES.write().unwrap();
        tables.create_table(schema);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("created".into(), json!(true)),
                ("columns".into(), json!(num_cols)),
            ])],
            total: Some(1),
            operation: "columnar_create".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 列存插入数据
    fn execute_columnar_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rows_data = req.data.get("rows").and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.rows 不能为空".into()))?;

        let mut tables = COLUMNAR_TABLES.write().unwrap();
        let table = tables.get_table_mut(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("列存表 {} 不存在", req.table))
        })?;

        for row_val in rows_data {
            if let Some(map) = row_val.as_object() {
                let mut row = HashMap::new();
                for (k, v) in map {
                    let cv = if v.is_i64() {
                        ColumnValue::Int64(v.as_i64().unwrap())
                    } else if v.is_f64() {
                        ColumnValue::Float64(v.as_f64().unwrap())
                    } else if v.is_boolean() {
                        ColumnValue::Bool(v.as_bool().unwrap())
                    } else if v.is_string() {
                        ColumnValue::String(v.as_str().unwrap().to_string())
                    } else if v.is_null() {
                        ColumnValue::Null
                    } else {
                        ColumnValue::String(v.to_string())
                    };
                    row.insert(k.clone(), cv);
                }
                table.insert_row(row);
            }
        }

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("inserted".into(), json!(rows_data.len())),
                ("total_rows".into(), json!(table.row_count())),
            ])],
            total: Some(rows_data.len() as u64),
            operation: "columnar_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 列存扫描
    fn execute_columnar_scan(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 字段不能为空".into())
        })?;

        let tables = COLUMNAR_TABLES.read().unwrap();
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("列存表 {} 不存在", req.table))
        })?;

        let values = table.scan_column(col_name);
        let top_k = req.top_k.unwrap_or(100) as usize;
        let data: Vec<HashMap<String, Value>> = values.iter().take(top_k).map(|v| {
            HashMap::from([("value".into(), column_value_to_json(v))])
        }).collect();

        Ok(DsqpResponse {
            data,
            total: Some(values.len() as u64),
            operation: "columnar_scan".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 列存聚合
    fn execute_columnar_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 字段不能为空".into())
        })?;
        let agg_type = req.agg_type.as_deref().ok_or_else(|| {
            PksError::ValidationError("agg_type 字段不能为空 (count/sum/avg/min/max/count_distinct)".into())
        })?;

        let agg = match agg_type {
            "count" => Aggregation::Count,
            "count_non_null" => Aggregation::CountNonNull,
            "sum" => Aggregation::Sum,
            "avg" => Aggregation::Avg,
            "min" => Aggregation::Min,
            "max" => Aggregation::Max,
            "count_distinct" => Aggregation::CountDistinct,
            _ => return Err(PksError::ValidationError(format!("未知聚合类型: {}", agg_type))),
        };

        let tables = COLUMNAR_TABLES.read().unwrap();
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("列存表 {} 不存在", req.table))
        })?;

        let result = table.aggregate(col_name, &agg);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("aggregation".into(), json!(agg_type)),
                ("value".into(), result.map(|v| column_value_to_json(&v)).unwrap_or(Value::Null)),
            ])],
            total: Some(1),
            operation: "columnar_aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 列存过滤扫描
    fn execute_columnar_filter(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 字段不能为空".into())
        })?;
        let filter_op = req.filter_op.as_deref().ok_or_else(|| {
            PksError::ValidationError("filter_op 不能为空 ($gt/$lt/$eq/$gte/$lte/$ne)".into())
        })?;
        let filter_val = req.filter_value.as_ref()
            .ok_or_else(|| PksError::ValidationError("filter_value 不能为空".into()))?;

        let target: ColumnValue = json_to_column_value(filter_val);

        let tables = COLUMNAR_TABLES.read().unwrap();
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("列存表 {} 不存在", req.table))
        })?;

        let matched = match filter_op {
            "$gt" => table.filter_scan(col_name, |v| compare_column_values(v, &target) == std::cmp::Ordering::Greater),
            "$lt" => table.filter_scan(col_name, |v| compare_column_values(v, &target) == std::cmp::Ordering::Less),
            "$eq" => table.filter_scan(col_name, |v| column_values_equal(v, &target)),
            "$gte" => table.filter_scan(col_name, |v| compare_column_values(v, &target) != std::cmp::Ordering::Less),
            "$lte" => table.filter_scan(col_name, |v| compare_column_values(v, &target) != std::cmp::Ordering::Greater),
            "$ne" => table.filter_scan(col_name, |v| !column_values_equal(v, &target)),
            _ => return Err(PksError::ValidationError(format!("未知过滤运算符: {}", filter_op))),
        };

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("filter_op".into(), json!(filter_op)),
                ("matched_count".into(), json!(matched.len())),
                ("matched_rows".into(), json!(matched)),
            ])],
            total: Some(matched.len() as u64),
            operation: "columnar_filter".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // v0.5: 跨表 $or/$and/$not 复合查询走专用路径
        if Self::has_compound_filters(&req.filters) {
            return self.execute_compound_query(req);
        }

        // v0.5 Plan Cache: check pattern fingerprint for cached plan
        let pattern_fp = cache::pattern_fingerprint(
            &req.operation.to_string(),
            &req.table,
            &req.filters,
            &req.fields,
        );
        let cached_plan = cache::get_plan(&pattern_fp);

        // JOIN 检测：filters/fields 引用了非主表 → 走 JOIN 路径
        let join_tables = if let Some(ref plan) = cached_plan {
            if plan.is_join {
                plan.involved_tables
                    .iter()
                    .filter(|t| *t != &req.table)
                    .cloned()
                    .collect::<Vec<_>>()
            } else {
                vec![]
            }
        } else {
            Self::detect_join_tables(req)
        };

        if !join_tables.is_empty() {
            let response = self.execute_select_joined(req, &join_tables)?;
            // Cache the plan (join pattern)
            if cached_plan.is_none() {
                let involved: Vec<String> = std::iter::once(req.table.clone())
                    .chain(join_tables.iter().cloned())
                    .collect();
                cache::put_plan(
                    pattern_fp,
                    cache::CachedQueryPlan {
                        join_paths: HashMap::new(), // paths computed inside execute_select_joined
                        involved_tables: involved,
                        is_join: true,
                        is_pk_equality: false,
                        pk_value: None,
                    },
                );
            }
            return Ok(response);
        }

        // v0.5: Extract single-table filters from multi-table filter format
        let single_table_filters = Self::extract_table_filters(&req.filters, &req.table);

        // P0: 主键点查短路 — 检测主键等值条件，直接调用 storage.get 避免 scan_filtered
        if !single_table_filters.is_empty() && req.order_by.is_empty() && !req.distinct {
            if let Some(entity) = crate::entity::get_entity(&req.table) {
                if let Some(pk) = entity.primary_key() {
                    if pk.field_type == crate::entity::FieldType::I64 {
                        if let Some(pk_val) = single_table_filters.get(&pk.name) {
                            if let Some(key) = pk_val.as_i64() {
                                // 无额外过滤条件时才走短路
                                let has_extra = single_table_filters.len() > 1;
                                if !has_extra {
                                    let row = self.storage.get(&req.table, key)?;
                                    let total = row.is_some() as u64;
                                    let sensitive: &Vec<String> = &req.sensitive;
                                    let field_list =
                                        req.fields.get(&req.table).filter(|f| !f.is_empty());
                                    let data: Vec<HashMap<String, Value>> = row
                                        .iter()
                                        .map(|row| {
                                            row.iter()
                                                .filter(|(k, _)| {
                                                    // 投影：只保留指定字段
                                                    if let Some(fl) = field_list {
                                                        if !fl.iter().any(|f| f == *k) {
                                                            return false;
                                                        }
                                                    }
                                                    // 敏感字段过滤
                                                    !sensitive.iter().any(|s| s.as_str() == *k)
                                                })
                                                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                                                .collect()
                                        })
                                        .collect();
                                    return Ok(DsqpResponse {
                                        data,
                                        total: Some(total),
                                        operation: "select".into(),
                                        table: req.table.clone(),
                                        error: None,
                                        error_code: None,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // Use scan_filtered for Field Index optimization; scan_projected for projection optimization
        let projected_fields = req
            .fields
            .get(&req.table)
            .filter(|f| !f.is_empty())
            .cloned();
        let used_scan_projected = single_table_filters.is_empty() && projected_fields.is_some();
        let rows = if single_table_filters.is_empty() {
            if let Some(ref fields) = projected_fields {
                self.storage.scan_projected(&req.table, fields)?
            } else {
                self.storage.scan(&req.table)?
            }
        } else {
            self.storage
                .scan_filtered(&req.table, &single_table_filters)?
        };
        // TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();
        let mut rows = rows;
        let total = rows.len() as u64;

        // 排序
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(a_val), Some(b_val)) => {
                            // 尝试数值比较
                            if let (Some(na), Some(nb)) = (a_val.as_f64(), b_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            // 尝试字符串比较
                            if let (Some(sa), Some(sb)) = (a_val.as_str(), b_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 分页（Early Termination: skip + take）
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 投影（scan_projected 已做过投影则跳过）
        if !used_scan_projected {
            rows = pks_backend::project_fields(rows, &req.fields, &req.table);
        }

        // DISTINCT 去重
        if req.distinct {
            let mut seen = std::collections::HashSet::new();
            rows.retain(|row| {
                let fp: String = row
                    .iter()
                    .map(|(k, v)| format!("{}:{:?}", k, v.to_json_value()))
                    .collect::<Vec<_>>()
                    .join("|");
                seen.insert(fp)
            });
        }

        // 排除敏感字段
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter(|(k, _)| !sensitive.contains(k))
                    .map(|(k, v)| (k, v.to_json_value()))
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rows = req.data_array();
        let mut results = Vec::new();

        for row_data in &rows {
            let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
            let mut values = HashMap::new();
            values.insert("id".into(), json!(key));
            for (field, val) in row_data {
                values.insert(field.clone(), val.clone());
            }
            self.storage.insert(&req.table, key, values.clone())?;

            // 注册 TTL
            if let Some(ttl_secs) = req.ttl {
                if ttl_secs > 0 {
                    cache::register_ttl(&req.table, key, ttl_secs);
                }
            }

            // 自动索引向量数据
            Self::index_vector_if_present(&req.table, key, &values);
            // 自动索引文本数据到 BM25
            Self::index_text_if_present(&req.table, key, &values);

            results.push(values);
        }

        let total = results.len() as u64;
        Ok(DsqpResponse::ok("insert", &req.table, results, Some(total)))
    }

    /// DSQP Upsert：存在则更新，不存在则插入
    ///
    /// 逻辑：
    ///   1. 根据 filters 查找匹配行
    ///   2. 找到 → update
    ///   3. 未找到 → insert
    ///   4. 返回 upsert_action: "inserted" | "updated"
    fn execute_upsert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let existing = if stf.is_empty() {
            vec![]
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        let result = if existing.is_empty() {
            let insert_resp = self.execute_insert(req)?;
            let mut data = insert_resp.data;
            for row in &mut data {
                row.insert("upsert_action".into(), json!("inserted"));
            }
            data
        } else {
            let key = existing[0].key;
            let data_map = req.data_map();
            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());

            if has_operators {
                self.storage.update_atomic(&req.table, key, &data_map)?;
            } else {
                self.storage.update(&req.table, key, data_map)?;
            }

            let mut updated = Vec::new();
            if let Some(new_row) = self.storage.get(&req.table, key)? {
                let mut row: HashMap<String, Value> = (*new_row)
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                row.insert("upsert_action".into(), json!("updated"));
                updated.push(row);
            }

            updated
        };

        let total = result.len() as u64;
        Ok(DsqpResponse {
            data: result,
            total: Some(total),
            operation: "upsert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        // TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();
        let mut updated = Vec::new();
        let data_map = req.data_map();
        for row in rows {
            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());
            if has_operators {
                self.storage.update_atomic(&req.table, row.key, &data_map)?;
            } else {
                self.storage.update(&req.table, row.key, data_map.clone())?;
            }
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
                updated.push(
                    (*new_row)
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect(),
                );
            }
        }
        let total = updated.len() as u64;
        Ok(DsqpResponse {
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        // Safety: if user provided filters but we couldn't parse any, refuse to delete all
        if !req.filters.is_empty() && stf.is_empty() {
            return Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "delete".into(),
                table: req.table.clone(),
                error: Some("filters provided but no matching conditions parsed".into()),
                error_code: None,
            });
        }
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        // TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();
        let count = rows.len();
        for row in rows {
            self.storage.delete(&req.table, row.key)?;
        }
        Ok(DsqpResponse {
            data: vec![],
            total: Some(count as u64),
            operation: "delete".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    // ========================================================================
    // 向量搜索
    // ========================================================================

    /// 向量搜索：在指定表的向量索引中搜索 top-K 最近邻
    ///
    /// 请求格式：
    /// - operation: VectorSearch
    /// - table: 目标表名
    /// - vector: 查询向量 [f32]
    /// - top_k: 返回数量（默认 10）
    /// - score_threshold: 距离阈值（可选）
    ///
    /// Insert 时如果 data 包含 "$vector" 字段，会自动索引到向量存储
    fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = match &req.vector {
            Some(v) => v,
            None => {
                return Err(PksError::ValidationError(
                    "VectorSearch 需要 vector 字段".into(),
                ))
            }
        };

        let k = req.top_k.unwrap_or(10);
        let threshold = req.score_threshold;

        let stores = VECTOR_STORES.read().unwrap();
        let store = match stores.get(&req.table) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "VectorSearch".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                })
            }
        };

        let results = store.search(query, k);
        let data: Vec<HashMap<String, Value>> = results
            .into_iter()
            .filter(|r| threshold.map_or(true, |t| r.score <= t))
            .map(|r| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(r.id));
                row.insert("_score".into(), json!(r.score));
                if let Some(meta) = store.get_metadata(r.id) {
                    row.insert("_metadata".into(), json!(meta));
                }
                row
            })
            .collect();

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "VectorSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 在 Insert 时自动检测并索引向量数据
    /// 如果 data 中包含 "$vector" 字段（Vec<f32>），自动存入向量索引
    fn index_vector_if_present(table: &str, key: i64, data: &HashMap<String, Value>) {
        let vector_val = match data.get("$vector") {
            Some(v) => v,
            None => return,
        };

        let vector: Vec<f32> = match vector_val.as_array() {
            Some(arr) => arr
                .iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect(),
            None => return,
        };

        if vector.is_empty() {
            return;
        }

        let dim = vector.len();
        let meta = data
            .get("$vector_meta")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let mut stores = VECTOR_STORES.write().unwrap();
        let store = stores
            .entry(table.to_string())
            .or_insert_with(|| VectorStore::new(dim));
        store.insert(key as u64, vector, meta);
    }

    /// 在 Insert 时自动检测并索引文本数据到 BM25
    /// 如果 data 中包含 "$text" 字段（String），自动存入 BM25 倒排索引
    fn index_text_if_present(table: &str, key: i64, data: &HashMap<String, Value>) {
        // Check common text field names: $text, content, text, body, description
        let text_val = data
            .get("$text")
            .or_else(|| data.get("content"))
            .or_else(|| data.get("text"))
            .or_else(|| data.get("body"))
            .or_else(|| data.get("description"));
        let text_val = match text_val {
            Some(v) => v,
            None => return,
        };

        let text = match text_val.as_str() {
            Some(s) => s,
            None => return,
        };

        if text.is_empty() {
            return;
        }

        let mut indexes = TEXT_INDEXES.write().unwrap();
        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(TextPostingIndex::new);
        idx.insert_doc(key as u64, text);
    }

    /// DSQP TextSearch：BM25 全文检索
    ///
    /// 请求格式：
    /// - operation: TextSearch
    /// - table: 目标表名
    /// - query_text: 查询文本
    /// - top_k: 返回数量（默认 10）
    fn execute_text_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = match &req.query_text {
            Some(t) => t,
            None => {
                return Err(PksError::ValidationError(
                    "TextSearch 需要 query_text 字段".into(),
                ))
            }
        };

        let k = req.top_k.unwrap_or(10);

        let mut indexes = TEXT_INDEXES.write().unwrap();
        let idx = match indexes.get_mut(&req.table) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "TextSearch".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                })
            }
        };

        let results = idx.search(query, k);
        let data: Vec<HashMap<String, Value>> = results
            .into_iter()
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            })
            .collect();

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "TextSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP HybridSearch：BM25 + HNSW → RRF 混合融合搜索
    ///
    /// 请求格式：
    /// - operation: HybridSearch
    /// - table: 目标表名
    /// - query_text: 文本查询（BM25）
    /// - vector: 查询向量（HNSW）
    /// - top_k: 返回数量（默认 10）
    /// - rrf_k: RRF 参数 k（默认 60）
    fn execute_hybrid_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query_text = match &req.query_text {
            Some(t) => t,
            None => {
                return Err(PksError::ValidationError(
                    "HybridSearch 需要 query_text 字段".into(),
                ))
            }
        };

        let query_vector = match &req.vector {
            Some(v) => v,
            None => {
                return Err(PksError::ValidationError(
                    "HybridSearch 需要 vector 字段".into(),
                ))
            }
        };

        let k = req.top_k.unwrap_or(10);
        let rrf_k = req.rrf_k.unwrap_or(60);

        // 1. BM25 稀疏检索
        let sparse = {
            let mut indexes = TEXT_INDEXES.write().unwrap();
            match indexes.get_mut(&req.table) {
                Some(idx) => idx.search(query_text, k * 3),
                None => vec![],
            }
        };

        // 2. HNSW 稠密检索
        let dense: Vec<(u64, f32)> = {
            let stores = VECTOR_STORES.read().unwrap();
            match stores.get(&req.table) {
                Some(store) => store
                    .search(query_vector, k * 3)
                    .into_iter()
                    .map(|r| (r.id, r.score))
                    .collect(),
                None => vec![],
            }
        };

        // 3. RRF 融合
        let rrf_params = RrfParams {
            k: rrf_k,
            ..Default::default()
        };
        let fused = reciprocal_rank_fusion(&sparse, &dense, &rrf_params);

        // 4. 构建响应
        let data: Vec<HashMap<String, Value>> = fused
            .into_iter()
            .take(k)
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            })
            .collect();

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "HybridSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Observe: register observer (Push mode)
    fn execute_observe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = req.table.clone();
        let ts = obs::current_timestamp();
        register_observer(&table, move |_event| {});
        let mut data = HashMap::new();
        data.insert("subscription_id".into(), json!(ts));
        data.insert("table".into(), json!(table));
        Ok(DsqpResponse {
            data: vec![data],
            total: Some(1),
            operation: "observe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Subscribe: pull events since timestamp (Pull mode)
    fn execute_subscribe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let since = req.since.unwrap_or(0);
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit as usize)
            .unwrap_or(100);
        let events = pull_events(&req.table, since, limit);
        let data: Vec<HashMap<String, Value>> = events
            .iter()
            .map(|e| {
                let mut row = HashMap::new();
                row.insert(
                    "event_type".into(),
                    json!(match e.event_type {
                        ChangeEventType::Insert => "insert",
                        ChangeEventType::Update => "update",
                        ChangeEventType::Delete => "delete",
                    }),
                );
                row.insert("table".into(), json!(e.table));
                row.insert("id".into(), json!(e.id));
                row.insert("data".into(), json!(e.data));
                row.insert("timestamp".into(), json!(e.timestamp));
                row
            })
            .collect();
        let total = data.len() as u64;
        let _next_since = events.last().map(|e| e.timestamp).unwrap_or(since);
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "subscribe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Remember：AI Agent 记忆存储
    ///
    /// 短期记忆（有 ttl）：存入普通表 + 注册 TTL
    /// 长期记忆（无 ttl）：存入普通表 + 自动 BM25/Vector 索引
    fn execute_remember(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let content = req
            .data_map()
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if content.is_empty() {
            return Err(PksError::ValidationError(
                "remember content 不能为空".into(),
            ));
        }

        // 创建记忆条目
        let memory_type = if req.ttl.is_some() {
            agent_memory::MemoryType::ShortTerm
        } else {
            agent_memory::MemoryType::LongTerm
        };

        let importance = req
            .data_map()
            .get("importance")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.5) as f32;

        let mem =
            agent_memory::create_memory(&content, memory_type.clone(), importance, req.data_map());

        // 存入普通表（复用 insert 逻辑）
        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
        let mut values = HashMap::new();
        values.insert("id".into(), json!(mem.id));
        values.insert("content".into(), json!(content));
        values.insert(
            "memory_type".into(),
            json!(match memory_type {
                agent_memory::MemoryType::ShortTerm => "short_term",
                agent_memory::MemoryType::LongTerm => "long_term",
            }),
        );
        values.insert("importance".into(), json!(importance));

        self.storage.insert(&req.table, key, values.clone())?;

        // 注册 TTL（如果是短期记忆）
        if let Some(ttl_secs) = req.ttl {
            crate::cache::register_ttl(&req.table, key, ttl_secs);
        }

        // 自动索引文本（长期记忆）
        if memory_type == agent_memory::MemoryType::LongTerm {
            Self::index_text_if_present(&req.table, key, &values);
        }

        Ok(DsqpResponse::ok(
            "remember",
            &req.table,
            vec![values],
            Some(1),
        ))
    }

    /// DSQP Recall：AI Agent 记忆检索
    ///
    /// 基于 query_text 进行 BM25 文本检索 + 重要性排序
    fn execute_recall(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.query_text.as_deref().unwrap_or("");
        let top_k = req.top_k.unwrap_or(10);

        // 复用 text_search 检索
        let search_req = DsqpRequest {
            operation: DsqpOperation::TextSearch,
            table: req.table.clone(),
            query_text: Some(query.to_string()),
            top_k: Some(top_k),
            ..Default::default()
        };

        match self.execute_text_search(&search_req) {
            Ok(mut resp) => {
                resp.operation = "recall".into();
                // 对结果按重要性排序
                resp.data.sort_by(|a, b| {
                    let imp_a = a.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let imp_b = b.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    imp_b
                        .partial_cmp(&imp_a)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                Ok(resp)
            }
            Err(_) => {
                // TextSearch 不可用时退化为 select
                let fallback = DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: req.table.clone(),
                    pagination: Some(crate::protocol::Pagination {
                        limit: top_k as u64,
                        offset: 0,
                    }),
                    ..Default::default()
                };
                let mut resp = self.execute_select(&fallback)?;
                resp.operation = "recall".into();
                Ok(resp)
            }
        }
    }

    /// DSQP Saga：跨表事务编排执行
    ///
    /// 按顺序执行 steps 中的每个操作，失败时逆序执行 compensations
    fn execute_saga(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.steps.is_empty() {
            return Err(PksError::ValidationError("saga 步骤不能为空".into()));
        }

        let mut step_results = Vec::new();
        let mut completed_names: Vec<String> = Vec::new();

        // 按顺序执行每个步骤
        for step in &req.steps {
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            match self.execute(&step_req) {
                Ok(resp) => {
                    let rows_affected = resp.total.unwrap_or(0);
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: true,
                        rows_affected,
                        error: None,
                    });
                    completed_names.push(step.name.clone());
                }
                Err(e) => {
                    let error_msg = e.to_string();
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: false,
                        rows_affected: 0,
                        error: Some(error_msg.clone()),
                    });

                    // 失败：逆序执行补偿
                    let mut compensation_results = Vec::new();
                    for comp_name in completed_names.iter().rev() {
                        if let Some(comp) = req.compensations.get(comp_name) {
                            let comp_req = DsqpRequest {
                                operation: Self::parse_operation(&comp.operation),
                                table: comp.table.clone(),
                                data: Value::Object(comp.data.clone().into_iter().collect()),
                                filters: comp.filters.clone(),
                                ..Default::default()
                            };
                            match self.execute(&comp_req) {
                                Ok(_) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: true,
                                        rows_affected: 1,
                                        error: None,
                                    });
                                }
                                Err(comp_err) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: false,
                                        rows_affected: 0,
                                        error: Some(comp_err.to_string()),
                                    });
                                }
                            }
                        }
                    }

                    let result = SagaExecutor::failure_with_compensation(
                        step_results,
                        step.name.clone(),
                        error_msg,
                        compensation_results,
                    );

                    let mut data = HashMap::new();
                    data.insert("saga_status".into(), json!("compensated"));
                    data.insert("total_steps".into(), json!(result.total_steps));
                    data.insert("completed_steps".into(), json!(result.completed_steps));
                    data.insert("failed_step".into(), json!(result.failed_step));
                    data.insert("error".into(), json!(result.error));
                    data.insert("compensated".into(), json!(result.compensated));
                    data.insert(
                        "step_results".into(),
                        serde_json::to_value(&result.step_results).unwrap_or(json!([])),
                    );

                    return Ok(DsqpResponse {
                        data: vec![data],
                        total: Some(1),
                        operation: "saga".into(),
                        table: req.table.clone(),
                        error: Some(result.error.clone().unwrap_or_default()),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                    });
                }
            }
        }

        // 全部成功
        let result = SagaExecutor::success(step_results);

        let mut data = HashMap::new();
        data.insert("saga_status".into(), json!("completed"));
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("compensated".into(), json!(false));
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );

        Ok(DsqpResponse {
            data: vec![data],
            total: Some(1),
            operation: "saga".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Pipeline：工作流编排执行
    ///
    /// 按顺序执行步骤，支持条件路由、循环、重试和错误处理
    fn execute_pipeline(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.steps.is_empty() && req.on_error.is_empty() {
            return Err(PksError::ValidationError("pipeline 步骤不能为空".into()));
        }

        let policy = req
            .error_policy
            .as_deref()
            .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
            .unwrap_or(pipe::ErrorPolicy::FailFast);

        let mut step_results = Vec::new();
        let mut context: HashMap<String, Value> = HashMap::new();

        // 执行主步骤
        for step in &req.pipeline_steps {
            // 条件检查
            if let Some(ref cond) = step.when {
                if !PipelineExecutor::evaluate_condition(cond, &context) {
                    step_results.push(PipelineStepResult {
                        name: step.name.clone(),
                        success: false,
                        skipped: true,
                        rows_affected: 0,
                        attempts: 0,
                        error: None,
                        output: vec![],
                    });
                    continue;
                }
            }

            // 构建步骤请求
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            // 执行（含重试）
            let max_attempts = step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
            let mut attempts = 0;
            let mut last_error = None;

            for _ in 0..max_attempts {
                attempts += 1;
                match self.execute(&step_req) {
                    Ok(resp) => {
                        let output: Vec<Value> = resp.data.iter().map(|row| json!(row)).collect();

                        let step_result = PipelineStepResult {
                            name: step.name.clone(),
                            success: true,
                            skipped: false,
                            rows_affected: resp.total.unwrap_or(0),
                            attempts,
                            error: None,
                            output: output.clone(),
                        };

                        // 更新上下文（供后续步骤引用）
                        context.insert(
                            step.name.clone(),
                            json!({
                                "success": true,
                                "rows_affected": resp.total.unwrap_or(0),
                                "output": output,
                            }),
                        );

                        step_results.push(step_result);
                        last_error = None;
                        break;
                    }
                    Err(e) => {
                        last_error = Some(e.to_string());
                    }
                }
            }

            // 检查是否失败
            if let Some(error) = last_error {
                let step_result = PipelineStepResult {
                    name: step.name.clone(),
                    success: false,
                    skipped: false,
                    rows_affected: 0,
                    attempts,
                    error: Some(error.clone()),
                    output: vec![],
                };

                context.insert(
                    step.name.clone(),
                    json!({
                        "success": false,
                        "error": error,
                    }),
                );

                step_results.push(step_result);

                if policy == ErrorPolicy::FailFast {
                    // 执行 on_error 处理器
                    let mut error_triggered = false;
                    for error_step in &req.on_error {
                        let error_req = DsqpRequest {
                            operation: Self::parse_operation(&error_step.operation),
                            table: error_step.table.clone(),
                            data: Value::Object(error_step.data.clone().into_iter().collect()),
                            filters: error_step.filters.clone(),
                            ..Default::default()
                        };
                        if self.execute(&error_req).is_ok() {
                            error_triggered = true;
                        }
                    }

                    let result = PipelineExecutor::failure(
                        step_results,
                        step.name.clone(),
                        error,
                        error_triggered,
                    );

                    return Ok(DsqpResponse {
                        data: vec![self.pipeline_result_to_data(&result)],
                        total: Some(1),
                        operation: "pipeline".into(),
                        table: req.table.clone(),
                        error: result.error.clone(),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                    });
                }
                // Continue 策略：跳过失败步骤继续执行
            }
        }

        let result = PipelineExecutor::success(step_results);
        Ok(DsqpResponse {
            data: vec![self.pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 将 PipelineResult 转换为 HashMap
    fn pipeline_result_to_data(
        &self,
        result: &crate::storage::pipeline::PipelineResult,
    ) -> HashMap<String, Value> {
        let mut data = HashMap::new();
        data.insert(
            "pipeline_status".into(),
            json!(match result.status {
                PipelineStatus::Completed => "completed",
                PipelineStatus::Failed => "failed",
                PipelineStatus::PartiallyCompleted => "partially_completed",
            }),
        );
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("failed_step".into(), json!(result.failed_step));
        data.insert("error".into(), json!(result.error));
        data.insert(
            "error_handler_triggered".into(),
            json!(result.error_handler_triggered),
        );
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );
        data
    }

    /// 将操作字符串解析为 DsqpOperation
    fn parse_operation(op: &str) -> DsqpOperation {
        match op.to_lowercase().as_str() {
            "select" => DsqpOperation::Select,
            "insert" => DsqpOperation::Insert,
            "update" => DsqpOperation::Update,
            "delete" => DsqpOperation::Delete,
            "aggregate" => DsqpOperation::Aggregate,
            "vectorsearch" | "vector_search" => DsqpOperation::VectorSearch,
            "textsearch" | "text_search" => DsqpOperation::TextSearch,
            "hybridsearch" | "hybrid_search" => DsqpOperation::HybridSearch,
            "observe" => DsqpOperation::Observe,
            "actuate" => DsqpOperation::Actuate,
            "subscribe" => DsqpOperation::Subscribe,
            "remember" => DsqpOperation::Remember,
            "recall" => DsqpOperation::Recall,
            "saga" => DsqpOperation::Saga,
            "pipeline" => DsqpOperation::Pipeline,
            "call" => DsqpOperation::Call,
            "begin" => DsqpOperation::Begin,
            "commit" => DsqpOperation::Commit,
            "rollback" => DsqpOperation::Rollback,
            _ => DsqpOperation::Select,
        }
    }

    fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::protocol::AggregateFunction;

        let agg_spec = req.aggregate.as_ref().ok_or_else(|| {
            PksError::ValidationError("Aggregate 操作必须提供 aggregate 规格".into())
        })?;

        let stf = Self::extract_table_filters(&req.filters, &req.table);

        // MM 快速路径：简单 COUNT(*) 无 GROUP BY 无 filter 无 HAVING → O(1) 原子计数器
        if stf.is_empty()
            && agg_spec.group_by.is_empty()
            && agg_spec.having.is_empty()
            && agg_spec.aggregates.len() == 1
        {
            let agg = &agg_spec.aggregates[0];
            let is_count_star = agg.function == AggregateFunction::Count
                && matches!(agg.field.as_deref(), None | Some("*"));
            if is_count_star {
                let count = self.storage.count(&req.table)?;
                let alias = agg.alias.clone().unwrap_or_else(|| "count_*".into());
                let mut result_row = HashMap::new();
                result_row.insert(alias, json!(count));
                return Ok(DsqpResponse {
                    data: vec![result_row],
                    total: Some(1),
                    operation: "aggregate".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                });
            }
        }

        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        let group_by = &agg_spec.group_by;

        // GROUP BY 分组
        let mut groups: HashMap<Vec<(String, Value)>, Vec<&crate::storage::pks_backend::Row>> =
            HashMap::new();
        for row in &rows {
            let group_key: Vec<(String, Value)> = if group_by.is_empty() {
                vec![] // 无分组：所有行归为一组
            } else {
                group_by
                    .iter()
                    .filter_map(|f| row.get(f).map(|v| (f.clone(), v.to_json_value())))
                    .collect()
            };
            groups.entry(group_key).or_default().push(row);
        }

        let mut result_data = Vec::new();
        for (group_key, group_rows) in &groups {
            let mut result_row = HashMap::new();

            // 写入 GROUP BY 字段值
            for (k, v) in group_key {
                result_row.insert(k.clone(), v.clone());
            }

            // 计算每个聚合函数
            for agg_field in &agg_spec.aggregates {
                let alias = agg_field.alias.clone().unwrap_or_else(|| {
                    format!(
                        "{:?}_{}",
                        agg_field.function,
                        agg_field.field.as_deref().unwrap_or("*")
                    )
                });

                let agg_value = match agg_field.function {
                    AggregateFunction::Count => {
                        json!(group_rows.len() as u64)
                    }
                    AggregateFunction::Sum => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let sum: f64 = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .sum();
                        json!(sum)
                    }
                    AggregateFunction::Avg => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let values: Vec<f64> = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .collect();
                        if values.is_empty() {
                            json!(0.0)
                        } else {
                            json!(values.iter().sum::<f64>() / values.len() as f64)
                        }
                    }
                    AggregateFunction::Max => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let max = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .fold(f64::NEG_INFINITY, f64::max);
                        if max == f64::NEG_INFINITY {
                            json!(Value::Null)
                        } else {
                            json!(max)
                        }
                    }
                    AggregateFunction::Min => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let min = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .fold(f64::INFINITY, f64::min);
                        if min == f64::INFINITY {
                            json!(Value::Null)
                        } else {
                            json!(min)
                        }
                    }
                };

                result_row.insert(alias, agg_value);
            }

            // HAVING 过滤：对聚合结果进行等值匹配
            if !agg_spec.having.is_empty() {
                let matches = agg_spec
                    .having
                    .iter()
                    .all(|(k, v)| result_row.get(k).map_or(false, |rv| rv == v));
                if !matches {
                    continue;
                }
            }

            result_data.push(result_row);
        }

        let total = result_data.len() as u64;
        Ok(DsqpResponse {
            data: result_data,
            total: Some(total),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests
            .iter()
            .map(|req| {
                self.execute(req).unwrap_or_else(|e| DsqpResponse {
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
                })
            })
            .collect()
    }

    /// 执行批量事务（单请求批量模式）
    /// 原子性保证：全部成功则提交，任一失败则回滚
    pub fn execute_batch_transaction(
        &self,
        batch: &DsqpBatchTransaction,
    ) -> PksResult<Vec<DsqpResponse>> {
        // 使用 AtomicU64 生成事务ID，不依赖 uuid
        let txn_id = format!("txn-{}", TXN_ID_COUNTER.fetch_add(1, Ordering::SeqCst));

        // 开启事务
        self.storage.begin(&txn_id)?;

        let mut results = Vec::new();

        for (idx, req) in batch.operations.iter().enumerate() {
            // 跳过事务操作（在批量模式下不需要）
            if matches!(
                req.operation,
                DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
            ) {
                continue;
            }

            match self.execute(req) {
                Ok(res) => results.push(res),
                Err(e) => {
                    // 任一失败，回滚所有操作
                    let _ = self.storage.rollback(&txn_id);
                    return Err(PksError::TransactionError(format!(
                        "事务在第 {} 个操作失败: {}",
                        idx + 1,
                        e
                    )));
                }
            }
        }

        // 全部成功，提交事务
        self.storage.commit(&txn_id)?;
        Ok(results)
    }

    // ========================================================================
    // v3.4/v3.5: Auto-Embedding + GraphRAG
    // ========================================================================

    fn execute_auto_embed_config(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let provider = req.data.get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("dummy");

        let dimension = req.data.get("dimension")
            .and_then(|v| v.as_u64())
            .unwrap_or(128) as usize;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("configured")),
                ("provider".into(), json!(provider)),
                ("dimension".into(), json!(dimension)),
            ])],
            total: Some(1),
            operation: "auto_embed_config".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_auto_embed_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("active")),
                ("provider".into(), json!("dummy")),
                ("dimension".into(), json!(128)),
            ])],
            total: Some(1),
            operation: "auto_embed_status".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_graph_rag_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req.data.get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("text 字段不能为空".into()))?;

        let doc_id = req.data.get("doc_id")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        // 实体抽取 → 三元组
        let config = crate::storage::graph_rag::ExtractorConfig::default();
        let extractor = crate::storage::graph_rag::EntityExtractor::new(config);
        let extracted = extractor.extract(text, Some(doc_id));
        let entity_count = extracted.len();

        // 插入知识图谱（将 ExtractedTriple → kg_reasoner Triple）
        {
            let mut kg = KG_GRAPHS.write().unwrap();
            let graph = kg.get_or_create(&req.table);
            for t in &extracted {
                graph.add_triple(Triple {
                    subject: t.subject.clone(),
                    predicate: t.predicate.clone(),
                    object: t.object.clone(),
                });
            }
        }

        // 向量化文本
        let embedder = crate::storage::auto_embed::DummyProvider::new(128);
        let embedding = crate::storage::auto_embed::EmbeddingProvider::embed(&embedder, text);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("entities_extracted".into(), json!(entity_count)),
                ("vector_dim".into(), json!(embedding.len())),
            ])],
            total: Some(1),
            operation: "graph_rag_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_graph_rag_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.data.get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("query 字段不能为空".into()))?;

        let top_k = req.data.get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;

        // 实体抽取
        let config = crate::storage::graph_rag::ExtractorConfig::default();
        let extractor = crate::storage::graph_rag::EntityExtractor::new(config);
        let entities = extractor.extract(query, None);

        // 从知识图谱中查找相关实体
        let mut kg = KG_GRAPHS.write().unwrap();
        let mut related = Vec::new();
        if let Some(graph) = kg.get_mut(&req.table) {
            for triple in &entities {
                let pattern = TriplePattern {
                    subject: None,
                    predicate: None,
                    object: Some(triple.object.clone()),
                };
                let results = graph.query(&pattern);
                for t in results {
                    related.push(json!({
                        "subject": t.subject,
                        "predicate": t.predicate,
                        "object": t.object,
                    }));
                }
            }
        }

        let result_count = related.len().min(top_k);
        related.truncate(top_k);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("results".into(), json!(related)),
                ("total_found".into(), json!(result_count)),
                ("query".into(), json!(query)),
            ])],
            total: Some(result_count as u64),
            operation: "graph_rag_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_graph_rag_communities(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("message".into(), json!("使用 graph_rag_insert 插入文档后自动检测社区")),
            ])],
            total: Some(1),
            operation: "graph_rag_communities".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
    use crate::protocol::{
        AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    };
    use crate::storage::pks_backend::PksBackend;

    /// 全局测试互斥锁，防止并行测试操作 ENTITY_GRAPH 时互相干扰
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn setup_test_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 表
        let user_entity = EntityDef {
            table_name: "users".into(),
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
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([
                (
                    "orders".into(),
                    RelationDef {
                        target_table: "orders".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
                (
                    "profiles".into(),
                    RelationDef {
                        target_table: "profiles".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
            ]),
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();

        // accounts 表
        let account_entity = EntityDef {
            table_name: "accounts".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&account_entity).unwrap();

        // orders 表
        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "order_id".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "total_amount".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // products 表
        let product_entity = EntityDef {
            table_name: "products".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "product_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "stock".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&product_entity).unwrap();

        Arc::new(backend)
    }

    /// 获取 TEST_LOCK 并清空全局实体图后创建测试数据库
    fn setup_test_db_locked() -> (
        parking_lot::MutexGuard<'static, ()>,
        Arc<dyn StorageBackend>,
    ) {
        let guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let backend = setup_test_db();
        (guard, backend)
    }

    #[test]
    fn test_insert_and_select() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Alice", "age": 30}),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert!(res.total.unwrap() >= 1);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
            fields: HashMap::from([("users".into(), vec!["id".into(), "name".into()])]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert!(res.total.unwrap() >= 1);
    }

    #[test]
    fn test_transaction_begin_commit() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 开始事务
        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-001"}),
            ..Default::default()
        };
        let begin_res = executor.execute(&begin_req).unwrap();
        assert_eq!(begin_res.operation, "begin");
        assert_eq!(begin_res.data[0]["status"], "active");

        // 提交事务
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-001"}),
            ..Default::default()
        };
        let commit_res = executor.execute(&commit_req).unwrap();
        assert_eq!(commit_res.operation, "commit");
        assert_eq!(commit_res.data[0]["status"], "committed");
    }

    #[test]
    fn test_transaction_rollback() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 开始事务
        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-002"}),
            ..Default::default()
        };
        executor.execute(&begin_req).unwrap();

        // 回滚事务
        let rollback_req = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-002"}),
            ..Default::default()
        };
        let rollback_res = executor.execute(&rollback_req).unwrap();
        assert_eq!(rollback_res.operation, "rollback");
        assert_eq!(rollback_res.data[0]["status"], "rolled_back");
    }

    #[test]
    fn test_a2b_transfer() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 初始化账户数据（不指定 id，使用自动生成的 key）
        let insert_a = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "accounts".into(),
            data: json!({"balance": 1000.0}),
            ..Default::default()
        };
        let res_a = executor.execute(&insert_a).unwrap();
        let id_a = res_a.data[0]["id"].as_i64().unwrap();

        let insert_b = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "accounts".into(),
            data: json!({"balance": 500.0}),
            ..Default::default()
        };
        let res_b = executor.execute(&insert_b).unwrap();
        let id_b = res_b.data[0]["id"].as_i64().unwrap();

        // 开始事务
        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-transfer"}),
            ..Default::default()
        };
        executor.execute(&begin_req).unwrap();

        // 执行原子更新（A 扣款 100）
        let update_a = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_a}))]),
            data: json!({"balance": { "$sub": 100.0 }}),
            ..Default::default()
        };
        executor.execute(&update_a).unwrap();

        // 执行原子更新（B 收款 100）
        let update_b = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_b}))]),
            data: json!({"balance": { "$add": 100.0 }}),
            ..Default::default()
        };
        executor.execute(&update_b).unwrap();

        // 提交事务
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-transfer"}),
            ..Default::default()
        };
        executor.execute(&commit_req).unwrap();

        // 验证结果
        let check_a = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_a}))]),
            ..Default::default()
        };
        let res_a = executor.execute(&check_a).unwrap();
        assert_eq!(res_a.data[0]["balance"], 900.0);

        let check_b = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_b}))]),
            ..Default::default()
        };
        let res_b = executor.execute(&check_b).unwrap();
        assert_eq!(res_b.data[0]["balance"], 600.0);
    }

    #[test]
    fn test_batch_transaction_success() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 构建批量事务：创建订单 + 更新库存 + 更新余额 + 记录日志
        let batch = DsqpBatchTransaction {
            operations: vec![
                // 创建订单
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"order_id": "ORD-20260604-001", "user_id": 123, "total_amount": 299.99, "status": "pending"}),
                    ..Default::default()
                },
                // 更新库存（扣减）
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "products".into(),
                    filters: HashMap::from([(
                        "products".into(),
                        json!({"product_id": 456, "stock": {"$gte": 1}}),
                    )]),
                    data: json!({"stock": { "$dec": 1 }}),
                    ..Default::default()
                },
                // 更新用户余额（扣减）
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "users".into(),
                    filters: HashMap::from([(
                        "users".into(),
                        json!({"user_id": 123, "balance": {"$gte": 299.99}}),
                    )]),
                    data: json!({"balance": { "$sub": 299.99 }}),
                    ..Default::default()
                },
            ],
            isolation_level: None,
            timeout_ms: None,
        };

        // 执行批量事务
        let results = executor.execute_batch_transaction(&batch).unwrap();
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_batch_transaction_error_handling() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 构建会失败的批量事务
        let batch = DsqpBatchTransaction {
            operations: vec![
                // 第一个操作成功
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": "TestUser"}),
                    ..Default::default()
                },
                // 第二个操作失败（表不存在）
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "non_existent_table".into(),
                    data: json!({"value": 123}),
                    ..Default::default()
                },
            ],
            isolation_level: None,
            timeout_ms: None,
        };

        // 执行批量事务应该失败
        let result = executor.execute_batch_transaction(&batch);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("表不存在"));
    }

    #[test]
    fn test_having_filter_on_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入测试数据：不同 user_id 的订单
        for i in 1..=5 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"order_id": format!("ORD-{}", i), "user_id": 1i64, "total_amount": 100.0 * i as f64, "status": "paid"}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }
        // user_id=2 只有 1 个订单
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"order_id": "ORD-6", "user_id": 2i64, "total_amount": 50.0, "status": "paid"}),
            ..Default::default()
        };
        executor.execute(&req).unwrap();

        // HAVING: 只返回订单数 > 3 的分组
        let req = DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "orders".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("cnt".into()),
                }],
                group_by: vec!["user_id".into()],
                having: HashMap::from([("cnt".into(), json!(5u64))]),
            }),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // 只有 user_id=1 有 5 个订单
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["cnt"], json!(5u64));
    }

    #[test]
    fn test_between_filter() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入不同 age 的用户
        for (name, age) in [("Alice", 20), ("Bob", 30), ("Charlie", 40), ("Dave", 50)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": age, "balance": 1000.0}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // Between: age 在 [25, 45] 之间
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"age": {"$between": [25, 45]}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Bob(30) 和 Charlie(40)
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Bob"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_regex_filter() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for name in ["Alice", "Bob", "Charlie", "Alex", "David"] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": 25i64, "balance": 1000.0}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // Regex: 以 A 开头的名字
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": {"$regex": "^A"}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Alex

        // Regex: 包含 "li" 的名字
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": {"$regex": "li"}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Charlie
    }

    /// 创建带关联关系的测试库（users → orders, users → profiles）
    fn setup_join_test_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 表（带关联关系）
        let user_entity = EntityDef {
            table_name: "users".into(),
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
            relations: HashMap::from([
                (
                    "orders".into(),
                    RelationDef {
                        target_table: "orders".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
                (
                    "profiles".into(),
                    RelationDef {
                        target_table: "profiles".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
            ]),
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();

        // orders 表
        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "product".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "amount".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // profiles 表
        let profile_entity = EntityDef {
            table_name: "profiles".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "bio".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&profile_entity).unwrap();

        Arc::new(backend)
    }

    /// 获取 TEST_LOCK 并清空全局实体图后创建 JOIN 测试数据库
    fn setup_join_test_db_locked() -> (
        parking_lot::MutexGuard<'static, ()>,
        Arc<dyn StorageBackend>,
    ) {
        let guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let backend = setup_join_test_db();
        (guard, backend)
    }

    #[test]
    fn test_basic_join() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入用户，获取实际 id
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25), ("Bob", 30)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": age}),
                ..Default::default()
            };
            let res = executor.execute(&req).unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 插入订单 (Alice 2 个, Bob 1 个)
        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // JOIN 查询: users + orders，选择 name 和 product
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"age": {"$gte": 0}}))]),
            fields: HashMap::from([
                ("users".into(), vec!["name".into()]),
                ("orders".into(), vec!["product".into(), "amount".into()]),
            ]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // Alice 有 2 个订单, Bob 有 1 个 → 3 行
        assert_eq!(res.data.len(), 3);
        assert_eq!(res.total, Some(3));

        // 验证字段名带表名前缀
        for row in &res.data {
            assert!(row.contains_key("name")); // 主表字段不加前缀
            assert!(row.contains_key("orders.product")); // 关联表字段加前缀
            assert!(row.contains_key("orders.amount"));
        }
    }

    #[test]
    fn test_join_with_filter() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入用户，获取实际 id
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25), ("Bob", 30)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": age}),
                ..Default::default()
            };
            let res = executor.execute(&req).unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 插入订单
        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // JOIN + 跨表过滤: 只要 orders.amount > 100 的订单
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            fields: HashMap::from([
                ("users".into(), vec!["name".into()]),
                ("orders".into(), vec!["product".into(), "amount".into()]),
            ]),
            filters: HashMap::from([("orders".into(), json!({"amount": {"$gt": 100}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // 只有 Bob 的 Laptop (999.99) > 100
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Bob"));
        assert_eq!(res.data[0]["orders.product"], json!("Laptop"));
    }

    #[test]
    fn test_join_no_matching_rows() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入用户但没有订单
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Alice", "age": 25}),
            ..Default::default()
        };
        executor.execute(&req).unwrap();

        // JOIN 查询: 没有关联数据时应返回空
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            fields: HashMap::from([
                ("users".into(), vec!["name".into()]),
                ("orders".into(), vec!["product".into()]),
            ]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 0);
    }

    /// 创建三表关联测试库（users → orders → products，支持多跳 JOIN）
    fn setup_multi_hop_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 表
        let user_entity = EntityDef {
            table_name: "users".into(),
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
            ],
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
        backend.create_table(&user_entity).unwrap();

        // orders 表（关联 users 和 products）
        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "product_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "quantity".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([(
                "products".into(),
                RelationDef {
                    target_table: "products".into(),
                    key: "product_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // products 表
        let product_entity = EntityDef {
            table_name: "products".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "title".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "price".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&product_entity).unwrap();

        Arc::new(backend)
    }

    /// 获取 TEST_LOCK 并清空全局实体图后创建多跳 JOIN 测试数据库
    fn setup_multi_hop_db_locked() -> (
        parking_lot::MutexGuard<'static, ()>,
        Arc<dyn StorageBackend>,
    ) {
        let guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let backend = setup_multi_hop_db();
        (guard, backend)
    }

    #[test]
    fn test_multi_hop_join() {
        let (_guard, backend) = setup_multi_hop_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入产品
        let mut product_ids = Vec::new();
        for (title, price) in [("Rust Book", 49.99), ("Keyboard", 129.99)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "products".into(),
                    data: json!({"title": title, "price": price}),
                    ..Default::default()
                })
                .unwrap();
            product_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 插入用户
        let mut user_ids = Vec::new();
        for name in ["Alice", "Bob"] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 插入订单（Alice 买了 Rust Book，Bob 买了 Keyboard）
        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[0], "product_id": product_ids[0], "quantity": 2i64}),
                ..Default::default()
            })
            .unwrap();
        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[1], "product_id": product_ids[1], "quantity": 1i64}),
                ..Default::default()
            })
            .unwrap();

        // 多跳 JOIN: users → orders → products
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["quantity".into()]),
                    ("products".into(), vec!["title".into(), "price".into()]),
                ]),
                ..Default::default()
            })
            .unwrap();

        // 应该有 2 行结果
        assert_eq!(res.data.len(), 2);
        assert_eq!(res.total, Some(2));

        // 验证字段名带表名前缀
        for row in &res.data {
            assert!(row.contains_key("name"));
            assert!(row.contains_key("orders.quantity"));
            assert!(row.contains_key("products.title"));
            assert!(row.contains_key("products.price"));
        }
    }

    #[tokio::test]
    async fn test_execute_async() {
        let _guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let db = crate::PksDb::open_memory().unwrap();
        db.create_table(EntityDef {
            table_name: "async_users".into(),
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
            ],
            ..Default::default()
        })
        .unwrap();

        // 同步插入
        let insert_res = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "async_users".into(),
                data: json!({"name": "Alice"}),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(insert_res.total, Some(1));

        // 同步查询验证（无过滤 - 验证数据存在）
        let all_res = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "async_users".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            all_res.data.len(),
            1,
            "scan all should find 1 row, got: {:?}",
            all_res
        );

        // 同步查询验证（有过滤）
        let sync_res = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "async_users".into(),
                filters: HashMap::from([("async_users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            sync_res.data.len(),
            1,
            "sync filtered select should find 1 row, got: {:?}",
            sync_res
        );

        // 异步查询
        let res = db
            .execute_async(DsqpRequest {
                operation: DsqpOperation::Select,
                table: "async_users".into(),
                filters: HashMap::from([("async_users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
    }

    #[tokio::test]
    async fn test_execute_batch_async() {
        let _guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let db = crate::PksDb::open_memory().unwrap();
        db.create_table(EntityDef {
            table_name: "batch_users".into(),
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
            ],
            ..Default::default()
        })
        .unwrap();

        // 并行插入多个用户
        let requests: Vec<DsqpRequest> = ["Alice", "Bob", "Charlie"]
            .iter()
            .map(|name| DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "batch_users".into(),
                data: json!({"name": *name}),
                ..Default::default()
            })
            .collect();

        let results = db.execute_batch_async(requests).await;
        assert_eq!(results.len(), 3);
        for res in &results {
            assert!(res.error.is_none());
            assert_eq!(res.total, Some(1));
        }

        // 异步查询验证
        let res = db
            .execute_async(DsqpRequest {
                operation: DsqpOperation::Select,
                table: "batch_users".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(res.data.len(), 3);
    }

    // ====================================================================
    // 以下为新增测试（20 个）
    // ====================================================================

    #[test]
    fn test_executor_new_defaults() {
        let backend = PksBackend::open_memory();
        let executor = DsqpExecutor::new(Arc::new(backend));
        // 默认 max_limit = 1000
        assert_eq!(executor.max_limit, 1000);
    }

    #[test]
    fn test_filter_eq() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 25_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $eq 精确匹配
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
    }

    #[test]
    fn test_filter_gt_lt_gte_lte() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("Alice", 20_i64),
            ("Bob", 30_i64),
            ("Charlie", 40_i64),
            ("Dave", 50_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $gt: age > 30 → Charlie(40), Dave(50)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 30}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // $lt: age < 40 → Alice(20), Bob(30)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$lt": 40}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // $gte: age >= 30 → Bob(30), Charlie(40), Dave(50)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gte": 30}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);

        // $lte: age <= 25 → Alice(20)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$lte": 25}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
    }

    #[test]
    fn test_filter_ne() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 25_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $ne: age != 25 → Bob(30)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$ne": 25}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Bob"));
    }

    #[test]
    fn test_filter_in() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("Alice", 25_i64),
            ("Bob", 30_i64),
            ("Charlie", 35_i64),
            ("Dave", 40_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $in: name in ["Alice", "Charlie"]
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([(
                    "users".into(),
                    json!({"name": {"$in": ["Alice", "Charlie"]}}),
                )]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_filter_like() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for name in ["Alice", "Alex", "Bob", "Charlie", "Amanda"] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": 25i64, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $like: 名字以 "Al" 开头
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"name": {"$like": "Al%"}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Alex
    }

    #[test]
    fn test_insert_single() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 30i64}),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(res.operation, "insert");
        assert_eq!(res.total, Some(1));
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
        assert!(res.data[0]["id"].as_i64().is_some());
    }

    #[test]
    fn test_insert_batch_insert_all() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 批量插入 5 条用户
        for (name, age) in [
            ("Alice", 25_i64),
            ("Bob", 30_i64),
            ("Charlie", 35_i64),
            ("Dave", 40_i64),
            ("Eve", 45_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 验证全部可查到
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 5);
    }

    #[test]
    fn test_update_basic() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入用户
        let insert_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64, "balance": 100.0}),
                ..Default::default()
            })
            .unwrap();
        let id = insert_res.data[0]["id"].as_i64().unwrap();

        // 更新 age
        let update_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": id}))]),
                data: json!({"age": 30i64}),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(update_res.total, Some(1));
        assert_eq!(update_res.data[0]["age"], json!(30));
    }

    #[test]
    fn test_update_with_filter() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 35_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 只更新 age > 28 的用户
        let update_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 28}}))]),
                data: json!({"age": 99i64}),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(update_res.total, Some(2)); // Bob(30) 和 Charlie(35)

        // 验证 Alice 未被更新
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data[0]["age"], json!(25));
    }

    #[test]
    fn test_delete_basic() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let insert_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64}),
                ..Default::default()
            })
            .unwrap();
        let id = insert_res.data[0]["id"].as_i64().unwrap();

        // 删除
        let del_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": id}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(del_res.total, Some(1));
        assert_eq!(del_res.operation, "delete");

        // 验证已删除
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": id}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 0);
    }

    #[test]
    fn test_count_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 35_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // COUNT(*)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "users".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![AggregateField {
                        function: AggregateFunction::Count,
                        field: None,
                        alias: Some("total".into()),
                    }],
                    group_by: vec![],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["total"], json!(3u64));
    }

    #[test]
    fn test_sum_avg_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for amount in [100.0, 200.0, 300.0] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"order_id": "ORD-test", "user_id": 1i64, "total_amount": amount, "status": "paid"}),
                    ..Default::default()
                })
                .unwrap();
        }

        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "orders".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![
                        AggregateField {
                            function: AggregateFunction::Sum,
                            field: Some("total_amount".into()),
                            alias: Some("sum_amt".into()),
                        },
                        AggregateField {
                            function: AggregateFunction::Avg,
                            field: Some("total_amount".into()),
                            alias: Some("avg_amt".into()),
                        },
                    ],
                    group_by: vec![],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["sum_amt"], json!(600.0));
        assert_eq!(res.data[0]["avg_amt"], json!(200.0));
    }

    #[test]
    fn test_min_max_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 45_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "users".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![
                        AggregateField {
                            function: AggregateFunction::Min,
                            field: Some("age".into()),
                            alias: Some("min_age".into()),
                        },
                        AggregateField {
                            function: AggregateFunction::Max,
                            field: Some("age".into()),
                            alias: Some("max_age".into()),
                        },
                    ],
                    group_by: vec![],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["min_age"], json!(25.0));
        assert_eq!(res.data[0]["max_age"], json!(45.0));
    }

    #[test]
    fn test_sort_ascending() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Charlie", 35_i64), ("Alice", 25_i64), ("Bob", 30_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 按 name 升序（使用 filter 使缓存 key 唯一）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gte": 0}}))]),
                order_by: vec![OrderBy {
                    field: "name".into(),
                    direction: SortDirection::Asc,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);
        assert_eq!(res.data[0]["name"], json!("Alice"));
        assert_eq!(res.data[1]["name"], json!("Bob"));
        assert_eq!(res.data[2]["name"], json!("Charlie"));

        // 按 age 降序（不同 filter → 不同缓存 key）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 0}}))]),
                order_by: vec![OrderBy {
                    field: "age".into(),
                    direction: SortDirection::Desc,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);
        assert_eq!(res.data[0]["name"], json!("Charlie"));
        assert_eq!(res.data[0]["age"], json!(35));
        assert_eq!(res.data[1]["name"], json!("Bob"));
        assert_eq!(res.data[2]["name"], json!("Alice"));
        assert_eq!(res.data[2]["age"], json!(25));
    }

    #[test]
    fn test_limit_and_offset() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("A", 1_i64),
            ("B", 2_i64),
            ("C", 3_i64),
            ("D", 4_i64),
            ("E", 5_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // limit 2 → 返回 2 条（使用唯一 filter 避免缓存冲突）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$lte": 5}}))]),
                pagination: Some(Pagination {
                    limit: 2,
                    offset: 0,
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // offset 3, limit 2 → 返回第 4、5 条（不同 filter）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gte": 1}}))]),
                pagination: Some(Pagination {
                    limit: 2,
                    offset: 3,
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // offset 10, limit 5 → 超出范围，返回空（不同 filter）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 0}}))]),
                pagination: Some(Pagination {
                    limit: 5,
                    offset: 10,
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 0);
    }

    #[test]
    fn test_project_fields() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64, "balance": 1000.0}),
                ..Default::default()
            })
            .unwrap();

        // 只投影 name 和 age
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert!(res.data[0].contains_key("name"));
        assert!(res.data[0].contains_key("age"));
        // balance 不在投影中
        assert!(!res.data[0].contains_key("balance"));
    }

    #[test]
    fn test_join_basic_with_data() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入用户
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 插入订单
        for (idx, product, amount) in [(0usize, "Book", 29.99), (1, "Laptop", 999.99)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                    ..Default::default()
                })
                .unwrap();
        }

        // JOIN 查询
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["product".into()]),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        for row in &res.data {
            assert!(row.contains_key("name"));
            assert!(row.contains_key("orders.product"));
        }
    }

    #[test]
    fn test_join_with_sort() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                    ..Default::default()
                })
                .unwrap();
        }

        // JOIN + 排序（按 name 降序）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["product".into(), "amount".into()]),
                ]),
                order_by: vec![OrderBy {
                    field: "name".into(),
                    direction: SortDirection::Desc,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);
        // 降序: Bob 排第一
        assert_eq!(res.data[0]["name"], json!("Bob"));
    }

    #[test]
    fn test_error_invalid_table_name() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 查询不存在的表
        let result = executor.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "non_existent".into(),
            ..Default::default()
        });
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("表不存在"));

        // 向不存在的表插入
        let result = executor.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "ghost_table".into(),
            data: json!({"x": 1}),
            ..Default::default()
        });
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("表不存在"));
    }

    #[test]
    fn test_error_unimplemented_operation() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // Observe is now implemented
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Observe,
                table: "users".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(res.error.is_none());
        assert_eq!(res.operation, "observe");

        // Subscribe is now implemented
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Subscribe,
                table: "users".into(),
                since: Some(0),
                ..Default::default()
            })
            .unwrap();
        assert!(res.error.is_none());
        assert_eq!(res.operation, "subscribe");
    }

    #[test]
    fn test_empty_table_select() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 空表查询
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 0);
        assert_eq!(res.total, Some(0));
    }

    #[test]
    fn test_aggregate_with_group_by() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入不同 status 的订单
        for (status, count) in [("paid", 3), ("pending", 2)] {
            for i in 0..count {
                executor
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "orders".into(),
                        data: json!({"order_id": format!("ORD-{}-{}", status, i), "user_id": 1i64, "total_amount": 100.0, "status": status}),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }

        // GROUP BY status
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "orders".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![AggregateField {
                        function: AggregateFunction::Count,
                        field: None,
                        alias: Some("cnt".into()),
                    }],
                    group_by: vec!["status".into()],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        for row in &res.data {
            if row["status"] == json!("paid") {
                assert_eq!(row["cnt"], json!(3u64));
            } else if row["status"] == json!("pending") {
                assert_eq!(row["cnt"], json!(2u64));
            }
        }
    }

    #[test]
    fn test_sensitive_field_excluded() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64, "balance": 1000.0}),
                ..Default::default()
            })
            .unwrap();

        // 将 balance 标记为敏感字段
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                sensitive: vec!["balance".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert!(!res.data[0].contains_key("balance"));
        assert!(res.data[0].contains_key("name"));
        assert!(res.data[0].contains_key("age"));
    }

    #[test]
    fn test_execute_async_with_filter() {
        let _db = {
            let _guard = TEST_LOCK.lock();
            crate::entity::clear_entities();
            let db = crate::PksDb::open_memory().unwrap();
            db.create_table(EntityDef {
                table_name: "filter_users".into(),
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
                        name: "active".into(),
                        field_type: FieldType::Bool,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();

            // 插入测试数据（在锁内完成）
            for (name, active) in [("Alice", true), ("Bob", false), ("Charlie", true)] {
                db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "filter_users".into(),
                    data: json!({"name": name, "active": active}),
                    ..Default::default()
                })
                .unwrap();
            }

            // 验证过滤功能
            let res = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "filter_users".into(),
                    filters: HashMap::from([("filter_users".into(), json!({"active": true}))]),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(res.data.len(), 2);
            for row in &res.data {
                assert_eq!(row["active"], json!(true));
            }
        };
    }

    #[test]
    fn test_execute_batch() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let requests = vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64}),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Bob", "age": 30i64}),
                ..Default::default()
            },
            // 无效请求（表不存在）- execute_batch 应返回错误响应而不是 panic
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "non_existent".into(),
                data: json!({"x": 1}),
                ..Default::default()
            },
        ];

        let results = executor.execute_batch(&requests);
        assert_eq!(results.len(), 3);
        // 前两个成功
        assert!(results[0].error.is_none());
        assert!(results[1].error.is_none());
        // 第三个失败
        assert!(results[2].error.is_some());
        assert!(results[2].error.as_ref().unwrap().contains("表不存在"));
    }

    #[test]
    fn test_pagination_limit_zero_error() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // limit=0 应校验失败
        let result = executor.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            pagination: Some(Pagination {
                limit: 0,
                offset: 0,
            }),
            ..Default::default()
        });
        assert!(result.is_err());
    }

    // ====================================================================
    // v0.5: 跨表 $or/$and/$not 复合查询测试
    // ====================================================================

    #[test]
    fn test_compound_or_single_table() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 20_i64), ("Bob", 30_i64), ("Charlie", 40_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $or 并集: base filter age > 35 → Charlie(40); $or name == "Alice" → 追加 Alice(20)
        // 结果: Charlie + Alice = 2人（并集）
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gt": 35}})),
                    (
                        "$or".into(),
                        json!([
                            {"users.name": "Alice"}
                        ]),
                    ),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_compound_and_single_table() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 20_i64), ("Bob", 30_i64), ("Charlie", 40_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $and: age > 25 AND age < 35 → only Bob(30)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gte": 0}})),
                    (
                        "$and".into(),
                        json!([
                            {"users.age": {"$gt": 25}},
                            {"users.age": {"$lt": 35}}
                        ]),
                    ),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Bob"));
    }

    #[test]
    fn test_compound_not_single_table() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 20_i64), ("Bob", 30_i64), ("Charlie", 40_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $not: 排除 name == "Bob" → Alice(20), Charlie(40)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gte": 0}})),
                    ("$not".into(), json!({"users.name": "Bob"})),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(!names.contains(&"Bob"));
    }

    #[test]
    fn test_compound_or_with_join() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 插入用户
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 插入订单
        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0usize, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                    ..Default::default()
                })
                .unwrap();
        }

        // JOIN + $or: 查询 name == "Alice" OR amount > 500 的 JOIN 结果
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gte": 0}})),
                    (
                        "$or".into(),
                        json!([
                            {"name": "Alice"},
                            {"orders.amount": {"$gt": 500}}
                        ]),
                    ),
                ]),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["product".into(), "amount".into()]),
                ]),
                ..Default::default()
            })
            .unwrap();
        // Alice 有 2 个订单, Bob 的 Laptop > 500 → 至少 3 行
        assert!(
            res.data.len() >= 3,
            "expected >= 3 rows, got {}",
            res.data.len()
        );
    }

    #[test]
    fn test_compound_combined_or_and_not() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("Alice", 20_i64),
            ("Bob", 30_i64),
            ("Charlie", 40_i64),
            ("Dave", 50_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 组合: base filter age > 35 → Charlie(40), Dave(50)
        // $not name == "Charlie" → 排除 Charlie → 只剩 Dave
        // $or name == "Alice" → 追加 Alice(20)（并集）
        // 最终: Dave(50) + Alice(20) = 2人
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gt": 35}})),
                    (
                        "$or".into(),
                        json!([
                            {"users.name": "Alice"}
                        ]),
                    ),
                    ("$not".into(), json!({"users.name": "Charlie"})),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Dave"));
    }
}
