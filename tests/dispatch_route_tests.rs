//! dispatch.rs route_operation 分支覆盖率补充测试
//!
//! 既有测试已覆盖：Select/Insert/Begin/Commit/Rollback/ColumnarCreate/
//! DropTable/Backup/VectorCompact/VectorSearch。
//!
//! 本文件补充未覆盖的 route_operation 分支：
//! - Update/Delete/Upsert/Aggregate CRUD 路由
//! - Restore 危险操作未确认
//! - TextSearch/HybridSearch 搜索路由
//! - Remember/Recall/Forget/Observe/Subscribe Agent Memory 路由
//! - DedupCheck/DedupFind 去重路由
//! - AutoEmbedConfig/AutoEmbedStatus 路由
//! - CreateView/DropView/QueryView 视图路由
//! - VectorRangeSearch/DedupVector/BatchVectorSearch 向量路由
//! - GraphAddEdge/GraphQueryEdge 图操作路由
//! - KgAddTriple/KgQuery 知识图谱路由
//! - AltIndexBuild/AltIndexLookup 索引路由
//! - CamalTune/CamalStatus 调优路由
//! - Metrics 操作（record_metrics skip=true 路径）

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 路由分发 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("dispatch-route-t")),
        None,
        || database.execute(req),
    )
}


/// 创建内存 PksDb 并注册 users 表。
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 构造基本请求。
fn req(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════
// CRUD 路由分支
// ═══════════════════════════════════════════════════════════════

/// Update 路由 — 表存在但无匹配数据，handler 执行后返回结果。
#[test]
fn update_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::Update, "users");
    r.data = json!({"id": 1, "name": "alice"});
    let result = exec_db(&db, &r);
    assert!(result.is_ok(), "Update 路由应执行: {:?}", result.err());
}

/// Delete 路由 — 表存在无数据。
#[test]
fn delete_route_executes() {
    let db = make_db();
    let result = exec_db(&db, &req(DsqpOperation::Delete, "users"));
    assert!(result.is_ok(), "Delete 路由应执行: {:?}", result.err());
}

/// Upsert 路由。
#[test]
fn upsert_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::Upsert, "users");
    r.data = json!({"id": 1, "name": "bob"});
    let result = exec_db(&db, &r);
    assert!(result.is_ok(), "Upsert 路由应执行: {:?}", result.err());
}

/// Aggregate 路由。
#[test]
fn aggregate_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Aggregate, "users"));
}

// ═══════════════════════════════════════════════════════════════
// 危险操作 — Restore
// ═══════════════════════════════════════════════════════════════

/// Restore 缺 meta.why 返回 META_WHY_REQUIRED（v1.6 意图闸门）。
#[test]
fn restore_without_meta_why_returns_meta_why_required() {
    let db = make_db();
    let result = exec_db(&db, &req(DsqpOperation::Restore, "users"));
    let resp = result.expect("Restore 缺意图声明应返回 Ok(error_response)");
    assert_eq!(resp.status, "error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "Restore 属无条件危险集，缺 meta.why 应被闸门拦截"
    );
}

/// Restore 带 meta.why 首发 → pending（路由分支在闸门后；两跳链路覆盖）。
#[test]
fn restore_with_meta_why_returns_pending() {
    let db = make_db();
    let mut r = req(DsqpOperation::Restore, "users");
    r.meta = Some(RequestMeta {
        why: Some("disaster_recovery".into()),
        ..Default::default()
    });
    let resp = exec_db(&db, &r)
        .expect("Restore 首发应返回 Ok(pending_response)");
    assert_eq!(
        resp.status, "pending_confirmation",
        "Restore 首发应返回 pending_confirmation（L2 挑战）"
    );
    assert!(resp.confirm_token.is_some(), "pending 必须携带 token");
}

// ═══════════════════════════════════════════════════════════════
// 搜索路由
// ═══════════════════════════════════════════════════════════════

/// TextSearch 路由。
#[test]
fn text_search_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::TextSearch, "users");
    r.query_text = Some("alice".into());
    let _ = exec_db(&db, &r);
}

/// HybridSearch 路由。
#[test]
fn hybrid_search_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::HybridSearch, "users");
    r.query_text = Some("alice".into());
    let _ = exec_db(&db, &r);
}

// ═══════════════════════════════════════════════════════════════
// Agent Memory 路由
// ═══════════════════════════════════════════════════════════════

/// Remember 路由。
#[test]
fn remember_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::Remember, "users");
    r.data = json!({"content": "hello"});
    let _ = exec_db(&db, &r);
}

/// Recall 路由。
#[test]
fn recall_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::Recall, "users");
    r.query_text = Some("hello".into());
    let _ = exec_db(&db, &r);
}

/// Forget 路由。
#[test]
fn forget_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Forget, "users"));
}

/// Observe 路由。
#[test]
fn observe_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Observe, "users"));
}

/// Subscribe 路由。
#[test]
fn subscribe_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Subscribe, "users"));
}

// ═══════════════════════════════════════════════════════════════
// 去重路由
// ═══════════════════════════════════════════════════════════════

/// DedupCheck 路由。
#[test]
fn dedup_check_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::DedupCheck, "users");
    r.data = json!({"id": 1});
    let _ = exec_db(&db, &r);
}

/// DedupFind 路由。
#[test]
fn dedup_find_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::DedupFind, "users"));
}

// ═══════════════════════════════════════════════════════════════
// AutoEmbed 路由
// ═══════════════════════════════════════════════════════════════

/// AutoEmbedConfig 路由。
#[test]
fn auto_embed_config_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::AutoEmbedConfig, "users"));
}

/// AutoEmbedStatus 路由。
#[test]
fn auto_embed_status_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::AutoEmbedStatus, "users"));
}

/// AutoEmbed（执行文本→向量嵌入）路由 — 端到端：dispatch → execute_auto_embed → 向量。
/// 此前 execute_auto_embed 已实现但未接入 dispatch（12.md Q32 漏判项），本测试验证接入。
#[test]
fn auto_embed_route_executes_and_returns_vector() {
    let db = make_db();
    let mut r = req(DsqpOperation::AutoEmbed, "users");
    r.data = json!({"text": "hello route"});
    let resp = exec_db(&db, &r).expect("auto_embed 路由应成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "auto_embed");
    let vec = resp.data[0]["vector"]
        .as_array()
        .expect("路由后应返回嵌入向量");
    assert!(!vec.is_empty(), "向量不应为空");
}

// ═══════════════════════════════════════════════════════════════
// 视图路由（verify_entity_table 豁免）
// ═══════════════════════════════════════════════════════════════

/// CreateView 路由（豁免表检查）。
#[test]
fn create_view_route_executes() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let mut r = req(DsqpOperation::CreateView, "v1");
    r.query_text = Some("SELECT * FROM users".into());
    let _ = exec_db(&db, &r);
}

/// QueryView 路由（豁免表检查）。
#[test]
fn query_view_route_executes() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let _ = exec_db(&db, &req(DsqpOperation::QueryView, "v1"));
}

// ═══════════════════════════════════════════════════════════════
// 向量路由
// ═══════════════════════════════════════════════════════════════

/// VectorRangeSearch 路由。
#[test]
fn vector_range_search_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::VectorRangeSearch, "users"));
}

/// DedupVector 路由。
#[test]
fn dedup_vector_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::DedupVector, "users"));
}

/// BatchVectorSearch 路由。
#[test]
fn batch_vector_search_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::BatchVectorSearch, "users"));
}

/// VectorMerge 路由。
#[test]
fn vector_merge_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::VectorMerge, "users"));
}

/// VectorStats 路由。
#[test]
fn vector_stats_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::VectorStats, "users"));
}

// ═══════════════════════════════════════════════════════════════
// 图操作路由
// ═══════════════════════════════════════════════════════════════

/// GraphAddEdge 路由。
#[test]
fn graph_add_edge_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::GraphAddEdge, "users");
    r.data = json!({"from": 1, "to": 2});
    let _ = exec_db(&db, &r);
}

/// GraphQueryEdge 路由。
#[test]
fn graph_query_edge_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::GraphQueryEdge, "users");
    r.data = json!({"from": 1, "to": 2});
    let _ = exec_db(&db, &r);
}

/// GraphQueryDegree 路由。
#[test]
fn graph_query_degree_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::GraphQueryDegree, "users"));
}

/// GraphTopNodes 路由。
#[test]
fn graph_top_nodes_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::GraphTopNodes, "users"));
}

// ═══════════════════════════════════════════════════════════════
// 知识图谱路由
// ═══════════════════════════════════════════════════════════════

/// KgAddTriple 路由。
#[test]
fn kg_add_triple_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::KgAddTriple, "users");
    r.data = json!({"subject": "s", "predicate": "p", "object": "o"});
    let _ = exec_db(&db, &r);
}

/// KgQuery 路由。
#[test]
fn kg_query_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::KgQuery, "users"));
}

/// KgPathQuery 路由。
#[test]
fn kg_path_query_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::KgPathQuery, "users"));
}

/// KgTransitiveClosure 路由。
#[test]
fn kg_transitive_closure_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::KgTransitiveClosure, "users"));
}

/// KgForwardReason 路由。
#[test]
fn kg_forward_reason_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::KgForwardReason, "users"));
}

/// KgStats 路由。
#[test]
fn kg_stats_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::KgStats, "users"));
}

// ═══════════════════════════════════════════════════════════════
// GraphRAG 路由
// ═══════════════════════════════════════════════════════════════

/// GraphRagInsert 路由。
#[test]
fn graph_rag_insert_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::GraphRagInsert, "users");
    r.data = json!({"content": "test"});
    let _ = exec_db(&db, &r);
}

/// GraphRagSearch 路由。
#[test]
fn graph_rag_search_route_executes() {
    let db = make_db();
    let mut r = req(DsqpOperation::GraphRagSearch, "users");
    r.query_text = Some("test".into());
    let _ = exec_db(&db, &r);
}

/// GraphRagCommunities 路由。
#[test]
fn graph_rag_communities_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::GraphRagCommunities, "users"));
}

/// GraphRagBatchSearch 路由。
#[test]
fn graph_rag_batch_search_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::GraphRagBatchSearch, "users"));
}

// ═══════════════════════════════════════════════════════════════
// ALT-Index 路由
// ═══════════════════════════════════════════════════════════════

/// AltIndexBuild 路由。
#[test]
fn alt_index_build_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::AltIndexBuild, "users"));
}

/// AltIndexLookup 路由。
#[test]
fn alt_index_lookup_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::AltIndexLookup, "users"));
}

/// AltIndexStats 路由。
#[test]
fn alt_index_stats_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::AltIndexStats, "users"));
}

// ═══════════════════════════════════════════════════════════════
// CAMAL 调优路由
// ═══════════════════════════════════════════════════════════════

/// CamalTune 路由。
#[test]
fn camal_tune_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::CamalTune, "users"));
}

/// CamalStatus 路由。
#[test]
fn camal_status_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::CamalStatus, "users"));
}

// ═══════════════════════════════════════════════════════════════
// 列存操作路由（verify_entity_table 豁免）
// ═══════════════════════════════════════════════════════════════

/// ColumnarInsert 路由（豁免表检查）。
#[test]
fn columnar_insert_route_executes() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let mut r = req(DsqpOperation::ColumnarInsert, "col_table");
    r.data = json!({"id": 1});
    let _ = exec_db(&db, &r);
}

/// ColumnarScan 路由（豁免表检查）。
#[test]
fn columnar_scan_route_executes() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let _ = exec_db(&db, &req(DsqpOperation::ColumnarScan, "col_table"));
}

/// ColumnarAggregate 路由（豁免表检查）。
#[test]
fn columnar_aggregate_route_executes() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let _ = exec_db(&db, &req(DsqpOperation::ColumnarAggregate, "col_table"));
}

/// ColumnarFilter 路由（豁免表检查）。
#[test]
fn columnar_filter_route_executes() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let _ = exec_db(&db, &req(DsqpOperation::ColumnarFilter, "col_table"));
}

// ═══════════════════════════════════════════════════════════════
// 其他路由
// ═══════════════════════════════════════════════════════════════

/// Saga 路由。
#[test]
fn saga_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Saga, "users"));
}

/// Pipeline 路由。
#[test]
fn pipeline_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Pipeline, "users"));
}

/// DiskAnnSearch 路由。
#[test]
fn diskann_search_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::DiskAnnSearch, "users"));
}

/// Call 路由。
#[test]
fn call_route_executes() {
    let db = make_db();
    let _ = exec_db(&db, &req(DsqpOperation::Call, "users"));
}

/// Actuate 路由（S3 前不在意图闸门内——白名单标记接线后移）。
#[test]
fn actuate_route_executes() {
    let db = make_db();
    let result = exec_db(&db, &req(DsqpOperation::Actuate, "users"));
    // 无 target 的 Actuate：ValidationError（target 前置校验）或业务错误响应均算拒绝
    match result {
        Err(_) => {} // 前置校验拒绝，合法
        Ok(resp) => assert_ne!(resp.status, "pending_confirmation"),
    }
}

/// VectorCompact 带 meta.why 首发 → pending（v1.6 意图闸门挑战）。
#[test]
fn vector_compact_with_meta_why_returns_pending() {
    let db = make_db();
    let mut r = req(DsqpOperation::VectorCompact, "users");
    r.meta = Some(RequestMeta {
        why: Some("index_maintenance".into()),
        ..Default::default()
    });
    let resp = exec_db(&db, &r)
        .expect("VectorCompact 首发应返回 Ok(pending)");
    assert_eq!(
        resp.status, "pending_confirmation",
        "VectorCompact 属危险集，首发应进 L2 挑战"
    );
}
