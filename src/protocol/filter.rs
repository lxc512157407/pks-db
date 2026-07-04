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

/// 解析逻辑算子（$or/$and/$nor）的公共辅助。
///
/// 三者结构完全一致：value 必须是数组，每个元素是对象，对象里的每个 (k,v) 递归 parse。
/// 这里用 match 一次性处理三种算子，避免在主函数里写三份雷同的 if 块（铁律 22）。
fn parse_logical_array_op(
    key: &str,
    value: &Value,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    let items = value.as_array()?;
    let collected: Vec<Vec<(String, FilterOp)>> = items
        .iter()
        .filter_map(|item| {
            item.as_object().map(|obj| {
                obj.iter()
                    .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                    .collect()
            })
        })
        .collect();
    // 用 match 而非 if 链：单一表达式，无嵌套，复杂度恒为 1
    Some(match key {
        "$or" => FilterOp::Or(collected),
        "$and" => FilterOp::And(collected),
        "$nor" => FilterOp::Nor(collected),
        _ => return None,
    })
}

/// 检查过滤器总条件数与递归深度上限，超限时降级为 Eq(Null)。
///
/// A-82-2：降级为 Eq(Value::Null) 而非 Eq(整个过滤器对象)，因为正常业务数据极少为 null，
/// 等价于"几乎不匹配"，避免数据污染。
fn check_filter_limits(key: &str, cond_count: &mut usize, depth: usize) -> Option<FilterOp> {
    // PR4: 总条件数限制
    *cond_count += 1;
    if *cond_count > MAX_TOTAL_CONDITIONS {
        tracing::error!(
            key = %key,
            "filter 总条件数超过 {} 上限，已降级为 Eq(Null)（永不匹配正常数据）",
            MAX_TOTAL_CONDITIONS
        );
        return Some(FilterOp::Eq(Value::Null));
    }
    // B26: 递归深度限制，防止栈溢出
    if depth >= MAX_FILTER_DEPTH {
        tracing::error!(
            key = %key,
            "filter 嵌套深度超过 {} 层，已降级为 Eq(Null)（永不匹配正常数据）",
            MAX_FILTER_DEPTH
        );
        return Some(FilterOp::Eq(Value::Null));
    }
    None
}

/// 从 Object 格式的算子键里提取嵌套数组/对象，构造 $or/$and/$not。
///
/// 当 $or/$and 传入 Object 格式（如 `{"$or": [...]}`）而非直接数组时，从此对象内部
/// 提取同名键的数组再解析。这是 B6 移除死代码后保留的兼容路径。
fn parse_logical_object_op(
    key: &str,
    map: &serde_json::Map<String, Value>,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    match key {
        "$or" => {
            let arr = map.get("$or")?.as_array()?;
            Some(FilterOp::Or(parse_obj_array_of_conditions(
                arr, depth, cond_count,
            )))
        }
        "$and" => {
            let arr = map.get("$and")?.as_array()?;
            Some(FilterOp::And(parse_obj_array_of_conditions(
                arr, depth, cond_count,
            )))
        }
        "$not" => {
            let obj = map.get("$not")?.as_object()?;
            Some(FilterOp::Not(
                obj.iter()
                    .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                    .collect(),
            ))
        }
        _ => None,
    }
}

/// 把「对象数组」解析为条件向量列表（$or/$and 共用）。
fn parse_obj_array_of_conditions(
    arr: &[Value],
    depth: usize,
    cond_count: &mut usize,
) -> Vec<Vec<(String, FilterOp)>> {
    arr.iter()
        .filter_map(|item| {
            item.as_object().map(|obj| {
                obj.iter()
                    .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                    .collect()
            })
        })
        .collect()
}

/// 解析单个数值型算子（$gt/$gte/$lt/$lte），类型不匹配时降级为 Eq(Null)。
///
/// 提取自原主函数中四段完全雷同的 match op.as_f64() 块（铁律 22 去重）。
fn parse_numeric_op(op: &Value, ctor: fn(f64) -> FilterOp, op_name: &str) -> FilterOp {
    match op.as_f64() {
        Some(v) => ctor(v),
        None => {
            // A-82-2: 类型不匹配降级为 Eq(Null) 而非 Eq(整个过滤器对象)
            tracing::error!("{} 值不是有效数字，降级为 Eq(Null)（永不匹配）", op_name);
            FilterOp::Eq(Value::Null)
        }
    }
}

/// 解析 $between：需要恰好 2 个数字元素，否则降级为 Eq(Null)。
fn parse_between_op(arr: &[Value]) -> FilterOp {
    // B25: $between 需要恰好 2 个元素，不能静默忽略多余参数。
    if arr.len() != 2 {
        tracing::error!(
            "$between 需要恰好两个数字参数，实际: {:?}，降级为 Eq(Null)（永不匹配）",
            arr
        );
        return FilterOp::Eq(Value::Null);
    }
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
}

/// 根据 Object 内的算子键匹配对应的 FilterOp。
///
/// 用对 key 的 match 替代原来 ~15 个 `else if let Some(op) = map.get(...)` 分支，
/// 把认知复杂度从 42 压到个位数。遇到不认识的键返回 None，由调用方回退到 Eq(value)。
fn match_object_operator(
    map: &serde_json::Map<String, Value>,
    value: &Value,
    depth: usize,
    cond_count: &mut usize,
) -> FilterOp {
    // 优先处理需要递归或特殊校验的算子
    if let Some(op) = map.get("$gt") {
        return parse_numeric_op(op, FilterOp::Gt, "$gt");
    }
    if let Some(op) = map.get("$gte") {
        return parse_numeric_op(op, FilterOp::Gte, "$gte");
    }
    if let Some(op) = map.get("$lt") {
        return parse_numeric_op(op, FilterOp::Lt, "$lt");
    }
    if let Some(op) = map.get("$lte") {
        return parse_numeric_op(op, FilterOp::Lte, "$lte");
    }
    if let Some(arr) = map.get("$between").and_then(|v| v.as_array()) {
        return parse_between_op(arr);
    }
    // 剩余算子均为「取值→构造」的简单映射，用 match 一次分发
    for (op_key, mapped) in [
        ("$in", map.get("$in")),
        ("$nin", map.get("$nin")),
        ("$ne", map.get("$ne")),
        ("$like", map.get("$like")),
        ("$not_like", map.get("$not_like")),
        ("$is_null", map.get("$is_null")),
        ("$exists", map.get("$exists")),
        ("$regex", map.get("$regex")),
        ("$contains", map.get("$contains")),
        ("$type", map.get("$type")),
        ("$all", map.get("$all")),
        ("$size", map.get("$size")),
    ] {
        if let Some(op) = mapped {
            return build_simple_op(op_key, op);
        }
    }
    // $nor 在 Object 分支也支持（从对象内取数组）
    if let Some(arr) = map.get("$nor").and_then(|v| v.as_array()) {
        return FilterOp::Nor(parse_obj_array_of_conditions(arr, depth, cond_count));
    }
    // 无任何已知算子键：整体作为等值匹配
    FilterOp::Eq(value.clone())
}

/// 把简单算子键+值映射为 FilterOp（无递归、无类型校验降级的那批）。
///
/// 安全降级策略（与 parse_numeric_op / parse_between_op 一致）：
/// 当算子值类型不匹配时（如 `{"$like": null}`、`{"$regex": 42}`、`{"$is_null": "x"}`），
/// 降级为 `Eq(Null)` —— 只匹配字段值为 null 的行，避免静默地匹配全部行。
/// 旧实现用 `unwrap_or("")`/`unwrap_or(true)`/`unwrap_or_default()` 会让错误的输入
/// 静默变成 `Like("")`/`Regex("")`/`Nin([])`（匹配所有行）或 `IsNull(true)`，
/// 造成数据泄露 / 意外的全表扫描。
fn build_simple_op(op_key: &str, op: &Value) -> FilterOp {
    // 类型不匹配时的安全降级：等值匹配 Null（永不命中非 null 值）
    let mismatch = || FilterOp::Eq(Value::Null);
    match op_key {
        "$in" => match op.as_array() {
            Some(arr) => FilterOp::In(arr.clone()),
            None => mismatch(),
        },
        "$nin" => match op.as_array() {
            Some(arr) => FilterOp::Nin(arr.clone()),
            None => mismatch(),
        },
        "$ne" => FilterOp::Ne(op.clone()),
        "$like" => match op.as_str() {
            Some(s) => FilterOp::Like(s.to_string()),
            None => mismatch(),
        },
        "$not_like" => match op.as_str() {
            Some(s) => FilterOp::NotLike(s.to_string()),
            None => mismatch(),
        },
        "$is_null" => match op.as_bool() {
            Some(b) => FilterOp::IsNull(b),
            None => mismatch(),
        },
        "$exists" => match op.as_bool() {
            Some(b) => FilterOp::Exists(b),
            None => mismatch(),
        },
        "$regex" => match op.as_str() {
            Some(s) => FilterOp::Regex(s.to_string()),
            None => mismatch(),
        },
        "$contains" => match op.as_str() {
            Some(s) => FilterOp::Contains(s.to_string()),
            None => mismatch(),
        },
        "$type" => match op.as_str() {
            Some(s) => FilterOp::Type(s.to_string()),
            None => mismatch(),
        },
        "$all" => match op.as_array() {
            Some(arr) => FilterOp::All(arr.clone()),
            None => mismatch(),
        },
        "$size" => match op.as_u64() {
            Some(n) => FilterOp::Size(n as usize),
            None => mismatch(),
        },
        _ => FilterOp::Eq(op.clone()),
    }
}

fn parse_filter_depth(key: &str, value: &Value, depth: usize, cond_count: &mut usize) -> FilterOp {
    // 上限检查：超限则直接降级，不再继续解析
    if let Some(fallback) = check_filter_limits(key, cond_count, depth) {
        return fallback;
    }
    // 顶层逻辑算子：value 为数组形式（标准用法）
    if let Some(op) = parse_logical_array_op(key, value, depth, cond_count) {
        return op;
    }
    // Object 形式的算子解析
    match value {
        Value::Object(map) => {
            // Object 内嵌同名键的兼容路径（$or/$and 传入 Object 而非 Array）
            if let Some(op) = parse_logical_object_op(key, map, depth, cond_count) {
                return op;
            }
            match_object_operator(map, value, depth, cond_count)
        }
        _ => FilterOp::Eq(value.clone()),
    }
}

pub fn parse_update_operation(value: &Value) -> Option<UpdateOperation> {
    let map = value.as_object()?;
    // 按优先级顺序匹配第一个存在的算子键，替代原来的 8 段 if-else 链。
    // map.get 对 null 值也返回 Some(Null)，与原 contains_key 行为一致。
    for key in UPDATE_OP_KEYS {
        if let Some(v) = map.get(key) {
            return build_update_op(key, v);
        }
    }
    None
}

/// 已知更新算子键，按优先级排序（与原 if-else 链顺序一致）。
const UPDATE_OP_KEYS: [&str; 8] = [
    "$set", "$unset", "$add", "$sub", "$mul", "$div", "$inc", "$dec",
];

/// 根据算子键构造 UpdateOperation。数值型算子在值非数字时返回 None（与原 as_f64()? 一致）。
fn build_update_op(key: &str, v: &Value) -> Option<UpdateOperation> {
    Some(match key {
        "$set" => UpdateOperation::Set(v.clone()),
        "$unset" => UpdateOperation::Unset,
        "$add" => UpdateOperation::Add(v.as_f64()?),
        "$sub" => UpdateOperation::Sub(v.as_f64()?),
        "$mul" => UpdateOperation::Mul(v.as_f64()?),
        "$div" => UpdateOperation::Div(v.as_f64()?),
        // Bug修复：$inc/$dec 现在尊重参数值（MongoDB 语义）。
        // - 带数值参数：{"$inc": 5} → Add(5) 增加5；{"$dec": 3} → Sub(3) 减少3
        // - 无参数/null：{"$inc": null} → Inc 增加1（向后兼容旧语义）
        // 修复前 {"$inc": 5} 也只 +1（参数被静默丢弃），违反用户直觉。
        "$inc" => match v.as_f64() {
            Some(n) => UpdateOperation::Add(n),
            None => UpdateOperation::Inc,
        },
        "$dec" => match v.as_f64() {
            Some(n) => UpdateOperation::Sub(n),
            None => UpdateOperation::Dec,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// L261 可达性验证：build_simple_op 收到未知 key 时 fallback 为 Eq(value)。
    #[test]
    fn build_simple_op_unknown_key_falls_back_to_eq() {
        let val = json!("payload");
        let op = build_simple_op("$unknown_future_op", &val);
        match op {
            FilterOp::Eq(ref v) => assert_eq!(v.as_str().unwrap(), "payload"),
            other => panic!("期望 Eq(\"payload\")，实际 {:?}", other),
        }
    }

    /// L315 可达性验证：build_update_op 收到未知 key 时返回 None。
    #[test]
    fn build_update_op_unknown_key_returns_none() {
        let val = json!(42);
        let result = build_update_op("$unknown_future_op", &val);
        assert!(result.is_none(), "未知 key 应返回 None");
    }
}
