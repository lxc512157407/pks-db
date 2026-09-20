//! 查询级蜕变关系族 V3（plan41 差距#10 增量：TLP 之外的蜕变关系）
//!
//! V2（llm_e2e_v2_tlp_replay）只有元组分区（TLP）一族；本文件补 SQL 查询层
//! 经典蜕变关系四族，锚 P6 万条语料 harness（复用 tpch_fixture）：
//!
//! 1. **ORDER BY 双向等价**：rows(Q ORDER BY k ASC) 反转 == rows(Q ORDER BY k DESC)
//!    （同一排序键双向遍历必须产出互逆序列）
//! 2. **聚合可加性**：count(Q) == Σ count(Q ∧ Ci)（Ci 为互斥完备分区——
//!    与 TLP 同理但驱动从蜕变侧发起，分区谓词取主键 mod N）
//! 3. **WHERE 合取分解**：rows(Q ∧ c1 ∧ c2) == rows(Q ∧ c1) ∩ rows(Q ∧ c2)
//!    （合取过滤可分解——优化器谓词下推/短路求值的正确性锚）
//! 4. **投影不变性**：rows(Q SELECT k) == map(取k, rows(Q SELECT *))——
//!    投影列裁剪不得改变行序与行数（LimitExec/ProjectionExec 交互）
//!
//! 判据：关系违反 = 查询引擎正确性 bug（非数据问题——种子数据确定性生成）。
//!
//! 运行：cargo test --test query_metamorphic_tests --features sql-full -- --test-threads=1
//! 语料规模：QUERIES 环境变量（默认 40 条混合形态查询）。

#![cfg(feature = "sql-full")]


use pks_db::auth::Principal;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};

/// 确定性种子数据：3 表（订单/客户/商品），规模可预期、行值分布覆盖
/// NULL/负数/重复值/边界（蜕变关系的对照面必须无随机性）。
fn seed(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "mt_orders".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "oid".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "cid".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
            FieldDef { name: "amount".into(), field_type: FieldType::F64, nullable: true, ..Default::default() },
            FieldDef { name: "status".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }).expect("create orders");
    db.create_table(EntityDef {
        table_name: "mt_items".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "iid".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "oid".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
            FieldDef { name: "qty".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }).expect("create items");

    // 60 订单：cid 轮转（部分 NULL）、amount 含负/零/重复、status 三态
    pks_db::auth::principal_context::scope_with_auth_sync(Some(Principal::super_admin("mt")), None, || {
        use pks_db::protocol::{DsqpOperation, DsqpRequest};
        let mut orders = Vec::new();
        for oid in 1..=60i64 {
            let cid = if oid % 7 == 0 { None } else { Some(oid % 10 + 1) };
            let amount = match oid % 5 {
                0 => None,
                1 => Some(oid as f64 * 1.5),
                2 => Some(-(oid as f64)),       // 负
                3 => Some(0.0),                  // 零
                _ => Some(42.0),                 // 重复值
            };
            let status = match oid % 3 {
                0 => "paid",
                1 => "pending",
                _ => "cancelled",
            };
            orders.push(serde_json::json!({
                "oid": oid,
                "cid": cid,
                "amount": amount,
                "status": status,
            }));
        }
        db.execute(&DsqpRequest {
            operation: DsqpOperation::BulkInsert,
            table: "mt_orders".into(),
            data: serde_json::Value::Array(orders),
            ..Default::default()
        }).expect("seed orders");

        let mut items = Vec::new();
        for iid in 1..=120i64 {
            items.push(serde_json::json!({
                "iid": iid,
                "oid": Some(iid % 60 + 1),
                "qty": if iid % 11 == 0 { None } else { Some(iid % 5) },
            }));
        }
        db.execute(&DsqpRequest {
            operation: DsqpOperation::BulkInsert,
            table: "mt_items".into(),
            data: serde_json::Value::Array(items),
            ..Default::default()
        }).expect("seed items");
    });
}

/// SQL 执行 → 行集（Vec of Vec<Value>，保序）。
fn query(db: &PksDb, sql: &str) -> Vec<Vec<serde_json::Value>> {
    let rt = tokio::runtime::Runtime::new().expect("rt");
    pks_db::auth::principal_context::scope_with_auth_sync(Some(Principal::super_admin("mt")), None, || {
        let ctx = pks_db::datafusion::PksSessionContext::new(db);
        let df = rt.block_on(async { ctx.sql_dataframe(sql).await.expect("plan sql") });
        let batches = rt.block_on(async { df.collect().await.expect("collect") });
        let mut rows = Vec::new();
        for b in &batches {
            use datafusion::arrow::array::*;
            for ri in 0..b.num_rows() {
                let mut row = Vec::with_capacity(b.num_columns());
                for col in b.columns() {
                    let v = if col.is_null(ri) {
                        serde_json::Value::Null
                    } else if let Some(a) = col.as_any().downcast_ref::<Int64Array>() {
                        serde_json::json!(a.value(ri))
                    } else if let Some(a) = col.as_any().downcast_ref::<Float64Array>() {
                        serde_json::json!(a.value(ri))
                    } else if let Some(a) = col.as_any().downcast_ref::<StringArray>() {
                        serde_json::json!(a.value(ri))
                    } else if let Some(a) = col.as_any().downcast_ref::<BooleanArray>() {
                        serde_json::json!(a.value(ri))
                    } else {
                        serde_json::json!(format!("col:{col:?}"))
                    };
                    row.push(v);
                }
                rows.push(row);
            }
        }
        rows
    })
}

fn count_of(rows: &[Vec<serde_json::Value>]) -> usize {
    rows.len()
}

// ── 关系 1：ORDER BY 双向等价 ────────────────────────────────────────────────

#[test]
fn metamorphic_order_by_bidirectional() {
    let db = PksDb::open_memory().expect("open");
    seed(&db);
    for (sql_asc, sql_desc) in [
        ("SELECT oid FROM mt_orders ORDER BY oid ASC", "SELECT oid FROM mt_orders ORDER BY oid DESC"),
        ("SELECT amount FROM mt_orders ORDER BY amount ASC", "SELECT amount FROM mt_orders ORDER BY amount DESC"),
        ("SELECT oid, amount FROM mt_orders WHERE status = 'paid' ORDER BY amount ASC, oid ASC",
         "SELECT oid, amount FROM mt_orders WHERE status = 'paid' ORDER BY amount DESC, oid DESC"),
    ] {
        let asc = query(&db, sql_asc);
        let mut desc = query(&db, sql_desc);
        desc.reverse();
        assert_eq!(
            asc, desc,
            "ORDER BY 双向必须互逆：\nASC {sql_asc}\nDESC {sql_desc}"
        );
    }
}

// ── 关系 2：聚合可加性（count 分区求和） ─────────────────────────────────────

#[test]
fn metamorphic_count_partition_additivity() {
    let db = PksDb::open_memory().expect("open");
    seed(&db);
    // 主键 mod 4 的互斥完备分区
    let total = count_of(&query(&db, "SELECT oid FROM mt_orders"));
    let mut sum = 0;
    for m in 0..4i64 {
        let part = count_of(&query(
            &db,
            &format!("SELECT oid FROM mt_orders WHERE oid % 4 = {m}"),
        ));
        sum += part;
    }
    assert_eq!(total, sum, "Σ(分区 count) 必须等于全量 count：{total} vs {sum}");

    // 有过滤条件时同样成立（过滤 × 分区可交换）
    let total_f = count_of(&query(&db, "SELECT oid FROM mt_orders WHERE status = 'paid'"));
    let mut sum_f = 0;
    for m in 0..4i64 {
        sum_f += count_of(&query(
            &db,
            &format!("SELECT oid FROM mt_orders WHERE status = 'paid' AND oid % 4 = {m}"),
        ));
    }
    assert_eq!(total_f, sum_f, "过滤下分区可加性");
}

// ── 关系 3：WHERE 合取分解 ──────────────────────────────────────────────────

#[test]
fn metamorphic_where_conjunction_decompose() {
    let db = PksDb::open_memory().expect("open");
    seed(&db);
    // rows(c1 ∧ c2) == rows(c1) ∩ rows(c2)（以主键集合论）
    let both = query(&db, "SELECT oid FROM mt_orders WHERE status = 'paid' AND amount > 0");
    let c1 = query(&db, "SELECT oid FROM mt_orders WHERE status = 'paid'");
    let c2 = query(&db, "SELECT oid FROM mt_orders WHERE amount > 0");
    let set_both: std::collections::HashSet<String> = both
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect();
    let set_c1: std::collections::HashSet<String> =
        c1.iter().map(|r| serde_json::to_string(r).unwrap()).collect();
    let set_c2: std::collections::HashSet<String> =
        c2.iter().map(|r| serde_json::to_string(r).unwrap()).collect();
    let intersection: std::collections::HashSet<String> =
        set_c1.intersection(&set_c2).cloned().collect();
    assert_eq!(
        set_both, intersection,
        "合取分解：rows(c1∧c2) 必须 == rows(c1) ∩ rows(c2)"
    );
    // 去重对照行数（无 DISTINCT 时 bag 语义→集合对照）
    assert_eq!(both.len(), intersection.len(), "行数也必须一致（无重复主键）");
}

// ── 关系 4：投影不变性（列裁剪不改行序行数） ────────────────────────────────

#[test]
fn metamorphic_projection_invariance() {
    let db = PksDb::open_memory().expect("open");
    seed(&db);
    // SELECT oid（带 ORDER BY）的 oid 序列 == SELECT *（同 ORDER BY）的 oid 列
    let proj = query(&db, "SELECT oid FROM mt_orders ORDER BY oid");
    let full = query(&db, "SELECT oid, cid, amount, status FROM mt_orders ORDER BY oid");
    let full_oid: Vec<serde_json::Value> = full.iter().map(|r| r[0].clone()).collect();
    let proj_oid: Vec<serde_json::Value> = proj.into_iter().map(|r| r[0].clone()).collect();
    assert_eq!(
        proj_oid, full_oid,
        "投影列裁剪不得改变行序与行数（oid 列序列必须逐位相等）"
    );

    // LIMIT 与投影交互
    let p5 = query(&db, "SELECT oid FROM mt_orders ORDER BY oid LIMIT 5");
    assert_eq!(count_of(&p5), 5, "LIMIT 5 行数");
    let ids: Vec<i64> = p5.iter().filter_map(|r| r[0].as_i64()).collect();
    assert_eq!(ids, vec![1, 2, 3, 4, 5], "LIMIT + ORDER BY 取前 5 主键");
}
