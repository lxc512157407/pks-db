use super::*;
/// 将后端无关的 SealedRegionMeta 列表转为 filter_optimizer 的 TableFilterContext。
///
/// 每个 SealedRegionMeta 对应一个 block，其 field_ranges 转为列级 ZoneMap。
pub(crate) fn build_region_filter_context(
    sealed: &[crate::storage::pks_backend::SealedRegionMeta],
) -> crate::storage::filter_optimizer::TableFilterContext {
    use crate::storage::columnar_store::ColumnValue;
    use crate::storage::filter_optimizer::TableFilterContext;
    use crate::storage::zone_map::ZoneMap;

    let num_blocks = sealed.len();
    let mut ctx = TableFilterContext::new(num_blocks);
    for (block_idx, meta) in sealed.iter().enumerate() {
        for (field, (min, max)) in &meta.field_ranges {
            let zm = ZoneMap {
                min: min.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
                max: max.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
                null_count: 0,
                distinct_count: 0,
            };
            ctx.set_block_zone_map(block_idx, field.clone(), zm);
        }
    }
    ctx
}

/// 将 DSQP 的 HashMap<String, Value> 过滤条件转为 filter_optimizer 的 FilterGroup。
///
/// 仅提取可裁剪的条件（数值比较/等值），跳过不支持的条件。
/// 返回 None 表示无任何条件可裁剪。
/// 注：仅支持 $gt/$gte/$lt/$lte + 裸标量等值——$between 不在此提取
/// （Between 谓词走行级过滤兜底，区域裁剪不生效，语义正确仅损失裁剪收益）。
pub(crate) fn dsqp_filters_to_filter_group(
    filters: &HashMap<String, Value>,
) -> Option<crate::storage::filter_optimizer::FilterGroup> {
    use crate::storage::filter_optimizer::{FilterCondition, FilterGroup};

    let mut conditions = Vec::new();
    for (field, value) in filters {
        // 支持 $gt/$gte/$lt/$lte 运算符对象（$between 不提取，见函数注释）
        if let Value::Object(obj) = value {
            if let Some(v) = obj.get("$gt").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Gt {
                    field: field.clone(),
                    value: v,
                });
            }
            if let Some(v) = obj.get("$gte").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Gte {
                    field: field.clone(),
                    value: v,
                });
            }
            if let Some(v) = obj.get("$lt").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Lt {
                    field: field.clone(),
                    value: v,
                });
            }
            if let Some(v) = obj.get("$lte").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Lte {
                    field: field.clone(),
                    value: v,
                });
            }
            continue;
        }
        // 裸标量值 → 等值条件
        if let Some(cv) = value_to_column_value(value) {
            conditions.push(FilterCondition::Eq {
                field: field.clone(),
                value: cv,
            });
        }
    }

    if conditions.is_empty() {
        return None;
    }
    Some(FilterGroup { conditions })
}

/// 将 serde_json::Value 转为 ColumnValue（仅数值/字符串类型）。
pub(crate) fn value_to_column_value(v: &Value) -> Option<crate::storage::columnar_store::ColumnValue> {
    use crate::storage::columnar_store::ColumnValue;
    match v {
        Value::Number(n) => n.as_f64().map(ColumnValue::F64),
        Value::String(s) => Some(ColumnValue::Str(s.clone())),
        Value::Bool(b) => Some(ColumnValue::Bool(*b)),
        _ => None,
    }
}
