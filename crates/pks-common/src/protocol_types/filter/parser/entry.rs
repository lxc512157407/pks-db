use super::*;
pub fn parse_filter(key: &str, value: &Value) -> FilterOp {
    let mut cond_count = 0usize;
    parse_filter_depth(key, value, 0, &mut cond_count)
}

pub(crate) fn parse_filter_depth(key: &str, value: &Value, depth: usize, cond_count: &mut usize) -> FilterOp {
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
            // 顶层 $not 标准形态：{"$not": {cond}}——key 即逻辑关键字，value 本身
            // 就是条件对象（parse_logical_object_op 只认内嵌同名键的双重嵌套形态，
            // 标准形态会落入 Eq(整对象)；块路径对 Eq+未知键是"跳过放行"，
            // 行过滤静默全放行）。$or/$and/$nor 的标准形态是数组，由上方
            // parse_logical_array_op 覆盖；$not 的标准形态是单对象，仅此分支处理。
            // guard 必须是"不含同名键"：含 "$not" 键且值为对象的已由
            // parse_logical_object_op 消费；含 "$not" 键但值为非对象的畸形输入
            // （如 {"$not": {"$not": "str"}}）保持 Eq(整对象) 降级——若塞进 Not，
            // row.get("$not")=None → all=false → 取反成"匹配所有行"，方向不安全。
            if key == "$not" && !map.contains_key("$not") {
                return FilterOp::Not(
                    map.iter()
                        .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                        .collect(),
                );
            }
            match_object_operator(map, value, depth, cond_count)
        }
        _ => FilterOp::Eq(value.clone()),
    }
}
