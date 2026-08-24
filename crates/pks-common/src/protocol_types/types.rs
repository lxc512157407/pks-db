/// Core shared types for DSQP protocol
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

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

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AggregateFunction {
    Count,
    #[serde(rename = "count_distinct")]
    CountDistinct,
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
