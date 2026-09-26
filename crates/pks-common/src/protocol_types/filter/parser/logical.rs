use super::*;
/// 检查逻辑算子分支列表中是否包含 Eq(Null)（深度/条件数超限的降级信号）。
/// 若有，说明整棵子树超出安全上限，父级也应降级。
pub(crate) fn contains_eq_null(branches: &[Vec<(String, FilterOp)>]) -> bool {
    branches.iter().any(|cond_list| {
        cond_list
            .iter()
            .any(|(_, op)| matches!(op, FilterOp::Eq(v) if v.is_null()))
    })
}

/// 解析逻辑算子（$or/$and/$nor）的公共辅助。
///
/// 三者结构完全一致：value 必须是数组，每个元素是对象，对象里的每个 (k,v) 递归 parse。
/// 这里用 match 一次性处理三种算子，避免在主函数里写三份雷同的 if 块（铁律 22）。
pub(crate) fn parse_logical_array_op(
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
    // 安全 propagated：若任何分支因深度/条件数超限降级为 Eq(Null)，
    // 整棵子树超出安全上限，父级也应降级，避免部分解析绕过限制。
    if contains_eq_null(&collected) {
        return Some(FilterOp::Eq(Value::Null));
    }
    // 用 match 而非 if 链：单一表达式，无嵌套，复杂度恒为 1
    Some(match key {
        "$or" => FilterOp::Or(collected),
        "$and" => FilterOp::And(collected),
        "$nor" => FilterOp::Nor(collected),
        _ => return None,
    })
}

/// 从 Object 格式的算子键里提取嵌套数组/对象，构造 $or/$and/$not。
///
/// 当 $or/$and 传入 Object 格式（如 `{"$or": [...]}`）而非直接数组时，从此对象内部
/// 提取同名键的数组再解析。这是 B6 移除死代码后保留的兼容路径。
pub(crate) fn parse_logical_object_op(
    key: &str,
    map: &serde_json::Map<String, Value>,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    match key {
        "$or" => {
            let arr = map.get("$or")?.as_array()?;
            let branches = parse_obj_array_of_conditions(arr, depth, cond_count);
            if contains_eq_null(&branches) {
                return Some(FilterOp::Eq(Value::Null));
            }
            Some(FilterOp::Or(branches))
        }
        "$and" => {
            let arr = map.get("$and")?.as_array()?;
            let branches = parse_obj_array_of_conditions(arr, depth, cond_count);
            if contains_eq_null(&branches) {
                return Some(FilterOp::Eq(Value::Null));
            }
            Some(FilterOp::And(branches))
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
pub(crate) fn parse_obj_array_of_conditions(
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

/// $nor 在 Object 分支也支持（从对象内取数组）。无 $nor 键返回 None。
pub(crate) fn try_nor_op(
    map: &serde_json::Map<String, Value>,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    let arr = map.get("$nor").and_then(|v| v.as_array())?;
    let branches = parse_obj_array_of_conditions(arr, depth, cond_count);
    if contains_eq_null(&branches) {
        Some(FilterOp::Eq(Value::Null))
    } else {
        Some(FilterOp::Nor(branches))
    }
}
