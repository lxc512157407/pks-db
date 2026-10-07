//! Decimal 全链路集成测试（plan28 W8）
//!
//! 覆盖（对应方案验收门）：
//! 1. 混合形态写入（"250"/"250.00"/数字/null）→ scan_columns 断言 ChunkColumn::Decimal128 与值
//! 2. 落盘重载 roundtrip（PAX v2 文件 + CV tag 5 + TypedColumn::Decimal128 重载）
//! 3. DataFusion SQL 查询值级断言（SUM/AVG/eq/gt/lt/ORDER BY）
//! 4. 脏值置 null（parse 失败不静默 0.00）
//! 5. zone map 数值语义（Decimal128 min/max 数值比较 + as_f64 scale 感知）
//! 6. 行路径/列路径交叉验证（get_compact canonical 字符串）
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::StorageBackend;
use pks_db::storage::pks_backend::ChunkColumn;
use pks_db::PksDb;
use serde_json::json;

fn decimal_entity() -> EntityDef {
    EntityDef {
        table_name: "dec_e2e".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "d_id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "d_amount".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "d_rate".into(),
                field_type: FieldType::Decimal {
                    precision: 7,
                    scale: 4,
                },
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 批量插入（DSQP Insert，super_admin scope）并断言成功。
/// scope_principal 的 future 必须 await——不 await 时插入静默不执行。
async fn insert_rows_async(db: &PksDb, rows: &[serde_json::Value]) {
    scope_principal(Some(Principal::super_admin("dec-e2e")), async {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "dec_e2e".into(),
                data: json!(rows),
                ..Default::default()
            })
            .expect("insert req");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
    })
    .await;
}

/// 同步测试用包装（不能在 tokio 测试里用——嵌套 block_on 会 panic）
fn insert_rows(db: &PksDb, rows: &[serde_json::Value]) {
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    rt.block_on(insert_rows_async(db, rows));
}

fn seed_rows() -> Vec<serde_json::Value> {
    vec![
        json!({"d_id": 1, "d_amount": "250.00", "d_rate": "0.0250"}),
        json!({"d_id": 2, "d_amount": "250",     "d_rate": "0.05"}),   // 无小数位形态
        json!({"d_id": 3, "d_amount": null,       "d_rate": "1.0000"}), // amount null
        json!({"d_id": 4, "d_amount": "-100.50",  "d_rate": null}),     // rate null + 负数
        json!({"d_id": 5, "d_amount": 99999.99,   "d_rate": "0.1234"}), // JSON Number 形态
    ]
}

fn fresh_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(decimal_entity()).expect("create table");
    db
}


/// ChunkColumn 未实现 Debug——用变体名辅助 panic 信息
fn chunk_variant_name(c: &ChunkColumn) -> &'static str {
    match c {
        ChunkColumn::I64 { .. } => "I64",
        ChunkColumn::U64 { .. } => "U64",
        ChunkColumn::F64 { .. } => "F64",
        ChunkColumn::Bool { .. } => "Bool",
        ChunkColumn::VarStr { .. } => "VarStr",
        ChunkColumn::Compact(_) => "Compact",
        ChunkColumn::Decimal128 { .. } => "Decimal128",
        // plan32 G0 零拷贝共享变体：语义与同名 owned 变体一致
        ChunkColumn::SharedI64 { .. } => "SharedI64",
        ChunkColumn::SharedF64 { .. } => "SharedF64",
        ChunkColumn::SharedBool { .. } => "SharedBool",
        ChunkColumn::SharedVarStr { .. } => "SharedVarStr",
        ChunkColumn::SharedDecimal128 { .. } => "SharedDecimal128",
    }
}

/// 1+2：混合形态写入 → scan_columns 列直出 ChunkColumn::Decimal128 + 值断言 + canonical 字符串
#[test]
fn decimal_scan_columns_native_i128() {
    let db = fresh_db();
    insert_rows(&db, &seed_rows());

    let chunks = db
        .storage()
        .scan_columns("dec_e2e", &["d_id".to_string(), "d_amount".to_string(), "d_rate".to_string()])
        .expect("scan_columns");
    let total: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total, 5, "5 行");

    let chunk = &chunks[0];
    // d_amount → Decimal128 / scale 2
    let amt_idx = chunk.field_names.iter().position(|n| n == "d_amount").unwrap();
    match &chunk.columns[amt_idx] {
        ChunkColumn::Decimal128 {
            values,
            scale,
            nulls,
        } => {
            assert_eq!(*scale, 2);
            assert_eq!(values.len(), 5);
            // 行序按 d_id 1..5（写入顺序）；"250" 与 "250.00" 归一到同一 unscaled 值
            assert_eq!(*values, vec![25000, 25000, 0, -10050, 9999999]);
            assert_eq!(nulls.to_vec(), vec![false, false, true, false, false]);
            // canonical 字符串出口（get_compact）
            assert_eq!(chunk.columns[amt_idx].get_compact(3).to_string(), "-100.50");
            assert!(matches!(
                chunk.columns[amt_idx].get_compact(2),
                pks_db::storage::pks_backend::CompactValue::Null
            ));
        }
        other => panic!("d_amount 应为 Decimal128，实际变体 {}", chunk_variant_name(other)),
    }
    // d_rate → Decimal128 / scale 4（0.05 尾零补齐）
    let rate_idx = chunk.field_names.iter().position(|n| n == "d_rate").unwrap();
    match &chunk.columns[rate_idx] {
        ChunkColumn::Decimal128 { values, scale, .. } => {
            assert_eq!(*scale, 4);
            assert_eq!(*values, vec![250, 500, 10000, 0, 1234]);
        }
        other => panic!("d_rate 应为 Decimal128，实际变体 {}", chunk_variant_name(other)),
    }
}

/// 3：DataFusion SQL 值级断言
#[tokio::test]
async fn decimal_sql_value_level() {
    let db = fresh_db();
    insert_rows_async(&db, &seed_rows()).await;

    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    // eq："250" 与 "250.00" 数值等价 → 2 行
    let batches = ctx
        .sql("SELECT d_id FROM dec_e2e WHERE d_amount = 250.00")
        .await
        .expect("eq");
    assert_eq!(batches.iter().map(|b| b.num_rows()).sum::<usize>(), 2);

    // gt：250.00 / 250.00 / 99999.99 → 3 行（null 不参与比较）
    let batches = ctx
        .sql("SELECT d_id FROM dec_e2e WHERE d_amount > 100")
        .await
        .expect("gt");
    assert_eq!(batches.iter().map(|b| b.num_rows()).sum::<usize>(), 3);

    // lt：-100.50 → 1 行（负数语义）
    let batches = ctx
        .sql("SELECT d_id FROM dec_e2e WHERE d_amount < 0")
        .await
        .expect("lt");
    assert_eq!(batches.iter().map(|b| b.num_rows()).sum::<usize>(), 1);

    // SUM：250+250-100.50+99999.99 = 100399.49（null 跳过）。
    // Decimal128 列的 SUM 保持 Decimal128（unscaled @ scale 2 → 10039949）
    let batches = ctx
        .sql("SELECT SUM(d_amount) FROM dec_e2e")
        .await
        .expect("sum");
    let sums: Vec<i128> = batches
        .iter()
        .flat_map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Decimal128Array>()
                .expect("SUM 走 Decimal128")
                .iter()
                .flatten()
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(sums, vec![10039949], "SUM unscaled@scale2 = 100399.49");

    // ORDER BY DESC：首行 99999.99（d_id=5）
    let batches = ctx
        .sql("SELECT d_id, d_amount FROM dec_e2e ORDER BY d_amount DESC NULLS LAST LIMIT 1")
        .await
        .expect("order");
    let ids: Vec<i64> = batches
        .iter()
        .flat_map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .unwrap()
                .iter()
                .flatten()
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(ids, vec![5]);

    // AVG（验收门补项）：100399.49/4 = 25099.8725（unscaled @ scale 2+2 扩档）
    let batches = ctx
        .sql("SELECT AVG(d_amount) FROM dec_e2e")
        .await
        .expect("avg");
    let avg = batches
        .iter()
        .flat_map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Decimal128Array>()
                .expect("AVG 走 Decimal128")
                .iter()
                .flatten()
                .map(|v| (v, b.column(0).data_type().clone()))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let (raw, dt) = &avg[0];
    let out_scale = match dt {
        datafusion::arrow::datatypes::DataType::Decimal128(_, s) => s,
        other => panic!("AVG 输出须为 Decimal128，实际 {other:?}"),
    };
    // DataFusion AVG 输出 scale 会扩档（通常 scale+2 或更高）；按实际 scale
    // 换算回真实值断言（100399.49/4 = 25099.8725 精确）
    let actual = *raw as f64 / 10_f64.powi(*out_scale as i32);
    assert!(
        (actual - 25099.8725).abs() < 1e-6,
        "AVG = {actual}（scale {out_scale}），期望 25099.8725"
    );

    // IN：值级等价语义。注意（探针实测 2026-08-22，纯 DataFusion + 原生 arrow
    // Decimal128Array 复现，与 pks-db 无关）：f64 字面量 99999.99 在 DF 的
    // f64→Decimal cast 中被截断（99999.9899... → unscaled 9999998），故数字
    // 形态 IN 只命中精确可表示的 250（PKS 与裸 DF 逐位一致 = parity）；
    // 字符串字面量走精确 parse，三行全命中。
    let batches = ctx
        .sql("SELECT d_id FROM dec_e2e WHERE d_amount IN (250, 99999.99) ORDER BY d_id")
        .await
        .expect("in");
    let ids: Vec<i64> = batches
        .iter()
        .flat_map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .unwrap()
                .iter()
                .flatten()
                .collect::<Vec<_>>()
        })
        .collect();
    // 数字形态：受上游 f64 字面量截断影响只命中 250（与裸 DF [1,2] 逐位一致）
    assert_eq!(ids, vec![1, 2], "IN (250, 99999.99) 数字形态与裸 DataFusion 一致");

    // 字符串字面量：精确 parse，三行全命中（250.00 / 250 / 99999.99）
    let batches = ctx
        .sql("SELECT d_id FROM dec_e2e WHERE d_amount IN (250, '99999.99') ORDER BY d_id")
        .await
        .expect("in-str");
    let ids: Vec<i64> = batches
        .iter()
        .flat_map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .unwrap()
                .iter()
                .flatten()
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(ids, vec![1, 2, 5], "IN (250, '99999.99') 字符串形态 3 行全命中");
}

/// 2：落盘重载 roundtrip（PAX v2；Decimal 列以 Decimal128 TypedColumn 重载）
#[test]
fn decimal_persistence_roundtrip() {
    use pks_db::storage::pax_backend::PaxBackend;

    let tmp = tempfile::tempdir().expect("tempdir");
    let entity = decimal_entity();
    {
        let backend = PaxBackend::new_with_wal(tmp.path()).expect("new_with_wal");
        backend.create_table(&entity).expect("create table");
        for (i, row) in seed_rows().iter().enumerate() {
            let mut m = std::collections::HashMap::new();
            m.insert("d_amount".to_string(), row["d_amount"].clone());
            m.insert("d_rate".to_string(), row["d_rate"].clone());
            backend.insert("dec_e2e", (i + 1) as i64, m).expect("insert");
        }
        backend.save(tmp.path()).expect("save");
    }
    let backend = PaxBackend::open_path(tmp.path()).expect("open_path");

    let chunks = backend
        .scan_columns("dec_e2e", &["d_id".to_string(), "d_amount".to_string()])
        .expect("scan_columns after reload");
    let chunk = &chunks[0];
    let amt_idx = chunk.field_names.iter().position(|n| n == "d_amount").unwrap();
    // plan32 G0/G2：重载块干净 → scan_columns 走零拷贝共享快路径，产出
    // SharedDecimal128（语义与 owned Decimal128 逐值等价，见 ChunkColumn 文档）。
    let check = |values: &[i128], scale: u8, nulls: &[bool]| {
        assert_eq!(scale, 2);
        assert_eq!(values, [25000, 25000, 0, -10050, 9999999]);
        assert_eq!(nulls, [false, false, true, false, false]);
    };
    match &chunk.columns[amt_idx] {
        ChunkColumn::Decimal128 { values, scale, nulls } => {
            check(values, *scale, &nulls.to_vec());
        }
        ChunkColumn::SharedDecimal128 { values, scale, nulls } => {
            check(values, *scale, &nulls.to_vec());
        }
        other => panic!("重载后 d_amount 应为 Decimal128(Shared)，实际变体 {}", chunk_variant_name(other)),
    }
}

/// 4：脏值置 null（"not-a-number" → null 位，非 0.00）
#[test]
fn decimal_dirty_value_becomes_null() {
    let db = fresh_db();
    insert_rows(
        &db,
        &vec![
            json!({"d_id": 1, "d_amount": "100.00"}),
            json!({"d_id": 2, "d_amount": "not-a-number"}),
            json!({"d_id": 3, "d_amount": "200.00"}),
        ],
    );
    let chunks = db
        .storage()
        .scan_columns("dec_e2e", &["d_id".to_string(), "d_amount".to_string()])
        .expect("scan_columns");
    let chunk = &chunks[0];
    let amt_idx = chunk.field_names.iter().position(|n| n == "d_amount").unwrap();
    match &chunk.columns[amt_idx] {
        ChunkColumn::Decimal128 { values, nulls, .. } => {
            assert_eq!(nulls.to_vec(), vec![false, true, false], "脏值应置 null 位");
            assert_eq!(values[0], 10000);
            assert_eq!(values[2], 20000);
            assert!(matches!(
                chunk.columns[amt_idx].get_compact(1),
                pks_db::storage::pks_backend::CompactValue::Null
            ));
        }
        other => panic!("d_amount 应为 Decimal128，实际变体 {}", chunk_variant_name(other)),
    }
}

/// 5：zone map 数值语义——min/max 数值比较（非字典序）+ as_f64 scale 感知
#[test]
fn decimal_zone_map_numeric_and_scale_aware() {
    use pks_db::storage::zone_map::ZoneMap;

    // as_f64 scale 感知：unscaled 25000 @ scale 2 → 250.0（剪枝假阴性修复的核心断言）
    assert_eq!(ColumnValue::Decimal128(25000, 2).as_f64(), Some(250.0));
    assert_eq!(ColumnValue::Decimal128(1, 4).as_f64(), Some(0.0001));

    // may_contain：zone [10.00, 990.00] 探针 250.00 → true；探针 5000 → false
    let zm = ZoneMap {
        min: ColumnValue::Decimal128(1000, 2),
        max: ColumnValue::Decimal128(99000, 2),
        null_count: 0,
        distinct_count: 0,
    };
    assert!(zm.may_contain(&ColumnValue::Str("250.00".into())));
    assert!(zm.may_contain(&ColumnValue::F64(10.0)));
    assert!(!zm.may_contain(&ColumnValue::F64(5000.0)));
}

/// 6：共享 decimal 工具 roundtrip + rescale
#[test]
fn decimal_utils_roundtrip() {
    use pks_db::storage::pks_backend::decimal::{
        format_decimal_i128, parse_decimal_to_i128, rescale_i128,
    };
    for (s, scale, raw, canonical) in [
        ("250.00", 2u8, 25000i128, "250.00"),
        ("250", 2, 25000, "250.00"),       // parse 接受无小数位；format 产 canonical 补零
        ("-100.50", 2, -10050, "-100.50"), // 负数
        ("0.0001", 4, 1, "0.0001"),        // scale 4
        ("99999.99", 2, 9999999, "99999.99"),
    ] {
        assert_eq!(parse_decimal_to_i128(s, scale), Some(raw), "parse {s}");
        assert_eq!(format_decimal_i128(raw, scale), canonical, "format {raw}");
    }
    // 脏值
    assert_eq!(parse_decimal_to_i128("not-a-number", 2), None);
    // rescale
    assert_eq!(rescale_i128(25000, 2, 2), Some(25000));
    assert_eq!(rescale_i128(25000, 2, 0), Some(250)); // 降 scale（截断整除）
    assert_eq!(rescale_i128(250, 0, 2), Some(25000)); // 升 scale（×100）
    assert_eq!(rescale_i128(1, 4, 2), Some(0)); // 0.0001 → 0.00 截断
}

// ════════════════════════════════════════════════════════════════
// plan28 DSQP 补齐：CompactValue::Decimal128 变体的执行层语义
// （过滤/聚合/排序/输出）。此前 canonical 字符串在 eval_filter_op 的
// as_f64 返回 None → $gt/$lt 静默 0 行；SUM 恒 null；排序字典序。
// ════════════════════════════════════════════════════════════════

use pks_db::protocol::{AggregateField, AggregateFunction, AggregateSpec, OrderBy, SortDirection};
use serde_json::Value;
use std::collections::HashMap;

/// DSQP Select 辅助（super_admin scope 内执行；db.execute 是同步 API）
async fn dsqp_select(
    db: &PksDb,
    filters: HashMap<String, Value>,
    order_by: Vec<OrderBy>,
    aggregate: Option<AggregateSpec>,
) -> pks_db::protocol::DsqpResponse {
    // aggregate 是独立操作（dispatch.rs:482），Select 带 aggregate 规格不会聚合
    let operation = if aggregate.is_some() {
        DsqpOperation::Aggregate
    } else {
        DsqpOperation::Select
    };
    scope_principal(Some(Principal::super_admin("dec-e2e")), async {
        db.execute(&DsqpRequest {
            operation,
            table: "dec_e2e".into(),
            filters,
            order_by,
            aggregate,
            ..Default::default()
        })
        .expect("select req")
    })
    .await
}

/// 7：DSQP 协议过滤——$gt/$lt 数值语义（此前 as_f64 对字符串恒 None → 0 行）
#[tokio::test]
async fn decimal_dsqp_filter_numeric() {
    let db = fresh_db();
    insert_rows_async(&db, &seed_rows()).await;

    // $gt：250.00/250.00/99999.99 > 100 → 3 行
    let res = dsqp_select(
        &db,
        HashMap::from([("d_amount".into(), json!({"$gt": 100}))]),
        vec![],
        None,
    )
    .await;
    assert_eq!(res.total, Some(3), "$gt 100 应命中 3 行（实为 {:?}）", res.data);

    // $lt：-100.50 < 0 → 1 行
    let res = dsqp_select(
        &db,
        HashMap::from([("d_amount".into(), json!({"$lt": 0}))]),
        vec![],
        None,
    )
    .await;
    assert_eq!(res.total, Some(1), "$lt 0 应命中 1 行");

    // $eq 数值等价："250" 探针（number 形态）= 250.00 → 2 行
    let res = dsqp_select(
        &db,
        HashMap::from([("d_amount".into(), json!(250))]),
        vec![],
        None,
    )
    .await;
    assert_eq!(res.total, Some(2), "$eq 250 应命中 2 行（数值等价）");
}

/// 8：DSQP ORDER BY 数值序（此前字典序 "9.99" > "10.00"）
#[tokio::test]
async fn decimal_dsqp_order_by_numeric() {
    let db = fresh_db();
    insert_rows_async(
        &db,
        &vec![
            json!({"d_id": 1, "d_amount": "9.99"}),
            json!({"d_id": 2, "d_amount": "10.00"}),
            json!({"d_id": 3, "d_amount": "-0.01"}),
        ],
    )
    .await;

    let res = dsqp_select(
        &db,
        HashMap::new(),
        vec![OrderBy {
            field: "d_amount".into(),
            direction: SortDirection::Desc,
        
            nulls_first: None,}],
        None,
    )
    .await;
    let ids: Vec<i64> = res
        .data
        .iter()
        .filter_map(|r| r.get("d_id").and_then(|v| v.as_i64()))
        .collect();
    // 数值序：10.00 > 9.99 > -0.01 → [2, 1, 3]；字典序会得 [2,1,3] 之外的错误序
    assert_eq!(ids, vec![2, 1, 3], "DESC 须按数值序，实际 {ids:?}");
}

/// 9：DSQP SUM/AVG/MAX/MIN——i128 精确 + canonical 字符串输出
#[tokio::test]
async fn decimal_dsqp_aggregates() {
    let db = fresh_db();
    insert_rows_async(
        &db,
        &vec![
            json!({"d_id": 1, "d_amount": "10.10"}),
            json!({"d_id": 2, "d_amount": "0.20"}),
            json!({"d_id": 3, "d_amount": "99999.99"}),
        ],
    )
    .await;

    let res = dsqp_select(
        &db,
        HashMap::new(),
        vec![],
        Some(AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("d_amount".into()),
                    alias: Some("s".into()),
                },
                AggregateField {
                    function: AggregateFunction::Avg,
                    field: Some("d_amount".into()),
                    alias: Some("a".into()),
                },
                AggregateField {
                    function: AggregateFunction::Max,
                    field: Some("d_amount".into()),
                    alias: Some("m".into()),
                },
                AggregateField {
                    function: AggregateFunction::Min,
                    field: Some("d_amount".into()),
                    alias: Some("n".into()),
                },
            ],
            group_by: vec![],
            having: HashMap::new(),
        }),
    )
    .await;
    assert_eq!(res.data.len(), 1, "无 group_by → 单行聚合结果");
    let row = &res.data[0];
    // SUM = 100010.29（i128 精确：1010 + 20 + 9999999 = 10001029 @ scale 2）
    assert_eq!(row.get("s"), Some(&json!("100010.29")), "SUM {:?}", row);
    // AVG = 100010.29/3 @ scale 2+4 → "33336.763333"
    assert_eq!(row.get("a"), Some(&json!("33336.763333")), "AVG {:?}", row);
    assert_eq!(row.get("m"), Some(&json!("99999.99")), "MAX {:?}", row);
    assert_eq!(row.get("n"), Some(&json!("0.20")), "MIN {:?}", row);
}

/// 2b：v5 落盘 + v1 拒读（plan46 §4.6 退役契约修订）——save 产 v5 头；
/// v1/v2/v4 头在 120/120 迁移完成后已从生产读路径退役（load 直接
/// InvalidData 拒绝）。本用例锁定三点：①save 产 v5；②v5 正常打开且
/// Decimal 列 typed Decimal128 数据完好；③v1 头文件必须被拒读。
#[test]
fn decimal_v1_file_backward_compat() {
    use pks_db::storage::pax_backend::PaxBackend;

    let tmp = tempfile::tempdir().expect("tempdir");
    let entity = decimal_entity();
    {
        let backend = PaxBackend::new_with_wal(tmp.path()).expect("new_with_wal");
        backend.create_table(&entity).expect("create table");
        let mut m = std::collections::HashMap::new();
        m.insert("d_amount".to_string(), json!("123.45"));
        m.insert("d_rate".to_string(), json!("0.5000"));
        backend.insert("dec_e2e", 1, m).expect("insert");
        backend.save(tmp.path()).expect("save");
    }

    // 头布局：magic 4B + version LE u32 @ offset 4。save 须产 v5（plan46 迁移后）。
    let pax_file = tmp.path().join("dec_e2e.pax");
    let mut bytes = std::fs::read(&pax_file).expect("read pax file");
    assert_eq!(&bytes[0..4], b"PAX1", "magic");
    assert_eq!(
        u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        5,
        "save 须产 v5（plan46 §4.6 全量迁移后的生产版本）"
    );

    // v5 正常打开：数据完好（123.45 → unscaled 12345 @ scale 2）
    let backend = PaxBackend::open_path(tmp.path()).expect("v5 文件应正常打开");
    let chunks = backend
        .scan_columns("dec_e2e", &["d_amount".to_string()])
        .expect("scan v5 file");
    let chunk = &chunks[0];
    let amt_idx = chunk.field_names.iter().position(|n| n == "d_amount").unwrap();
    let check = |values: &[i128], scale: u8| {
        assert_eq!((values, scale), (&[12345i128][..], 2));
    };
    match &chunk.columns[amt_idx] {
        ChunkColumn::Decimal128 { values, scale, .. } => check(values, *scale),
        ChunkColumn::SharedDecimal128 { values, scale, .. } => check(values, *scale),
        other => panic!("Decimal 列应为 Decimal128(Shared)，实际 {}", chunk_variant_name(other)),
    }

    // v1 头改写后必须拒读——v1 已退役（120/120 迁移，plan46 §4.6），
    // 静默兼容会掩盖「旧引擎误写新库」的数据错位风险。
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    std::fs::write(&pax_file, &bytes).expect("write v1 header");
    let result = PaxBackend::open_path(tmp.path());
    assert!(result.is_err(), "v1 头已退役，open_path 必须拒绝");
}
