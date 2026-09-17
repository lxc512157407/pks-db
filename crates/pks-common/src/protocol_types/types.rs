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

impl Pagination {
    /// DSQP v1.6 分页唯一口径（ADR-010）：`page`（1 起）/ `page_size` → 内部 limit/offset。
    /// wire 兼容构造器：既有 `limit/offset` 字段不变，page 语义入口由 MCP/协议层翻译。
    pub fn from_page(page: u64, page_size: u64) -> Self {
        let page = page.max(1);
        let page_size = page_size.max(1);
        Self {
            limit: page_size,
            offset: (page - 1) * page_size,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBy {
    pub field: String,
    #[serde(default = "default_asc")]
    pub direction: SortDirection,
    /// NULL 排序位置（SQL `NULLS FIRST/LAST`）：None = 引擎默认（nulls last，
    /// 2026-09-08 DuckDB topn 语料实锤该子句此前被静默丢弃）。`#[serde(default)]`
    /// 保证旧客户端 JSON 不含此字段时行为不变。
    #[serde(default)]
    pub nulls_first: Option<bool>,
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


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod pagination_tests {
    use super::*;

    /// from_page：1 起 page → offset 推导
    #[test]
    fn from_page_computes_offset() {
        let p = Pagination::from_page(3, 10);
        assert_eq!(p.limit, 10);
        assert_eq!(p.offset, 20, "第 3 页 → offset (3-1)*10=20");
    }

    /// page=0 钳到 1
    #[test]
    fn from_page_zero_clamps() {
        let p = Pagination::from_page(0, 10);
        assert_eq!(p.offset, 0, "page 0 → 首页");
    }

    /// page_size=0 钳到 1
    #[test]
    fn from_page_size_zero_clamps() {
        let p = Pagination::from_page(5, 0);
        assert_eq!(p.limit, 1);
        assert_eq!(p.offset, 4);
    }
}
