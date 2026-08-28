/// 智能路由层 — 9 个 DSQP 操作 → 65 个内部 DsqpOperation
///
/// 根据高层操作名和参数上下文自动选择最优内部操作。
use crate::protocol::DsqpOperation;
use serde_json::Value;

/// 根据高层 op 和参数上下文，自动选择最优内部操作
pub fn route_operation(op: &str, args: &Value) -> Result<DsqpOperation, String> {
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
        "admin" => Ok(DsqpOperation::Admin),
        _ => Err(format!(
            "unknown operation: '{}' (expected: insert|query|update|delete|transact|memory|watch|graph|actuate|admin)",
            op
        )),
    }
}

/// insert 路由：根据数据特征选择 Insert / Upsert / KgAddTriple / GraphAddEdge / ColumnarInsert
pub fn route_insert(args: &Value) -> Result<DsqpOperation, String> {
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
    // spec §2.1：mode:"upsert" 字段形态；|| 兼容旧顶层布尔 "upsert": true
    let mode_upsert = args
        .get("mode")
        .and_then(|v| v.as_str())
        .is_some_and(|m| m.eq_ignore_ascii_case("upsert"));
    let legacy_upsert_flag = args
        .get("upsert")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if mode_upsert || legacy_upsert_flag {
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
pub fn route_query(args: &Value) -> Result<DsqpOperation, String> {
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
pub fn route_delete(args: &Value) -> Result<DsqpOperation, String> {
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
pub fn route_transact(args: &Value) -> Result<DsqpOperation, String> {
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
pub fn route_memory(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .or_else(|| args.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("remember");
    match action {
        "remember" | "store" => Ok(DsqpOperation::Remember),
        "recall" | "search" => Ok(DsqpOperation::Recall),
        "forget" | "delete" => Ok(DsqpOperation::Forget),
        _ => Err(format!(
            "unknown memory action: '{}' (expected: remember|store|recall|search|forget|delete)",
            action
        )),
    }
}

/// watch 路由：Observe / Subscribe
pub fn route_watch(args: &Value) -> Result<DsqpOperation, String> {
    let action = args
        .get("action")
        .or_else(|| args.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("observe");
    match action {
        "observe" | "start" | "push" => Ok(DsqpOperation::Observe),
        "subscribe" | "poll" => Ok(DsqpOperation::Subscribe),
        "stop" => Ok(DsqpOperation::Subscribe),
        _ => Err(format!(
            "unknown watch action: '{}' (expected: observe|start|push|subscribe|poll|stop)",
            action
        )),
    }
}

/// graph 路由：知识图谱 / Graph Stream / 列存分析 / GraphRAG
pub fn route_graph(args: &Value) -> Result<DsqpOperation, String> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");

    if args.get("subject").is_some() || action.starts_with("kg") {
        // kg_add：添加知识图谱三元组（DSQP 规范要求）
        if action == "kg_add" {
            return Ok(DsqpOperation::KgAddTriple);
        }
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
    // spec §10.3.15 表行耦合形态：data.{node_type,node_id} 无 src/dst——
    // 归 GraphQueryEdge 的邻居遍历分支
    if args.get("data").and_then(|d| d.get("node_type")).is_some()
        && args.get("data").and_then(|d| d.get("node_id")).is_some()
    {
        return Ok(DsqpOperation::GraphQueryEdge);
    }
    // spec §2.7 add_edge：action 显式声明加边——必须先于 src&&dst 判定，
    // 否则被 GraphQueryEdge 抢路由（边从未写入图索引，query_degree/
    // top_nodes 全部空结果；batch1 只断言 status 放过了这个静默断链）
    if action == "add_edge" {
        return Ok(DsqpOperation::GraphAddEdge);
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
pub fn route_actuate(args: &Value) -> Result<DsqpOperation, String> {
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
