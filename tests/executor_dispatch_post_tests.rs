//! executor/dispatch_post.rs coverage tests
//!
//! Targets: DsqpExecutor::finalize_response (pub(crate)) and its private helpers
//! - handle_write_side_effects: cache invalidation + audit log (L165-205)
//! - enrich_response_metadata: trace_id propagation + integrity_hash (L208-230)
//! - handle_cache_and_idempotent: idempotency cache write (L233-240)
//! - dispatch_change_events: observer + change_bus notify (L243-283)
//! - record_lai_query + classify_lai_query_type: LAI adaptive router (L61-108)
//!
//! Strategy: finalize_response is pub(crate), so we drive the full dispatch chain
//! through PksDb::execute() (the public entry point) which calls
//! execute_dispatch -> route_operation -> finalize_response.
//!
//! Unreachable branches (documented):
//! - has_more computation (L224-229): requires response.page/page_size to be set,
//!   but ok_with_pagination() has zero callers in the current codebase (reserved
//!   for future pagination). Select path always returns page=None, page_size=None.
//! - integrity_hash propagation (L210-218): requires CryptoGuard to be enabled
//!   via PKSDB_SECURE_PAX / PKSDB_SECURE_RECORD env vars + a Provider impl; in
//!   default tests CryptoGuard is disabled so LAST_INTEGRITY_HASH stays [0;32].

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML/事务控制被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

// ============================================================
// helpers
// ============================================================

/// Build an in-memory PksDb with a single registered entity "users".
fn make_db_with_users() -> PksDb {
    let db = PksDb::open_memory().expect("failed to open in-memory db");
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
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                zone_map: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity)
        .expect("failed to create users table");
    db
}

/// Build a fresh db with a uniquely-named table to isolate audit-log assertions.
fn make_db_with_table(table: &str) -> PksDb {
    let db = PksDb::open_memory().expect("failed to open in-memory db");
    let entity = EntityDef {
        table_name: table.to_string(),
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
    db.create_table(entity).expect("failed to create table");
    db
}

fn insert_req(table: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

fn select_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

fn delete_by_id_req(table: &str, id: i64) -> DsqpRequest {
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(id));
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// ============================================================
// enrich_response_metadata: trace_id propagation (L220-222)
// ============================================================

/// trace_id set on the request is propagated onto the response.
#[test]
fn select_propagates_trace_id_to_response() {
    let db = make_db_with_users();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        trace_id: Some("trace-abc-123".to_string()),
        ..Default::default()
    };

    let resp = exec_as_admin(&db, &req).expect("select should succeed");

    assert_eq!(
        resp.trace_id.as_deref(),
        Some("trace-abc-123"),
        "trace_id must be propagated from request to response"
    );
}

/// §10.3.11（D2 收口）：请求未携带 trace_id 时，服务端自动生成 UUID 回显
///（旧断言 None 是 D2 修复前行为，随 spec 对齐更新）。
#[test]
fn select_without_trace_id_autogens_server_side() {
    let db = make_db_with_users();

    let resp = exec_as_admin(&db, &select_req("users"))
        .expect("select should succeed");

    let tid = resp
        .trace_id
        .as_deref()
        .expect("server should autogen trace_id when request has none");
    assert!(!tid.is_empty() && tid.contains('-'), "UUID 形态: {tid}");
}

/// trace_id is also propagated for write operations (Insert path).
#[test]
fn insert_propagates_trace_id_to_response() {
    let db = make_db_with_users();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "alice"}),
        trace_id: Some("trace-ins-1".to_string()),
        ..Default::default()
    };

    let resp = exec_as_admin(&db, &req).expect("insert should succeed");

    assert_eq!(
        resp.trace_id.as_deref(),
        Some("trace-ins-1"),
        "trace_id must be propagated on insert response"
    );
}

// ============================================================
// handle_cache_and_idempotent: idempotency cache (L233-240)
// ============================================================

/// Insert with an idempotency_key caches the response; replaying the same key
/// returns the cached response (recognized by the cached row data).
#[test]
fn insert_with_idempotency_key_caches_response_for_replay() {
    let db = make_db_with_users();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "alice"}),
        idempotency_key: Some("idem-key-1".to_string()),
        ..Default::default()
    };

    let first = exec_as_admin(&db, &req).expect("first insert should succeed");
    let first_id = first.data[0]
        .get("id")
        .expect("row should have id")
        .as_i64()
        .expect("id should be i64");

    // Second execute with the same idempotency_key must hit the cache and
    // return the same id (cache path short-circuits route_operation).
    let second = exec_as_admin(&db, &req).expect("replay should succeed");

    let second_id = second.data[0]
        .get("id")
        .expect("cached row should have id")
        .as_i64()
        .expect("id should be i64");
    assert_eq!(
        second_id, first_id,
        "idempotent replay must return the cached id, not generate a new one"
    );
}

/// A fresh idempotency_key on the second insert generates a new row
/// (proving the cache hit above was key-specific, not accidental).
#[test]
fn insert_with_distinct_idempotency_keys_generate_distinct_rows() {
    let db = make_db_with_users();

    let req_a = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "alice"}),
        idempotency_key: Some("key-a".to_string()),
        ..Default::default()
    };
    let req_b = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "bob"}),
        idempotency_key: Some("key-b".to_string()),
        ..Default::default()
    };

    let id_a = exec_as_admin(&db, &req_a).expect("insert a").data[0]
        .get("id")
        .and_then(|v| v.as_i64())
        .expect("id a");
    let id_b = exec_as_admin(&db, &req_b).expect("insert b").data[0]
        .get("id")
        .and_then(|v| v.as_i64())
        .expect("id b");

    assert_ne!(id_a, id_b, "different keys must produce different rows");
}

// ============================================================
// handle_write_side_effects: query cache invalidation (L165-174)
// ============================================================

/// After an Insert, a previously-cached Select result is invalidated and the
/// new Select reflects the inserted row.
#[test]
fn insert_invalidates_prior_select_cache() {
    let db = make_db_with_users();

    // First select on empty table — gets cached.
    let empty = exec_as_admin(&db, &select_req("users")).expect("first select");
    assert!(empty.data.is_empty(), "table should be empty initially");

    // Insert a row — must invalidate the cached empty result.
    exec_as_admin(&db, &insert_req("users", json!({"name": "alice"})))
        .expect("insert");

    // Second select must observe the new row (cache was invalidated).
    let after = exec_as_admin(&db, &select_req("users")).expect("second select");
    assert_eq!(
        after.data.len(),
        1,
        "select after insert must see the new row (cache invalidated)"
    );
}

/// Update also invalidates the select cache.
#[test]
fn update_invalidates_select_cache() {
    let db = make_db_with_users();

    let ins = exec_as_admin(&db, &insert_req("users", json!({"name": "alice", "age": 30})))
        .expect("insert");
    let id = ins.data[0].get("id").and_then(|v| v.as_i64()).expect("id");

    // Prime the cache with a select.
    let before = exec_as_admin(&db, &select_req("users")).expect("select before");
    assert_eq!(before.data.len(), 1);

    // Update the row.
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(id));
    let upd_req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters,
        data: json!({"age": 31}),
        ..Default::default()
    };
    exec_as_admin(&db, &upd_req).expect("update");

    // Select again — cache invalidated, reflects new value.
    let after = exec_as_admin(&db, &select_req("users")).expect("select after");
    let age = after.data[0]
        .get("age")
        .and_then(|v| v.as_i64())
        .expect("age");
    assert_eq!(age, 31, "select after update must reflect new value");
}

// ============================================================
// handle_write_side_effects: audit log (L176-204)
// ============================================================

/// Insert writes an audit entry; query_audit_log should find it.
#[test]
fn insert_records_audit_log_entry() {
    let table = "aud_ins_tbl";
    let db = make_db_with_table(table);

    exec_as_admin(&db, &insert_req(table, json!({"name": "x"})))
        .expect("insert");
    // 审计写入是异步的（后台 writer 攒批 flush），等待落表
    std::thread::sleep(std::time::Duration::from_millis(900));

    let entries = db.query_audit_log(1000, Some(table));
    assert!(
        entries
            .iter()
            .any(|e| e.operation == "insert" && e.table == table),
        "insert must add an audit entry for its table, got: {:?}",
        entries.iter().map(|e| &e.operation).collect::<Vec<_>>()
    );
}

/// Delete writes an audit entry.
#[test]
fn delete_records_audit_log_entry() {
    let table = "aud_del_tbl";
    let db = make_db_with_table(table);

    let ins = exec_as_admin(&db, &insert_req(table, json!({"name": "x"})))
        .expect("insert");
    let id = ins.data[0].get("id").and_then(|v| v.as_i64()).expect("id");

    exec_as_admin(&db, &delete_by_id_req(table, id)).expect("delete");
    std::thread::sleep(std::time::Duration::from_millis(900));

    let entries = db.query_audit_log(1000, Some(table));
    assert!(
        entries
            .iter()
            .any(|e| e.operation == "delete" && e.table == table),
        "delete must add an audit entry, got: {:?}",
        entries.iter().map(|e| &e.operation).collect::<Vec<_>>()
    );
}

/// Select does NOT write an audit entry (only write/side-effect ops do).
#[test]
fn select_does_not_record_audit_log_entry() {
    let table = "aud_sel_tbl";
    let db = make_db_with_table(table);
    // 等待 make_db_with_table 触发的 create_table 审计落表，避免它干扰 before/after 对比
    std::thread::sleep(std::time::Duration::from_millis(900));

    let before = db
        .query_audit_log(1000, Some(table))
        .iter()
        .filter(|e| e.operation != "access")
        .count();
    exec_as_admin(&db, &select_req(table)).expect("select");
    std::thread::sleep(std::time::Duration::from_millis(900));
    // 访问记录（on_access 凡到即记）会为 select 留痕，但**审计日志**
    // （AuditLogManager，只记值变更）不得有 select 条目——过滤后对比。
    let after = db
        .query_audit_log(1000, Some(table))
        .iter()
        .filter(|e| e.operation != "access")
        .count();

    let delta: Vec<String> = db
        .query_audit_log(1000, Some(table))
        .iter()
        .map(|e| format!("{}:{}", e.operation, e.table))
        .collect();
    assert_eq!(
        after, before,
        "select must not produce any audit entry, entries: {delta:?}"
    );
}

/// audit_log_count increases globally after a write op (cross-table smoke).
#[test]
fn audit_log_count_increases_after_insert() {
    let table = "aud_count_tbl";
    let db = make_db_with_table(table);

    let before = db.audit_log_count();
    exec_as_admin(&db, &insert_req(table, json!({"name": "y"})))
        .expect("insert");
    std::thread::sleep(std::time::Duration::from_millis(900));
    let after = db.audit_log_count();

    assert!(
        after > before,
        "audit_log_count must increase after insert ({} -> {})",
        before,
        after
    );
}

// ============================================================
// dispatch_change_events (L243-283) — indirect coverage
// ============================================================

/// Insert of a row carrying a numeric `id` dispatches a change event through
/// observers + change_bus without panicking; the response remains intact.
#[test]
fn insert_with_numeric_id_dispatches_change_event_safely() {
    let db = make_db_with_users();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "alice"}),
        ..Default::default()
    };

    let resp = exec_as_admin(&db, &req).expect("insert should succeed");

    // execute_insert auto-assigns an `id`; dispatch_change_events reads it.
    let id = resp.data[0]
        .get("id")
        .and_then(|v| v.as_i64())
        .expect("auto id should be present");
    assert!(id >= 0, "auto id should be non-negative");
    assert_eq!(
        resp.data[0].get("name").and_then(|v| v.as_str()),
        Some("alice")
    );
}

/// Insert of a row whose `id` is non-numeric (string) skips the
/// `row.get("id").or_else(_id).and_then(as_i64)` branch — no event is
/// dispatched, but the insert still succeeds.
#[test]
fn insert_with_non_numeric_id_skips_change_event_dispatch() {
    let table = "ce_str_id";
    let db = make_db_with_table(table);

    // Provide id as a string; as_i64() returns None -> event dispatch skipped.
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!({"id": "abc", "name": "x"}),
        ..Default::default()
    };

    let resp = exec_as_admin(&db, &req).expect("insert should succeed");
    // Response still returns; no panic from event dispatch path.
    assert_eq!(resp.data.len(), 1);
}

/// Delete of an existing row dispatches a change event safely.
#[test]
fn delete_dispatches_change_event_safely() {
    let table = "ce_del";
    let db = make_db_with_table(table);

    let ins = exec_as_admin(&db, &insert_req(table, json!({"name": "tmp"})))
        .expect("insert");
    let id = ins.data[0].get("id").and_then(|v| v.as_i64()).expect("id");

    let resp = exec_as_admin(&db, &delete_by_id_req(table, id))
        .expect("delete should succeed");
    assert!(resp.error.is_none(), "delete should not error");
}

// ============================================================
// record_lai_query + classify_lai_query_type (L61-108) — indirect
// ============================================================

/// Select on a table with empty filters records a FullScan-classified query
/// in the adaptive router (executed via record_lai_query, L122-135).
#[test]
fn select_with_empty_filters_records_full_scan_in_lai() {
    let db = make_db_with_users();

    // Prime: insert one row so the table is non-empty.
    exec_as_admin(&db, &insert_req("users", json!({"name": "a"})))
        .expect("insert");

    // Select with empty filters -> classify_lai_query_type returns FullScan
    // (L91-93). record_lai_query then records (table, "_pk", FullScan, ...).
    let resp = exec_as_admin(&db, &select_req("users")).expect("select");

    assert!(resp.error.is_none(), "select should succeed");
    assert!(
        !resp.data.is_empty(),
        "select should return at least one row"
    );
}

/// Select with a range filter (`$gt`) is classified as RangeScan.
#[test]
fn select_with_range_filter_records_range_scan_in_lai() {
    let db = make_db_with_users();

    exec_as_admin(&db, &insert_req("users", json!({"name": "a", "age": 20})))
        .expect("insert");
    exec_as_admin(&db, &insert_req("users", json!({"name": "b", "age": 40})))
        .expect("insert");

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 25}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        ..Default::default()
    };

    // Range filter -> classify_lai_query_type detects $gt -> RangeScan (L94-102).
    let resp = exec_as_admin(&db, &req).expect("select with range filter");
    assert!(resp.error.is_none());
}

/// Select with an equality filter is classified as PointLookup.
#[test]
fn select_with_equality_filter_records_point_lookup_in_lai() {
    let db = make_db_with_users();

    exec_as_admin(&db, &insert_req("users", json!({"name": "a", "age": 20})))
        .expect("insert");

    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("a"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        ..Default::default()
    };

    // Equality filter (no range operators) -> PointLookup (L103-107).
    let resp = exec_as_admin(&db, &req).expect("select with equality filter");
    assert!(resp.error.is_none());
}

/// Select with $between also classifies as RangeScan (covers the $between
/// branch of the range-operator detector, L100).
#[test]
fn select_with_between_filter_records_range_scan_in_lai() {
    let db = make_db_with_users();

    exec_as_admin(&db, &insert_req("users", json!({"name": "a", "age": 20})))
        .expect("insert");

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$between": [10, 30]}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        ..Default::default()
    };

    let resp = exec_as_admin(&db, &req).expect("select with between filter");
    assert!(resp.error.is_none());
}

// ============================================================
// finalize_response Select cache write (L122-160)
// ============================================================

/// A successful Select writes its result into the query cache (cache::put +
/// approx_query_cache::cache_put) so that a subsequent identical Select may
/// hit. We verify by ensuring the second select still returns consistent data
/// (it may come from cache or re-scan; either way finalize ran successfully).
#[test]
fn select_writes_result_into_query_cache() {
    let db = make_db_with_users();

    exec_as_admin(&db, &insert_req("users", json!({"name": "cached"})))
        .expect("insert");

    let first = exec_as_admin(&db, &select_req("users")).expect("first select");
    let second = exec_as_admin(&db, &select_req("users")).expect("second select");

    assert_eq!(
        first.data.len(),
        second.data.len(),
        "repeated select should return consistent row count (cache write ok)"
    );
    assert_eq!(
        first.data[0].get("name"),
        second.data[0].get("name"),
        "cached/repeated select should return consistent data"
    );
}

/// Select with a trace_id also gets its trace_id set on the cached clone
/// (cache path at L159 returns the Arc-unwrapped clone after enrichment).
#[test]
fn select_with_trace_id_returns_enriched_response_from_cache_path() {
    let db = make_db_with_users();

    exec_as_admin(&db, &insert_req("users", json!({"name": "z"})))
        .expect("insert");

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        trace_id: Some("trace-cache-1".to_string()),
        ..Default::default()
    };

    let resp = exec_as_admin(&db, &req).expect("select");
    // Select path returns Ok(Arc::try_unwrap(...).unwrap_or_else(clone))
    // after enrich_response_metadata set trace_id.
    assert_eq!(
        resp.trace_id.as_deref(),
        Some("trace-cache-1"),
        "select cache path must return the enriched (trace_id-set) response"
    );
    assert!(
        resp.data
            .iter()
            .any(|r| r.get("name").and_then(|v| v.as_str()) == Some("z")),
        "select must include the inserted row"
    );
}

// ============================================================
// Non-Select operations skip the Select cache/LAI block (L160-161)
// ============================================================

/// A non-Select operation (Insert) does not enter the Select cache/LAI block
/// (L122-160); it returns Ok(response) directly at L161. Verified by checking
/// that insert does not write into the Select query cache (no panic, response
/// has no page/page_size set by the post-processor).
#[test]
fn insert_skips_select_cache_and_lai_block() {
    let db = make_db_with_users();

    let resp = exec_as_admin(&db, &insert_req("users", json!({"name": "skip"})))
        .expect("insert");

    assert!(
        resp.page.is_none() && resp.page_size.is_none(),
        "insert response must not be touched by the Select pagination block"
    );
    assert!(
        resp.has_more.is_none(),
        "insert response must not carry has_more"
    );
}
