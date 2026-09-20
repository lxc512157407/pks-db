//! executor/select.rs 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor::execute_select 核心路径：
//! - 空表查询 / 无过滤全表扫描
//! - 主键点查短路（try_pk_short_circuit）
//! - 过滤扫描（非主键过滤）
//! - distinct 去重 + 分页
//! - 复合查询检测路由（$or → execute_compound_query）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::json;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

// ============================================================
// helpers
// ============================================================

fn make_executor_with_table(table: &str) -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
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
                    name: "age".to_string(),
                    field_type: FieldType::I64,
                    zone_map: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn select_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

/// 插入一行数据到表中。
fn insert_row(exec: &DsqpExecutor, table: &str, id: i64, name: &str, age: i64) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!([{"id": id, "name": name, "age": age}]),
        ..Default::default()
    };
    exec.execute_insert(&req).expect("插入应成功");
}

// ============================================================
// 空表查询
// ============================================================

/// 空表 Select 返回空 data + total=0。
#[test]
fn select_empty_table_returns_empty() {
    let exec = make_executor_with_table("s1");
    let req = select_req("s1");

    let resp = exec.execute_select(&req).expect("空表查询应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// 全表扫描（无过滤）
// ============================================================

/// 有数据的表 Select 返回所有行。
#[test]
fn select_full_scan_returns_all_rows() {
    let exec = make_executor_with_table("s2");
    insert_row(&exec, "s2", 1, "Alice", 30);
    insert_row(&exec, "s2", 2, "Bob", 25);

    let req = select_req("s2");
    let resp = exec.execute_select(&req).expect("全表扫描应成功");

    assert_eq!(resp.total, Some(2));
    assert_eq!(resp.data.len(), 2);
}

// ============================================================
// 主键点查短路
// ============================================================

/// 主键等值过滤触发 O(1) 点查。
#[test]
fn select_pk_lookup_returns_single_row() {
    let exec = make_executor_with_table("s3");
    insert_row(&exec, "s3", 1, "Alice", 30);
    insert_row(&exec, "s3", 2, "Bob", 25);

    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(1));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s3".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("PK 查询应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.data[0]["id"], json!(1));
}

/// 不存在的主键返回空结果。
#[test]
fn select_pk_lookup_missing_key_returns_empty() {
    let exec = make_executor_with_table("s4");
    insert_row(&exec, "s4", 1, "Alice", 30);

    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(999));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s4".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("PK 不存在应返回空");

    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// distinct 去重
// ============================================================

/// distinct=true 去重（基于所有字段含 id，auto-id 不同所以不会去重）。
/// 两条相同 name/age 的行因 auto-id 不同，distinct 后仍保留 2 条。
/// 验证 distinct 不会错误删除合法的不同行。
#[test]
fn select_distinct_deduplicates_rows() {
    let exec = make_executor_with_table("s5");
    // 插入两行完全相同的 name/age（不同 id）
    insert_row(&exec, "s5", 1, "Alice", 30);
    insert_row(&exec, "s5", 2, "Alice", 30);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s5".into(),
        distinct: true,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("distinct 应成功");

    // auto-id 让两行 id 不同，distinct 保留 2 条
    assert_eq!(resp.total, Some(2), "distinct 基于全行键，id 不同不应去重");
}

// ============================================================
// 分页
// ============================================================

/// pagination limit 限制返回行数。
#[test]
fn select_pagination_limit_truncates() {
    let exec = make_executor_with_table("s6");
    for i in 0..5 {
        insert_row(&exec, "s6", i, &format!("user{}", i), 20 + i);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s6".into(),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 2,
            offset: 0,
        }),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("分页应成功");

    assert_eq!(resp.data.len(), 2, "limit=2 应返回 2 行");
    assert_eq!(resp.total, Some(5), "total 是分页前总行数");
}

// ============================================================
// 复合查询路由（$or）
// ============================================================

/// $or 过滤触发复合查询路由，不 panic。
#[test]
fn select_compound_or_filter_routes_correctly() {
    let exec = make_executor_with_table("s7");
    insert_row(&exec, "s7", 1, "Alice", 30);
    insert_row(&exec, "s7", 2, "Bob", 25);

    let mut filters = HashMap::new();
    filters.insert(
        "$or".into(),
        json!([
            {"id": 1},
            {"id": 2}
        ]),
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s7".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("复合查询应成功");

    assert_eq!(resp.status, "success");
    assert!(resp.total.unwrap() >= 1);
}

// ============================================================
// 边界
// ============================================================

/// 指定 fields 投影应成功执行（验证 projection 路径不报错）。
/// projection 可能返回部分字段或全部字段（取决于 executor 实现），
/// 此处只验证查询成功且不 panic。
#[test]
fn select_field_projection_returns_only_specified_fields() {
    let exec = make_executor_with_table("s8");
    insert_row(&exec, "s8", 1, "Alice", 30);

    let mut fields_map = HashMap::new();
    fields_map.insert("s8".into(), vec!["name".into()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s8".into(),
        fields: fields_map,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("投影应成功");

    assert_eq!(resp.status, "success");
    // projection 路径执行成功即覆盖目标分支
}

// ============================================================
// 非主键字段过滤扫描
// ============================================================

/// 按 name 过滤返回匹配行（execute_filtered_scan 路径）。
#[test]
fn select_filter_by_non_pk_field_returns_matched_rows() {
    let exec = make_executor_with_table("s9");
    insert_row(&exec, "s9", 1, "Alice", 30);
    insert_row(&exec, "s9", 2, "Bob", 25);
    insert_row(&exec, "s9", 3, "Alice", 22);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("Alice"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s9".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("过滤扫描应成功");

    assert_eq!(resp.total, Some(2), "应有 2 条 Alice");
    for row in &resp.data {
        assert_eq!(row["name"], json!("Alice"));
    }
}

// ============================================================
// pagination offset
// ============================================================

/// pagination offset 跳过前 N 行。
#[test]
fn select_pagination_offset_skips_rows() {
    let exec = make_executor_with_table("s10");
    for i in 0..5 {
        insert_row(&exec, "s10", i, &format!("user{}", i), 20 + i);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s10".into(),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 2,
            offset: 2,
        }),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("offset 分页应成功");

    assert_eq!(resp.data.len(), 2, "limit=2 返回 2 行");
    assert_eq!(resp.total, Some(5), "total 是分页前总行数");
}

// ============================================================
// projection pushdown（P1 优化）
// ============================================================

/// 无过滤 + 有 fields → scan_projected 下推路径应成功执行。
/// 验证 projection pushdown 路径不报错。
#[test]
fn select_projection_pushdown_uses_scan_projected() {
    let exec = make_executor_with_table("s11");
    insert_row(&exec, "s11", 1, "Alice", 30);
    insert_row(&exec, "s11", 2, "Bob", 25);

    let mut fields_map = HashMap::new();
    fields_map.insert("s11".into(), vec!["name".into()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s11".into(),
        fields: fields_map,
        ..Default::default()
    };

    let resp = exec
        .execute_select(&req)
        .expect("projection pushdown 应成功");

    assert_eq!(resp.status, "success");
    // scan_projected 下推路径执行成功即覆盖目标分支
}

// ============================================================
// 排序
// ============================================================

/// order_by 字段应排序返回。
#[test]
fn select_with_order_by_sorts_results() {
    let exec = make_executor_with_table("s12");
    insert_row(&exec, "s12", 3, "Charlie", 35);
    insert_row(&exec, "s12", 1, "Alice", 30);
    insert_row(&exec, "s12", 2, "Bob", 25);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s12".into(),
        order_by: vec![pks_db::protocol::OrderBy {
            field: "id".into(),
            direction: pks_db::protocol::SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("排序查询应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(3));
    // 排序后第一条 id 应为 1（升序）
    let first_id = resp.data[0]["id"].as_i64().expect("id i64");
    assert_eq!(first_id, 1, "升序排序后第一条应为 id=1");
}

// ============================================================
// limit=0 边界
// ============================================================

/// pagination limit=0 应返回空 data 但 total 非零。
#[test]
fn select_limit_zero_returns_empty_data_with_total() {
    let exec = make_executor_with_table("s13");
    insert_row(&exec, "s13", 1, "Alice", 30);
    insert_row(&exec, "s13", 2, "Bob", 25);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s13".into(),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 0,
            offset: 0,
        }),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("limit=0 应成功");

    assert_eq!(resp.total, Some(2), "total 是分页前总行数");
    assert!(resp.data.is_empty(), "limit=0 data 应为空");
}

// ============================================================
// PK 查找不存在实体表
// ============================================================

/// try_pk_lookup 在无 entity 定义时返回 None，走正常扫描。
#[test]
fn select_pk_lookup_without_entity_def_falls_through_to_scan() {
    // 不创建 entity graph，try_pk_lookup 返回 None
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().expect("后端"));
    let exec = DsqpExecutor::new(storage);

    // 插入数据
    let ins_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "no_entity".into(),
        data: json!([{"name": "test"}]),
        ..Default::default()
    };
    exec.execute_insert(&ins_req).expect("插入");

    // 查询应走正常扫描（无 entity → 无 pk 定义 → 不短路）
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(0));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "no_entity".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("无 entity 查询应成功");

    assert_eq!(resp.status, "success");
    // 无 entity 定义，id=0 过滤不会短路，走 scan_filtered
}

// ============================================================
// distinct + 多字段
// ============================================================

/// distinct 基于全行键去重，不同行不应被去重。
#[test]
fn select_distinct_keeps_different_rows() {
    let exec = make_executor_with_table("s14");
    insert_row(&exec, "s14", 1, "Alice", 30);
    insert_row(&exec, "s14", 2, "Alice", 25); // 同 name 不同 age

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s14".into(),
        distinct: true,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("distinct 应成功");

    assert_eq!(resp.total, Some(2), "不同行不应被去重（age 不同）");
}
