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
        .map(|(k, v)| (k.clone(), translate_filter_value(v)))
        .collect()
}

#[doc(hidden)]
pub fn translate_filter_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            // 逻辑运算符 $and/$or/$nor：递归翻译嵌套元素
            for logical in &["$and", "$or", "$nor"] {
                if map.len() == 1
                    && map.contains_key(*logical)
                {
                    if let Some(arr) = map[*logical].as_array() {
                        // BUG 修复：对每个嵌套元素整体递归调用 translate_filter_value，
                        // 这样元素中的数学运算符键（如 ">"/"<"/"="）也会被翻译成
                        // "$gt"/"$lt"/"$eq"。原先只翻译 value，漏掉了 key。
                        let new_arr: Vec<Value> = arr.iter().map(translate_filter_value).collect();
                        let mut new_map = serde_json::Map::new();
                        new_map.insert((*logical).to_string(), Value::Array(new_arr));
                        return Value::Object(new_map);
                    }
                }
            }

            // $not：递归翻译内部运算符（与 $and/$or/$nor 同权）
            if map.contains_key("$not") {
                let mut new_map = serde_json::Map::new();
                for (k, val) in map {
                    if k == "$not" {
                        new_map.insert(k.clone(), translate_filter_value(val));
                    } else {
                        new_map.insert(k.clone(), val.clone());
                    }
                }
                return Value::Object(new_map);
            }

            // 检查是否包含数学运算符
            let has_math = map
                .keys()
                .any(|k| matches!(k.as_str(), ">" | ">=" | "<" | "<=" | "=" | "!="));
            if has_math {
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
            } else {
                // 递归翻译嵌套值（修复：字段名键的值可能是嵌套的运算符对象）
                let mut new_map = serde_json::Map::new();
                for (k, val) in map {
                    new_map.insert(k.clone(), translate_filter_value(val));
                }
                Value::Object(new_map)
            }
        }
        // 安全修复：Array 类型需递归翻译每个元素。
        // $or/$and 的值是数组 [{"age": {">": 18}}, ...]，原实现直接 clone，
        // 导致数组内的数学运算符（>/</=）未被翻译成 $gt/$lt/$eq。
        Value::Array(arr) => {
            Value::Array(arr.iter().map(translate_filter_value).collect())
        }
        _ => v.clone(),
    }
}

// ════════════════════════════════════════════════════════════════════
//  Select 解析：点号跨表语法 → fields HashMap
// ════════════════════════════════════════════════════════════════════

/// ["name", "age", "orders.amount"] → {"<main_table>": ["name", "age"], "orders": ["amount"]}
#[doc(hidden)]
pub fn parse_select(select: &[Value], main_table: &str) -> HashMap<String, Vec<String>> {
    let mut fields: HashMap<String, Vec<String>> = HashMap::new();
    for item in select {
        if let Some(s) = item.as_str() {
            if let Some(dot_pos) = s.find('.') {
                let (table_part, field_part) = s.split_at(dot_pos);
                let field = &field_part[1..];
                if !table_part.is_empty() && !field.is_empty() {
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
        let fields = parse_select(&select, "users");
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
}
