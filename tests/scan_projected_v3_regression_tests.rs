//! 回归测试：scan_projected V3 格式丢弃 bug + String 列范围过滤。
//!
//! 根因一（存储层，已修）：`deserialize_row_projected_opt` 无 FORMAT_V3 分支，
//! schema-aware 写入（有注册 schema 时 `serialize_row_safe` 常态路径）的行在
//! 投影扫描中被 `_ => None` 静默丢弃 → `scan_projected` 恒返回 0 行 →
//! DataFusion 带投影的 SELECT 查不到任何数据（COUNT(*) 正常，因其无投影）。
//!
//! 根因二（provider 层，已修）：`supports_filters_pushdown` 对字符串列的范围
//! 算子声明 Exact，但存储层 `parse_numeric_op` 无法把日期字符串解析为 f64 →
//! 降级 Eq(Null) → 0 行。修复：非数值列范围算子返回 Unsupported 交 DataFusion 兜底。
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::PksDb;
use pks_db::datafusion::PksSessionContext;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

fn lineitem_mini_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem_proj_test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "l_orderkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "l_quantity".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "l_extendedprice".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "l_returnflag".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_shipdate".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn total_rows(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> usize {
    batches.iter().map(|b| b.num_rows()).sum()
}

/// 场景：schema-aware V3 写入 + 投影 SELECT + String 范围过滤（TPC-H Q1 模式）。
#[tokio::test]
async fn scan_projected_v3_and_string_range_filter() {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(lineitem_mini_entity()).expect("create table");

    // RBAC 拒绝匿名 DML（fail-closed），嵌入式基准/工具同 ffi.rs 模式用 super_admin scope
    let admin = Principal::super_admin("bench-embedded");
    scope_principal(Some(admin), async {
        for i in 0..5i64 {
            let year = 1992 + i;
            let month = i + 1;
            let resp = db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "lineitem_proj_test".into(),
                data: json!({
                    "l_orderkey": i,
                    "l_quantity": format!("{}.00", 10 + i * 5),
                    "l_extendedprice": format!("{}.{:02}", 1000 + i * 100, i * 10),
                    "l_returnflag": if i % 2 == 0 { "N" } else { "R" },
                    "l_shipdate": format!("{year}-0{month}-15"),
                }),
                ..Default::default()
            });
            let resp = resp.expect("insert failed");
            assert_eq!(resp.status, "success", "insert {} failed: {:?}", i, resp.error);
        }
    })
    .await;

    // 存储层：scan 与 scan_projected 必须返回同一批行（V3 投影解码回归）
    let all = db.storage().scan("lineitem_proj_test").expect("scan");
    assert_eq!(all.len(), 5, "全表扫描应返回 5 行");
    let names: Vec<String> = ["l_orderkey", "l_quantity", "l_extendedprice", "l_returnflag", "l_shipdate"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let proj = db
        .storage()
        .scan_projected("lineitem_proj_test", &names)
        .expect("scan_projected all");
    assert_eq!(proj.len(), 5, "投影扫描（全字段）应返回 5 行");
    let one = db
        .storage()
        .scan_projected("lineitem_proj_test", &["l_orderkey".to_string()])
        .expect("scan_projected one");
    assert_eq!(one.len(), 5, "投影扫描（单字段）应返回 5 行");

    let ctx = PksSessionContext::new(&db);

    // DataFusion：带投影的 SELECT（此前因 V3 投影丢弃恒 0 行）
    let batches = ctx
        .sql("SELECT l_orderkey FROM lineitem_proj_test")
        .await
        .expect("select col failed");
    assert_eq!(total_rows(&batches), 5, "SELECT 单列应返回 5 行");

    // String 列范围过滤（日期字符串，TPC-H Q1 的 l_shipdate <= '1998-09-02' 模式）
    let batches = ctx
        .sql("SELECT l_orderkey FROM lineitem_proj_test WHERE l_shipdate <= '1998-09-02'")
        .await
        .expect("filtered scan failed");
    assert_eq!(
        total_rows(&batches),
        5,
        "String 范围过滤应返回全部 5 行（日期 1992-1996 < 1998）"
    );

    // 反向范围过滤：只匹配 1992/1993 开头的前两行
    let batches = ctx
        .sql("SELECT l_orderkey FROM lineitem_proj_test WHERE l_shipdate < '1994-01-01'")
        .await
        .expect("filtered scan failed");
    assert_eq!(total_rows(&batches), 2, "l_shipdate < 1994-01-01 应返回 2 行");

    // GROUP BY（TPC-H Q1 形态）
    let batches = ctx
        .sql(
            "SELECT l_returnflag, COUNT(*) AS cnt FROM lineitem_proj_test \
             WHERE l_shipdate <= '1998-09-02' GROUP BY l_returnflag",
        )
        .await
        .expect("groupby failed");
    assert_eq!(total_rows(&batches), 2, "GROUP BY l_returnflag 应返回 2 组（N/R）");

    // Decimal 范围过滤（数值列可安全下推存储层）
    let batches = ctx
        .sql("SELECT l_orderkey FROM lineitem_proj_test WHERE l_quantity < 30.0")
        .await
        .expect("decimal filter failed");
    assert_eq!(total_rows(&batches), 4, "l_quantity < 30.0 应返回 4 行（qty=10/15/20/25）");
}
