use super::*;
use datafusion::common::Column;
use datafusion::logical_expr::BinaryExpr;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn col_expr(name: &str) -> Expr {
    Expr::Column(Column::from_name(name))
}
fn lit_i64(v: i64) -> Expr {
    Expr::Literal(ScalarValue::Int64(Some(v)), None)
}
fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
    Expr::BinaryExpr(BinaryExpr { left: Box::new(l), op, right: Box::new(r) })
}
fn fields() -> Vec<FieldDef> {
    vec![
        FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
        FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
    ]
}

#[test]
fn try_push_filter_six_ops() {
    for (op, want) in [
        (Operator::Eq, "$eq"),
        (Operator::NotEq, "$ne"),
        (Operator::Lt, "$lt"),
        (Operator::LtEq, "$lte"),
        (Operator::Gt, "$gt"),
        (Operator::GtEq, "$gte"),
    ] {
        let (c, o, v) = try_push_filter(&bin(op, col_expr("v"), lit_i64(5))).unwrap();
        assert_eq!((c.as_str(), o.as_str(), v), ("v", want, serde_json::json!(5)));
    }
}

#[test]
fn try_push_filter_rejects_mirrors_and_column_col() {
    // 字面量在左：不下推（DataFusion 兜底）
    assert!(try_push_filter(&bin(Operator::Eq, lit_i64(5), col_expr("v"))).is_none());
    // 列 op 列
    assert!(try_push_filter(&bin(Operator::Eq, col_expr("a"), col_expr("b"))).is_none());
    // 非二元表达式
    assert!(try_push_filter(&Expr::Column(Column::from_name("v"))).is_none());
}

#[test]
fn build_push_filters_eq_bare_and_range_object() {
    let fs = vec![
        bin(Operator::Eq, col_expr("id"), lit_i64(3)),
        bin(Operator::Gt, col_expr("v"), lit_i64(10)),
    ];
    let m = build_push_filters(&fs, &fields());
    assert_eq!(m.get("id"), Some(&serde_json::json!(3)), "eq 裸值（PaxBackend 不识别 $eq）");
    assert_eq!(m.get("v"), Some(&serde_json::json!({"$gt": 10})), "范围对象形态");
    assert_eq!(m.len(), 2);
}

#[test]
fn build_push_filters_same_col_multi_op_skipped() {
    // BETWEEN 展开形态（v >= 10 AND v <= 20）：同列两算子，存储无法表达 → 全跳
    let fs = vec![
        bin(Operator::GtEq, col_expr("v"), lit_i64(10)),
        bin(Operator::LtEq, col_expr("v"), lit_i64(20)),
    ];
    let m = build_push_filters(&fs, &fields());
    assert!(m.is_empty(), "同列多 op 交 DataFusion 兜底");
}

#[test]
fn build_push_filters_range_on_string_col_skipped() {
    // 非数值列范围算子：存储层会降级 Eq(Null) → 0 行，必须跳过
    let fs = vec![bin(Operator::Gt, col_expr("s"), lit_i64(5))];
    let m = build_push_filters(&fs, &fields());
    assert!(m.get("s").is_none(), "String 列 $gt 跳过");
    // 对照：String 列 eq 仍可下推
    let fs_eq = vec![bin(Operator::Eq, col_expr("s"), Expr::Literal(ScalarValue::Utf8(Some("a".into())), None))];
    let m = build_push_filters(&fs_eq, &fields());
    assert_eq!(m.get("s"), Some(&serde_json::json!("a")));
}

#[test]
fn build_eq_filters_only_single_op_eq() {
    let fs = vec![
        bin(Operator::Eq, col_expr("id"), lit_i64(1)),
        bin(Operator::Gt, col_expr("v"), lit_i64(5)),
        bin(Operator::Eq, col_expr("v"), lit_i64(7)),
    ];
    let m = build_eq_filters(&fs);
    assert_eq!(m.len(), 1);
    assert_eq!(m.get("id"), Some(&serde_json::json!(1)), "只有 eq 进点查集合");
    assert!(m.get("v").is_none(), "范围不进 + v 同列多 op 不进");
}

#[test]
fn classifiers_matrix() {
    for op in ["$lt", "$lte", "$gt", "$gte"] {
        assert!(is_range_op(op), "{op}");
    }
    assert!(!is_range_op("$eq"));
    assert!(!is_range_op("$ne"));
    assert!(is_numeric_field(&FieldType::I64));
    assert!(is_numeric_field(&FieldType::F64));
    assert!(is_numeric_field(&FieldType::Decimal { precision: 38, scale: 4 }));
    assert!(!is_numeric_field(&FieldType::String));
    assert!(!is_numeric_field(&FieldType::Date));
}
