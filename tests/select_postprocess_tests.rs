#![allow(clippy::unnecessary_get_then_check)]
//! executor/select_postprocess.rs coverage tests
//!
//! 覆盖 apply_sorting / apply_pagination / apply_projection / apply_security_filter /
//! row_to_json / row_to_map / compact_value_opt_cmp / json_to_column_value
//!
//! 全部 pub(super)，通过 execute_select 间接覆盖（排序/分页/projection/security）。

use dashmap::DashMap;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest, SortDirection};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn make_executor_with_table(table: &str) -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        table.to_string(),
        EntityDef {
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
                FieldDef {
                    name: "score".to_string(),
                    field_type: FieldType::F64,
                    zone_map: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn insert_row(exec: &DsqpExecutor, table: &str, id: i64, name: &str, score: f64) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!([{"id": id, "name": name, "score": score}]),
        ..Default::default()
    };
    exec.execute_insert(&req).expect("插入应成功");
}

// ============================================================
// apply_sorting — 单字段升序
// ============================================================

/// 按 id 升序排序应返回有序结果。
#[test]
fn sorting_single_field_ascending() {
    let exec = make_executor_with_table("p1");
    insert_row(&exec, "p1", 3, "Charlie", 90.0);
    insert_row(&exec, "p1", 1, "Alice", 80.0);
    insert_row(&exec, "p1", 2, "Bob", 85.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p1".into(),
        order_by: vec![pks_db::protocol::OrderBy {
            field: "id".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("排序查询");

    assert_eq!(resp.total, Some(3));
    let ids: Vec<i64> = resp
        .data
        .iter()
        .map(|r| r["id"].as_i64().expect("id"))
        .collect();
    assert_eq!(ids, vec![1, 2, 3], "应升序排列");
}

// ============================================================
// apply_sorting — 单字段降序
// ============================================================

/// 按 score 降序排序。
#[test]
fn sorting_single_field_descending() {
    let exec = make_executor_with_table("p2");
    insert_row(&exec, "p2", 1, "Alice", 80.0);
    insert_row(&exec, "p2", 2, "Bob", 90.0);
    insert_row(&exec, "p2", 3, "Charlie", 85.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p2".into(),
        order_by: vec![pks_db::protocol::OrderBy {
            field: "score".into(),
            direction: SortDirection::Desc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("降序查询");

    assert_eq!(resp.total, Some(3));
    let first_score = resp.data[0]["score"].as_f64().expect("score");
    assert!(
        (first_score - 90.0).abs() < 0.001,
        "降序第一条应为最高分 90，实际：{}",
        first_score
    );
}

// ============================================================
// apply_sorting — 多字段排序
// ============================================================

/// 多字段排序：先按 score 降序，相同 score 按 id 升序。
#[test]
fn sorting_multi_field_composite_order() {
    let exec = make_executor_with_table("p3");
    insert_row(&exec, "p3", 1, "A", 80.0);
    insert_row(&exec, "p3", 3, "C", 80.0);
    insert_row(&exec, "p3", 2, "B", 90.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p3".into(),
        order_by: vec![
            pks_db::protocol::OrderBy {
                field: "score".into(),
                direction: SortDirection::Desc,
            
            nulls_first: None,},
            pks_db::protocol::OrderBy {
                field: "id".into(),
                direction: SortDirection::Asc,
            
            nulls_first: None,},
        ],
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("多字段排序");

    assert_eq!(resp.total, Some(3));
    // 第一条：score=90, id=2
    assert_eq!(resp.data[0]["id"], json!(2));
    // 第二条：score=80, id=1（相同 score 按 id 升序）
    assert_eq!(resp.data[1]["id"], json!(1));
    assert_eq!(resp.data[2]["id"], json!(3));
}

// ============================================================
// apply_sorting — 无 order_by 不排序
// ============================================================

/// 无 order_by 时返回自然顺序（不报错）。
#[test]
fn sorting_no_order_by_returns_natural_order() {
    let exec = make_executor_with_table("p4");
    insert_row(&exec, "p4", 1, "A", 50.0);
    insert_row(&exec, "p4", 2, "B", 60.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p4".into(),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("无排序查询");

    assert_eq!(resp.total, Some(2));
}

// ============================================================
// apply_pagination — offset + limit
// ============================================================

/// pagination offset 跳过 + limit 截断。
#[test]
fn pagination_offset_and_limit() {
    let exec = make_executor_with_table("p5");
    for i in 0..10 {
        insert_row(&exec, "p5", i, &format!("u{}", i), 50.0 + i as f64);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p5".into(),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 3,
            offset: 5,
        }),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("分页查询");

    assert_eq!(resp.data.len(), 3, "limit=3 返回 3 行");
    assert_eq!(resp.total, Some(10), "total 是分页前总数");
}

// ============================================================
// apply_pagination — 无 pagination 默认 max_limit
// ============================================================

/// 无 pagination 时应返回全部行（max_limit 默认）。
#[test]
fn pagination_none_returns_all() {
    let exec = make_executor_with_table("p6");
    insert_row(&exec, "p6", 1, "A", 50.0);
    insert_row(&exec, "p6", 2, "B", 60.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p6".into(),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("无分页查询");

    assert_eq!(resp.data.len(), 2, "无分页应返回全部");
}

// ============================================================
// apply_projection — 指定 fields
// ============================================================

/// 指定 fields 投影应只返回指定列（不报错）。
#[test]
fn projection_with_fields_succeeds() {
    let exec = make_executor_with_table("p7");
    insert_row(&exec, "p7", 1, "Alice", 80.0);

    let mut fields_map = HashMap::new();
    fields_map.insert("p7".into(), vec!["name".into()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p7".into(),
        fields: fields_map,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("投影查询");

    assert_eq!(resp.status, "success");
}

// ============================================================
// apply_security_filter — 无安全策略（is_empty）
// ============================================================

/// 无 FieldSecurity 时应返回所有字段（security filter 空路径）。
#[test]
fn security_filter_empty_returns_all_fields() {
    let exec = make_executor_with_table("p8");
    insert_row(&exec, "p8", 1, "Alice", 80.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p8".into(),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询");

    assert_eq!(resp.total, Some(1));
    // 无 FieldSecurity，所有字段应可见
    assert!(resp.data[0].get("name").is_some());
    assert!(resp.data[0].get("score").is_some());
}

// ============================================================
// compact_value_opt_cmp — None 值排序（间接覆盖）
// ============================================================

/// 含 null 字段的行排序不应 panic（None < Some 路径）。
#[test]
fn sorting_with_null_values_does_not_panic() {
    let exec = make_executor_with_table("p9");
    // 一行有 score，一行无 score（null）
    let req1 = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "p9".into(),
        data: json!([{"id": 1, "name": "with_score", "score": 80.0}]),
        ..Default::default()
    };
    exec.execute_insert(&req1).expect("insert 1");

    let req2 = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "p9".into(),
        data: json!([{"id": 2, "name": "no_score"}]),
        ..Default::default()
    };
    exec.execute_insert(&req2).expect("insert 2");

    // 按 score 排序，null 值行不应 panic
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p9".into(),
        order_by: vec![pks_db::protocol::OrderBy {
            field: "score".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("null 值排序");

    assert_eq!(resp.total, Some(2));
}

// ============================================================
// json_to_column_value — 间接覆盖（FilterOptimizer 路径）
// ============================================================

/// 带复杂过滤条件的查询应触发 json_to_column_value 转换路径。
#[test]
fn json_to_column_value_via_filter_comparison() {
    let exec = make_executor_with_table("p10");
    insert_row(&exec, "p10", 1, "A", 50.0);
    insert_row(&exec, "p10", 2, "B", 90.0);
    insert_row(&exec, "p10", 3, "C", 30.0);

    // 数字比较触发 json_to_column_value
    let mut filters = HashMap::new();
    filters.insert("score".into(), json!({"$gte": 50}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p10".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("过滤查询");

    assert_eq!(resp.total, Some(2), "score>=50 应有 2 条");
}

// ============================================================
// 端到端：排序 + 分页 + 投影组合
// ============================================================

/// 排序 + 分页 + 投影组合操作应正确执行。
#[test]
fn sort_plus_pagination_plus_projection_combined() {
    let exec = make_executor_with_table("p11");
    for i in 0..8 {
        insert_row(&exec, "p11", i, &format!("user{}", i), (i * 10) as f64);
    }

    let mut fields_map = HashMap::new();
    fields_map.insert("p11".into(), vec!["name".into(), "score".into()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p11".into(),
        order_by: vec![pks_db::protocol::OrderBy {
            field: "score".into(),
            direction: SortDirection::Desc,
        
            nulls_first: None,}],
        pagination: Some(pks_db::protocol::Pagination {
            limit: 2,
            offset: 0,
        }),
        fields: fields_map,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("组合查询");

    assert_eq!(resp.status, "success");
    // projection + 分页 + 排序组合路径执行成功即覆盖
}

// ============================================================
// apply_sorting — 字符串字段排序
// ============================================================

/// 字符串字段排序应按字典序排列。
#[test]
fn sorting_string_field_lexicographic() {
    let exec = make_executor_with_table("p12");
    insert_row(&exec, "p12", 1, "Charlie", 50.0);
    insert_row(&exec, "p12", 2, "Alice", 60.0);
    insert_row(&exec, "p12", 3, "Bob", 70.0);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "p12".into(),
        order_by: vec![pks_db::protocol::OrderBy {
            field: "name".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("字符串排序");

    assert_eq!(resp.data[0]["name"], json!("Alice"));
    assert_eq!(resp.data[1]["name"], json!("Bob"));
    assert_eq!(resp.data[2]["name"], json!("Charlie"));
}
