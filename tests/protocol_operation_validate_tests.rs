//! protocol 操作与校验集成测试（operation / operation_helpers / response / response_builders / validate）
//! 目标：operation.rs (Display, 5%) / operation_helpers.rs (FromStr, 0%) /
//!       response.rs (ok/err/ok_empty/err_simple/from_error, 46%) /
//!       response_builders.rs (0%) / validate.rs (39%)

use pks_db::error::PksError;
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_error::{DsqpError, DsqpSuggestion};
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::response_warning::DsqpWarning;
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::str::FromStr;

// ---------------- operation.rs (Display) + operation_helpers.rs (FromStr) ----------------

/// 65 个变体与其 Display 字符串（与源码 Display impl 一一对应）。
/// 数据驱动：循环覆盖每个 Display arm 与每个 FromStr arm。
const ALL_OPS: &[(DsqpOperation, &str)] = &[
    (DsqpOperation::Select, "select"),
    (DsqpOperation::Insert, "insert"),
    (DsqpOperation::Upsert, "upsert"),
    (DsqpOperation::BulkInsert, "bulk_insert"),
    (DsqpOperation::BulkUpsert, "bulk_upsert"),
    (DsqpOperation::Update, "update"),
    (DsqpOperation::Delete, "delete"),
    (DsqpOperation::Aggregate, "aggregate"),
    (DsqpOperation::VectorSearch, "vectorsearch"),
    (DsqpOperation::TextSearch, "textsearch"),
    (DsqpOperation::HybridSearch, "hybridsearch"),
    (DsqpOperation::Observe, "observe"),
    (DsqpOperation::Actuate, "actuate"),
    (DsqpOperation::Subscribe, "subscribe"),
    (DsqpOperation::Remember, "remember"),
    (DsqpOperation::Recall, "recall"),
    (DsqpOperation::Forget, "forget"),
    (DsqpOperation::Saga, "saga"),
    (DsqpOperation::Pipeline, "pipeline"),
    (DsqpOperation::Call, "call"),
    (DsqpOperation::Begin, "begin"),
    (DsqpOperation::Commit, "commit"),
    (DsqpOperation::Rollback, "rollback"),
    (DsqpOperation::DedupCheck, "dedup_check"),
    (DsqpOperation::DedupFind, "dedup_find"),
    (DsqpOperation::GraphAddEdge, "graph_add_edge"),
    (DsqpOperation::GraphQueryEdge, "graph_query_edge"),
    (DsqpOperation::GraphQueryDegree, "graph_query_degree"),
    (DsqpOperation::GraphTopNodes, "graph_top_nodes"),
    (DsqpOperation::AltIndexBuild, "alt_index_build"),
    (DsqpOperation::AltIndexLookup, "alt_index_lookup"),
    (DsqpOperation::AltIndexStats, "alt_index_stats"),
    (DsqpOperation::CamalTune, "camal_tune"),
    (DsqpOperation::CamalStatus, "camal_status"),
    (DsqpOperation::KgAddTriple, "kg_add_triple"),
    (DsqpOperation::KgQuery, "kg_query"),
    (DsqpOperation::KgPathQuery, "kg_path_query"),
    (DsqpOperation::KgTransitiveClosure, "kg_transitive_closure"),
    (DsqpOperation::KgForwardReason, "kg_forward_reason"),
    (DsqpOperation::KgStats, "kg_stats"),
    (DsqpOperation::ColumnarCreate, "columnar_create"),
    (DsqpOperation::ColumnarInsert, "columnar_insert"),
    (DsqpOperation::ColumnarScan, "columnar_scan"),
    (DsqpOperation::ColumnarAggregate, "columnar_aggregate"),
    (DsqpOperation::ColumnarFilter, "columnar_filter"),
    (DsqpOperation::AutoEmbedConfig, "auto_embed_config"),
    (DsqpOperation::AutoEmbedStatus, "auto_embed_status"),
    (DsqpOperation::AutoEmbed, "auto_embed"),
    (DsqpOperation::GraphRagInsert, "graph_rag_insert"),
    (DsqpOperation::GraphRagSearch, "graph_rag_search"),
    (DsqpOperation::GraphRagCommunities, "graph_rag_communities"),
    (DsqpOperation::GraphRagBatchSearch, "graph_rag_batch_search"),
    (DsqpOperation::DiskAnnSearch, "diskann_search"),
    (DsqpOperation::Backup, "backup"),
    (DsqpOperation::Restore, "restore"),
    (DsqpOperation::VectorCompact, "vector_compact"),
    (DsqpOperation::VectorRangeSearch, "vector_range_search"),
    (DsqpOperation::DedupVector, "dedup_vector"),
    (DsqpOperation::BatchVectorSearch, "batch_vector_search"),
    (DsqpOperation::VectorMerge, "vector_merge"),
    (DsqpOperation::VectorStats, "vector_stats"),
    (DsqpOperation::CreateView, "create_view"),
    (DsqpOperation::DropView, "drop_view"),
    (DsqpOperation::QueryView, "query_view"),
    (DsqpOperation::DropTable, "drop_table"),
    (DsqpOperation::Metrics, "metrics"),
];

#[test]
fn operation_display_and_fromstr_roundtrip_all_variants() {
    // 覆盖每个 Display arm + 每个 FromStr match arm
    for (op, s) in ALL_OPS {
        assert_eq!(format!("{}", op), *s, "Display 不匹配 {:?}", op);
        let parsed = DsqpOperation::from_str(s).expect(s);
        assert_eq!(&parsed, op, "FromStr 不匹配 {}", s);
    }
    assert_eq!(ALL_OPS.len(), 66, "变体数量应为 66");
}

#[test]
fn operation_fromstr_case_insensitive() {
    // from_str 内部 to_lowercase，覆盖大小写不敏感
    assert_eq!(
        DsqpOperation::from_str("SELECT").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("Graph_Add_Edge").unwrap(),
        DsqpOperation::GraphAddEdge
    );
}

#[test]
fn operation_fromstr_aliases() {
    // 覆盖 | 别名分支
    assert_eq!(
        DsqpOperation::from_str("vector_search").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        DsqpOperation::from_str("text_search").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        DsqpOperation::from_str("hybrid_search").unwrap(),
        DsqpOperation::HybridSearch
    );
    assert_eq!(
        DsqpOperation::from_str("disk_ann_search").unwrap(),
        DsqpOperation::DiskAnnSearch
    );
}

#[test]
fn operation_fromstr_unknown_returns_error() {
    // 覆盖 _ => Err 分支
    let res = DsqpOperation::from_str("not_an_op");
    assert!(res.is_err());
    let msg = res.unwrap_err();
    assert!(msg.contains("not_an_op"));
}

// ---------------- response.rs ----------------

#[test]
fn response_ok_basic() {
    let mut row = HashMap::new();
    row.insert("id".into(), json!(1));
    let r = DsqpResponse::ok("select", "users", vec![row], Some(1));
    assert_eq!(r.status, "success");
    assert_eq!(r.operation, "select");
    assert_eq!(r.table, "users");
    assert_eq!(r.total, Some(1));
    assert_eq!(r.data.len(), 1);
    assert!(r.error.is_none());
    assert!(r.warnings.is_empty());
}

#[test]
fn response_ok_empty() {
    let r = DsqpResponse::ok_empty("metrics", "");
    assert_eq!(r.status, "success");
    assert!(r.data.is_empty());
    assert_eq!(r.total, None);
}

#[test]
fn response_err_carries_retryable_and_code() {
    let e = DsqpError::new(DsqpErrorCode::Timeout, "slow");
    let r = DsqpResponse::err("select", "t", e);
    assert_eq!(r.status, "error");
    assert_eq!(r.error.as_deref(), Some("slow"));
    assert_eq!(r.error_code, Some(DsqpErrorCode::Timeout));
    assert_eq!(r.retryable, Some(true));
}

#[test]
fn response_err_with_suggestion_propagates() {
    let sug = DsqpSuggestion {
        message: "m".into(),
        corrected_query: Some(json!({"x": 1})),
    };
    let e = DsqpError::with_suggestion(DsqpErrorCode::MetaWhyRequired, "need", sug);
    let r = DsqpResponse::err("update", "t", e);
    assert!(r.suggestion.is_some());
}

#[test]
fn response_err_simple() {
    let r = DsqpResponse::err_simple("select", "t", DsqpErrorCode::InvalidRequest, "bad");
    assert_eq!(r.status, "error");
    assert_eq!(r.error_code, Some(DsqpErrorCode::InvalidRequest));
    assert_eq!(r.retryable, Some(false));
}

#[test]
fn response_from_error_maps_codes() {
    // 覆盖 from_error 的每个 match arm
    let cases: Vec<(PksError, DsqpErrorCode)> = vec![
        (
            PksError::TableNotFound("x".into()),
            DsqpErrorCode::TableNotFound,
        ),
        (
            PksError::PermissionDenied("x".into()),
            DsqpErrorCode::ActionNotAllowed,
        ),
        (
            PksError::InvalidOperation("x".into()),
            DsqpErrorCode::OperationNotSupported,
        ),
        (
            PksError::ValidationError("x".into()),
            DsqpErrorCode::InvalidRequest,
        ),
        // 兜底分支
        (
            PksError::ConfigError("x".into()),
            DsqpErrorCode::EngineError,
        ),
    ];
    for (err, expect_code) in cases {
        let r = DsqpResponse::from_error("op", "t", &err);
        assert_eq!(r.status, "error");
        assert_eq!(r.error_code, Some(expect_code));
    }
}

// ---------------- response_builders.rs ----------------

#[test]
fn response_ok_with_pagination() {
    let r = DsqpResponse::ok_with_pagination("select", "t", vec![], Some(100), 2, 10);
    assert_eq!(r.status, "success");
    assert_eq!(r.page, Some(2));
    assert_eq!(r.page_size, Some(10));
}

#[test]
fn response_ok_with_warnings() {
    let w = DsqpWarning::result_truncated(5);
    let r = DsqpResponse::ok_with_warnings("select", "t", vec![], None, vec![w]);
    assert_eq!(r.status, "success");
    assert_eq!(r.warnings.len(), 1);
}

#[test]
fn response_dry_run_valid() {
    let r = DsqpResponse::dry_run_result(true, vec![], vec![], "test_table");
    assert_eq!(r.status, "success");
    assert_eq!(r.valid, Some(true));
    assert!(r.error.is_none());
    assert!(r.error_code.is_none());
}

#[test]
fn response_dry_run_invalid_empty_errors() {
    let r = DsqpResponse::dry_run_result(false, vec![], vec![], "test_table");
    assert_eq!(r.status, "error");
    assert_eq!(r.valid, Some(false));
    assert_eq!(r.error.as_deref(), Some("Validation failed"));
    assert_eq!(r.error_code, Some(DsqpErrorCode::InvalidRequest));
}

#[test]
fn response_dry_run_invalid_with_errors() {
    let errs: Vec<Value> = vec![
        json!({"issue": "bad field"}),
        json!({"issue": "missing"}),
        json!({"issue": "type"}),
    ];
    let r = DsqpResponse::dry_run_result(false, errs, vec![], "test_table");
    let msg = r.error.unwrap();
    assert!(msg.contains("3 errors")); // plural
    assert!(msg.contains("bad field"));
    assert!(msg.contains("missing"));
}

#[test]
fn response_dry_run_invalid_single_error_singular() {
    let errs: Vec<Value> = vec![json!({"issue": "solo"})];
    let r = DsqpResponse::dry_run_result(false, errs, vec![], "test_table");
    let msg = r.error.unwrap();
    assert!(msg.contains("1 error")); // 单数（无 's'）
    assert!(!msg.contains("1 errors"));
}

#[test]
fn response_dry_run_invalid_more_than_five_truncates() {
    // 6 条错误 > max_detail(5) → 触发 suffix "(…+1 more)"
    let errs: Vec<Value> = (0..6)
        .map(|i| json!({"issue": format!("e{}", i)}))
        .collect();
    let r = DsqpResponse::dry_run_result(false, errs, vec![], "test_table");
    let msg = r.error.unwrap();
    assert!(msg.contains("+1 more"));
    // 第 6 条详情不应出现（被截断）
    assert!(!msg.contains("e5"));
}

#[test]
fn response_dry_run_missing_issue_uses_placeholder() {
    // 错误对象无 issue 字段 → unwrap_or("?")
    let errs: Vec<Value> = vec![json!({"code": 1})];
    let r = DsqpResponse::dry_run_result(false, errs, vec![], "test_table");
    let msg = r.error.unwrap();
    assert!(msg.contains('?'));
}

#[test]
fn response_explain_result() {
    let plan = json!({"steps": ["scan", "filter"]});
    let r = DsqpResponse::explain_result("select", "t", plan.clone());
    assert_eq!(r.status, "success");
    assert_eq!(r.operation, "select");
    assert_eq!(r.explain.unwrap(), plan);
}

// ---------------- validate.rs ----------------

fn req(op: &str, json_body: &str) -> DsqpRequest {
    // 通过 JSON 构造请求（字段 serde default 自动补全）
    let base = if json_body.is_empty() {
        format!(r#"{{"operation":"{}"}}"#, op)
    } else {
        json_body.to_string()
    };
    serde_json::from_str(&base).expect("valid request json")
}

#[test]
fn validate_ok_simple_select() {
    let r = req("select", r#"{"operation":"select","table":"users"}"#);
    assert!(validate_request_default(&r).is_ok());
}

#[test]
fn validate_empty_table_rejected() {
    let r = req("select", r#"{"operation":"select","table":""}"#);
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_instance_ops_skip_table_check() {
    for op in [
        "metrics", "backup", "restore", "begin", "commit", "rollback",
    ] {
        let r = req(op, &format!(r#"{{"operation":"{}","table":""}}"#, op));
        // 这些操作不要求 table，但 backup/restore 需要 backup_path 校验：
        // 不提供 backup_path 时跳过路径校验 → Ok
        let res = validate_request_default(&r);
        assert!(res.is_ok(), "{} 应跳过 table 校验: {:?}", op, res);
    }
}

#[test]
fn validate_limit_zero_is_legal() {
    let r = req(
        "select",
        r#"{"operation":"select","table":"t","pagination":{"limit":0}}"#,
    );
    assert!(validate_request_default(&r).is_ok());
}

#[test]
fn validate_limit_exceeds_max_rejected() {
    let r = req(
        "select",
        r#"{"operation":"select","table":"t","pagination":{"limit":2000000}}"#,
    );
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::CapacityExceeded(_)));
}

#[test]
fn validate_limit_above_absolute_clamped_by_effective_max() {
    // 调用方传 max_limit=u64::MAX，但 effective_limit 被 ABSOLUTE_MAX_LIMIT 截断
    let r = req(
        "select",
        r#"{"operation":"select","table":"t","pagination":{"limit":999999}}"#,
    );
    // 常量演进：ABSOLUTE_MAX_LIMIT 1_000_000 → 100_000，999999 现超限应拒
    assert!(validate_request(&r, u64::MAX).is_err());
    // 但 limit 超过 ABSOLUTE_MAX_LIMIT 时，即使 max_limit=u64::MAX 也拒绝
    let r2 = req(
        "select",
        r#"{"operation":"select","table":"t","pagination":{"limit":2000000}}"#,
    );
    assert!(validate_request(&r2, u64::MAX).is_err());
}

#[test]
fn validate_offset_exceeds_absolute_rejected() {
    let r = req(
        "select",
        &format!(
            r#"{{"operation":"select","table":"t","pagination":{{"limit":10,"offset":{}}}}}"#,
            ABSOLUTE_MAX_LIMIT + 1
        ),
    );
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::CapacityExceeded(_)));
}

#[test]
fn validate_filters_with_underscore_and_dollar_skipped() {
    // _ / $ 前缀的 filter key 跳过深度校验
    let r = req(
        "select",
        r#"{"operation":"select","table":"t","filters":{"_meta":{"a":{"b":{"c":{"d":{"e":{"f":1}}}}}},"$op":{"x":{"y":{"z":{"w":{"v":1}}}}}}}"#,
    );
    assert!(validate_request_default(&r).is_ok());
}

#[test]
fn validate_filters_too_deep_rejected() {
    // 正常 key，嵌套 6 层 > max 4 → Err
    let r = req(
        "select",
        r#"{"operation":"select","table":"t","filters":{"name":{"a":{"b":{"c":{"d":{"e":{"f":1}}}}}}}}"#,
    );
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_aggregate_requires_spec() {
    let r = req("aggregate", r#"{"operation":"aggregate","table":"t"}"#);
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_aggregate_with_spec_ok() {
    let r = req(
        "aggregate",
        r#"{"operation":"aggregate","table":"t","aggregate":{"aggregates":[{"function":"count"}]}}"#,
    );
    assert!(validate_request_default(&r).is_ok());
}

#[test]
fn validate_data_too_large_rejected() {
    // 构造 > 16MB 的 data → CapacityExceeded
    let big = "x".repeat(17 * 1024 * 1024);
    let body = format!(
        r#"{{"operation":"insert","table":"t","data":{{"f":"{}"}}}}"#,
        big
    );
    let r: DsqpRequest = serde_json::from_str(&body).unwrap();
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::CapacityExceeded(_)));
}

#[test]
fn validate_backup_path_traversal_rejected() {
    for bad in ["../etc", "ok/../bad", "a/../../b"] {
        let r = req(
            "backup",
            &format!(
                r#"{{"operation":"backup","table":"","backup_path":"{}"}}"#,
                bad
            ),
        );
        let err = validate_request_default(&r).unwrap_err();
        assert!(
            matches!(err, PksError::ValidationError(_)),
            "应拒绝遍历路径 {}",
            bad
        );
    }
}

#[test]
fn validate_backup_path_null_byte_rejected() {
    let r: DsqpRequest =
        serde_json::from_str(r#"{"operation":"backup","table":"","backup_path":"ok\u0000bad"}"#)
            .unwrap();
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_backup_path_empty_rejected() {
    let r: DsqpRequest =
        serde_json::from_str(r#"{"operation":"backup","table":"","backup_path":""}"#).unwrap();
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_backup_path_absolute_rejected() {
    // 绝对路径：以 / 开头（Linux 形式）→ RootDir component
    let r: DsqpRequest =
        serde_json::from_str(r#"{"operation":"backup","table":"","backup_path":"/etc/passwd"}"#)
            .unwrap();
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_backup_path_drive_prefix_rejected() {
    // Windows 驱动器前缀 → Prefix component
    let r: DsqpRequest =
        serde_json::from_str(r#"{"operation":"backup","table":"","backup_path":"C:\\backup"}"#)
            .unwrap();
    let err = validate_request_default(&r).unwrap_err();
    assert!(matches!(err, PksError::ValidationError(_)));
}

#[test]
fn validate_backup_path_valid_relative_ok() {
    let r: DsqpRequest =
        serde_json::from_str(
            r#"{"operation":"backup","table":"","backup_path":"backups/snap.pksb"}"#,
        )
        .unwrap();
    // .pksb 扩展名硬化：合法相对路径需带扩展名
    assert!(validate_request_default(&r).is_ok());
}
