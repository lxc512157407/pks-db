//! columnar_write 单元测试（plan41.1 P0 批次C：零内嵌测试清偿）。
//!
//! 覆盖：create/insert 编排（校验失败矩阵 / 原子性契约）、行级校验
//! build_validated_row（非对象行 / 未知列 H3a / NOT NULL 缺失 H3c / 类型
//! 不匹配）、ColumnValue ↔ JSON 全变体转换、value_type_matches 判定矩阵。

use crate::DsqpExecutor;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use crate::storage::columnar_store::{ColumnType, ColumnValue};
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

// ===== execute_columnar_create =====

#[test]
fn columnar_create_rejects_missing_columns() {
    let e = executor();
    let err = e
        .execute_columnar_create(&req("ct", json!({})))
        .expect_err("缺 columns 必须拒绝");
    assert!(err.to_string().contains("columns"), "错误指向 columns: {err}");
}

#[test]
fn columnar_create_parses_type_aliases_and_nullable() {
    let e = executor();
    let resp = e
        .execute_columnar_create(&req(
            "ct",
            json!({"columns": [
                {"name": "a", "type": "int64", "nullable": false},
                {"name": "b", "type": "i64"},
                {"name": "c", "type": "float64"},
                {"name": "d", "type": "f64", "nullable": false},
                {"name": "e", "type": "bool"},
                {"name": "f", "type": "mystery"},
                {"name": "g"},
            ]}),
        ))
        .expect("create ok");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0].get("columns"), Some(&json!(7)));

    // 类型别名与默认值落位：插一行验证校验按 schema 执行（f/g 默认 Str）
    let resp2 = e
        .execute_columnar_insert(&req(
            "ct",
            json!({"rows": [{"a": 1, "b": 2, "c": 1.5, "d": 2.5, "e": true, "f": "x", "g": "y"}]}),
        ))
        .expect("insert ok");
    assert_eq!(resp2.data[0].get("rows_affected"), Some(&json!(1)));
}

// ===== execute_columnar_insert 校验矩阵 =====

#[test]
fn columnar_insert_rejects_missing_rows_and_unknown_table() {
    let e = executor();
    let err = e
        .execute_columnar_insert(&req("ct", json!({})))
        .expect_err("缺 rows 必须拒绝");
    assert!(err.to_string().contains("rows"));

    let err2 = e
        .execute_columnar_insert(&req("ghost", json!({"rows": [{"a": 1}]})))
        .expect_err("未知列存表必须拒绝");
    assert!(err2.to_string().contains("not found"), "{err2}");
}

#[test]
fn columnar_insert_atomic_on_any_row_failure() {
    let e = executor();
    e.execute_columnar_create(&req(
        "at",
        json!({"columns": [{"name": "x", "type": "int64", "nullable": false}]}),
    ))
    .expect("create");

    // 第 2 行类型不匹配 → 整批拒绝，第 1 行不得落盘（🟠-18.9 原子性）
    let resp = e
        .execute_columnar_insert(&req(
            "at",
            json!({"rows": [{"x": 1}, {"x": "not-a-number"}]}),
        ))
        .expect("校验失败走 Err 响应而非 PksError");
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidType));
    // 0 行落盘：再插合法行，total_rows 不得包含被拒批次
    e.execute_columnar_insert(&req("at", json!({"rows": [{"x": 7}]})))
        .expect("合法行");
    let resp2 = e
        .execute_columnar_insert(&req("at", json!({"rows": [{"x": 8}]})))
        .expect("再插");
    assert_eq!(resp2.data[0].get("total_rows"), Some(&json!(2)), "被拒批次 0 行落盘");
}

#[test]
fn columnar_insert_rejects_unknown_column_and_null_violation() {
    let e = executor();
    e.execute_columnar_create(&req(
        "h3",
        json!({"columns": [
            {"name": "req", "type": "int64", "nullable": false},
            {"name": "note", "type": "string"},
        ]}),
    ))
    .expect("create");

    // H3a：未知列整批拒绝
    let resp = e
        .execute_columnar_insert(&req("h3", json!({"rows": [{"req": 1, "ghost": 2}]})))
        .expect("err 响应");
    assert!(
        err_msg(resp).contains("unknown column"),
        "未知列必须拒绝"
    );

    // H3c：NOT NULL 缺失拒绝（行内只有已知列 note，缺必填 req）
    let resp2 = e
        .execute_columnar_insert(&req("h3", json!({"rows": [{"note": "x"}]})))
        .expect("err 响应");
    let msg = err_msg(resp2);
    assert!(msg.contains("NOT NULL"), "{msg}");
    assert!(msg.contains("'req'"), "{msg}");

    // 非对象行拒绝
    let resp3 = e
        .execute_columnar_insert(&req("h3", json!({"rows": [42]})))
        .expect("err 响应");
    assert!(
        err_msg(resp3).contains("JSON object"),
        "非对象行必须拒绝"
    );
}

// ===== 纯函数：json_to_column_value / column_value_to_json =====

#[test]
fn json_to_column_value_scalar_matrix() {
    let j2c = DsqpExecutor::json_to_column_value;
    assert_eq!(j2c(&json!(5)), ColumnValue::I64(5));
    assert_eq!(j2c(&json!(1.5)), ColumnValue::F64(1.5));
    assert_eq!(j2c(&json!(true)), ColumnValue::Bool(true));
    assert_eq!(j2c(&json!("hi")), ColumnValue::Str("hi".into()));
    assert_eq!(j2c(&Value::Null), ColumnValue::Null);
    // 容器退化为字符串化
    assert_eq!(
        j2c(&json!({"k": 1})),
        ColumnValue::Str("{\"k\":1}".to_string()),
        "对象 → canonical JSON 字符串"
    );
}

#[test]
fn column_value_to_json_full_variant_matrix() {
    let c2j = DsqpExecutor::column_value_to_json;
    assert_eq!(c2j(&ColumnValue::Null), Value::Null);
    assert_eq!(c2j(&ColumnValue::Bool(true)), json!(true));
    assert_eq!(c2j(&ColumnValue::Str("s".into())), json!("s"));
    assert_eq!(c2j(&ColumnValue::Xml("x".into())), json!("x"));
    assert_eq!(c2j(&ColumnValue::I4(-3)), json!(-3));
    assert_eq!(c2j(&ColumnValue::I8(7)), json!(7));
    assert_eq!(c2j(&ColumnValue::I16(300)), json!(300));
    assert_eq!(c2j(&ColumnValue::I32(-5)), json!(-5));
    assert_eq!(c2j(&ColumnValue::I64(9)), json!(9));
    assert_eq!(c2j(&ColumnValue::U8(200)), json!(200));
    assert_eq!(c2j(&ColumnValue::U16(1000)), json!(1000));
    assert_eq!(c2j(&ColumnValue::U32(70000)), json!(70000));
    assert_eq!(c2j(&ColumnValue::U64(5_000_000_000)), json!(5_000_000_000u64));
    assert_eq!(c2j(&ColumnValue::F32(0.5)), json!(0.5));
    assert_eq!(c2j(&ColumnValue::F64(2.25)), json!(2.25));
    assert_eq!(c2j(&ColumnValue::Date(19000)), json!(19000));
    assert_eq!(c2j(&ColumnValue::Time(86_400_000_000_000)), json!(86_400_000_000_000i64));
    assert_eq!(c2j(&ColumnValue::Timestamp(1_700_000_000_000_000)), json!(1_700_000_000_000_000i64));
    assert_eq!(c2j(&ColumnValue::IPv4(0x01020304)), json!(0x01020304u32));
    assert_eq!(c2j(&ColumnValue::MacAddr(0x1122_3344_5566)), json!(0x1122_3344_5566u64));
    // 定长二进制 → 十六进制
    assert_eq!(c2j(&ColumnValue::Uuid(0x0123)), json!(format!("{:032x}", 0x0123u128)));
    assert_eq!(c2j(&ColumnValue::IPv6(0xabc)), json!(format!("{:032x}", 0xabcu128)));
    // 几何 → 数组
    assert_eq!(c2j(&ColumnValue::Point(1.0, 2.0)), json!([1.0, 2.0]));
    assert_eq!(c2j(&ColumnValue::Rect(0.0, 1.0, 2.0, 3.0)), json!([0.0, 1.0, 2.0, 3.0]));
    // 变长二进制 → hex 串
    assert_eq!(c2j(&ColumnValue::Bytes(vec![0xde, 0xad])), json!("dead"));
    assert_eq!(c2j(&ColumnValue::Json(vec![0x01])), json!("01"));
    assert_eq!(c2j(&ColumnValue::Wkb(vec![0xbe, 0xef])), json!("beef"));
    // Decimal128 → canonical 缩放字符串（scale=2 → 25000 → "250.00"）
    assert_eq!(c2j(&ColumnValue::Decimal128(25000, 2)), json!("250.00"));
}

// ===== 纯函数：value_type_matches / build_validated_row =====

#[test]
fn value_type_matches_matrix() {
    let vtm = DsqpExecutor::value_type_matches;
    assert!(vtm(&ColumnValue::I64(1), &ColumnType::I64, false, None));
    assert!(!vtm(&ColumnValue::Str("s".into()), &ColumnType::I64, false, None));
    assert!(vtm(&ColumnValue::F64(1.0), &ColumnType::F64, true, None));
    assert!(vtm(&ColumnValue::Bool(false), &ColumnType::Bool, false, None));
    assert!(vtm(&ColumnValue::Str("s".into()), &ColumnType::Str, false, None));
    // Null 服从 nullable 声明
    assert!(vtm(&ColumnValue::Null, &ColumnType::I64, true, None));
    assert!(!vtm(&ColumnValue::Null, &ColumnType::I64, false, None));
    // plan59 Task 3：Vector 臂——VECTOR 列拒非 Vector 值；dim 定维校验
    let v3 = ColumnValue::Vector(vec![1.0f32, 2.0, 3.0].into_boxed_slice());
    assert!(vtm(&v3, &ColumnType::Vector, false, Some(3)));
    assert!(!vtm(&v3, &ColumnType::Vector, false, Some(4)), "维度不齐必须拒");
    assert!(!vtm(&v3, &ColumnType::Str, false, None), "VECTOR 值进 Str 列拒");
    assert!(!vtm(&ColumnValue::Str("s".into()), &ColumnType::Vector, false, Some(3)), "Str 值进 VECTOR 列拒");
}

#[test]
fn build_validated_row_happy_path_and_order_independence() {
    let col_map = HashMap::from([
        ("a".to_string(), (ColumnType::I64, false, None)),
        ("b".to_string(), (ColumnType::Str, true, None)),
    ]);
    let row = DsqpExecutor::build_validated_row(
        &json!({"b": "x", "a": 1}),
        &col_map,
        "t",
    )
    .expect("合法行");
    assert_eq!(row.len(), 2);
    assert_eq!(row.get("a"), Some(&ColumnValue::I64(1)));
}

fn err_msg(resp: DsqpResponse) -> String {
    resp.error.unwrap_or_default()
}

#[test]
fn build_validated_row_all_error_shapes() {
    let col_map = HashMap::from([
        ("a".to_string(), (ColumnType::I64, false, None)),
        ("b".to_string(), (ColumnType::Str, true, None)),
    ]);
    // 非对象
    let e1 = DsqpExecutor::build_validated_row(&json!([1]), &col_map, "t").unwrap_err();
    assert!(err_msg(e1).contains("JSON object"));
    // 未知列
    let e2 = DsqpExecutor::build_validated_row(&json!({"a": 1, "zzz": 2}), &col_map, "t").unwrap_err();
    assert!(err_msg(e2).contains("unknown column 'zzz'"));
    // 类型不匹配
    let e3 = DsqpExecutor::build_validated_row(&json!({"a": "str"}), &col_map, "t").unwrap_err();
    assert!(err_msg(e3).contains("type mismatch for column a"));
    // NOT NULL 缺失（b 可空，a 必填缺失）
    let e4 = DsqpExecutor::build_validated_row(&json!({"b": "x"}), &col_map, "t").unwrap_err();
    assert!(err_msg(e4).contains("NOT NULL column 'a'"));
}
