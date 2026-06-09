/// DSQP protocol v0.5 -- Dynamic Static Query Protocol
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

// ========================================================================
// Batch Transactions
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpBatchTransaction {
    #[serde(rename = "transaction")]
    pub operations: Vec<DsqpRequest>,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpInteractiveTransaction {
    pub transaction_id: String,
    pub operation: DsqpOperation,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub batch: Vec<DsqpRequest>,
}

// ========================================================================
// Update Operations
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateOperation {
    Set(Value),
    Unset,
    Add(f64),
    Sub(f64),
    Mul(f64),
    Div(f64),
    Inc,
    Dec,
}

// ========================================================================
// Aggregate Operations
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AggregateFunction {
    Count,
    Sum,
    Avg,
    Max,
    Min,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AggregateField {
    pub function: AggregateFunction,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AggregateSpec {
    pub aggregates: Vec<AggregateField>,
    #[serde(default)]
    pub group_by: Vec<String>,
    #[serde(default)]
    pub having: HashMap<String, Value>,
}

// ========================================================================
// Structured Error
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DsqpErrorCode {
    InvalidRequest,
    InvalidFilter,
    InvalidOperation,
    ValidationFailed,
    CapacityExceeded,
    TableNotFound,
    FieldNotFound,
    TypeMismatch,
    UniqueViolation,
    NotNullViolation,
    ForeignKeyViolation,
    TransactionNotFound,
    TransactionConflict,
    TransactionTimeout,
    StorageError,
    PermissionDenied,
    InternalError,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpError {
    pub code: DsqpErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl DsqpError {
    pub fn new(code: DsqpErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }
    pub fn with_detail(code: DsqpErrorCode, message: impl Into<String>, detail: Value) -> Self {
        Self {
            code,
            message: message.into(),
            detail: Some(detail),
        }
    }
}

impl std::fmt::Display for DsqpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

// ========================================================================
// Change Events (Observe/Subscribe)
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ChangeEventType {
    Insert,
    Update,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeEvent {
    pub event_type: ChangeEventType,
    pub table: String,
    pub id: i64,
    pub data: HashMap<String, Value>,
    pub timestamp: u64,
}

impl ChangeEvent {
    pub fn to_value(&self) -> Value {
        json!({
            "event_type": match &self.event_type {
                ChangeEventType::Insert => "insert",
                ChangeEventType::Update => "update",
                ChangeEventType::Delete => "delete",
            },
            "table": self.table,
            "id": self.id,
            "data": self.data,
            "timestamp": self.timestamp,
        })
    }
}

// ========================================================================
// DSQP Request
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpRequest {
    pub operation: DsqpOperation,
    pub table: String,
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    #[serde(default)]
    pub fields: HashMap<String, Vec<String>>,
    /// 操作数据：对象=单条操作，数组=批量操作
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub via: HashMap<String, String>,
    #[serde(default)]
    pub pagination: Option<Pagination>,
    #[serde(default)]
    pub order_by: Vec<OrderBy>,
    #[serde(default)]
    pub sensitive: Vec<String>,
    #[serde(default)]
    pub response_template: Option<Value>,
    #[serde(default)]
    pub distinct: bool,
    #[serde(default)]
    pub aggregate: Option<AggregateSpec>,
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    #[serde(default)]
    pub top_k: Option<usize>,
    #[serde(default)]
    pub score_threshold: Option<f32>,
    #[serde(default)]
    pub query_text: Option<String>,
    #[serde(default)]
    pub rrf_k: Option<u32>,
    #[serde(default)]
    pub since: Option<u64>,
    /// TTL auto-expire (seconds), valid for insert/upsert only
    #[serde(default)]
    pub ttl: Option<u64>,
    /// Saga 步骤列表
    #[serde(default)]
    pub steps: Vec<crate::storage::saga::SagaStep>,
    /// Saga 补偿操作映射（step_name → compensation_step）
    #[serde(default)]
    pub compensations: HashMap<String, crate::storage::saga::SagaStep>,
    /// Pipeline 错误处理策略
    #[serde(default)]
    pub error_policy: Option<String>,
    /// Pipeline 错误处理步骤
    #[serde(default)]
    pub on_error: Vec<crate::storage::pipeline::PipelineStep>,
    /// Pipeline 步骤列表
    #[serde(default)]
    pub pipeline_steps: Vec<crate::storage::pipeline::PipelineStep>,
    /// 去重阈值（DedupCheck/DedupFind 使用）
    #[serde(default)]
    pub dedup_threshold: Option<f64>,
    /// 图流边源节点（GraphAddEdge/GraphQueryEdge 使用）
    #[serde(default)]
    pub src: Option<String>,
    /// 图流边目标节点（GraphAddEdge/GraphQueryEdge 使用）
    #[serde(default)]
    pub dst: Option<String>,
    /// 图流边权重（GraphAddEdge 使用）
    #[serde(default)]
    pub weight: Option<u64>,
    /// 图流查询节点（GraphQueryDegree 使用）
    #[serde(default)]
    pub node: Option<String>,
    /// ALT-Index 查询键（AltIndexLookup 使用）
    #[serde(default)]
    pub key: Option<i64>,
    /// ALT-Index 插入值（AltIndexBuild 使用）
    #[serde(default)]
    pub value: Option<usize>,
    /// CAMAL 调优轮次（CamalTune 使用）
    #[serde(default)]
    pub tune_rounds: Option<u32>,
    /// KG 三元组 subject
    #[serde(default)]
    pub subject: Option<String>,
    /// KG 三元组 predicate
    #[serde(default)]
    pub predicate: Option<String>,
    /// KG 三元组 object
    #[serde(default)]
    pub object: Option<String>,
    /// KG 路径推理谓词链（逗号分隔）
    #[serde(default)]
    pub predicates: Option<String>,
    /// KG 传递闭包最大深度
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// 列存扫描/聚合/过滤的目标列名
    #[serde(default)]
    pub column: Option<String>,
    /// 列存聚合类型 (count/sum/avg/min/max/count_distinct)
    #[serde(default)]
    pub agg_type: Option<String>,
    /// 列存过滤运算符 ($gt/$lt/$eq/$gte/$lte/$ne)
    #[serde(default)]
    pub filter_op: Option<String>,
    /// 列存过滤值
    #[serde(default)]
    pub filter_value: Option<serde_json::Value>,
}

impl Default for DsqpRequest {
    fn default() -> Self {
        Self {
            operation: DsqpOperation::Select,
            table: String::new(),
            filters: HashMap::new(),
            fields: HashMap::new(),
            data: Value::Object(serde_json::Map::new()),
            via: HashMap::new(),
            pagination: None,
            order_by: Vec::new(),
            sensitive: Vec::new(),
            response_template: None,
            distinct: false,
            aggregate: None,
            vector: None,
            top_k: None,
            score_threshold: None,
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
        }
    }
}

impl DsqpRequest {
    /// 获取 data 作为 HashMap（单条操作时使用）
    pub fn data_map(&self) -> HashMap<String, Value> {
        match &self.data {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            Value::Array(arr) if !arr.is_empty() => {
                // 数组取第一个元素作为 map
                arr.first()
                    .and_then(|v| v.as_object())
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default()
            }
            _ => HashMap::new(),
        }
    }

    /// 获取 data 作为 Vec<HashMap>（批量操作时使用）
    pub fn data_array(&self) -> Vec<HashMap<String, Value>> {
        match &self.data {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|v| v.as_object())
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .collect(),
            Value::Object(map) if !map.is_empty() => {
                // 单个对象包装成单元素数组
                vec![map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()]
            }
            _ => Vec::new(),
        }
    }

    /// data 是否为批量（数组）
    pub fn is_bulk(&self) -> bool {
        matches!(&self.data, Value::Array(_))
    }
}

// ========================================================================
// DSQP Operations
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DsqpOperation {
    Select,
    Insert,
    Upsert,
    Update,
    Delete,
    Aggregate,
    VectorSearch,
    TextSearch,
    HybridSearch,
    Observe,
    Actuate,
    Subscribe,
    Remember,
    Recall,
    Saga,
    Pipeline,
    Call,
    Begin,
    Commit,
    Rollback,
    DedupCheck,
    DedupFind,
    GraphAddEdge,
    GraphQueryEdge,
    GraphQueryDegree,
    GraphTopNodes,
    // v1.3: ALT-Index + CAMAL
    AltIndexBuild,
    AltIndexLookup,
    AltIndexStats,
    CamalTune,
    CamalStatus,
    // v1.4: 知识图谱推理引擎 (Atom)
    KgAddTriple,
    KgQuery,
    KgPathQuery,
    KgTransitiveClosure,
    KgForwardReason,
    KgStats,
    // v2.0: 列存引擎 (L3)
    ColumnarCreate,
    ColumnarInsert,
    ColumnarScan,
    ColumnarAggregate,
    ColumnarFilter,
    // v3.4/v3.5: Auto-Embedding + GraphRAG
    AutoEmbedConfig,
    AutoEmbedStatus,
    GraphRagInsert,
    GraphRagSearch,
    GraphRagCommunities,
}

impl std::fmt::Display for DsqpOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Select => write!(f, "select"),
            Self::Insert => write!(f, "insert"),
            Self::Upsert => write!(f, "upsert"),
            Self::Update => write!(f, "update"),
            Self::Delete => write!(f, "delete"),
            Self::Aggregate => write!(f, "aggregate"),
            Self::VectorSearch => write!(f, "vectorsearch"),
            Self::TextSearch => write!(f, "textsearch"),
            Self::HybridSearch => write!(f, "hybridsearch"),
            Self::Observe => write!(f, "observe"),
            Self::Actuate => write!(f, "actuate"),
            Self::Subscribe => write!(f, "subscribe"),
            Self::Remember => write!(f, "remember"),
            Self::Recall => write!(f, "recall"),
            Self::Saga => write!(f, "saga"),
            Self::Pipeline => write!(f, "pipeline"),
            Self::Call => write!(f, "call"),
            Self::Begin => write!(f, "begin"),
            Self::Commit => write!(f, "commit"),
            Self::Rollback => write!(f, "rollback"),
            Self::DedupCheck => write!(f, "dedup_check"),
            Self::DedupFind => write!(f, "dedup_find"),
            Self::GraphAddEdge => write!(f, "graph_add_edge"),
            Self::GraphQueryEdge => write!(f, "graph_query_edge"),
            Self::GraphQueryDegree => write!(f, "graph_query_degree"),
            Self::GraphTopNodes => write!(f, "graph_top_nodes"),
            Self::AltIndexBuild => write!(f, "alt_index_build"),
            Self::AltIndexLookup => write!(f, "alt_index_lookup"),
            Self::AltIndexStats => write!(f, "alt_index_stats"),
            Self::CamalTune => write!(f, "camal_tune"),
            Self::CamalStatus => write!(f, "camal_status"),
            Self::KgAddTriple => write!(f, "kg_add_triple"),
            Self::KgQuery => write!(f, "kg_query"),
            Self::KgPathQuery => write!(f, "kg_path_query"),
            Self::KgTransitiveClosure => write!(f, "kg_transitive_closure"),
            Self::KgForwardReason => write!(f, "kg_forward_reason"),
            Self::KgStats => write!(f, "kg_stats"),
            Self::ColumnarCreate => write!(f, "columnar_create"),
            Self::ColumnarInsert => write!(f, "columnar_insert"),
            Self::ColumnarScan => write!(f, "columnar_scan"),
            Self::ColumnarAggregate => write!(f, "columnar_aggregate"),
            Self::ColumnarFilter => write!(f, "columnar_filter"),
            Self::AutoEmbedConfig => write!(f, "auto_embed_config"),
            Self::AutoEmbedStatus => write!(f, "auto_embed_status"),
            Self::GraphRagInsert => write!(f, "graph_rag_insert"),
            Self::GraphRagSearch => write!(f, "graph_rag_search"),
            Self::GraphRagCommunities => write!(f, "graph_rag_communities"),
        }
    }
}

// ========================================================================
// Pagination / Sorting
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Pagination {
    pub limit: u64,
    #[serde(default)]
    pub offset: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBy {
    pub field: String,
    #[serde(default = "default_asc")]
    pub direction: SortDirection,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
    Asc,
    Desc,
}

fn default_asc() -> SortDirection {
    SortDirection::Asc
}

// ========================================================================
// DSQP Response
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpResponse {
    pub data: Vec<HashMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub operation: String,
    pub table: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<DsqpErrorCode>,
}

impl DsqpResponse {
    pub fn ok(
        operation: &str,
        table: &str,
        data: Vec<HashMap<String, Value>>,
        total: Option<u64>,
    ) -> Self {
        Self {
            data,
            total,
            operation: operation.into(),
            table: table.into(),
            error: None,
            error_code: None,
        }
    }
    pub fn err(operation: &str, table: &str, err: DsqpError) -> Self {
        Self {
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            error: Some(err.message),
            error_code: Some(err.code),
        }
    }
}

// ========================================================================
// Filters
// ========================================================================

#[derive(Debug, Clone)]
pub enum FilterOp {
    Eq(Value),
    Ne(Value),
    Gt(f64),
    Gte(f64),
    Lt(f64),
    Lte(f64),
    In(Vec<Value>),
    Nin(Vec<Value>),
    Like(String),
    NotLike(String),
    IsNull(bool),
    Exists(bool),
    Regex(String),
    Between(f64, f64),
    Not(Vec<(String, FilterOp)>),
    Or(Vec<Vec<(String, FilterOp)>>),
    And(Vec<Vec<(String, FilterOp)>>),
}

pub fn parse_filter(key: &str, value: &Value) -> FilterOp {
    if key == "$or" {
        if let Some(items) = value.as_array() {
            return FilterOp::Or(
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object().map(|obj| {
                            obj.iter()
                                .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                .collect()
                        })
                    })
                    .collect(),
            );
        }
    }
    if key == "$and" {
        if let Some(items) = value.as_array() {
            return FilterOp::And(
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object().map(|obj| {
                            obj.iter()
                                .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                .collect()
                        })
                    })
                    .collect(),
            );
        }
    }
    match value {
        Value::Object(map) => {
            if key == "$or" {
                if let Some(items) = value.as_array() {
                    return FilterOp::Or(
                        items
                            .iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
                if let Some(arr) = map.get("$or").and_then(|v| v.as_array()) {
                    return FilterOp::Or(
                        arr.iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
            }
            if key == "$and" {
                if let Some(items) = value.as_array() {
                    return FilterOp::And(
                        items
                            .iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
                if let Some(arr) = map.get("$and").and_then(|v| v.as_array()) {
                    return FilterOp::And(
                        arr.iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
            }
            if key == "$not" {
                if let Some(obj) = map.get("$not").and_then(|v| v.as_object()) {
                    return FilterOp::Not(
                        obj.iter()
                            .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                            .collect(),
                    );
                }
            }
            if let Some(op) = map.get("$gt") {
                FilterOp::Gt(op.as_f64().unwrap_or(0.0))
            } else if let Some(op) = map.get("$gte") {
                FilterOp::Gte(op.as_f64().unwrap_or(0.0))
            } else if let Some(op) = map.get("$lt") {
                FilterOp::Lt(op.as_f64().unwrap_or(0.0))
            } else if let Some(op) = map.get("$lte") {
                FilterOp::Lte(op.as_f64().unwrap_or(0.0))
            } else if let Some(op) = map.get("$in") {
                FilterOp::In(op.as_array().cloned().unwrap_or_default())
            } else if let Some(op) = map.get("$nin") {
                FilterOp::Nin(op.as_array().cloned().unwrap_or_default())
            } else if let Some(op) = map.get("$ne") {
                FilterOp::Ne(op.clone())
            } else if let Some(op) = map.get("$like") {
                FilterOp::Like(op.as_str().unwrap_or("").to_string())
            } else if let Some(op) = map.get("$not_like") {
                FilterOp::NotLike(op.as_str().unwrap_or("").to_string())
            } else if let Some(op) = map.get("$is_null") {
                FilterOp::IsNull(op.as_bool().unwrap_or(true))
            } else if let Some(op) = map.get("$exists") {
                FilterOp::Exists(op.as_bool().unwrap_or(true))
            } else if let Some(op) = map.get("$regex") {
                FilterOp::Regex(op.as_str().unwrap_or("").to_string())
            } else if let Some(arr) = map.get("$between").and_then(|v| v.as_array()) {
                let lo = arr.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let hi = arr.get(1).and_then(|v| v.as_f64()).unwrap_or(f64::MAX);
                FilterOp::Between(lo, hi)
            } else {
                FilterOp::Eq(value.clone())
            }
        }
        _ => FilterOp::Eq(value.clone()),
    }
}

pub fn parse_update_operation(value: &Value) -> Option<UpdateOperation> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("$set") {
                Some(UpdateOperation::Set(v.clone()))
            } else if map.contains_key("$unset") {
                Some(UpdateOperation::Unset)
            } else if let Some(v) = map.get("$add") {
                Some(UpdateOperation::Add(v.as_f64()?))
            } else if let Some(v) = map.get("$sub") {
                Some(UpdateOperation::Sub(v.as_f64()?))
            } else if let Some(v) = map.get("$mul") {
                Some(UpdateOperation::Mul(v.as_f64()?))
            } else if let Some(v) = map.get("$div") {
                Some(UpdateOperation::Div(v.as_f64()?))
            } else if map.contains_key("$inc") {
                Some(UpdateOperation::Inc)
            } else if map.contains_key("$dec") {
                Some(UpdateOperation::Dec)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn validate_request(req: &DsqpRequest, max_limit: u64) -> crate::error::PksResult<()> {
    if req.table.is_empty() {
        return Err(crate::error::PksError::ValidationError(
            "table is empty".into(),
        ));
    }
    if let Some(pag) = &req.pagination {
        if pag.limit == 0 || pag.limit > max_limit {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "limit must be 1-{}",
                max_limit
            )));
        }
    }
    for (key, val) in &req.filters {
        if key.starts_with('_') || key.starts_with('$') {
            continue;
        }
        validate_value_depth(val, 4)?;
    }
    if !req.filters.is_empty() {
        let filter_tables: std::collections::HashSet<&String> =
            req.filters.keys().filter(|k| !k.starts_with('$')).collect();
        for table_name in req.fields.keys() {
            if !filter_tables.contains(table_name) && table_name.as_str() != req.table {}
        }
    }
    if req.operation == DsqpOperation::Aggregate && req.aggregate.is_none() {
        return Err(crate::error::PksError::ValidationError(
            "Aggregate requires aggregate spec".into(),
        ));
    }
    Ok(())
}

fn validate_value_depth(val: &Value, max_depth: usize) -> crate::error::PksResult<()> {
    validate_depth(val, 0, max_depth)
}

fn validate_depth(val: &Value, current: usize, max: usize) -> crate::error::PksResult<()> {
    if current > max {
        return Err(crate::error::PksError::ValidationError(format!(
            "nesting exceeds {} levels",
            max
        )));
    }
    match val {
        Value::Object(map) => {
            for v in map.values() {
                validate_depth(v, current + 1, max)?;
            }
        }
        Value::Array(arr) => {
            for v in arr {
                validate_depth(v, current + 1, max)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_eq() {
        let op = parse_filter("name", &serde_json::json!("Alice"));
        assert!(matches!(op, FilterOp::Eq(_)));
    }

    #[test]
    fn test_parse_gt() {
        let op = parse_filter("age", &serde_json::json!({"$gt": 25}));
        assert!(matches!(op, FilterOp::Gt(25.0)));
    }

    #[test]
    fn test_parse_not_like() {
        let op = parse_filter("name", &serde_json::json!({"$not_like": "%spam%"}));
        assert!(matches!(op, FilterOp::NotLike(_)));
    }

    #[test]
    fn test_parse_is_null() {
        let op = parse_filter("email", &serde_json::json!({"$is_null": true}));
        assert!(matches!(op, FilterOp::IsNull(true)));
    }

    #[test]
    fn test_parse_nin() {
        let op = parse_filter(
            "status",
            &serde_json::json!({"$nin": ["deleted", "banned"]}),
        );
        assert!(matches!(op, FilterOp::Nin(_)));
    }

    #[test]
    fn test_parse_exists() {
        let op = parse_filter("nickname", &serde_json::json!({"$exists": true}));
        assert!(matches!(op, FilterOp::Exists(true)));
    }

    #[test]
    fn test_parse_regex() {
        let op = parse_filter("email", &serde_json::json!({"$regex": "^[a-z]+"}));
        assert!(matches!(op, FilterOp::Regex(_)));
    }

    #[test]
    fn test_parse_and() {
        let op = parse_filter(
            "$and",
            &serde_json::json!([{"age": {"$gt": 18}},{"status": "active"}]),
        );
        assert!(matches!(op, FilterOp::And(_)));
    }

    #[test]
    fn test_aggregate_spec_deserialize() {
        let json = r#"{"aggregates":[{"function":"count","alias":"total"},{"function":"avg","field":"age","alias":"avg_age"}],"group_by":["department"]}"#;
        let spec: AggregateSpec = serde_json::from_str(json).unwrap();
        assert_eq!(spec.aggregates.len(), 2);
        assert_eq!(spec.group_by, vec!["department"]);
    }

    #[test]
    fn test_dsqp_error_response() {
        let err = DsqpError::new(DsqpErrorCode::TableNotFound, "table not found");
        let resp = DsqpResponse::err("select", "users", err);
        assert!(resp.error.is_some());
        assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
    }

    #[test]
    fn test_request_with_distinct() {
        let json = r#"{"operation":"select","table":"users","fields":{"users":["department"]},"distinct":true}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert!(req.distinct);
    }

    #[test]
    fn test_update_operation_parse() {
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$set": "v"})),
            Some(UpdateOperation::Set(_))
        ));
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$unset": true})),
            Some(UpdateOperation::Unset)
        ));
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$inc": 1})),
            Some(UpdateOperation::Inc)
        ));
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$add": 5.0})),
            Some(UpdateOperation::Add(5.0))
        ));
        assert!(parse_update_operation(&serde_json::json!("plain")).is_none());
    }

    #[test]
    fn test_change_event() {
        let event = ChangeEvent {
            event_type: ChangeEventType::Update,
            table: "users".into(),
            id: 42,
            data: HashMap::new(),
            timestamp: 100,
        };
        let val = event.to_value();
        assert_eq!(val["event_type"], "update");
        assert_eq!(val["id"], 42);
    }

    #[test]
    fn test_since_field() {
        let json = r#"{"operation":"subscribe","table":"users","since":100}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.since, Some(100));
    }

    #[test]
    fn test_ttl_field() {
        let json = r#"{"operation":"insert","table":"sessions","data":{"token":"abc"},"ttl":3600}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.ttl, Some(3600));
    }

    #[test]
    fn test_default_ttl_none() {
        assert!(DsqpRequest::default().ttl.is_none());
    }

    #[test]
    fn test_default_since_none() {
        assert!(DsqpRequest::default().since.is_none());
    }
}
