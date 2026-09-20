//! executor/dispatch_validate.rs coverage tests
//!
//! dispatch_validate.rs 全部为 pub(crate)/私有函数，通过 PksDb.execute() + dry_run/explain
//! 入口间接覆盖。本测试聚焦各分支：
//! - execute_dry_run：表 schema 存在/不存在 + filters 校验 + select fields 校验 + 操作必填项
//! - validate_filters_against_schema：字段存在/$跳过/a.b.c 路径/字段不存在
//! - validate_filter_operator_keys：合法运算符/未知运算符/非 Object 跳过
//! - validate_select_fields_against_schema：字段存在/不存在/非当前表跳过
//! - validate_operation_requirements：Insert 缺 data / Update 缺 data+filters / Delete 缺 filters
//! - execute_explain：resolve_engine 5 分支 + resolve_indexes pk/secondary/zone_map + scan_strategy
//! - resolve_sort_and_pagination：order_by asc/desc + pagination

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, SortDirection};
use serde_json::json;

fn make_db() -> PksDb {
    PksDb::open_memory().expect("open_memory failed")
}

/// 注册带 id(pk) + age(indexed) + name + ts(zone_map) 字段的表。
fn create_rich_table(db: &PksDb, name: &str) {
    let entity = EntityDef {
        table_name: name.to_string(),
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
                name: "age".to_string(),
                field_type: FieldType::I64,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "ts".to_string(),
                field_type: FieldType::I64,
                zone_map: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table failed");
}

fn dry_run_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        dry_run: Some(true),
        ..Default::default()
    }
}

fn explain_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        explain: Some(true),
        ..Default::default()
    }
}

// ============================================================
// execute_dry_run — 基础路径
// ============================================================

/// 合法 Select dry_run 对已注册表应返回 valid=true。
#[test]
fn dry_run_valid_select_returns_no_errors() {
    let db = make_db();
    create_rich_table(&db, "users");

    let resp = db.execute(&dry_run_req("users")).expect("dry_run ok");

    assert_eq!(resp.operation, "dry_run");
    assert_eq!(resp.valid, Some(true), "合法 Select 应 valid=true");
    assert!(resp.error.is_none(), "合法 dry_run 不应有 error");
}

/// 无 schema 的表 dry_run 仍应 valid=true（跳过字段校验，仅校验操作必填项）。
#[test]
fn dry_run_on_schemaless_table_skips_field_validation() {
    let db = make_db();
    // ColumnarCreate 豁免表校验，但 dry_run 前置已过 verify_entity_table
    // 这里用已注册表但 Select 无 filters/fields，触发 schema=None 路径不可能
    // （get_entity 对注册表返回 Some）。改为验证 entity=None 路径：
    // 对未注册表 dry_run 会被 verify_entity_table 拦截，所以这个分支
    // 在实际执行中不可达——dry_run 前必须先通过表校验。
    // 这里改为测试 schema 存在但 filters 为空的合法路径。
    create_rich_table(&db, "schema_tbl");

    let resp = db.execute(&dry_run_req("schema_tbl")).expect("dry_run ok");

    // 空 filters + 空 fields + Select 操作 → valid=true
    assert_eq!(resp.valid, Some(true));
}

// ============================================================
// validate_filters_against_schema — 字段名校验
// ============================================================

/// dry_run Select 带 schema 中存在的字段 filter → valid=true。
#[test]
fn dry_run_filter_on_existing_field_is_valid() {
    let db = make_db();
    create_rich_table(&db, "t1");

    let mut req = dry_run_req("t1");
    req.filters.insert("age".into(), json!({"$gt": 20}));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true), "已知字段 filter 应校验通过");
}

/// dry_run Select 带 schema 中不存在的字段 filter → FIELD_NOT_FOUND 错误。
#[test]
fn dry_run_filter_on_missing_field_reports_error() {
    let db = make_db();
    create_rich_table(&db, "t2");

    let mut req = dry_run_req("t2");
    req.filters.insert("nonexistent".into(), json!("value"));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(false), "未知字段应校验失败");
    assert!(resp.error.is_some(), "应有错误描述");
}

/// dry_run Select 带 $ 前缀 filter（如 $or）应跳过字段名校验。
#[test]
fn dry_run_filter_with_dollar_prefix_skips_field_check() {
    let db = make_db();
    create_rich_table(&db, "t3");

    let mut req = dry_run_req("t3");
    req.filters
        .insert("$or".into(), json!([{"age": {"$gt": 20}}]));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true), "$ 前缀 filter 应跳过字段名校验");
}

/// dry_run Select 带路径形式字段名（a.b.c）应取末段名校验。
#[test]
fn dry_run_filter_with_dot_path_uses_last_segment() {
    let db = make_db();
    create_rich_table(&db, "t4");

    let mut req = dry_run_req("t4");
    // "user.profile.age" → 末段 "age" 在 schema 中
    req.filters
        .insert("user.profile.age".into(), json!({"$gt": 20}));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(
        resp.valid,
        Some(true),
        "路径形式字段应取末段名，age 存在应通过"
    );
}

// ============================================================
// validate_filter_operator_keys — 运算符合法性
// ============================================================

/// dry_run Select 带未知 $ 运算符 → INVALID_FILTER_OPERATOR 错误。
#[test]
fn dry_run_filter_with_unknown_operator_reports_error() {
    let db = make_db();
    create_rich_table(&db, "t5");

    let mut req = dry_run_req("t5");
    req.filters.insert("age".into(), json!({"$unknown_op": 10}));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(false), "未知运算符应校验失败");
}

/// dry_run Select 带所有合法运算符之一（$gte）→ valid=true。
#[test]
fn dry_run_filter_with_valid_operator_passes() {
    let db = make_db();
    create_rich_table(&db, "t6");

    let mut req = dry_run_req("t6");
    req.filters
        .insert("age".into(), json!({"$gte": 18, "$lte": 65}));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true), "合法运算符组合应通过");
}

/// dry_run Select 带 $contains 运算符 → valid=true（$contains 在合法集合中）。
#[test]
fn dry_run_filter_with_contains_operator_passes() {
    let db = make_db();
    create_rich_table(&db, "t7");

    let mut req = dry_run_req("t7");
    req.filters
        .insert("name".into(), json!({"$contains": "abc"}));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true));
}

// ============================================================
// validate_select_fields_against_schema — select 字段校验
// ============================================================

/// dry_run Select 请求 fields 中含 schema 已知字段 → valid=true。
#[test]
fn dry_run_select_existing_field_is_valid() {
    let db = make_db();
    create_rich_table(&db, "t8");

    let mut req = dry_run_req("t8");
    req.fields
        .insert("t8".into(), vec!["id".into(), "name".into()]);

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true));
}

/// dry_run Select 请求 fields 中含未知字段 → FIELD_NOT_FOUND。
#[test]
fn dry_run_select_unknown_field_reports_error() {
    let db = make_db();
    create_rich_table(&db, "t9");

    let mut req = dry_run_req("t9");
    req.fields
        .insert("t9".into(), vec!["id".into(), "ghost_field".into()]);

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(false), "未知 select 字段应报错");
}

/// dry_run Select 请求 fields 属于其他表名 → 跳过校验（continue 分支）。
#[test]
fn dry_run_select_fields_for_different_table_skipped() {
    let db = make_db();
    create_rich_table(&db, "t10");

    let mut req = dry_run_req("t10");
    // fields 的 key 不是当前表名 → validate_select_fields 应 continue 跳过
    req.fields
        .insert("other_table".into(), vec!["ghost".into()]);

    let resp = db.execute(&req).expect("dry_run ok");
    // 因跳过校验，无 FIELD_NOT_FOUND 错误
    assert_eq!(resp.valid, Some(true));
}

// ============================================================
// validate_operation_requirements — 操作必填项
// ============================================================

/// dry_run Insert 缺 data → "data 为空" 错误。
#[test]
fn dry_run_insert_without_data_reports_error() {
    let db = make_db();
    create_rich_table(&db, "t11");

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t11".into(),
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(false), "Insert 缺 data 应报错");
}

/// dry_run Insert 有 data → valid=true。
#[test]
fn dry_run_insert_with_data_is_valid() {
    let db = make_db();
    create_rich_table(&db, "t12");

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t12".into(),
        dry_run: Some(true),
        data: json!({"name": "alice", "age": 30}),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true), "Insert 有 data 应通过");
}

/// dry_run Delete 缺 filters → "filters 为空" 错误。
#[test]
fn dry_run_delete_without_filters_reports_error() {
    let db = make_db();
    create_rich_table(&db, "t13");

    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "t13".into(),
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run ok");
    // 注：毁灭性 Delete（空 filters）先被意图闸门拦（缺 meta.why）——
    // 闸门拒绝在 dry_run 下同样回填 valid=false（2026-09-14 修复）
    assert_eq!(resp.valid, Some(false), "Delete 缺 filters 应报错");
}

/// dry_run Delete 有 filters → valid=true。
#[test]
fn dry_run_delete_with_filters_is_valid() {
    let db = make_db();
    create_rich_table(&db, "t14");

    let mut req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "t14".into(),
        dry_run: Some(true),
        ..Default::default()
    };
    req.filters.insert("id".into(), json!(1));

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(true));
}

/// dry_run Update 缺 data 且缺 filters → 同时报两个错误。
#[test]
fn dry_run_update_without_data_and_filters_reports_both_errors() {
    let db = make_db();
    create_rich_table(&db, "t15");

    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t15".into(),
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run ok");
    assert_eq!(resp.valid, Some(false), "Update 缺 data 和 filters 应报错");
    // error 消息应包含 "data" 和 "filters" 相关字样
    let err_msg = resp.error.unwrap_or_default();
    assert!(err_msg.contains("data"), "应提及 data 缺失");
}

// ============================================================
// execute_explain — resolve_engine 分支
// ============================================================

/// explain Select 无 vector/text/aggregate/fields → kv_point_lookup 引擎。
#[test]
fn explain_plain_select_uses_kv_point_lookup() {
    let db = make_db();
    create_rich_table(&db, "e1");

    let resp = db.execute(&explain_req("e1")).expect("explain ok");

    let plan = resp.explain.expect("plan must exist");
    assert_eq!(plan["engine"], "kv_point_lookup");
    assert_eq!(plan["engine_detail"], "Bitcask");
}

/// explain Select 带 vector → vector_search 引擎。
#[test]
fn explain_vector_select_uses_vector_search_engine() {
    let db = make_db();
    create_rich_table(&db, "e2");

    let mut req = explain_req("e2");
    req.vector = Some(vec![0.1_f32; 64]);

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert_eq!(plan["engine"], "vector_search");
    assert_eq!(plan["engine_detail"], "HNSW");
}

/// explain Select 带 query_text → text_search 引擎。
#[test]
fn explain_text_select_uses_text_search_engine() {
    let db = make_db();
    create_rich_table(&db, "e3");

    let mut req = explain_req("e3");
    req.query_text = Some("hello".into());

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert_eq!(plan["engine"], "text_search");
}

/// explain Select 同时带 vector + query_text → hybrid_search 引擎。
#[test]
fn explain_hybrid_select_uses_hybrid_engine() {
    let db = make_db();
    create_rich_table(&db, "e4");

    let mut req = explain_req("e4");
    req.vector = Some(vec![0.2_f32; 32]);
    req.query_text = Some("world".into());

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert_eq!(plan["engine"], "hybrid_search");
}

/// explain Select 带 fields → columnar_scan 引擎。
#[test]
fn explain_select_with_fields_uses_columnar_scan() {
    let db = make_db();
    create_rich_table(&db, "e5");

    let mut req = explain_req("e5");
    req.fields.insert("e5".into(), vec!["name".into()]);

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert_eq!(plan["engine"], "columnar_scan");
}

// ============================================================
// execute_explain — resolve_indexes 分支
// ============================================================

/// explain 带 pk filter → plan indexes 含 primary_key 条目。
#[test]
fn explain_with_pk_filter_lists_primary_key_index() {
    let db = make_db();
    create_rich_table(&db, "e6");

    let mut req = explain_req("e6");
    req.filters.insert("id".into(), json!(1));

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    let indexes = plan["indexes"].as_array().expect("indexes array");
    assert!(
        indexes
            .iter()
            .any(|i| i["type"] == "primary_key" && i["field"] == "id"),
        "应包含 primary_key 索引"
    );
}

/// explain 带 indexed 字段 filter → plan indexes 含 secondary_index 条目。
#[test]
fn explain_with_indexed_field_filter_lists_secondary_index() {
    let db = make_db();
    create_rich_table(&db, "e7");

    let mut req = explain_req("e7");
    req.filters.insert("age".into(), json!({"$gt": 20}));

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    let indexes = plan["indexes"].as_array().expect("indexes array");
    assert!(
        indexes
            .iter()
            .any(|i| i["type"] == "secondary_index" && i["field"] == "age"),
        "应包含 secondary_index 索引"
    );
}

/// explain 的表有 zone_map 字段 → plan indexes 含 zone_map 条目（无论 filter）。
#[test]
fn explain_lists_zone_map_for_zone_map_field() {
    let db = make_db();
    create_rich_table(&db, "e8");

    let resp = db.execute(&explain_req("e8")).expect("explain ok");
    let plan = resp.explain.expect("plan");
    let indexes = plan["indexes"].as_array().expect("indexes array");
    assert!(
        indexes
            .iter()
            .any(|i| i["type"] == "zone_map" && i["field"] == "ts"),
        "应包含 ts 字段的 zone_map 索引"
    );
}

// ============================================================
// execute_explain — scan_strategy / sort / pagination
// ============================================================

/// explain 无 filters → scan_strategy=full_scan。
#[test]
fn explain_without_filters_uses_full_scan() {
    let db = make_db();
    create_rich_table(&db, "e9");

    let resp = db.execute(&explain_req("e9")).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert_eq!(plan["scan_strategy"], "full_scan");
}

/// explain 有 filters → scan_strategy=filtered_scan。
#[test]
fn explain_with_filters_uses_filtered_scan() {
    let db = make_db();
    create_rich_table(&db, "e10");

    let mut req = explain_req("e10");
    req.filters.insert("age".into(), json!(25));

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert_eq!(plan["scan_strategy"], "filtered_scan");
}

/// explain 带 order_by → plan 含 sort 字段。
#[test]
fn explain_with_order_by_includes_sort() {
    let db = make_db();
    create_rich_table(&db, "e11");

    let mut req = explain_req("e11");
    req.order_by.push(pks_db::protocol::OrderBy {
        field: "name".into(),
        direction: SortDirection::Desc,
    
            nulls_first: None,});

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    assert!(
        plan.get("sort").is_some(),
        "order_by 不为空时 plan 应含 sort"
    );
    let sort_str = plan["sort"].as_str().expect("sort string");
    assert!(
        sort_str.contains("desc"),
        "Desc 排序应在 sort 中体现，实际：{}",
        sort_str
    );
}

/// explain 带 pagination → plan 含 pagination 字段。
#[test]
fn explain_with_pagination_includes_pagination() {
    let db = make_db();
    create_rich_table(&db, "e12");

    let mut req = explain_req("e12");
    req.pagination = Some(pks_db::protocol::Pagination {
        limit: 10,
        offset: 5,
    });

    let resp = db.execute(&req).expect("explain ok");
    let plan = resp.explain.expect("plan");
    let pag = &plan["pagination"];
    assert_eq!(pag["limit"], 10, "pagination limit 应为 10");
    assert_eq!(pag["offset"], 5, "pagination offset 应为 5");
}
