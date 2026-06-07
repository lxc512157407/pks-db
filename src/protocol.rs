/// DSQP 协议定义 v0.5 — Dynamic Static Query Protocol
///
/// 协议层改进 (v0.4 → v0.5):
/// - 多表过滤：filters key=表名，支持跨表 $or/$and/$not
/// - 统一更新：合并 data/atomic_data，支持 $set/$unset 运算符
/// - 删除 joins：关系推导由引擎根据 entity.relations 自动处理
/// - 新增 via 字段：多表关联消歧
/// - 新增过滤器：$and/$nin/$exists/$regex
/// - fields 改为多表：HashMap<表名, Vec<字段名>>
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

// ========================================================================
// 批量事务
// ========================================================================

/// 批量事务请求（单请求批量模式）
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpBatchTransaction {
    #[serde(rename = "transaction")]
    pub operations: Vec<DsqpRequest>,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// 交互式事务请求（多请求模式）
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
// 更新操作（原原子操作）
// ========================================================================

/// 更新操作类型（data 字段值运算符）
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
// 聚合操作
// ========================================================================

/// 聚合函数类型
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AggregateFunction {
    Count,
    Sum,
    Avg,
    Max,
    Min,
}

/// 聚合字段定义
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AggregateField {
    /// 聚合函数
    pub function: AggregateFunction,
    /// 目标字段（Count 时可省略，用 "*" 表示 COUNT(*)）
    #[serde(default)]
    pub field: Option<String>,
    /// 结果别名（如 "total_count"）
    #[serde(default)]
    pub alias: Option<String>,
}

/// 聚合请求规格
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AggregateSpec {
    /// 聚合字段列表
    pub aggregates: Vec<AggregateField>,
    /// GROUP BY 字段
    #[serde(default)]
    pub group_by: Vec<String>,
    /// HAVING 过滤（对聚合结果过滤）
    #[serde(default)]
    pub having: HashMap<String, Value>,
}

// ========================================================================
// 结构化错误
// ========================================================================

/// DSQP 错误码
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DsqpErrorCode {
    // 请求级错误
    InvalidRequest,
    InvalidFilter,
    InvalidOperation,
    ValidationFailed,
    CapacityExceeded,

    // 数据级错误
    TableNotFound,
    FieldNotFound,
    TypeMismatch,
    UniqueViolation,
    NotNullViolation,
    ForeignKeyViolation,

    // 事务错误
    TransactionNotFound,
    TransactionConflict,
    TransactionTimeout,

    // 系统级错误
    StorageError,
    PermissionDenied,
    InternalError,
}

/// 结构化错误信息
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpError {
    pub code: DsqpErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl DsqpError {
    pub fn new(code: DsqpErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), detail: None }
    }

    pub fn with_detail(code: DsqpErrorCode, message: impl Into<String>, detail: Value) -> Self {
        Self { code, message: message.into(), detail: Some(detail) }
    }
}

impl std::fmt::Display for DsqpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

// ========================================================================
// DSQP 请求
// ========================================================================

/// DSQP 请求
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpRequest {
    pub operation: DsqpOperation,
    pub table: String,
    /// 多表过滤条件：key=表名(字段条件map)，特殊key=$or/$and/$not
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    /// 多表字段选择：表名→字段列表
    #[serde(default)]
    pub fields: HashMap<String, Vec<String>>,
    /// 写入/更新数据（insert用plain值，update支持$set/$inc/$unset等运算符）
    #[serde(default)]
    pub data: HashMap<String, Value>,
    /// 关联路径消歧（可选）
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
}

impl Default for DsqpRequest {
    fn default() -> Self {
        Self {
            operation: DsqpOperation::Select,
            table: String::new(),
            filters: HashMap::new(),
            fields: HashMap::new(),
            data: HashMap::new(),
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
        }
    }
}

// ========================================================================
// DSQP 操作类型
// ========================================================================

/// DSQP 操作类型
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DsqpOperation {
    // CRUD
    Select,
    Insert,
    Update,
    Delete,

    // 聚合
    Aggregate,

    // 向量搜索
    VectorSearch,

    // IoT / 流式 (保留)
    Observe,
    Actuate,
    Subscribe,
    Call,

    // 事务
    Begin,
    Commit,
    Rollback,
}

impl std::fmt::Display for DsqpOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Select => write!(f, "select"),
            Self::Insert => write!(f, "insert"),
            Self::Update => write!(f, "update"),
            Self::Delete => write!(f, "delete"),
            Self::Aggregate => write!(f, "aggregate"),
            Self::VectorSearch => write!(f, "vectorsearch"),
            Self::Observe => write!(f, "observe"),
            Self::Actuate => write!(f, "actuate"),
            Self::Subscribe => write!(f, "subscribe"),
            Self::Call => write!(f, "call"),
            Self::Begin => write!(f, "begin"),
            Self::Commit => write!(f, "commit"),
            Self::Rollback => write!(f, "rollback"),
        }
    }
}

// ========================================================================
// 分页 / 排序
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
// DSQP 响应
// ========================================================================

/// DSQP 响应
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
    /// 创建成功响应
    pub fn ok(operation: &str, table: &str, data: Vec<HashMap<String, Value>>, total: Option<u64>) -> Self {
        Self { data, total, operation: operation.into(), table: table.into(), error: None, error_code: None }
    }

    /// 创建错误响应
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
// 过滤器
// ========================================================================

/// 过滤运算符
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

/// 从 Value 提取过滤运算符
pub fn parse_filter(key: &str, value: &Value) -> FilterOp {
    // Handle $or/$and with array values first (Value::Array, not Value::Object)
    if key == "$or" {
        if let Some(items) = value.as_array() {
            let conditions: Vec<Vec<(String, FilterOp)>> = items.iter()
                .map(|item| {
                    if let Some(obj) = item.as_object() {
                        obj.iter().map(|(k, v)| (k.clone(), parse_filter(k, v))).collect()
                    } else {
                        vec![]
                    }
                })
                .collect();
            return FilterOp::Or(conditions);
        }
    }
    if key == "$and" {
        if let Some(items) = value.as_array() {
            let conditions: Vec<Vec<(String, FilterOp)>> = items.iter()
                .map(|item| {
                    if let Some(obj) = item.as_object() {
                        obj.iter().map(|(k, v)| (k.clone(), parse_filter(k, v))).collect()
                    } else {
                        vec![]
                    }
                })
                .collect();
            return FilterOp::And(conditions);
        }
    }

    match value {
        Value::Object(map) => {
            // $or: 当 key 是 "$or" 且 value 是数组时，解析为 Or
            if key == "$or" {
                if let Some(items) = value.as_array() {
                    let conditions: Vec<Vec<(String, FilterOp)>> = items.iter()
                        .map(|item| {
                            if let Some(obj) = item.as_object() {
                                obj.iter().map(|(k, v)| (k.clone(), parse_filter(k, v))).collect()
                            } else {
                                vec![]
                            }
                        })
                        .collect();
                    return FilterOp::Or(conditions);
                }
                // 兼容 {"$or": {"$or": [...]}} 的情况
                if let Some(arr) = map.get("$or").and_then(|v| v.as_array()) {
                    let conditions: Vec<Vec<(String, FilterOp)>> = arr.iter()
                        .map(|item| {
                            if let Some(obj) = item.as_object() {
                                obj.iter().map(|(k, v)| (k.clone(), parse_filter(k, v))).collect()
                            } else {
                                vec![]
                            }
                        })
                        .collect();
                    return FilterOp::Or(conditions);
                }
            }

            // $and
            if key == "$and" {
                if let Some(items) = value.as_array() {
                    let conditions: Vec<Vec<(String, FilterOp)>> = items.iter()
                        .map(|item| {
                            if let Some(obj) = item.as_object() {
                                obj.iter().map(|(k, v)| (k.clone(), parse_filter(k, v))).collect()
                            } else {
                                vec![]
                            }
                        })
                        .collect();
                    return FilterOp::And(conditions);
                }
                if let Some(arr) = map.get("$and").and_then(|v| v.as_array()) {
                    let conditions: Vec<Vec<(String, FilterOp)>> = arr.iter()
                        .map(|item| {
                            if let Some(obj) = item.as_object() {
                                obj.iter().map(|(k, v)| (k.clone(), parse_filter(k, v))).collect()
                            } else {
                                vec![]
                            }
                        })
                        .collect();
                    return FilterOp::And(conditions);
                }
            }

            if key == "$not" {
                if let Some(obj) = map.get("$not").and_then(|v| v.as_object()) {
                    let conditions: Vec<(String, FilterOp)> = obj.iter()
                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                        .collect();
                    return FilterOp::Not(conditions);
                }
            }

            // 标量操作符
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

/// 解析更新操作（data 字段值运算符）
pub fn parse_update_operation(value: &Value) -> Option<UpdateOperation> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("$set") { Some(UpdateOperation::Set(v.clone())) }
            else if map.contains_key("$unset") { Some(UpdateOperation::Unset) }
            else if let Some(v) = map.get("$add") { Some(UpdateOperation::Add(v.as_f64()?)) }
            else if let Some(v) = map.get("$sub") { Some(UpdateOperation::Sub(v.as_f64()?)) }
            else if let Some(v) = map.get("$mul") { Some(UpdateOperation::Mul(v.as_f64()?)) }
            else if let Some(v) = map.get("$div") { Some(UpdateOperation::Div(v.as_f64()?)) }
            else if map.contains_key("$inc") { Some(UpdateOperation::Inc) }
            else if map.contains_key("$dec") { Some(UpdateOperation::Dec) }
            else { None }
        }
        _ => None,
    }
}

/// 校验 DSQP 请求
pub fn validate_request(req: &DsqpRequest, max_limit: u64) -> crate::error::PksResult<()> {
    if req.table.is_empty() {
        return Err(crate::error::PksError::ValidationError("table 不能为空".into()));
    }
    if let Some(pag) = &req.pagination {
        if pag.limit == 0 || pag.limit > max_limit {
            return Err(crate::error::PksError::CapacityExceeded(
                format!("limit 必须在 1-{} 之间", max_limit),
            ));
        }
    }
    // filters 的 key 可以是表名或 $or/$and/$not，都合法
    for (key, val) in &req.filters {
        if key.starts_with('_') || key.starts_with('$') {
            continue;
        }
        validate_value_depth(val, 4)?;
    }
    // 校验 fields 中的表名是否与 filters 中的表名匹配（如果 filters 非空）
    if !req.filters.is_empty() {
        let filter_tables: std::collections::HashSet<&String> = req.filters.keys()
            .filter(|k| !k.starts_with('$'))
            .collect();
        for table_name in req.fields.keys() {
            if !filter_tables.contains(table_name) && table_name.as_str() != req.table {
                // fields 中引用的表不在 filters 中也不是主表，发出警告但不阻止
            }
        }
    }
    // 校验聚合请求
    if req.operation == DsqpOperation::Aggregate && req.aggregate.is_none() {
        return Err(crate::error::PksError::ValidationError(
            "Aggregate 操作必须提供 aggregate 规格".into(),
        ));
    }
    Ok(())
}

fn validate_value_depth(val: &Value, max_depth: usize) -> crate::error::PksResult<()> {
    validate_depth(val, 0, max_depth)
}

fn validate_depth(val: &Value, current: usize, max: usize) -> crate::error::PksResult<()> {
    if current > max {
        return Err(crate::error::PksError::ValidationError(
            format!("嵌套深度超过限制 {} 层", max),
        ));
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
// 测试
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
        let op = parse_filter("status", &serde_json::json!({"$nin": ["deleted", "banned"]}));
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
        let op = parse_filter("$and", &serde_json::json!([
            {"age": {"$gt": 18}},
            {"status": "active"}
        ]));
        assert!(matches!(op, FilterOp::And(_)));
    }

    #[test]
    fn test_aggregate_spec_deserialize() {
        let json = r#"{
            "aggregates": [
                {"function": "count", "alias": "total"},
                {"function": "avg", "field": "age", "alias": "avg_age"}
            ],
            "group_by": ["department"]
        }"#;
        let spec: AggregateSpec = serde_json::from_str(json).unwrap();
        assert_eq!(spec.aggregates.len(), 2);
        assert_eq!(spec.group_by, vec!["department"]);
    }

    #[test]
    fn test_dsqp_error_response() {
        let err = DsqpError::new(DsqpErrorCode::TableNotFound, "表 users 不存在");
        let resp = DsqpResponse::err("select", "users", err);
        assert!(resp.error.is_some());
        assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
    }

    #[test]
    fn test_request_with_distinct() {
        let json = r#"{
            "operation": "select",
            "table": "users",
            "fields": {"users": ["department"]},
            "distinct": true
        }"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert!(req.distinct);
    }

    #[test]
    fn test_multi_table_filters_deserialize() {
        let json = r#"{
            "operation": "select",
            "table": "users",
            "filters": {
                "users": {"status": "active"},
                "orders": {"amount": {"$gt": 100}},
                "$or": [
                    {"users.name": "Alice"},
                    {"orders.status": "paid"}
                ]
            },
            "fields": {
                "users": ["name", "email"],
                "orders": ["order_id", "amount"]
            }
        }"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.filters.len(), 3);
        assert!(req.filters.contains_key("users"));
        assert!(req.filters.contains_key("orders"));
        assert!(req.filters.contains_key("$or"));
        assert_eq!(req.fields.len(), 2);
        assert_eq!(req.fields.get("users").unwrap().len(), 2);
    }

    #[test]
    fn test_update_operation_parse() {
        // $set
        let op = parse_update_operation(&serde_json::json!({"$set": "new_value"}));
        assert!(matches!(op, Some(UpdateOperation::Set(_))));

        // $unset
        let op = parse_update_operation(&serde_json::json!({"$unset": true}));
        assert!(matches!(op, Some(UpdateOperation::Unset)));

        // $inc
        let op = parse_update_operation(&serde_json::json!({"$inc": 1}));
        assert!(matches!(op, Some(UpdateOperation::Inc)));

        // $add
        let op = parse_update_operation(&serde_json::json!({"$add": 5.0}));
        assert!(matches!(op, Some(UpdateOperation::Add(5.0))));

        // plain value (no operator)
        let op = parse_update_operation(&serde_json::json!("plain"));
        assert!(op.is_none());
    }

    #[test]
    fn test_via_field() {
        let json = r#"{
            "operation": "select",
            "table": "users",
            "filters": {
                "users": {"id": 1},
                "roles": {"name": "admin"}
            },
            "fields": {
                "users": ["name"],
                "roles": ["name"]
            },
            "via": {
                "users_roles": "user_id"
            }
        }"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.via.len(), 1);
        assert_eq!(req.via.get("users_roles").unwrap(), "user_id");
    }
}
