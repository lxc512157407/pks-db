/// 过滤器翻译与 Select 解析
///
/// 职责：
/// 1. DSQP 数学运算符 (>, >=, <, <=, =, !=) → 内部 $ 运算符 ($gt, $gte, ...)
/// 2. 点号跨表字段语法 ("orders.amount") → fields HashMap
/// 3. Legacy 操作名解析
use crate::protocol::{AggregateFunction, DsqpOperation};
use serde_json::Value;
use std::collections::HashMap;

// ════════════════════════════════════════════════════════════════════
//  过滤器翻译：数学运算符 → 内部 $ 运算符
// ════════════════════════════════════════════════════════════════════

/// DSQP 数学运算符 (>, >=, <, <=, =, !=) → 内部 $ 运算符 ($gt, $gte, $lt, $lte, $eq, $ne)
/// 已是 $ 格式的原样保留，兼容两种格式混合使用。
#[doc(hidden)]
pub fn translate_filters(filters: &HashMap<String, Value>) -> HashMap<String, Value> {
    filters
        .iter()
        .map(|(k, v)| (k.clone(), translate_filter_value(v, 0)))
        .collect()
}

/// 🔴-1 修复（batch 12 审计）：递归深度上限。
///
/// 恶意请求可构造万层 `$and/$or/$not` 嵌套，Rust 默认栈 8MB，约百层即栈溢出。
/// 超过上限后停止递归并原样保留剩余值（不翻译数学运算符），返回剩余未翻译值
/// 的上游会因运算符不匹配而拒绝请求，不会静默通过。
const MAX_FILTER_NESTED_DEPTH: usize = 16;

#[doc(hidden)]
pub fn translate_filter_value(v: &Value, depth: usize) -> Value {
    if depth > MAX_FILTER_NESTED_DEPTH {
        tracing::warn!(
            depth = depth,
            max = MAX_FILTER_NESTED_DEPTH,
            "filter nesting too deep, stopping recursive translation (stack overflow guard)"
        );
        return v.clone();
    }
    let next_depth = depth + 1;
    match v {
        Value::Object(map) => translate_object(map, next_depth),
        // 安全修复：Array 类型需递归翻译每个元素。
        // $or/$and 的值是数组 [{"age": {">": 18}}, ...]，原实现直接 clone，
        // 导致数组内的数学运算符（>/</=）未被翻译成 $gt/$lt/$eq。
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|val| translate_filter_value(val, next_depth))
                .collect(),
        ),
        _ => v.clone(),
    }
}

/// 翻译 Object 类型过滤器：处理 $and/$or/$nor 逻辑运算符、$not、数学运算符，
/// 以及对字段名键的嵌套值递归翻译。
fn translate_object(map: &serde_json::Map<String, Value>, next_depth: usize) -> Value {
    // 逻辑运算符 $and/$or/$nor：递归翻译嵌套元素
    if let Some(translated) = translate_logical_array(map, next_depth) {
        return translated;
    }

    // $not：递归翻译内部运算符（与 $and/$or/$nor 同权）
    if map.contains_key("$not") {
        return translate_not(map, next_depth);
    }

    // 数学运算符：将 >/>=/</<=/=/!= 键翻译为 $gt/$gte/$lt/$lte/$eq/$ne
    if map
        .keys()
        .any(|k| matches!(k.as_str(), ">" | ">=" | "<" | "<=" | "=" | "!="))
    {
        return rewrite_math_keys(map);
    }

    // 递归翻译嵌套值（修复：字段名键的值可能是嵌套的运算符对象）
    let mut new_map = serde_json::Map::new();
    for (k, val) in map {
        new_map.insert(k.clone(), translate_filter_value(val, next_depth));
    }
    Value::Object(new_map)
}

/// $and/$or/$nor 逻辑运算符：当对象仅含单个逻辑键且其值为数组时，
/// 对每个嵌套元素整体递归翻译（连同数学运算符键一起）。命中返回 Some，否则 None。
fn translate_logical_array(
    map: &serde_json::Map<String, Value>,
    next_depth: usize,
) -> Option<Value> {
    // BUG 修复：对每个嵌套元素整体递归调用 translate_filter_value，
    // 这样元素中的数学运算符键（如 ">"/"<"/"="）也会被翻译成
    // "$gt"/"$lt"/"$eq"。原先只翻译 value，漏掉了 key。
    for logical in &["$and", "$or", "$nor"] {
        if map.len() == 1
            && map.contains_key(*logical)
            && let Some(arr) = map[*logical].as_array()
        {
            let new_arr: Vec<Value> = arr
                .iter()
                .map(|val| translate_filter_value(val, next_depth))
                .collect();
            let mut new_map = serde_json::Map::new();
            new_map.insert((*logical).to_string(), Value::Array(new_arr));
            return Some(Value::Object(new_map));
        }
    }
    None
}

/// $not：递归翻译内部运算符（与 $and/$or/$nor 同权）。
fn translate_not(map: &serde_json::Map<String, Value>, next_depth: usize) -> Value {
    let mut new_map = serde_json::Map::new();
    for (k, val) in map {
        if k == "$not" {
            new_map.insert(k.clone(), translate_filter_value(val, next_depth));
        } else {
            new_map.insert(k.clone(), val.clone());
        }
    }
    Value::Object(new_map)
}

/// 把数学运算符键 (>/>=/</<=/=/!=) 重写为 $gt/$gte/$lt/$lte/$eq/$ne。
fn rewrite_math_keys(map: &serde_json::Map<String, Value>) -> Value {
    let mut new_map = serde_json::Map::new();
    for (k, val) in map {
        let new_k = match k.as_str() {
            ">" => "$gt",
            ">=" => "$gte",
            "<" => "$lt",
            "<=" => "$lte",
            "=" => "$eq",
            "!=" => "$ne",
            _ => k.as_str(),
        }
        .to_string();
        new_map.insert(new_k, val.clone());
    }
    Value::Object(new_map)
}

// ════════════════════════════════════════════════════════════════════
//  Select 解析：点号跨表语法 → fields HashMap
// ════════════════════════════════════════════════════════════════════

/// ["name", "age", "orders.amount"] → {"<main_table>": ["name", "age"], "orders": ["amount"]}
#[doc(hidden)]
/// 解析 select 数组为 {table: [fields]} 投影映射。
///
/// 点号语义判别（spec §四 + D6）：`a.b` 的 `a` 是**主表字段**（且类型为
/// object）→ 嵌套路径，保留完整点号串进主表 fields（投影期逐段取值，
/// 输出末段名）；否则按跨表字段（表名前缀）拆分——由 parse_select 的
/// 调用方传入主表 object 字段集做判别（无 schema 信息时退化为纯拆分）。
pub fn parse_select(
    select: &[Value],
    main_table: &str,
    main_object_fields: Option<&std::collections::HashSet<&str>>,
) -> HashMap<String, Vec<String>> {
    let mut fields: HashMap<String, Vec<String>> = HashMap::new();
    for item in select {
        if let Some(s) = item.as_str() {
            if let Some(dot_pos) = s.find('.') {
                let (table_part, field_part) = s.split_at(dot_pos);
                let field = &field_part[1..];
                // D6：点号前缀是主表的 object 字段 → 嵌套字段路径（如
                // address.city），整串保留给主表，投影期逐段取值
                let is_nested = main_object_fields.is_some_and(|objs| objs.contains(table_part));
                if is_nested {
                    fields
                        .entry(main_table.to_string())
                        .or_default()
                        .push(s.to_string());
                } else if !table_part.is_empty() && !field.is_empty() {
                    fields
                        .entry(table_part.to_string())
                        .or_default()
                        .push(field.to_string());
                }
            } else if !s.is_empty() {
                fields
                    .entry(main_table.to_string())
                    .or_default()
                    .push(s.to_string());
            }
        }
    }
    fields
}

// ════════════════════════════════════════════════════════════════════
//  聚合函数解析
// ════════════════════════════════════════════════════════════════════

#[doc(hidden)]
pub fn parse_agg_func(s: &str) -> Result<AggregateFunction, String> {
    match s.to_lowercase().as_str() {
        "count" => Ok(AggregateFunction::Count),
        "count_distinct" => Ok(AggregateFunction::CountDistinct),
        "sum" => Ok(AggregateFunction::Sum),
        "avg" | "average" | "mean" => Ok(AggregateFunction::Avg),
        "max" => Ok(AggregateFunction::Max),
        "min" => Ok(AggregateFunction::Min),
        _ => Err(format!(
            "unknown aggregate type: '{}' (expected: count|count_distinct|sum|avg|max|min)",
            s
        )),
    }
}

// ════════════════════════════════════════════════════════════════════
//  Legacy 操作解析（全 60 个内部操作的向后兼容）
// ════════════════════════════════════════════════════════════════════

#[doc(hidden)]
pub fn parse_legacy_operation(op_str: &str) -> Result<DsqpOperation, String> {
    match op_str.to_lowercase().as_str() {
        "select" => Ok(DsqpOperation::Select),
        "insert" => Ok(DsqpOperation::Insert),
        "upsert" => Ok(DsqpOperation::Upsert),
        "update" => Ok(DsqpOperation::Update),
        "delete" => Ok(DsqpOperation::Delete),
        "aggregate" => Ok(DsqpOperation::Aggregate),
        "vector_search" | "vectorsearch" => Ok(DsqpOperation::VectorSearch),
        "text_search" | "textsearch" => Ok(DsqpOperation::TextSearch),
        "hybrid_search" | "hybridsearch" => Ok(DsqpOperation::HybridSearch),
        "observe" => Ok(DsqpOperation::Observe),
        "actuate" => Ok(DsqpOperation::Actuate),
        "subscribe" => Ok(DsqpOperation::Subscribe),
        "remember" => Ok(DsqpOperation::Remember),
        "recall" => Ok(DsqpOperation::Recall),
        "forget" => Ok(DsqpOperation::Forget),
        "saga" => Ok(DsqpOperation::Saga),
        "pipeline" => Ok(DsqpOperation::Pipeline),
        "call" => Ok(DsqpOperation::Call),
        "begin" => Ok(DsqpOperation::Begin),
        "commit" => Ok(DsqpOperation::Commit),
        "rollback" => Ok(DsqpOperation::Rollback),
        "dedup_check" => Ok(DsqpOperation::DedupCheck),
        "dedup_find" => Ok(DsqpOperation::DedupFind),
        "graph_add_edge" => Ok(DsqpOperation::GraphAddEdge),
        "graph_query_edge" => Ok(DsqpOperation::GraphQueryEdge),
        "graph_query_degree" => Ok(DsqpOperation::GraphQueryDegree),
        "graph_top_nodes" => Ok(DsqpOperation::GraphTopNodes),
        "alt_index_build" => Ok(DsqpOperation::AltIndexBuild),
        "alt_index_lookup" => Ok(DsqpOperation::AltIndexLookup),
        "alt_index_stats" => Ok(DsqpOperation::AltIndexStats),
        "camal_tune" => Ok(DsqpOperation::CamalTune),
        "camal_status" => Ok(DsqpOperation::CamalStatus),
        "kg_add_triple" => Ok(DsqpOperation::KgAddTriple),
        "kg_query" => Ok(DsqpOperation::KgQuery),
        "kg_path_query" => Ok(DsqpOperation::KgPathQuery),
        "kg_transitive_closure" => Ok(DsqpOperation::KgTransitiveClosure),
        "kg_forward_reason" => Ok(DsqpOperation::KgForwardReason),
        "kg_stats" => Ok(DsqpOperation::KgStats),
        "columnar_create" => Ok(DsqpOperation::ColumnarCreate),
        "columnar_insert" => Ok(DsqpOperation::ColumnarInsert),
        "columnar_scan" => Ok(DsqpOperation::ColumnarScan),
        "columnar_aggregate" => Ok(DsqpOperation::ColumnarAggregate),
        "columnar_filter" => Ok(DsqpOperation::ColumnarFilter),
        "auto_embed_config" => Ok(DsqpOperation::AutoEmbedConfig),
        "auto_embed_status" => Ok(DsqpOperation::AutoEmbedStatus),
        "graph_rag_insert" => Ok(DsqpOperation::GraphRagInsert),
        "graph_rag_search" => Ok(DsqpOperation::GraphRagSearch),
        "graph_rag_communities" => Ok(DsqpOperation::GraphRagCommunities),
        "graph_rag_batch_search" => Ok(DsqpOperation::GraphRagBatchSearch),
        "diskann_search" => Ok(DsqpOperation::DiskAnnSearch),
        "backup" => Ok(DsqpOperation::Backup),
        "restore" => Ok(DsqpOperation::Restore),
        "vector_compact" => Ok(DsqpOperation::VectorCompact),
        "vector_range_search" => Ok(DsqpOperation::VectorRangeSearch),
        "dedup_vector" => Ok(DsqpOperation::DedupVector),
        "batch_vector_search" => Ok(DsqpOperation::BatchVectorSearch),
        "vector_merge" => Ok(DsqpOperation::VectorMerge),
        "create_view" => Ok(DsqpOperation::CreateView),
        "drop_view" => Ok(DsqpOperation::DropView),
        "query_view" => Ok(DsqpOperation::QueryView),
        _ => Err(format!("unknown operation: {}", op_str)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_translate_filters() {
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({">=": 18, "<": 65}));
        filters.insert("name".to_string(), json!({"!=": "admin"}));
        filters.insert("status".to_string(), json!("active"));
        let result = translate_filters(&filters);
        assert_eq!(result["age"], json!({"$gte": 18, "$lt": 65}));
        assert_eq!(result["name"], json!({"$ne": "admin"}));
        assert_eq!(result["status"], json!("active"));
    }

    #[test]
    fn test_parse_select() {
        let select = vec![
            json!("name"),
            json!("age"),
            json!("orders.amount"),
            json!("orders.date"),
        ];
        let fields = parse_select(&select, "users", None);
        assert_eq!(fields["users"], vec!["name", "age"]);
        assert_eq!(fields["orders"], vec!["amount", "date"]);
    }

    #[test]
    fn test_parse_agg_func() {
        assert_eq!(parse_agg_func("count").unwrap(), AggregateFunction::Count);
        assert_eq!(parse_agg_func("SUM").unwrap(), AggregateFunction::Sum);
        assert_eq!(parse_agg_func("avg").unwrap(), AggregateFunction::Avg);
        assert!(parse_agg_func("hack").is_err());
    }

    /// 🔴-1 回归测试：20 层 $and/$or 嵌套不应栈溢出。
    ///
    /// translate_filter_value 深度上限为 16，超过后原样返回剩余值。
    /// 恶意万层嵌套应被安全截断，服务端不崩溃。
    #[test]
    fn deep_nested_logical_no_stack_overflow() {
        let mut filters = HashMap::new();
        let mut inner = json!({ "age": { ">=": 18 } });
        for _ in 0..20 {
            inner = json!({ "$and": [inner] });
        }
        filters.insert("q".to_string(), inner);
        let result = translate_filters(&filters);
        // 深度 > 16 的部分被原样保留，但顶层已翻译为 $and
        let q = &result["q"];
        assert!(q.is_object());
        assert!(q.get("$and").is_some());
    }

    /// 🔴-1 回归测试：正常 2-3 层嵌套仍正确翻译数学运算符。
    #[test]
    fn normal_nested_logical_translates_correctly() {
        let mut filters = HashMap::new();
        let inner = json!({
            "$and": [
                { "age": { ">=": 18 } },
                { "$or": [ { "status": { "=": "active" } }, { "role": { "!=": "banned" } } ] }
            ]
        });
        filters.insert("q".to_string(), inner);
        let result = translate_filters(&filters);
        let and = result["q"]["$and"].as_array().unwrap();
        assert_eq!(and[0]["age"]["$gte"], json!(18));
        let or = and[1]["$or"].as_array().unwrap();
        assert_eq!(or[0]["status"]["$eq"], json!("active"));
        assert_eq!(or[1]["role"]["$ne"], json!("banned"));
    }
}
