/// Filter operations, parse_filter, and parse_update_operation
use serde_json::Value;

use super::types::UpdateOperation;

// ========================================================================
// FilterOp
// ========================================================================

#[derive(Debug, Clone)]
pub enum FilterOp {
    Eq(Value),
    Ne(Value),
    Gt(f64),
    Gte(f64),
    Lt(f64),
    Lte(f64),
    In(Vec<Value>),
    Nin(Vec<Value>),
    Like(String),
    NotLike(String),
    IsNull(bool),
    Exists(bool),
    Regex(String),
    Between(f64, f64),
    /// 字符串包含（纯 substring 匹配，不转正则）
    Contains(String),
    /// 逻辑 NOR（所有条件都不满足）
    Nor(Vec<Vec<(String, FilterOp)>>),
    /// 类型检查（"string", "number", "bool", "array", "null"）
    Type(String),
    /// 数组包含全部指定元素
    All(Vec<Value>),
    /// 数组长度等于指定值
    Size(usize),
    Not(Vec<(String, FilterOp)>),
    Or(Vec<Vec<(String, FilterOp)>>),
    And(Vec<Vec<(String, FilterOp)>>),
}

pub fn parse_filter(key: &str, value: &Value) -> FilterOp {
    if key == "$or" {
        if let Some(items) = value.as_array() {
            return FilterOp::Or(
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object().map(|obj| {
                            obj.iter()
                                .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                .collect()
                        })
                    })
                    .collect(),
            );
        }
    }
    if key == "$and" {
        if let Some(items) = value.as_array() {
            return FilterOp::And(
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object().map(|obj| {
                            obj.iter()
                                .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                .collect()
                        })
                    })
                    .collect(),
            );
        }
    }
    if key == "$nor" {
        if let Some(items) = value.as_array() {
            return FilterOp::Nor(
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object().map(|obj| {
                            obj.iter()
                                .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                .collect()
                        })
                    })
                    .collect(),
            );
        }
    }
    match value {
        Value::Object(map) => {
            if key == "$or" {
                if let Some(items) = value.as_array() {
                    return FilterOp::Or(
                        items
                            .iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
                if let Some(arr) = map.get("$or").and_then(|v| v.as_array()) {
                    return FilterOp::Or(
                        arr.iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
            }
            if key == "$and" {
                if let Some(items) = value.as_array() {
                    return FilterOp::And(
                        items
                            .iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
                if let Some(arr) = map.get("$and").and_then(|v| v.as_array()) {
                    return FilterOp::And(
                        arr.iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
            }
            if key == "$not" {
                if let Some(obj) = map.get("$not").and_then(|v| v.as_object()) {
                    return FilterOp::Not(
                        obj.iter()
                            .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                            .collect(),
                    );
                }
            }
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
            } else if let Some(op) = map.get("$nin") {
                FilterOp::Nin(op.as_array().cloned().unwrap_or_default())
            } else if let Some(op) = map.get("$ne") {
                FilterOp::Ne(op.clone())
            } else if let Some(op) = map.get("$like") {
                FilterOp::Like(op.as_str().unwrap_or("").to_string())
            } else if let Some(op) = map.get("$not_like") {
                FilterOp::NotLike(op.as_str().unwrap_or("").to_string())
            } else if let Some(op) = map.get("$is_null") {
                FilterOp::IsNull(op.as_bool().unwrap_or(true))
            } else if let Some(op) = map.get("$exists") {
                FilterOp::Exists(op.as_bool().unwrap_or(true))
            } else if let Some(op) = map.get("$regex") {
                FilterOp::Regex(op.as_str().unwrap_or("").to_string())
            } else if let Some(arr) = map.get("$between").and_then(|v| v.as_array()) {
                let lo = arr.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let hi = arr.get(1).and_then(|v| v.as_f64()).unwrap_or(f64::MAX);
                FilterOp::Between(lo, hi)
            } else if let Some(op) = map.get("$contains") {
                FilterOp::Contains(op.as_str().unwrap_or("").to_string())
            } else if let Some(op) = map.get("$type") {
                FilterOp::Type(op.as_str().unwrap_or("string").to_string())
            } else if let Some(op) = map.get("$all") {
                FilterOp::All(op.as_array().cloned().unwrap_or_default())
            } else if let Some(op) = map.get("$size") {
                FilterOp::Size(op.as_u64().unwrap_or(0) as usize)
            } else if let Some(arr) = map.get("$nor").and_then(|v| v.as_array()) {
                FilterOp::Nor(
                    arr.iter()
                        .filter_map(|item| {
                            item.as_object().map(|obj| {
                                obj.iter()
                                    .map(|(k, v)| (k.clone(), parse_filter(k, v)))
                                    .collect()
                            })
                        })
                        .collect(),
                )
            } else {
                FilterOp::Eq(value.clone())
            }
        }
        _ => FilterOp::Eq(value.clone()),
    }
}

pub fn parse_update_operation(value: &Value) -> Option<UpdateOperation> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("$set") {
                Some(UpdateOperation::Set(v.clone()))
            } else if map.contains_key("$unset") {
                Some(UpdateOperation::Unset)
            } else if let Some(v) = map.get("$add") {
                Some(UpdateOperation::Add(v.as_f64()?))
            } else if let Some(v) = map.get("$sub") {
                Some(UpdateOperation::Sub(v.as_f64()?))
            } else if let Some(v) = map.get("$mul") {
                Some(UpdateOperation::Mul(v.as_f64()?))
            } else if let Some(v) = map.get("$div") {
                Some(UpdateOperation::Div(v.as_f64()?))
            } else if map.contains_key("$inc") {
                Some(UpdateOperation::Inc)
            } else if map.contains_key("$dec") {
                Some(UpdateOperation::Dec)
            } else {
                None
            }
        }
        _ => None,
    }
}
