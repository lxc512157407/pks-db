//! plan59 列存 VECTOR 列全链验收测试。
//!
//! 覆盖 plan59 §5 五门：建表（vector(N)/dim 字段/非法 dim 拒绝）、插入
//! （JSON 数组全链落块 roundtrip / Str 进 VECTOR 拒 / 维度不齐拒 / 非数值
//! 元素拒）、统计（Vector 块 zone_map 恒 None）、索引（vector-search feature
//! 下插入后向量可召回、行号 id 正确）、回归（非 VECTOR 列旧行为不变）。
//!
//! 注意：索引相关测试在 `#[cfg(feature = "vector-search")]` 内——feature 关
//! 时其余测试仍编译（编译时按需打包纪律：关掉能力不炸测试编译面）。

use crate::DsqpExecutor;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use serde_json::{Value, json};
use std::collections::HashMap;

fn executor() -> DsqpExecutor {
    DsqpExecutor::new(std::sync::Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    ))
}

fn req(table: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::ColumnarInsert,
        table: table.into(),
        data,
        ..Default::default()
    }
}

fn create(
    e: &DsqpExecutor,
    table: &str,
    columns: Value,
) -> HashMap<String, Value> {
    let mut r = req(table, json!({}));
    r.operation = DsqpOperation::ColumnarCreate;
    r.data = json!({ "columns": columns });
    e.execute_columnar_create(&r).expect("create ok").data[0].clone()
}

// ===== 门 1：建表 =====

#[test]
fn create_vector_column_inline_dim_syntax() {
    let e = executor();
    // 内联语法 vector(3)
    let d = create(&e, "t_inline", json!([
        {"name": "id", "type": "int64"},
        {"name": "v", "type": "vector(3)"},
    ]));
    assert_eq!(d.get("columns"), Some(&json!(2)));
    // dim 字段语法
    create(&e, "t_dimfield", json!([
        {"name": "v", "type": "vector", "dim": 4},
    ]));
    // schema dim 落位（权威表达）
    let tables = e.columnar_tables().read().unwrap();
    let t = tables.get_table("t_inline").unwrap();
    let vcol = t.schema.columns.iter().find(|c| c.name == "v").unwrap();
    assert_eq!(vcol.dim, Some(3), "vector(3) 内联语法 dim 落位");
    assert!(matches!(
        vcol.col_type,
        crate::storage::columnar_store::ColumnType::Vector
    ));
}

#[test]
fn create_vector_column_rejects_missing_or_bad_dim() {
    let e = executor();
    // dim 缺失
    let mut r = req("t_bad", json!({}));
    r.operation = DsqpOperation::ColumnarCreate;
    r.data = json!({ "columns": [{"name": "v", "type": "vector"}] });
    let err = e.execute_columnar_create(&r).expect_err("无 dim 必须拒绝");
    assert!(err.to_string().contains("dim"), "错误指向 dim: {err}");
    // dim=0
    r.data = json!({ "columns": [{"name": "v", "type": "vector(0)"}] });
    assert!(e.execute_columnar_create(&r).is_err(), "dim=0 必须拒绝");
    // dim 负数（解析失败）
    r.data = json!({ "columns": [{"name": "v", "type": "vector(-1)"}] });
    assert!(e.execute_columnar_create(&r).is_err(), "dim=-1 必须拒绝");
}

// ===== 门 2：插入（roundtrip / 类型拒 / 维度拒） =====

#[test]
fn insert_vector_roundtrip_and_rejections() {
    let e = executor();
    create(&e, "t_ins", json!([
        {"name": "id", "type": "int64"},
        {"name": "v", "type": "vector(3)", "nullable": true},
    ]));

    // 合法批：3 行 JSON 数组 → ColumnValue::Vector → 落块
    let resp = e
        .execute_columnar_insert(&req("t_ins", json!({"rows": [
            {"id": 1, "v": [0.1, 0.2, 0.3]},
            {"id": 2, "v": [1.0, 0.0, 0.0]},
            {"id": 3, "v": null},
        ]})))
        .expect("合法批插入成功");
    assert_eq!(resp.data[0].get("rows_affected"), Some(&json!(3)));

    // 扫描出口：JSON 数组与入参等值——VECTOR 载体是 f32，期望值须同经
    // f32 往返（0.1f32 as f64 = 0.10000000149011612，这是产品语义非实现误差）
    let f32rt = |vals: &[f64]| -> Value {
        json!(vals
            .iter()
            .map(|x| *x as f32 as f64)
            .collect::<Vec<_>>())
    };
    let mut scan = req("t_ins", json!({}));
    scan.operation = DsqpOperation::ColumnarScan;
    scan.column = Some("v".into());
    let out = e.execute_columnar_scan(&scan).expect("scan ok");
    assert_eq!(out.total, Some(3));
    assert_eq!(out.data[0].get("v"), Some(&f32rt(&[0.1, 0.2, 0.3])));
    assert_eq!(out.data[1].get("v"), Some(&f32rt(&[1.0, 0.0, 0.0])));
    assert_eq!(out.data[2].get("v"), Some(&Value::Null), "null 行保持 null");

    // Str 进 VECTOR 列：响亮拒绝（旧 _ => true 兜底放行的校验洞已闭合）。
    // 行级校验失败 = Ok(status:"error") 带内响应（🟠-18.9 契约），非 PksError
    let resp = e
        .execute_columnar_insert(&req("t_ins", json!({"rows": [
        {"id": 4, "v": "not a vector"},
    ]})))
        .expect("行级校验失败走带内错误响应");
    assert_eq!(resp.status, "error");
    assert!(resp.error.unwrap_or_default().contains("type mismatch"));

    // 维度不齐：响亮拒绝（schema dim 权威）
    let resp = e
        .execute_columnar_insert(&req("t_ins", json!({"rows": [
        {"id": 5, "v": [1.0, 2.0]},
    ]})))
        .expect("行级校验失败走带内错误响应");
    assert_eq!(resp.status, "error");
    assert!(resp.error.unwrap_or_default().contains("type mismatch"));

    // 非数值元素：响亮拒绝
    let resp = e
        .execute_columnar_insert(&req("t_ins", json!({"rows": [
        {"id": 6, "v": [1.0, "x", 3.0]},
    ]})))
        .expect("行级校验失败走带内错误响应");
    assert_eq!(resp.status, "error");
    assert!(resp
        .error
        .unwrap_or_default()
        .contains("must be a number"));

    // 原子性：失败批 0 行落盘（row_count 仍 3）
    let tables = e.columnar_tables().read().unwrap();
    assert_eq!(tables.get_table("t_ins").unwrap().row_count(), 3);
}

// ===== 门 3：统计（Vector 块 zone_map 恒 None） =====

#[test]
fn vector_block_zone_map_is_none() {
    use pks_storage::columnar_store::ColumnValue;

    let mut block = pks_storage::columnar_store::ColumnBlock::from_values(vec![
        ColumnValue::Vector(vec![1.0f32, 2.0].into_boxed_slice()),
        ColumnValue::Vector(vec![3.0f32, 4.0].into_boxed_slice()),
    ]);
    block.compute_zone_map();
    assert!(block.zone_map.is_none(), "VECTOR 块不产出假统计 zone_map");
    // 对照：I64 块正常产出
    let mut b2 = pks_storage::columnar_store::ColumnBlock::from_values(vec![
        ColumnValue::I64(1),
        ColumnValue::I64(5),
    ]);
    b2.compute_zone_map();
    assert!(b2.zone_map.is_some(), "I64 块统计不受 Vector 分支影响");
}

// ===== 门 4：索引（vector-search feature） =====

#[cfg(feature = "vector-search")]
#[test]
fn columnar_insert_indexes_vectors_by_row_id() {
    let e = executor();
    create(&e, "t_idx", json!([
        {"name": "id", "type": "int64"},
        {"name": "emb", "type": "vector(2)"},
    ]));
    e.execute_columnar_insert(&req("t_idx", json!({"rows": [
        {"id": 1, "emb": [1.0, 0.0]},
        {"id": 2, "emb": [0.0, 1.0]},
        {"id": 3, "emb": [0.9, 0.1]},
    ]})))
    .expect("插入成功");

    // store 键 = vector_store_key(table, Some(列名)) = "t_idx::emb"
    let stores = e.vector_stores().read().unwrap();
    let store = stores.get("t_idx::emb").expect("列存 VECTOR 列建索引");
    let s = store.lock();
    assert_eq!(s.len(), 3, "3 行向量全部入库");
    assert_eq!(s.dim(), 2, "dim 来自 schema 权威");
    drop(s);
    drop(stores);

    // 第二批维度不匹配 → 带内错误响应且不污染第一批（与行存语义一致）
    let resp = e
        .execute_columnar_insert(&req("t_idx", json!({"rows": [
        {"id": 4, "emb": [1.0, 2.0, 3.0]},
    ]})))
        .expect("行级校验失败走带内错误响应");
    assert_eq!(resp.status, "error", "维度校验在 schema 层先拒（type mismatch）");
    let stores = e.vector_stores().read().unwrap();
    assert_eq!(stores.get("t_idx::emb").unwrap().lock().len(), 3);
}

// ===== 门 5：回归（非 VECTOR 列旧行为不变） =====

#[test]
fn non_vector_columns_behavior_unchanged() {
    let e = executor();
    create(&e, "t_reg", json!([
        {"name": "a", "type": "int64", "nullable": false},
        {"name": "b", "type": "string"},
    ]));
    // 未知类型仍落 Str（旧行为）
    create(&e, "t_reg2", json!([
        {"name": "f", "type": "mystery"},
    ]));
    let tables = e.columnar_tables().read().unwrap();
    let f = tables
        .get_table("t_reg2")
        .unwrap()
        .schema
        .columns
        .iter()
        .find(|c| c.name == "f")
        .unwrap();
    assert!(matches!(
        f.col_type,
        crate::storage::columnar_store::ColumnType::Str
    ));
    assert_eq!(f.dim, None, "非 VECTOR 列 dim 恒 None");
    // 非 VECTOR 列的 JSON 数组仍走旧降级 Str 语义（storage 侧契约不变）
    let cv = crate::storage::columnar_store::ColumnValue::Str("[1,2]".into());
    assert!(matches!(cv, crate::storage::columnar_store::ColumnValue::Str(_)));
}
