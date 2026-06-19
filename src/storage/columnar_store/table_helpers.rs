//! 列存表聚合辅助方法
//!
//! 从 table.rs 提取，控制文件长度（铁律 2）。
//! 包含 ColumnarTable 的聚合计算实现。

use std::collections::HashSet;

use super::ColumnarTable;
use crate::storage::columnar_store::types::{compare_values, Aggregation, ColumnValue};

impl ColumnarTable {
    /// 聚合计算
    pub fn aggregate(&self, col_name: &str, agg: &Aggregation) -> Option<ColumnValue> {
        let values = self.scan_column(col_name);
        match agg {
            Aggregation::Count => Some(ColumnValue::Int64(values.len() as i64)),
            Aggregation::CountNonNull => {
                let count = values.iter().filter(|v| !v.is_null()).count();
                Some(ColumnValue::Int64(count as i64))
            }
            Aggregation::Sum => {
                let sum: f64 = values.iter().filter_map(|v| v.as_f64()).sum();
                Some(ColumnValue::Float64(sum))
            }
            Aggregation::Avg => {
                let nums: Vec<f64> = values.iter().filter_map(|v| v.as_f64()).collect();
                if nums.is_empty() {
                    None
                } else {
                    Some(ColumnValue::Float64(
                        nums.iter().sum::<f64>() / nums.len() as f64,
                    ))
                }
            }
            Aggregation::Min => values
                .iter()
                .filter(|v| !v.is_null())
                .min_by(|a, b| compare_values(a, b))
                .cloned(),
            Aggregation::Max => values
                .iter()
                .filter(|v| !v.is_null())
                .max_by(|a, b| compare_values(a, b))
                .cloned(),
            Aggregation::CountDistinct => {
                let distinct: HashSet<String> = values
                    .iter()
                    .filter(|v| !v.is_null())
                    .map(|v| format!("{:?}", v))
                    .collect();
                Some(ColumnValue::Int64(distinct.len() as i64))
            }
        }
    }
}
