use super::*;
/// 解析 JSON 过滤条件为 FilterOp
pub fn parse_filter_op(val: &Value) -> Option<FilterOp> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterOp::Eq(FilterValue::Int(i)))
            } else {
                n.as_f64().map(|f| FilterOp::Eq(FilterValue::Float(f)))
            }
        }
        Value::String(s) => Some(FilterOp::Eq(FilterValue::Str(s.clone()))),
        Value::Object(obj) => parse_filter_object(obj),
        _ => None,
    }
}

/// 解析对象形式的过滤条件
pub(crate) fn parse_filter_object(obj: &serde_json::Map<String, Value>) -> Option<FilterOp> {
    if let Some(v) = obj.get("$gt") {
        number_to_filter_value(v).map(FilterOp::Gt)
    } else if let Some(v) = obj.get("$gte") {
        number_to_filter_value(v).map(FilterOp::Ge)
    } else if let Some(v) = obj.get("$lt") {
        number_to_filter_value(v).map(FilterOp::Lt)
    } else if let Some(v) = obj.get("$lte") {
        number_to_filter_value(v).map(FilterOp::Le)
    } else if let Some(v) = obj.get("$ne") {
        number_to_filter_value(v).map(FilterOp::Ne)
    } else if let Some(Value::Array(arr)) = obj.get("$in") {
        let values: Vec<FilterValue> = arr.iter().filter_map(number_to_filter_value).collect();
        if values.is_empty() {
            None
        } else {
            Some(FilterOp::In(values))
        }
    } else {
        None
    }
}

pub(crate) fn number_to_filter_value(v: &Value) -> Option<FilterValue> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterValue::Int(i))
            } else {
                n.as_f64().map(FilterValue::Float)
            }
        }
        Value::String(s) => Some(FilterValue::Str(s.clone())),
        _ => None,
    }
}

/// 行级过滤（等值 + 范围 + 逻辑算子 $or/$and/$nor/$not）。
/// 经 `protocol::parse_filter` + `eval_filter_op` 求值，
/// 支持 `{col: v}` 等值与 `{col: {"$gte": n}}` 等范围算子。
/// 逻辑算子（$or/$and/$nor/$not）的 key 是逻辑关键字而非字段名，
/// 必须走 `eval_filter_op_logical` 前置分支求值（否则 row.get 返回 None → 跳过 → 全表放行）。
pub fn row_matches_filters(row: &Row, filters: &HashMap<String, Value>) -> bool {
    for (field_name, filter_value) in filters {
        let op = pks_common::protocol_types::parse_filter(field_name, filter_value);
        // 组合操作符（$or/$and/$nor/$not）：filter key 是逻辑关键字，
        // 不对应 row 内字段，row.get(key) 必然 None。
        // 必须前置分支直接求值，否则会落入 None 分支被误判为不匹配。
        if matches!(
            &op,
            pks_common::protocol_types::FilterOp::Or(_)
                | pks_common::protocol_types::FilterOp::And(_)
                | pks_common::protocol_types::FilterOp::Nor(_)
                | pks_common::protocol_types::FilterOp::Not(_)
        ) {
            if !pks_common::backend_utils::eval_filter_op_logical(row, &op) {
                return false;
            }
            continue;
        }
        if let Some(cv) = row.get(field_name) {
            if !pks_common::backend_utils::eval_filter_op(cv, &op) {
                return false;
            }
        }
    }
    true
}

