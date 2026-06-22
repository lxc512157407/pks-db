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

/// 最大递归深度，防止恶意构造的深度嵌套 JSON 导致栈溢出
const MAX_FILTER_DEPTH: usize = 32;

/// PR4 修复：最大总条件数上限，防止宽而浅的过滤器导致内存/CPU 耗尽
const MAX_TOTAL_CONDITIONS: usize = 10_000;

pub fn parse_filter(key: &str, value: &Value) -> FilterOp {
    let mut cond_count = 0usize;
    parse_filter_depth(key, value, 0, &mut cond_count)
}

fn parse_filter_depth(key: &str, value: &Value, depth: usize, cond_count: &mut usize) -> FilterOp {
    // PR4: 总条件数限制
    *cond_count += 1;
    if *cond_count > MAX_TOTAL_CONDITIONS {
        // A-82-2 修复：降级时不应该把整个过滤器对象作为 Eq 值（会静默匹配错误行或返回空），
        // 改为 Eq(Value::Null)：正常业务数据极少为 null，等价于"几乎不匹配"，避免数据污染。
        // 同时升级为 error! 级别，让运维能监控过滤器被截断的事件。
        tracing::error!(
            key = %key,
            "filter 总条件数超过 {} 上限，已降级为 Eq(Null)（永不匹配正常数据）",
            MAX_TOTAL_CONDITIONS
        );
        return FilterOp::Eq(Value::Null);
    }
    // B26: 递归深度限制，防止栈溢出
    if depth >= MAX_FILTER_DEPTH {
        tracing::error!(
            key = %key,
            "filter 嵌套深度超过 {} 层，已降级为 Eq(Null)（永不匹配正常数据）",
            MAX_FILTER_DEPTH
        );
        return FilterOp::Eq(Value::Null);
    }
    if key == "$or" {
        if let Some(items) = value.as_array() {
            return FilterOp::Or(
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object().map(|obj| {
                            obj.iter()
                                .map(|(k, v)| {
                                    (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count))
                                })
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
                                .map(|(k, v)| {
                                    (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count))
                                })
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
                                .map(|(k, v)| {
                                    (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count))
                                })
                                .collect()
                        })
                    })
                    .collect(),
            );
        }
    }
    match value {
        Value::Object(map) => {
            // B6: 移除 value.as_array() 死代码（Object 分支内永远不会是 Array）
            // 如果 $or/$and 传入 Object 格式而非 Array，尝试从对象内部提取嵌套数组
            if key == "$or" {
                if let Some(arr) = map.get("$or").and_then(|v| v.as_array()) {
                    return FilterOp::Or(
                        arr.iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| {
                                            (
                                                k.clone(),
                                                parse_filter_depth(k, v, depth + 1, cond_count),
                                            )
                                        })
                                        .collect()
                                })
                            })
                            .collect(),
                    );
                }
            }
            if key == "$and" {
                if let Some(arr) = map.get("$and").and_then(|v| v.as_array()) {
                    return FilterOp::And(
                        arr.iter()
                            .filter_map(|item| {
                                item.as_object().map(|obj| {
                                    obj.iter()
                                        .map(|(k, v)| {
                                            (
                                                k.clone(),
                                                parse_filter_depth(k, v, depth + 1, cond_count),
                                            )
                                        })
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
                            .map(|(k, v)| {
                                (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count))
                            })
                            .collect(),
                    );
                }
            }
            if let Some(op) = map.get("$gt") {
                match op.as_f64() {
                    Some(v) => FilterOp::Gt(v),
                    None => {
                        // A-82-2: 类型不匹配降级为 Eq(Null) 而非 Eq(整个过滤器对象)
                        tracing::error!("$gt 值不是有效数字，降级为 Eq(Null)（永不匹配）");
                        FilterOp::Eq(Value::Null)
                    }
                }
            } else if let Some(op) = map.get("$gte") {
                match op.as_f64() {
                    Some(v) => FilterOp::Gte(v),
                    None => {
                        tracing::error!("$gte 值不是有效数字，降级为 Eq(Null)（永不匹配）");
                        FilterOp::Eq(Value::Null)
                    }
                }
            } else if let Some(op) = map.get("$lt") {
                match op.as_f64() {
                    Some(v) => FilterOp::Lt(v),
                    None => {
                        tracing::error!("$lt 值不是有效数字，降级为 Eq(Null)（永不匹配）");
                        FilterOp::Eq(Value::Null)
                    }
                }
            } else if let Some(op) = map.get("$lte") {
                match op.as_f64() {
                    Some(v) => FilterOp::Lte(v),
                    None => {
                        tracing::error!("$lte 值不是有效数字，降级为 Eq(Null)（永不匹配）");
                        FilterOp::Eq(Value::Null)
                    }
                }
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
                // B25: $between 需要恰好 2 个元素
                let lo = arr.first().and_then(|v| v.as_f64());
                let hi = arr.get(1).and_then(|v| v.as_f64());
                match (lo, hi) {
                    (Some(lo), Some(hi)) => FilterOp::Between(lo, hi),
                    _ => {
                        // A-82-2: 参数无效降级为 Eq(Null) 而非 Eq(整个过滤器对象)
                        tracing::error!(
                            "$between 需要两个数字参数，实际: {:?}，降级为 Eq(Null)（永不匹配）",
                            arr
                        );
                        FilterOp::Eq(Value::Null)
                    }
                }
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
                                    .map(|(k, v)| {
                                        (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count))
                                    })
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
