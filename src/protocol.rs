/// DSQP 协议定义 - Dynamic Static Query Protocol
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// 批量事务请求（单请求批量模式）
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpBatchTransaction {
    /// 事务操作列表
    #[serde(rename = "transaction")]
    pub operations: Vec<DsqpRequest>,
    /// 隔离级别
    #[serde(default)]
    pub isolation_level: Option<String>,
    /// 超时时间（毫秒）
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// 交互式事务请求（多请求模式）
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpInteractiveTransaction {
    /// 事务ID
    pub transaction_id: String,
    /// 操作类型
    pub operation: DsqpOperation,
    /// 隔离级别
    #[serde(default)]
    pub isolation_level: Option<String>,
    /// 批量操作（execute时使用）
    #[serde(default)]
    pub batch: Vec<DsqpRequest>,
}

/// 原子操作类型
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AtomicOperation {
    Add(f64),
    Sub(f64),
    Mul(f64),
    Div(f64),
    Inc,
    Dec,
}

/// DSQP 请求
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpRequest {
    /// 操作类型
    pub operation: DsqpOperation,

    /// 目标表名
    pub table: String,

    /// 过滤条件
    #[serde(default)]
    pub filters: HashMap<String, Value>,

    /// 查询字段
    #[serde(default)]
    pub fields: Vec<String>,

    /// 写入数据（insert/update 时使用）
    #[serde(default)]
    pub data: HashMap<String, Value>,

    /// 原子操作数据（事务中使用）
    #[serde(default)]
    pub atomic_data: HashMap<String, Value>,

    /// 分页配置
    #[serde(default)]
    pub pagination: Option<Pagination>,

    /// 排序配置
    #[serde(default)]
    pub order_by: Vec<OrderBy>,

    /// 敏感字段声明
    #[serde(default)]
    pub sensitive: Vec<String>,

    /// 返回结构模板
    #[serde(default)]
    pub response_template: Option<Value>,
}

impl Default for DsqpRequest {
    fn default() -> Self {
        Self {
            operation: DsqpOperation::Select,
            table: String::new(),
            filters: HashMap::new(),
            fields: Vec::new(),
            data: HashMap::new(),
            atomic_data: HashMap::new(),
            pagination: None,
            order_by: Vec::new(),
            sensitive: Vec::new(),
            response_template: None,
        }
    }
}

/// 解析原子操作
pub fn parse_atomic_operation(value: &Value) -> Option<AtomicOperation> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("$add") {
                Some(AtomicOperation::Add(v.as_f64()?))
            } else if let Some(v) = map.get("$sub") {
                Some(AtomicOperation::Sub(v.as_f64()?))
            } else if let Some(v) = map.get("$mul") {
                Some(AtomicOperation::Mul(v.as_f64()?))
            } else if let Some(v) = map.get("$div") {
                Some(AtomicOperation::Div(v.as_f64()?))
            } else if map.contains_key("$inc") {
                Some(AtomicOperation::Inc)
            } else if map.contains_key("$dec") {
                Some(AtomicOperation::Dec)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// DSQP 操作类型
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DsqpOperation {
    Select,
    Insert,
    Update,
    Delete,
    Observe,
    Actuate,
    Subscribe,
    Call,
    /// 事务操作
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

/// 分页
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Pagination {
    pub limit: u64,
    #[serde(default)]
    pub offset: u64,
}

/// 排序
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

/// DSQP 响应
#[derive(Debug, Clone, Serialize)]
pub struct DsqpResponse {
    pub data: Vec<HashMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub operation: String,
    pub table: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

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
    Like(String),
    NotLike(String),
}

/// 从 Value 提取过滤运算符
pub fn parse_filter(value: &Value) -> FilterOp {
    match value {
        Value::Object(map) => {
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
            } else if let Some(op) = map.get("$ne") {
                FilterOp::Ne(op.clone())
            } else if let Some(op) = map.get("$like") {
                FilterOp::Like(op.as_str().unwrap_or("").to_string())
            } else {
                FilterOp::Eq(value.clone())
            }
        }
        _ => FilterOp::Eq(value.clone()),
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
    for (key, val) in &req.filters {
        if key.starts_with('_') || key.starts_with('$') {
            continue;
        }
        validate_value_depth(val, 4)?;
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
