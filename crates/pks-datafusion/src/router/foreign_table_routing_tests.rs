//! foreign_table_routing_tests（自 router.rs 内联块外置，内容 1:1）。

#![cfg(test)]
use super::*;
use crate::entity::{EntityDef, FieldDef, FieldType};
use datafusion::arrow::array::{Int64Array, RecordBatch};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::catalog::TableProvider;
use datafusion::datasource::MemTable;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// 构造一个含 2 行数据的 MemTable（schema: id Int64, val Utf8）。
fn make_mem_table() -> Arc<dyn TableProvider> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("val", DataType::Utf8, true),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from(vec![1, 2])),
            Arc::new(datafusion::arrow::array::StringArray::from(vec!["a", "b"])),
        ],
    )
    .unwrap();
    Arc::new(MemTable::try_new(schema, vec![vec![batch]]).unwrap())
}

#[tokio::test]
async fn route_unlocalized_external_to_datafusion() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 注册**未本地化**外部表（MemTable）
    router
        .ctx
        .register_mem_external_table("ext_data", make_mem_table(), false)
        .expect("register_mem");

    // 查询未本地化外部表 → 必须走 DataFusion 路径
    let result = router.execute("SELECT * FROM ext_data").await.unwrap();
    match result {
        RouteResult::DataFusion(batches) => {
            // 验证数据正确返回（2 行）
            let total: usize = batches.iter().map(|b| b.num_rows()).sum();
            assert_eq!(total, 2, "应从 MemTable 返回 2 行");
        }
        RouteResult::Dsqp(_) => panic!("未本地化外部表不应走 DSQP 路径"),
        RouteResult::DataFusionCacheHit(_) => panic!("首次查询不应命中缓存"),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

#[tokio::test]
async fn route_localized_external_to_dsqp() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));

    // 在 PKS 本地建同名表 + 插入 1 行
    db.create_table(EntityDef {
        table_name: "ext_data".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("create_table");

    let mut data = HashMap::new();
    data.insert("id".to_string(), json!(1));
    data.insert("val".to_string(), json!("local"));
    db.storage().insert("ext_data", 1, data).expect("insert");

    let router = PksSqlRouter::new(Arc::clone(&db));

    // 注册**已本地化**外部表（MemTable 有 2 行，但本地 PKS 表只有 1 行）
    router
        .ctx
        .register_mem_external_table("ext_data", make_mem_table(), true)
        .expect("register_mem");

    // 查询已本地化外部表 → 应走 DSQP 路径（查 PKS 本地数据）。
    // 裸列投影：`*` 通配自 2026-09-15 契约变更（proj_has_nonsimple_expr）起
    // 判复杂交 DataFusion——本测试验证 localized 路由决策，非投影形态。
    let result = router
        .execute("SELECT id, val FROM ext_data WHERE id = 1")
        .await
        .unwrap();
    match result {
        RouteResult::Dsqp(resp) => {
            // DSQP 返回的是 PKS 本地数据（1 行，val="local"），不是 MemTable 的 2 行
            assert_eq!(resp.data.len(), 1, "DSQP 应返回本地 PKS 表的 1 行");
        }
        RouteResult::DataFusion(_) => panic!("已本地化外部表应走 DSQP 快路径"),
        RouteResult::DataFusionCacheHit(_) => panic!("首次查询不应命中缓存"),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

#[tokio::test]
async fn route_pure_local_table_to_dsqp() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));

    // 纯本地表（不注册为外部表）
    db.create_table(EntityDef {
        table_name: "local_tbl".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("create_table");

    let mut data = HashMap::new();
    data.insert("id".to_string(), json!(42));
    db.storage().insert("local_tbl", 42, data).expect("insert");

    let router = PksSqlRouter::new(Arc::clone(&db));

    // 查询纯本地表 → DSQP（简单查询 + PK 等值）。
    // 裸列投影：`*` 通配自 2026-09-15 契约变更起判复杂交 DataFusion。
    let result = router
        .execute("SELECT id FROM local_tbl WHERE id = 42")
        .await
        .unwrap();
    match result {
        RouteResult::Dsqp(resp) => {
            assert_eq!(resp.data.len(), 1, "应返回 1 行");
        }
        RouteResult::DataFusion(_) => panic!("纯本地表简单查询应走 DSQP 路径"),
        RouteResult::DataFusionCacheHit(_) => panic!("首次查询不应命中缓存"),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

#[tokio::test]
async fn route_localized_flag_checked_correctly() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 注册外部表
    router
        .ctx
        .register_mem_external_table("ext_tbl", make_mem_table(), false)
        .expect("register_mem");

    // 初始状态：未本地化
    assert!(!router.ctx.is_foreign_table("nonexistent"));
    assert!(router.ctx.is_foreign_table("ext_tbl"));

    // 获取元数据句柄，修改 localized 标志
    let meta = router.ctx.get_foreign_table_meta("ext_tbl").unwrap();
    assert!(!meta.read().unwrap().localized, "初始应为未本地化");

    meta.write().unwrap().localized = true;
    assert!(meta.read().unwrap().localized, "修改后应为已本地化");
}

// 注：原 extract_sql_pattern_folds_string_literals 测试已随 495d077b〔sha 验伪 2026-09-18〕
// 删除 extract_sql_pattern() 一并移除——AST 缓存键已改为原始 SQL 全文
// （修复同形不同值 SQL 串值复放），字面量折叠语义不复存在。

/// DuckDB SLT sweep（2026-09-07）三刀回归：QUALIFY 曾被判"简单查询"走 DSQP
/// 转译、子句被静默丢弃（返回未过滤全表）。修复后必须交 DataFusion
/// （DF55 原生支持 QUALIFY）执行。
#[tokio::test]
async fn qualify_routes_to_datafusion() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(EntityDef {
        table_name: "qt".into(),
        fields: vec![
            FieldDef {
                name: "b".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "c".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("create_table");
    let router = PksSqlRouter::new(Arc::clone(&db));
    // 绕过权限门的直写（与同模块既有测试同款）：权限/RLS 行为不在本回归范围
    let storage = db.storage();
    let row = |b: &str, c: i64| {
        let mut d = HashMap::new();
        d.insert("b".to_string(), json!(b));
        d.insert("c".to_string(), json!(c));
        d
    };
    storage.insert("qt", 1, row("A", 1)).expect("insert");
    storage.insert("qt", 2, row("A", 2)).expect("insert");
    storage.insert("qt", 3, row("B", 1)).expect("insert");
    storage.insert("qt", 4, row("B", 2)).expect("insert");

    // QUALIFY row_number()=1 只留每组第一行（2 行）；若走 DSQP 会返回 4 行
    let result = router
        .execute("SELECT * FROM qt QUALIFY row_number() OVER (PARTITION BY b ORDER BY c) = 1")
        .await
        .expect("qualify query");
    let n = match &result {
        RouteResult::DataFusion(batches) => batches.iter().map(|b| b.num_rows()).sum::<usize>(),
        RouteResult::DataFusionCacheHit(batches) => {
            batches.iter().map(|b| b.num_rows()).sum::<usize>()
        }
        RouteResult::Dsqp(_) => panic!("QUALIFY 必须走 DataFusion，不能走 DSQP 转译"),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    assert_eq!(n, 2, "QUALIFY 过滤后应为 2 行，got {n}");
}

/// DuckDB SLT eq_ineq_join 8 条 mismatch 回归：DROP TABLE 后 DF catalog 的
/// stale PksTableProvider 未摘除，同名 CREATE 后 register_all 的 table_exist
/// 幂等守卫跳过重注册 → SELECT * 读到旧 schema（2 列而非 3 列）。
#[tokio::test]
async fn drop_table_then_recreate_selects_new_schema() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    let mk = |cols: &str| format!("CREATE TABLE t_drop_recreate ({cols})");
    router.execute(&mk("a INTEGER, b INTEGER")).await.expect("create v1");
    // 直写（权限门不在回归范围，与同模块既有测试同款）
    let mut v1 = HashMap::new();
    v1.insert("a".to_string(), json!(11));
    v1.insert("b".to_string(), json!(1));
    db.storage().insert("t_drop_recreate", 11, v1).expect("insert v1");
    // DF 侧先扫一次，让 stale provider 落进 catalog（复现前提）
    router.execute("SELECT * FROM t_drop_recreate").await.expect("scan v1");

    router.execute("DROP TABLE t_drop_recreate").await.expect("drop");
    router
        .execute(&mk("a INTEGER, b INTEGER, str VARCHAR"))
        .await
        .expect("create v2");
    let mut v2 = HashMap::new();
    v2.insert("a".to_string(), json!(11));
    v2.insert("b".to_string(), json!(1));
    v2.insert("str".to_string(), json!("a"));
    db.storage().insert("t_drop_recreate", 11, v2).expect("insert v2");

    // 修复后：DROP 摘除 stale 注册 → v2 的 3 列可见
    let result = router
        .execute("SELECT * FROM t_drop_recreate")
        .await
        .expect("scan v2");
    match &result {
        RouteResult::DataFusion(batches) => {
            let n_cols = batches.first().map(|b| b.num_columns()).unwrap_or(0);
            assert_eq!(n_cols, 3, "重建后 SELECT * 应见 3 列（新 schema），got {n_cols}");
        }
        RouteResult::DataFusionCacheHit(batches) => {
            let n_cols = batches.first().map(|b| b.num_columns()).unwrap_or(0);
            assert_eq!(n_cols, 3, "缓存命中路径也应见 3 列，got {n_cols}");
        }
        RouteResult::Dsqp(resp) => {
            // 系统列 _pks_uid/_pks_owner 由 SELECT * 语义过滤（hidden/UID 规则），
            // 用户列必须齐 3 个：a/b/str
            let row = resp.data.first().expect("DSQP 应返回 1 行");
            for col in ["a", "b", "str"] {
                assert!(row.contains_key(col), "DSQP 路径缺列 {col}，实际行: {row:?}");
            }
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}
