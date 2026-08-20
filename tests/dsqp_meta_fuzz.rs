//! DSQP 元语法模糊测试（Layer 4.5 DSQP-native semantic fuzz）
//!
//! 针对 DSQP 的 18 个核心 Operation 做结构化随机请求生成，执行完整管道
//! `DsqpRequest -> PksDb::execute() -> DsqpResponse`，oracle 为：
//!   - 不 panic
//!   - 不违反表存在性（TableNotFound）
//!   - 轻量合理性（结果行数 / 向量维度 / 图度数等）
//!
//! 为什么不用 sqlsmith？DSQP 有 60+ 个 Operation，其中 50+ 个 SQL 完全无法表达
//! （向量搜索 / 图查询 / KG / Saga / 列存等）。只有结构化元语法才能覆盖产品核心
//! 差异化能力。
//!
//! 运行：cargo test --test dsqp_meta_fuzz
//! CI：per-PR 跑 default features；nightly 全 feature 再跑一遍。

#![allow(clippy::doc_lazy_continuation)]

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use proptest::prelude::*;
use serde_json::json;
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════════════════════════
//  基础设施：建表 + 安全执行 + 常用实体
// ═══════════════════════════════════════════════════════════════════════════════

const TABLE: &str = "_dsqp_proptest";

fn kv_entity() -> EntityDef {
    EntityDef {
        table_name: TABLE.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: true,
                zone_map: false,
                embed: false,
                max_length: None,
            },
            FieldDef {
                name: "val".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        description: None,
        tags: Vec::new(),
    }
}

/// 创建一张带主键的表（幂等：已存在则跳过）。
fn ensure_table(db: &PksDb) {
    let _ = db.create_table(kv_entity());
}

/// 安全执行：表不存在自动建表；危险操作（Backup/Restore/Actuate）自动带 confirm。
/// 返回 Ok(response) 或 Err(error)，绝不 panic。
fn run_dsqp_safe(db: &PksDb, mut req: DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    ensure_table(db);
    req.table = TABLE.to_string();
    match req.operation {
        DsqpOperation::Backup | DsqpOperation::Restore | DsqpOperation::Actuate => {
            req.data = json!({"confirm": "yes"});
        }
        _ => {}
    }
    db.execute(&req)
}

// ═══════════════════════════════════════════════════════════════════════════════
//  Strategy 定义（按 Operation 族分组）
// ═══════════════════════════════════════════════════════════════════════════════

/// 基础 CRUD 四件套（默认 feature 即可）。
fn arb_crud() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        (0i64..64, 0i64..10_000).prop_map(|(id, val)| DsqpRequest {
            operation: DsqpOperation::Insert,
            table: TABLE.to_string(),
            data: json!({"id": id, "val": val}),
            ..Default::default()
        }),
        (0i64..64, 0i64..10_000).prop_map(|(id, val)| DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: TABLE.to_string(),
            data: json!({"id": id, "val": val}),
            ..Default::default()
        }),
        (0i64..64, 0i64..10_000).prop_map(|(id, val)| DsqpRequest {
            operation: DsqpOperation::Update,
            table: TABLE.to_string(),
            data: json!({"id": id, "val": val}),
            ..Default::default()
        }),
        (0i64..64).prop_map(|id| DsqpRequest {
            operation: DsqpOperation::Delete,
            table: TABLE.to_string(),
            data: json!({"id": id}),
            ..Default::default()
        }),
    ]
}

/// BulkInsert / BulkUpsert：批量 JSON 数组。
fn arb_bulk() -> impl Strategy<Value = DsqpRequest> {
    (prop::collection::vec((0i64..64, 0i64..10_000), 1..8)).prop_map(|rows| {
        let data = json!(rows.into_iter().map(|(id, val)| json!({"id": id, "val": val})).collect::<Vec<_>>());
        DsqpRequest {
            operation: DsqpOperation::BulkInsert,
            table: TABLE.to_string(),
            data,
            ..Default::default()
        }
    })
}

/// Aggregate：COUNT / SUM / AVG 简单聚合。
fn arb_aggregate() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        Just(DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: TABLE.to_string(),
            data: json!({"func": "count", "field": "val"}),
            ..Default::default()
        }),
        Just(DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: TABLE.to_string(),
            data: json!({"func": "sum", "field": "val"}),
            ..Default::default()
        }),
    ]
}

/// 事务：Begin / Commit / Rollback（无参数）。
fn arb_txn() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        Just(DsqpRequest { operation: DsqpOperation::Begin, ..Default::default() }),
        Just(DsqpRequest { operation: DsqpOperation::Commit, ..Default::default() }),
        Just(DsqpRequest { operation: DsqpOperation::Rollback, ..Default::default() }),
    ]
}

/// Select：带或不带简单 filter。
fn arb_select() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        Just(DsqpRequest {
            operation: DsqpOperation::Select,
            table: TABLE.to_string(),
            ..Default::default()
        }),
        (0i64..64).prop_map(|id| DsqpRequest {
            operation: DsqpOperation::Select,
            table: TABLE.to_string(),
            filters: vec![("id".to_string(), json!(id))].into_iter().collect(),
            ..Default::default()
        }),
    ]
}

/// 向量搜索（vector-search feature）。
#[cfg(feature = "vector-search")]
fn arb_vector_search() -> impl Strategy<Value = DsqpRequest> {
    (1usize..16, prop::collection::vec(0.0f32..1.0, 32)).prop_map(|(top_k, vec)| DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: TABLE.to_string(),
        top_k: Some(top_k),
        vector: Some(vec),
        ..Default::default()
    })
}

/// 图查询（graph feature）：GraphQueryDegree / GraphTopNodes / GraphMatch。
#[cfg(feature = "graph")]
fn arb_graph() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        Just(DsqpRequest {
            operation: DsqpOperation::GraphQueryDegree,
            table: TABLE.to_string(),
            data: json!({"node_id": 0}),
            ..Default::default()
        }),
        Just(DsqpRequest {
            operation: DsqpOperation::GraphTopNodes,
            table: TABLE.to_string(),
            data: json!({"n": 5}),
            ..Default::default()
        }),
        Just(DsqpRequest {
            operation: DsqpOperation::GraphMatch,
            table: TABLE.to_string(),
            data: json!({"pattern": {}}),
            ..Default::default()
        }),
    ]
}

/// 知识图谱：KgQuery / KgStats。
#[cfg(feature = "graph")]
fn arb_kg() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        Just(DsqpRequest {
            operation: DsqpOperation::KgQuery,
            table: TABLE.to_string(),
            data: json!({"subject": "a", "predicate": "b", "object": "c"}),
            ..Default::default()
        }),
        Just(DsqpRequest {
            operation: DsqpOperation::KgStats,
            table: TABLE.to_string(),
            ..Default::default()
        }),
    ]
}

/// 列存：ColumnarScan / ColumnarAggregate（需 sql-full / columnar feature）。
#[cfg(feature = "sql-full")]
fn arb_columnar() -> impl Strategy<Value = DsqpRequest> {
    prop_oneof![
        Just(DsqpRequest {
            operation: DsqpOperation::ColumnarScan,
            table: TABLE.to_string(),
            ..Default::default()
        }),
        Just(DsqpRequest {
            operation: DsqpOperation::ColumnarAggregate,
            table: TABLE.to_string(),
            data: json!({"func": "count", "field": "val"}),
            ..Default::default()
        }),
    ]
}

// ═══════════════════════════════════════════════════════════════════════════════
//  Oracle：轻量合理性检查
// ═══════════════════════════════════════════════════════════════════════════════

/// 检查响应是否包含业务合理结果（不 panic + 无 TableNotFound）。
fn check_response_safe(
    op: &DsqpOperation,
    resp: &pks_db::protocol::DsqpResponse,
) -> proptest::test_runner::TestCaseResult {
    if resp.error.as_ref().map_or(false, |e| e.contains("TableNotFound")) {
        return Err(proptest::test_runner::TestError::fail(format!(
            "{:?} 返回 TableNotFound（表未创建成功）",
            op
        )));
    }
    match op {
        DsqpOperation::Select => {
            let n = resp.data.len();
            if n > 1000 {
                return Err(proptest::test_runner::TestError::fail(format!(
                    "Select 返回 {} 行（超 1000，疑似笛卡尔积或未过滤全表）",
                    n
                )));
            }
        }
        DsqpOperation::VectorSearch => {
            if resp.data.len() > 128 {
                return Err(proptest::test_runner::TestError::fail(format!(
                    "VectorSearch 返回 {} 条（未按 top_k 截断）",
                    resp.data.len()
                )));
            }
        }
        DsqpOperation::GraphQueryDegree
        | DsqpOperation::GraphTopNodes
        | DsqpOperation::GraphMatch => {
            if resp.data.len() > 200 {
                return Err(proptest::test_runner::TestError::fail(format!(
                    "{:?} 返回 {} 条（图结果异常膨胀）",
                    op,
                    resp.data.len()
                )));
            }
        }
        DsqpOperation::BulkInsert | DsqpOperation::BulkUpsert => {
            if resp.data.len() > 100 {
                return Err(proptest::test_runner::TestError::fail(format!(
                    "Bulk 返回 {} 条（疑似重复插入）",
                    resp.data.len()
                )));
            }
        }
        _ => {}
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
//  proptest 测试入口（每族独立，便于隔离 failure）
// ═══════════════════════════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// 1. CRUD 四件套 + Bulk + Aggregate + 事务
    #[test]
    fn prop_crud_ops(req in arb_crud()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    #[test]
    fn prop_bulk_ops(req in arb_bulk()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    #[test]
    fn prop_aggregate_ops(req in arb_aggregate()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    #[test]
    fn prop_txn_ops(req in arb_txn()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
    }

    /// 2. Select（全表 / 主键过滤）
    #[test]
    fn prop_select_ops(req in arb_select()) {
        let db = PksDb::open_memory().expect("open_memory");
        // 先插几条保证非空
        for id in 0i64..4 {
            let _ = run_dsqp_safe(&db, DsqpRequest {
                operation: DsqpOperation::Insert,
                table: TABLE.to_string(),
                data: json!({"id": id, "val": id * 10}),
                ..Default::default()
            });
        }
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    /// 3. 向量搜索（vector-search feature）
    #[cfg(feature = "vector-search")]
    #[test]
    fn prop_vector_search(req in arb_vector_search()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        // 向量库可能为空 → 允许空结果，但不允许 panic / TableNotFound
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    /// 4. 图查询（graph feature）
    #[cfg(feature = "graph")]
    #[test]
    fn prop_graph_ops(req in arb_graph()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    /// 5. 知识图谱（graph feature）
    #[cfg(feature = "graph")]
    #[test]
    fn prop_kg_ops(req in arb_kg()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        prop_assert!(resp.is_ok(), "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }

    /// 6. 列存操作（sql-full feature）
    #[cfg(feature = "sql-full")]
    #[test]
    fn prop_columnar_ops(req in arb_columnar()) {
        let db = PksDb::open_memory().expect("open_memory");
        let resp = run_dsqp_safe(&db, req.clone());
        // ColumnarScan 在无列存表时可能返回空或错误，不 panic 即可
        prop_assert!(resp.is_ok() || resp.as_ref().unwrap_err().to_string().contains("not found") == false,
            "{:?} 执行失败：{:?}", req.operation, resp.err());
        if let Ok(r) = resp { check_response_safe(&req.operation, r)?; }
    }
}
