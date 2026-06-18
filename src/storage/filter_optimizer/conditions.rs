//! 过滤条件定义 (Filter Conditions)
//!
//! 包含 FilterCondition 枚举和 FilterGroup 条件组。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::storage::columnar_store::ColumnValue;

// ========================================================================
// 过滤条件 (Filter Conditions)
// ========================================================================

/// 单个过滤条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FilterCondition {
    /// 等值查询: field = value
    Eq { field: String, value: ColumnValue },
    /// 范围查询: field > low
    Gt { field: String, value: ColumnValue },
    /// 范围查询: field >= low
    Gte { field: String, value: ColumnValue },
    /// 范围查询: field < high
    Lt { field: String, value: ColumnValue },
    /// 范围查询: field <= high
    Lte { field: String, value: ColumnValue },
    /// 范围查询: field BETWEEN low AND high
    Between {
        field: String,
        low: ColumnValue,
        high: ColumnValue,
    },
    /// 字符串包含: field LIKE '%pattern%'
    Contains { field: String, pattern: String },
}

impl FilterCondition {
    /// 获取字段名
    pub fn field(&self) -> &str {
        match self {
            FilterCondition::Eq { field, .. } => field,
            FilterCondition::Gt { field, .. } => field,
            FilterCondition::Gte { field, .. } => field,
            FilterCondition::Lt { field, .. } => field,
            FilterCondition::Lte { field, .. } => field,
            FilterCondition::Between { field, .. } => field,
            FilterCondition::Contains { field, .. } => field,
        }
    }

    /// 是否为范围条件
    pub fn is_range(&self) -> bool {
        matches!(
            self,
            FilterCondition::Gt { .. }
                | FilterCondition::Gte { .. }
                | FilterCondition::Lt { .. }
                | FilterCondition::Lte { .. }
                | FilterCondition::Between { .. }
        )
    }

    /// 是否为等值条件
    pub fn is_equality(&self) -> bool {
        matches!(self, FilterCondition::Eq { .. })
    }

    /// 提取数值范围（用于 Aeris/ZoneMap）
    ///
    /// H63 修复：Gt/Gte/Lt/Lte 之前只调 as_i64()，浮点值会返回 None 导致条件失效。
    /// 现在先尝试 i64，失败再尝试 as_f64() 截断（ZoneMap 只需近似范围用于剪枝）。
    pub fn numeric_range(&self) -> Option<(i64, i64)> {
        match self {
            FilterCondition::Gt { value, .. } => value
                .as_i64()
                .map(|v| (v + 1, i64::MAX))
                .or_else(|| value.as_f64().map(|f| ((f as i64) + 1, i64::MAX))),
            FilterCondition::Gte { value, .. } => value
                .as_i64()
                .map(|v| (v, i64::MAX))
                .or_else(|| value.as_f64().map(|f| (f as i64, i64::MAX))),
            FilterCondition::Lt { value, .. } => value
                .as_i64()
                .map(|v| (i64::MIN, v - 1))
                .or_else(|| value.as_f64().map(|f| (i64::MIN, (f as i64) - 1))),
            FilterCondition::Lte { value, .. } => value
                .as_i64()
                .map(|v| (i64::MIN, v))
                .or_else(|| value.as_f64().map(|f| (i64::MIN, f as i64))),
            FilterCondition::Between { low, high, .. } => {
                let lo = low.as_i64().or_else(|| low.as_f64().map(|f| f as i64))?;
                let hi = high.as_i64().or_else(|| high.as_f64().map(|f| f as i64))?;
                Some((lo, hi))
            }
            _ => None,
        }
    }

    /// 提取等值（用于 Bloom Filter）
    pub fn equality_value(&self) -> Option<&ColumnValue> {
        match self {
            FilterCondition::Eq { value, .. } => Some(value),
            _ => None,
        }
    }

    /// 提取字符串等值
    pub fn equality_str(&self) -> Option<&str> {
        match self {
            FilterCondition::Eq { value, .. } => value.as_str(),
            _ => None,
        }
    }
}

/// 过滤条件组（AND 语义）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilterGroup {
    pub conditions: Vec<FilterCondition>,
}

impl FilterGroup {
    pub fn new() -> Self {
        FilterGroup {
            conditions: Vec::new(),
        }
    }

    pub fn eq(field: impl Into<String>, value: ColumnValue) -> Self {
        FilterGroup {
            conditions: vec![FilterCondition::Eq {
                field: field.into(),
                value,
            }],
        }
    }

    pub fn and(mut self, cond: FilterCondition) -> Self {
        self.conditions.push(cond);
        self
    }

    /// 按字段分组条件
    pub fn group_by_field(&self) -> HashMap<&str, Vec<&FilterCondition>> {
        let mut groups: HashMap<&str, Vec<&FilterCondition>> = HashMap::new();
        for cond in &self.conditions {
            groups.entry(cond.field()).or_default().push(cond);
        }
        groups
    }
}
