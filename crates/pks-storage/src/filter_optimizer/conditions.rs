//! 过滤条件定义 (Filter Conditions)
//!
//! 包含 FilterCondition 枚举和 FilterGroup 条件组。

use serde::{Deserialize, Serialize};

use crate::columnar_store::ColumnValue;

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
        fn lower_exclusive(value: &ColumnValue) -> Option<i64> {
            if let Some(v) = value.as_i64() {
                return v.checked_add(1);
            }
            value.as_f64().and_then(|f| {
                if !f.is_finite() {
                    return None;
                }
                let bound = f.floor() + 1.0;
                (bound >= i64::MIN as f64 && bound <= i64::MAX as f64).then_some(bound as i64)
            })
        }

        fn lower_inclusive(value: &ColumnValue) -> Option<i64> {
            if let Some(v) = value.as_i64() {
                return Some(v);
            }
            value.as_f64().and_then(|f| {
                if !f.is_finite() {
                    return None;
                }
                let bound = f.ceil();
                (bound >= i64::MIN as f64 && bound <= i64::MAX as f64).then_some(bound as i64)
            })
        }

        fn upper_exclusive(value: &ColumnValue) -> Option<i64> {
            if let Some(v) = value.as_i64() {
                return v.checked_sub(1);
            }
            value.as_f64().and_then(|f| {
                if !f.is_finite() {
                    return None;
                }
                let bound = f.ceil() - 1.0;
                (bound >= i64::MIN as f64 && bound <= i64::MAX as f64).then_some(bound as i64)
            })
        }

        fn upper_inclusive(value: &ColumnValue) -> Option<i64> {
            if let Some(v) = value.as_i64() {
                return Some(v);
            }
            value.as_f64().and_then(|f| {
                if !f.is_finite() {
                    return None;
                }
                let bound = f.floor();
                (bound >= i64::MIN as f64 && bound <= i64::MAX as f64).then_some(bound as i64)
            })
        }

        let range = match self {
            FilterCondition::Gt { value, .. } => (lower_exclusive(value)?, i64::MAX),
            FilterCondition::Gte { value, .. } => (lower_inclusive(value)?, i64::MAX),
            FilterCondition::Lt { value, .. } => (i64::MIN, upper_exclusive(value)?),
            FilterCondition::Lte { value, .. } => (i64::MIN, upper_inclusive(value)?),
            FilterCondition::Between { low, high, .. } => {
                (lower_inclusive(low)?, upper_inclusive(high)?)
            }
            _ => return None,
        };

        (range.0 <= range.1).then_some(range)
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
}

#[cfg(test)]
mod condition_tests {
    use super::*;
    use crate::columnar_store::ColumnValue as CV;

    #[test]
    fn field_accessor_all_variants() {
        let cases: Vec<FilterCondition> = vec![
            FilterCondition::Eq { field: "f".into(), value: CV::I64(1) },
            FilterCondition::Gt { field: "f".into(), value: CV::I64(1) },
            FilterCondition::Gte { field: "f".into(), value: CV::I64(1) },
            FilterCondition::Lt { field: "f".into(), value: CV::I64(1) },
            FilterCondition::Lte { field: "f".into(), value: CV::I64(1) },
            FilterCondition::Between { field: "f".into(), low: CV::I64(0), high: CV::I64(9) },
            FilterCondition::Contains { field: "f".into(), pattern: "x".into() },
        ];
        for c in &cases {
            assert_eq!(c.field(), "f");
        }
        assert!(cases[0].is_equality());
        assert!(!cases[1].is_equality());
    }

    #[test]
    fn is_range_classification() {
        let eq = FilterCondition::Eq { field: "f".into(), value: CV::I64(1) };
        let gt = FilterCondition::Gt { field: "f".into(), value: CV::I64(1) };
        let between = FilterCondition::Between { field: "f".into(), low: CV::I64(0), high: CV::I64(9) };
        let contains = FilterCondition::Contains { field: "f".into(), pattern: "p".into() };
        assert!(!eq.is_range() && !contains.is_range());
        assert!(gt.is_range() && between.is_range());
    }

    #[test]
    fn numeric_range_integer_bounds() {
        // Gt 10 → [11, MAX]（开转闭）
        let gt = FilterCondition::Gt { field: "f".into(), value: CV::I64(10) };
        assert_eq!(gt.numeric_range(), Some((11, i64::MAX)));
        // Gte 10 → [10, MAX]
        let gte = FilterCondition::Gte { field: "f".into(), value: CV::I64(10) };
        assert_eq!(gte.numeric_range(), Some((10, i64::MAX)));
        // Lt 20 → [MIN, 19]
        let lt = FilterCondition::Lt { field: "f".into(), value: CV::I64(20) };
        assert_eq!(lt.numeric_range(), Some((i64::MIN, 19)));
        // Lte 20 → [MIN, 20]
        let lte = FilterCondition::Lte { field: "f".into(), value: CV::I64(20) };
        assert_eq!(lte.numeric_range(), Some((i64::MIN, 20)));
        // Between [3, 8]
        let bt = FilterCondition::Between { field: "f".into(), low: CV::I64(3), high: CV::I64(8) };
        assert_eq!(bt.numeric_range(), Some((3, 8)));
    }

    #[test]
    fn numeric_range_float_fallback() {
        // F64 的 as_i64() 走 as 截断（9.7→9, 9.2→9），H63 的 f64 fallback
        // 分支只服务 as_i64 失败的类型（Str 等）——按产品真实语义断言：
        let gt = FilterCondition::Gt { field: "f".into(), value: CV::F64(9.7) };
        // as_i64=9, checked_add(1) = 10
        assert_eq!(gt.numeric_range(), Some((10, i64::MAX)));
        let gte = FilterCondition::Gte { field: "f".into(), value: CV::F64(9.2) };
        // as_i64=9，保守下界 9（floor 语义，剪枝安全）
        assert_eq!(gte.numeric_range(), Some((9, i64::MAX)));
        let lt = FilterCondition::Lt { field: "f".into(), value: CV::F64(20.3) };
        // as_i64=20, checked_sub(1) = 19
        assert_eq!(lt.numeric_range(), Some((i64::MIN, 19)));
        let lte = FilterCondition::Lte { field: "f".into(), value: CV::F64(20.9) };
        // as_i64=20
        assert_eq!(lte.numeric_range(), Some((i64::MIN, 20)));
    }

    #[test]
    fn numeric_range_string_f64_fallback() {
        // 真·H63 fallback：Str 数值走 as_i64 失败（非整数字符串）→ as_f64 截断
        let gte = FilterCondition::Gte { field: "f".into(), value: CV::Str("9.2".into()) };
        // parse::<i64>("9.2") 失败 → as_f64=9.2 → ceil=10
        assert_eq!(gte.numeric_range(), Some((10, i64::MAX)));
        let gt = FilterCondition::Gt { field: "f".into(), value: CV::Str("9.7".into()) };
        // as_f64=9.7 → floor+1 = 10
        assert_eq!(gt.numeric_range(), Some((10, i64::MAX)));
    }

    #[test]
    fn numeric_range_invalid_variants_none() {
        // Eq/Contains 无范围语义 → None
        let eq = FilterCondition::Eq { field: "f".into(), value: CV::I64(1) };
        assert_eq!(eq.numeric_range(), None);
        let ct = FilterCondition::Contains { field: "f".into(), pattern: "p".into() };
        assert_eq!(ct.numeric_range(), None);
        // 倒挂区间 low > high → None
        let bt = FilterCondition::Between { field: "f".into(), low: CV::I64(9), high: CV::I64(3) };
        assert_eq!(bt.numeric_range(), None);
    }

    #[test]
    fn equality_str_extracts() {
        let eq = FilterCondition::Eq { field: "f".into(), value: CV::Str("hello".into()) };
        assert_eq!(eq.equality_str(), Some("hello"));
        let gt = FilterCondition::Gt { field: "f".into(), value: CV::I64(1) };
        assert_eq!(gt.equality_str(), None, "非 Eq 条件无字符串等值");
    }

    #[test]
    fn filter_group_builder_and() {
        let g = FilterGroup::eq("id", CV::I64(5))
            .and(FilterCondition::Gt { field: "age".into(), value: CV::I64(18) });
        assert_eq!(g.conditions.len(), 2);
        assert_eq!(g.conditions[0].field(), "id");
        assert_eq!(g.conditions[1].field(), "age");
        assert!(FilterGroup::new().conditions.is_empty());
    }
}
