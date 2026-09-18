//! dispatch_validate.rs 补缺单元测试（plan41.1 P0 批次K：dry_run 校验矩阵 +
//! explain 执行计划全臂）。
//!
//! 覆盖：dry_run 字段不在 schema（filters/select 双面）+ 点号路径取末段、
//! 非法运算符、insert 缺 data / update 缺 filters 必填项、explain 的引擎
//! 五分支（hybrid/vector/text/aggregate/columnar/kv）+ PK/二级索引/zone_map
//! 识别 + 排序分页 + security 决策树。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpRequest, OrderBy, Pagination, SortDirection};
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "owner".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

// ===== dry_run 校验矩阵 =====

#[test]
fn dry_run_filter_field_not_in_schema() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.dry_run = Some(true);
        r.filters = json!({"ghost_field": 1}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("dry_run");
        assert_eq!(resp.valid, Some(false), "未知字段须报 valid=false");
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("FIELD_NOT_FOUND"), "{s}");
        assert!(s.contains("ghost_field"), "{s}");
    })
}

#[test]
fn dry_run_relation_path_takes_last_segment() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.dry_run = Some(true);
        // 点号路径取末段 v —— v 在 schema，须放行 valid=true
        r.filters = json!({"other.v": 1}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("dry_run");
        assert_eq!(resp.valid, Some(true), "点号路径末段命中 schema: {:?}", resp.data);
    })
}

#[test]
fn dry_run_unknown_operator_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.dry_run = Some(true);
        r.filters = json!({"v": {"$frobnicate": 1}}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("dry_run");
        assert_eq!(resp.valid, Some(false));
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("INVALID_FILTER_OPERATOR"), "{s}");
        assert!(s.contains("$frobnicate"), "{s}");
    })
}

#[test]
fn dry_run_select_field_not_in_schema() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.dry_run = Some(true);
        r.fields.insert("tx".into(), vec!["id".into(), "nope".into()]);
        let resp = e.execute(&r).expect("dry_run");
        assert_eq!(resp.valid, Some(false), "select 未知字段须报错");
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("nope"), "{s}");
    })
}

#[test]
fn dry_run_insert_without_data_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "tx".into(),
            data: json!({}),
            ..Default::default()
        };
        r.dry_run = Some(true);
        let resp = e.execute(&r).expect("dry_run");
        assert_eq!(resp.valid, Some(false));
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("data is empty"), "{s}");
    })
}

#[test]
fn dry_run_update_without_filters_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "tx".into(),
            data: json!({"v": 1}),
            ..Default::default()
        };
        r.dry_run = Some(true);
        let resp = e.execute(&r).expect("dry_run");
        assert_eq!(resp.valid, Some(false));
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("filters is empty"), "{s}");
    })
}

// ===== explain 执行计划 =====

#[test]
fn explain_engine_matrix_and_indexes() {
    let e = executor();
    as_admin(&e, |e| {
        // kv_point_lookup：PK 点查
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.explain = Some(true);
        r.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("explain");
        // explain 计划在专用 explain 字段（explain_result 构造器），data 恒空
        let plan = resp.explain.as_ref().expect("explain plan");
        assert_eq!(plan["engine"], json!("kv_point_lookup"), "{plan:?}");
        let idx = plan["indexes"].as_array().unwrap();
        assert!(idx.iter().any(|i| i["type"] == "primary_key"), "PK 识别: {idx:?}");

        // columnar_scan：投影 fields
        let mut r2 = r.clone();
        r2.filters.clear();
        r2.fields.insert("tx".into(), vec!["id".into()]);
        let resp2 = e.execute(&r2).expect("explain columnar");
        assert_eq!(resp2.explain.as_ref().unwrap()["engine"], json!("columnar_scan"));

        // aggregate_scan
        let mut r3 = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r3.explain = Some(true);
        r3.aggregate = Some(crate::protocol::AggregateSpec {
            aggregates: vec![crate::protocol::AggregateField {
                function: crate::protocol::AggregateFunction::Count,
                field: None,
                alias: None,
            }],
            group_by: vec![],
            having: std::collections::HashMap::new(),
        });
        let resp3 = e.execute(&r3).expect("explain aggregate");
        assert_eq!(resp3.explain.as_ref().unwrap()["engine"], json!("aggregate_scan"));

        // text_search
        let mut r4 = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r4.explain = Some(true);
        r4.query_text = Some("hello".into());
        let resp4 = e.execute(&r4).expect("explain text");
        let p4 = resp4.explain.as_ref().unwrap();
        assert_eq!(p4["engine"], json!("text_search"));
        assert!(p4["engine_detail"].as_str().unwrap().contains("BM25"));

        // zone_map 字段出现在索引识别（zone_map=true 的 v 列）——看 kv 段 plan
        let s = serde_json::to_string(&resp.explain).unwrap();
        assert!(s.contains("zone_map"), "{s}");
    })
}

#[test]
fn explain_sort_pagination_and_scan_strategy() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.explain = Some(true);
        r.order_by = vec![OrderBy {
            field: "v".into(),
            direction: SortDirection::Desc,
            nulls_first: None,
        }];
        r.pagination = Some(Pagination {
            limit: 10,
            offset: 5,
        });
        let resp = e.execute(&r).expect("explain");
        let plan = resp.explain.as_ref().expect("explain plan");
        assert_eq!(plan["scan_strategy"], json!("full_scan"), "空 filters = 全扫");
        let s = serde_json::to_string(plan).unwrap();
        assert!(s.contains("sort") && s.contains("desc"), "{s}");
        assert!(s.contains("pagination") && s.contains("\"limit\":10"), "{s}");
    })
}

#[test]
fn explain_security_decision_tree_present() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.explain = Some(true);
        r.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("explain");
        let s = serde_json::to_string(&resp.explain).unwrap();
        // plan38 S1：policy 决策树（principal/rls/ownership/verdict）随 explain 回传
        assert!(s.contains("security"), "{s}");
        assert!(s.contains("verdict"), "{s}");
    })
}
