//! Zone Map 计算与块级裁剪

use crate::storage::columnar_store::ColumnValue;
use crate::storage::pax_backend::pax_blocks::PaxBlock;
use crate::storage::zone_map::ZoneMap;
use rustc_hash::FxHashMap;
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
            (Some(ColumnValue::I64(m)), Some(ColumnValue::I64(mx)), ColumnValue::I64(val)) => {
                min = Some(ColumnValue::I64(m.min(*val)));
                max = Some(ColumnValue::I64(mx.max(*val)));
            }
            (Some(ColumnValue::F64(m)), Some(ColumnValue::F64(mx)), ColumnValue::F64(val)) => {
                min = Some(ColumnValue::F64(m.min(*val)));
                max = Some(ColumnValue::F64(mx.max(*val)));
            }
            (Some(ColumnValue::Str(m)), Some(ColumnValue::Str(mx)), ColumnValue::Str(val)) => {
                min = Some(if val.as_str() < m.as_str() {
                    v.clone()
                } else {
                    ColumnValue::Str(m)
                });
                max = Some(if val.as_str() > mx.as_str() {
                    v.clone()
                } else {
                    ColumnValue::Str(mx)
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
        ColumnValue::I64(_) => 1,
        ColumnValue::F64(_) => 2,
        ColumnValue::Str(_) => 3,
        ColumnValue::Bool(_) => 4,
        ColumnValue::Null => 0,
        _ => 5,
    }
}

/// 块级 zone_map 裁剪
pub fn block_may_match(
    block: &PaxBlock,
    filters: &HashMap<String, Value>,
    field_index: &FxHashMap<String, usize>,
) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name)
            && col_idx < block.columns.len()
            && let Some(ref zm) = block.columns[col_idx].zone_map
        {
            // 值形态分派：等值字面量直接判；`$in` 对象（身份组注入的
            // `{"_pks_owner": {"$in": [...]}}`）逐元素判——任一元素可能命中
            // 则整块保留（OR 语义，与 FilterOp::In 求值一致）；未知对象
            // 算子保守放行（may_contain 假阴性=误剪数据，不可接受）。
            if !value_may_match(zm, filter_value) {
                return false;
            }
        }
    }
    true
}

/// 单个 filter 值（等值字面量或 `$in` 对象）对 zone map 的可能命中判定。
fn value_may_match(zm: &crate::storage::zone_map::ZoneMap, filter_value: &Value) -> bool {
    match filter_value {
        Value::Object(obj) => match obj.get("$in") {
            Some(Value::Array(arr)) => {
                if arr.is_empty() {
                    // 空 $in 恒不命中（与 FilterOp 求值一致）——可安全剪块。
                    return false;
                }
                arr.iter().any(|v| zm.may_contain(&json_to_column_value(v)))
            }
            // 其它对象算子（$gte/$like 等 zone map 语义复杂）保守放行。
            _ => true,
        },
        other => zm.may_contain(&json_to_column_value(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::columnar_store::ColumnValue;

    /// 构造只有一个字符串列（带 zone map）的块 + 字段索引。
    fn block_with_owner_zone(min: &str, max: &str) -> (PaxBlock, FxHashMap<String, usize>) {
        let mut block = PaxBlock::new(1);
        block.columns[0].zone_map = Some(crate::storage::zone_map::ZoneMap {
            min: ColumnValue::Str(min.into()),
            max: ColumnValue::Str(max.into()),
            null_count: 0,
            distinct_count: 2,
        });
        let mut idx = FxHashMap::default();
        idx.insert("_pks_owner".to_string(), 0);
        (block, idx)
    }

    fn in_filter(values: &[&str]) -> HashMap<String, Value> {
        HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!({ "$in": values }),
        )])
    }

    /// 身份组 $in：组内任一 owner 值落在块区间 → 块保留（OR 语义）。
    #[test]
    fn in_filter_keeps_block_when_any_member_in_zone() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        // bob 在 [alice, carol] 内；mallory 在外——任一命中即保留。
        let filters = in_filter(&["t1:bob", "t1:mallory"]);
        assert!(block_may_match(&block, &filters, &idx));
    }

    /// 身份组 $in：全部成员都在块区间外 → 剪块。
    #[test]
    fn in_filter_prunes_block_when_all_members_outside_zone() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = in_filter(&["t2:dave", "t2:erin"]);
        assert!(!block_may_match(&block, &filters, &idx), "全组不在区间应剪块");
    }

    /// 空 $in：恒不命中 → 剪块（与 FilterOp::In([]) 求值一致，无误剪风险）。
    #[test]
    fn empty_in_filter_prunes_block() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = in_filter(&[]);
        assert!(!block_may_match(&block, &filters, &idx));
    }

    /// 非 $in 对象算子（如 $gte）→ 保守放行（zone map 语义复杂，宁可多扫不误剪）。
    #[test]
    fn other_object_op_stays_conservative() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!({ "$gte": "t1:zzz" }),
        )]);
        assert!(block_may_match(&block, &filters, &idx));
    }

    /// 等值字符串（v1 单 owner 语义）：区间外 → 剪块（字符串剪枝修复的回归锚）。
    #[test]
    fn eq_string_outside_zone_prunes_block() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = HashMap::from([("_pks_owner".to_string(), serde_json::json!("t9:x"))]);
        assert!(!block_may_match(&block, &filters, &idx), "区间外等值应剪块");
        let filters = HashMap::from([("_pks_owner".to_string(), serde_json::json!("t1:bob"))]);
        assert!(block_may_match(&block, &filters, &idx));
    }
}
