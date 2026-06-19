//! Zone Map 计算与块级裁剪

use crate::storage::columnar_store::ColumnValue;
use crate::storage::pax_backend::pax_blocks::PaxBlock;
use crate::storage::zone_map::ZoneMap;
use serde_json::Value;
use std::collections::HashMap;

use super::type_convert::json_to_column_value;

/// 计算列的 zone_map
pub fn compute_zone_map(data: &[ColumnValue]) -> ZoneMap {
    let mut min: Option<ColumnValue> = None;
    let mut max: Option<ColumnValue> = None;
    let mut null_count = 0;
    let mut seen = std::collections::HashSet::new();
    let mut family: Option<u8> = None;
    let mut mixed_family = false;

    for v in data {
        if v.is_null() {
            null_count += 1;
            continue;
        }

        seen.insert(format!("{:?}", v));
        let current_family = value_family(v);
        if family.is_some_and(|f| f != current_family) {
            mixed_family = true;
        }
        family.get_or_insert(current_family);

        let cur_min = min.take();
        let cur_max = max.take();

        match (cur_min, cur_max, v) {
            (None, None, _) => {
                min = Some(v.clone());
                max = Some(v.clone());
            }
            (
                Some(ColumnValue::Int64(m)),
                Some(ColumnValue::Int64(mx)),
                ColumnValue::Int64(val),
            ) => {
                min = Some(ColumnValue::Int64(m.min(*val)));
                max = Some(ColumnValue::Int64(mx.max(*val)));
            }
            (
                Some(ColumnValue::Float64(m)),
                Some(ColumnValue::Float64(mx)),
                ColumnValue::Float64(val),
            ) => {
                min = Some(ColumnValue::Float64(m.min(*val)));
                max = Some(ColumnValue::Float64(mx.max(*val)));
            }
            (
                Some(ColumnValue::String(m)),
                Some(ColumnValue::String(mx)),
                ColumnValue::String(val),
            ) => {
                min = Some(if val.as_str() < m.as_str() {
                    v.clone()
                } else {
                    ColumnValue::String(m)
                });
                max = Some(if val.as_str() > mx.as_str() {
                    v.clone()
                } else {
                    ColumnValue::String(mx)
                });
            }
            (prev_min, prev_max, _) => {
                min = prev_min;
                max = prev_max;
            }
        }
    }

    if mixed_family {
        return ZoneMap {
            min: ColumnValue::Null,
            max: ColumnValue::Null,
            null_count,
            distinct_count: seen.len(),
        };
    }

    ZoneMap {
        min: min.unwrap_or(ColumnValue::Null),
        max: max.unwrap_or(ColumnValue::Null),
        null_count,
        distinct_count: seen.len(),
    }
}

fn value_family(v: &ColumnValue) -> u8 {
    match v {
        ColumnValue::Int64(_) => 1,
        ColumnValue::Float64(_) => 2,
        ColumnValue::String(_) => 3,
        ColumnValue::Bool(_) => 4,
        ColumnValue::Null => 0,
    }
}

/// 块级 zone_map 裁剪
pub fn block_may_match(
    block: &PaxBlock,
    filters: &HashMap<String, Value>,
    field_index: &HashMap<String, usize>,
) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name) {
            if col_idx < block.columns.len() {
                if let Some(ref zm) = block.columns[col_idx].zone_map {
                    let cv = json_to_column_value(filter_value);
                    if !zm.may_contain(&cv) {
                        return false;
                    }
                }
            }
        }
    }
    true
}
