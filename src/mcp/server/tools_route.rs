/// 智能路由层 — 9 个 DSQP 操作 → 60 个内部 DsqpOperation
///
/// 根据高层操作名和参数上下文自动选择最优内部操作。
use crate::protocol::DsqpOperation;
use serde_json::Value;

/// 根据高层 op 和参数上下文，自动选择最优内部操作
pub(crate) fn route_operation(op: &str, args: &Value) -> Result<DsqpOperation, String> {
    match op {
        "insert" => route_insert(args),
        "query" => route_query(args),
        "update" => Ok(DsqpOperation::Update),
        "delete" => route_delete(args),
        "transact" => route_transact(args),
        "memory" => route_memory(args),
        "watch" => route_watch(args),
        "graph" => route_graph(args),
        "actuate" => route_actuate(args),
        _ => Err(format!(
            "unknown operation: '{}' (expected: insert|query|update|delete|transact|memory|watch|graph|actuate)",
            op
        )),
    }
}

/// insert 路由：根据数据特征选择 Insert / Upsert / KgAddTriple / GraphAddEdge / ColumnarInsert
pub(crate) fn route_insert(args: &Value) -> Result<DsqpOperation, String> {
    let explicit_kg = args.get("kg").and_then(|v| v.as_bool()).unwrap_or(false)
        || args
            .get("_type")
            .and_then(|v| v.as_str())
            .is_some_and(|t| t == "triple");
    if explicit_kg && args.get("subject").is_some() {
        return Ok(DsqpOperation::KgAddTriple);
    }
    if args.get("src").is_some() && args.get("dst").is_some() {
        return Ok(DsqpOperation::GraphAddEdge);
    }
    if args
        .get("upsert")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(DsqpOperation::Upsert);
    }
    if args
        .get("columnar")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(DsqpOperation::ColumnarInsert);
    }
    Ok(DsqpOperation::Insert)
}

/// query 路由：根据参数自动选择 Select / VectorSearch / TextSearch / HybridSearch / Aggregate / DedupFind / Columnar*
pub(crate) fn route_query(args: &Value) -> Result<DsqpOperation, String> {
    let has_vector = args.get("vector").is_some();
    let has_text = args.get("query_text").is_some();

    if has_vector && has_text {
        return Ok(DsqpOperation::HybridSearch);
    }
    if has_vector {
        return Ok(DsqpOperation::VectorSearch);
    }
    if has_text {
        return Ok(DsqpOperation::TextSearch);
    }
    if args.get("aggregate").is_some() {
        return Ok(DsqpOperation::Aggregate);
    }
    if args.get("dedup_threshold").is_some() {
        return Ok(DsqpOperation::DedupFind);
    }
    if args
        .get("columnar")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        if args.get("filter_op").is_some() {
            return Ok(DsqpOperation::ColumnarFilter);
        }
        if args.get("agg_type").is_some() {
            return Ok(DsqpOperation::ColumnarAggregate);
        }
        return Ok(DsqpOperation::ColumnarScan);
    }
    Ok(DsqpOperation::Select)
}

/// delete 路由：Delete / DropView / Forget
pub(crate) fn route_delete(args: &Value) -> Result<DsqpOperation, String> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if action == "forget" {
        return Ok(DsqpOperation::Forget);
    }
    if args.get("view").and_then(|v| v.as_str()).is_some() || action == "drop_view" {
        return Ok(DsqpOperation::DropView);
    }
    Ok(DsqpOperation::Delete)
}

/// transact 路由：Saga / Pipeline / Begin / Commit / Rollback
pub(crate) fn route_transact(args: &Value) -> Result<DsqpOperation, String> {
    let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("saga");
    match mode {
        "saga" => Ok(DsqpOperation::Saga),
        "pipeline" => Ok(DsqpOperation::Pipeline),
        "begin" => Ok(DsqpOperation::Begin),
        "commit" => Ok(DsqpOperation::Commit),
        "rollback" => Ok(DsqpOperation::Rollback),
        _ => Err(format!(
            "unknown transact mode: '{}' (expected: saga|pipeline|begin|commit|rollback)",
            mode
        )),
    }
}

/// memory 路由：Remember / Recall / Forget
pub(crate) fn route_memory(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .or_else(|| args.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("remember");
    match action {
        "remember" | "store" => Ok(DsqpOperation::Remember),
        "recall" | "search" => Ok(DsqpOperation::Recall),
        "forget" | "delete" => Ok(DsqpOperation::Forget),
        _ => Ok(DsqpOperation::Remember),
    }
}

/// watch 路由：Observe / Subscribe
pub(crate) fn route_watch(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .or_else(|| args.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("observe");
    match action {
        "observe" | "start" | "push" => Ok(DsqpOperation::Observe),
        "subscribe" | "poll" => Ok(DsqpOperation::Subscribe),
        "stop" => Ok(DsqpOperation::Subscribe),
        _ => Ok(DsqpOperation::Observe),
    }
}

/// graph 路由：知识图谱 / Graph Stream / 列存分析 / GraphRAG
pub(crate) fn route_graph(args: &Value) -> Result<DsqpOperation, String> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");

    if args.get("subject").is_some() || action.starts_with("kg") {
        if args.get("predicates").is_some() || action == "kg_path" {
            return Ok(DsqpOperation::KgPathQuery);
        }
        if args.get("max_depth").is_some() {
            return Ok(DsqpOperation::KgTransitiveClosure);
        }
        if action == "kg_stats" {
            return Ok(DsqpOperation::KgStats);
        }
        if action == "kg_reason" || action == "kg_forward_reason" {
            return Ok(DsqpOperation::KgForwardReason);
        }
        return Ok(DsqpOperation::KgQuery);
    }

    if args.get("node").is_some() {
        return Ok(DsqpOperation::GraphQueryDegree);
    }
    if args.get("src").is_some() && args.get("dst").is_some() {
        return Ok(DsqpOperation::GraphQueryEdge);
    }
    if action == "top_nodes" {
        return Ok(DsqpOperation::GraphTopNodes);
    }

    if args.get("column").is_some() || action.starts_with("columnar") {
        if args.get("filter_op").is_some() || action == "columnar_filter" {
            return Ok(DsqpOperation::ColumnarFilter);
        }
        if args.get("agg_type").is_some() || action == "columnar_aggregate" {
            return Ok(DsqpOperation::ColumnarAggregate);
        }
        return Ok(DsqpOperation::ColumnarScan);
    }

    match action {
        "graph_rag_search" | "rag_search" => Ok(DsqpOperation::GraphRagSearch),
        "graph_rag_communities" | "rag_communities" => Ok(DsqpOperation::GraphRagCommunities),
        "graph_rag_batch_search" | "rag_batch" => Ok(DsqpOperation::GraphRagBatchSearch),
        _ => Ok(DsqpOperation::GraphQueryEdge),
    }
}

/// actuate 路由：系统维护操作
pub(crate) fn route_actuate(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("actuate");
    match action {
        "actuate" | "" => Ok(DsqpOperation::Actuate),
        "alt_index" | "build_index" => Ok(DsqpOperation::AltIndexBuild),
        "alt_lookup" | "alt_index_lookup" => Ok(DsqpOperation::AltIndexLookup),
        "alt_stats" | "alt_index_stats" => Ok(DsqpOperation::AltIndexStats),
        "camal_tune" | "tune" => Ok(DsqpOperation::CamalTune),
        "camal_status" => Ok(DsqpOperation::CamalStatus),
        "compact" | "vector_compact" => Ok(DsqpOperation::VectorCompact),
        "merge" | "vector_merge" => Ok(DsqpOperation::VectorMerge),
        "create_view" => Ok(DsqpOperation::CreateView),
        "drop_view" => Ok(DsqpOperation::DropView),
        "query_view" => Ok(DsqpOperation::QueryView),
        "auto_embed_config" | "embed_config" => Ok(DsqpOperation::AutoEmbedConfig),
        "auto_embed_status" | "embed_status" => Ok(DsqpOperation::AutoEmbedStatus),
        "graph_rag_insert" | "rag_insert" => Ok(DsqpOperation::GraphRagInsert),
        "diskann_search" => Ok(DsqpOperation::DiskAnnSearch),
        "dedup_vector" => Ok(DsqpOperation::DedupVector),
        "batch_vector_search" => Ok(DsqpOperation::BatchVectorSearch),
        "vector_range_search" => Ok(DsqpOperation::VectorRangeSearch),
        "columnar_create" => Ok(DsqpOperation::ColumnarCreate),
        _ => Ok(DsqpOperation::Actuate),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_route_query_select() {
        let args = json!({"table": "users"});
        assert_eq!(
            route_operation("query", &args).unwrap(),
            DsqpOperation::Select
        );
    }

    #[test]
    fn test_route_query_vector() {
        let args = json!({"vector": [0.1, 0.2]});
        assert_eq!(
            route_operation("query", &args).unwrap(),
            DsqpOperation::VectorSearch
        );
    }

    #[test]
    fn test_route_query_hybrid() {
        let args = json!({"vector": [0.1], "query_text": "hello"});
        assert_eq!(
            route_operation("query", &args).unwrap(),
            DsqpOperation::HybridSearch
        );
    }

    #[test]
    fn test_route_insert_upsert() {
        let args = json!({"upsert": true});
        assert_eq!(
            route_operation("insert", &args).unwrap(),
            DsqpOperation::Upsert
        );
    }
}
