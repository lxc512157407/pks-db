use super::*;
use datafusion::common::Column;
use datafusion::logical_expr::BinaryExpr;
use pks_common::value::CompactValue;
use smallvec::smallvec;

fn lit(v: ScalarValue) -> Expr {
    Expr::Literal(v, None)
}
fn mk_row(vals: Vec<(&str, CompactValue)>) -> crate::storage::pks_backend::Row {
    let names: Vec<String> = vals.iter().map(|(n, _)| n.to_string()).collect();
    let values: Vec<_> = vals.into_iter().map(|(_, cv)| cv).collect();
    crate::storage::pks_backend::Row {
    system_values: std::collections::HashMap::new(),
        key: 1,
        values: values.into(),
        field_names: std::sync::Arc::new(names),
    }
}

#[test]
fn scalar_f64_family() {
    assert_eq!(scalar_f64(&ScalarValue::Int64(Some(5))), Some(5.0));
    assert_eq!(scalar_f64(&ScalarValue::Int32(Some(-3))), Some(-3.0));
    assert_eq!(scalar_f64(&ScalarValue::UInt64(Some(9))), Some(9.0));
    assert_eq!(scalar_f64(&ScalarValue::Float64(Some(1.5))), Some(1.5));
    assert_eq!(scalar_f64(&ScalarValue::Float32(Some(0.5))), Some(0.5));
    assert_eq!(scalar_f64(&ScalarValue::Utf8(Some("2.5".into()))), Some(2.5), "数字字符串 parse");
    assert_eq!(scalar_f64(&ScalarValue::Utf8(Some("abc".into()))), None);
    assert_eq!(scalar_f64(&ScalarValue::Null), None);
}

/// Phase 3c ① 判别实验：VARCHAR 谓词 row_matches_expr 必须为 true。
#[test]
fn row_matches_expr_varchar_predicate() {
    use datafusion::logical_expr::{BinaryExpr, Expr};
    use datafusion::common::Column;
    let row = mk_row(vec![
        ("grp", CompactValue::SmallStr(pks_common::value::SmallStr::new("b").unwrap())),
        ("val", CompactValue::I64(20)),
    ]);
    // grp = 'b'（等值）
    let eq = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("grp"))),
        op: datafusion::logical_expr::Operator::Eq,
        right: Box::new(Expr::Literal(ScalarValue::Utf8(Some("b".into())), None)),
    });
    assert!(row_matches_expr(&row, &eq), "VARCHAR 等值谓词 grp='b' 应匹配");
    // grp = 'a'（不匹配）
    let eq_no = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("grp"))),
        op: datafusion::logical_expr::Operator::Eq,
        right: Box::new(Expr::Literal(ScalarValue::Utf8(Some("a".into())), None)),
    });
    assert!(!row_matches_expr(&row, &eq_no), "VARCHAR 等值谓词 grp='a' 不应匹配");
    // val = 20（数值轨回归——不因新分支破坏）
    let num_eq = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("val"))),
        op: datafusion::logical_expr::Operator::Eq,
        right: Box::new(Expr::Literal(ScalarValue::Int64(Some(20)), None)),
    });
    assert!(row_matches_expr(&row, &num_eq), "数值等值谓词 val=20 应匹配");
}

#[test]
fn row_value_f64_coercions() {
    let row = mk_row(vec![
        ("i", CompactValue::I64(-2)),
        ("u", CompactValue::U64(7)),
        ("f", CompactValue::F64(0.25)),
        ("s", CompactValue::SmallStr(pks_common::value::SmallStr::new("3.5").unwrap())),
        ("t", CompactValue::String("4.5".into())),
        ("n", CompactValue::Null),
        ("b", CompactValue::Bool(true)),
    ]);
    assert_eq!(row_value_f64(&row, "i"), Some(-2.0));
    assert_eq!(row_value_f64(&row, "u"), Some(7.0));
    assert_eq!(row_value_f64(&row, "f"), Some(0.25));
    assert_eq!(row_value_f64(&row, "s"), Some(3.5), "字符串数字自动转换");
    assert_eq!(row_value_f64(&row, "t"), Some(4.5));
    assert_eq!(row_value_f64(&row, "n"), None);
    assert_eq!(row_value_f64(&row, "b"), None, "Bool 不参与数值比较");
}

#[test]
fn compact_value_to_json_all_variants() {
    assert_eq!(compact_value_to_json(&CompactValue::Null), Some(serde_json::Value::Null));
    assert_eq!(compact_value_to_json(&CompactValue::Bool(true)), Some(serde_json::json!(true)));
    assert_eq!(compact_value_to_json(&CompactValue::I64(-5)), Some(serde_json::json!(-5)));
    assert_eq!(compact_value_to_json(&CompactValue::U64(7)), Some(serde_json::json!(7)));
    assert_eq!(compact_value_to_json(&CompactValue::F64(1.5)), Some(serde_json::json!(1.5)));
    assert_eq!(
        compact_value_to_json(&CompactValue::SmallStr(pks_common::value::SmallStr::new("hi").unwrap())),
        Some(serde_json::json!("hi"))
    );
    // Decimal128 → canonical 字符串（裸 unscaled 会错 10^scale 倍）
    assert_eq!(
        compact_value_to_json(&CompactValue::Decimal128(123456, 2)),
        Some(serde_json::json!("1234.56"))
    );
}

#[test]
fn compact_value_to_i64_pk_extraction() {
    assert_eq!(compact_value_to_i64(&CompactValue::I64(9)), Some(9));
    assert_eq!(
        compact_value_to_i64(&CompactValue::SmallStr(pks_common::value::SmallStr::new("42").unwrap())),
        Some(42)
    );
    assert_eq!(compact_value_to_i64(&CompactValue::F64(4.0)), None);
}

#[test]
fn expr_to_json_literal_only() {
    assert_eq!(expr_to_json_value(&lit(ScalarValue::Int64(Some(5)))), Some(serde_json::json!(5)));
    let nonlit = Expr::Column(Column::from_name("v"));
    assert_eq!(expr_to_json_value(&nonlit), None, "非字面量 None");
}

#[test]
fn scalar_value_to_json_nonfinite_canonical() {
    assert_eq!(scalar_value_to_json(&ScalarValue::Int64(Some(3))), serde_json::json!(3));
    assert_eq!(scalar_value_to_json(&ScalarValue::Utf8(Some("x".into()))), serde_json::json!("x"));
    assert_eq!(scalar_value_to_json(&ScalarValue::Boolean(Some(true))), serde_json::json!(true));
    assert_eq!(scalar_value_to_json(&ScalarValue::Null), serde_json::Value::Null);
    assert_eq!(
        scalar_value_to_json(&ScalarValue::Float64(Some(f64::INFINITY))),
        serde_json::json!("inf"),
        "inf 落 canonical 字符串（serde_json Number 不承载非有限浮点）"
    );
    assert_eq!(
        scalar_value_to_json(&ScalarValue::Float64(Some(f64::NAN))),
        serde_json::json!("NaN")
    );
}

#[test]
fn scalar_to_json_null_variant_none() {
    assert_eq!(scalar_to_json(&ScalarValue::Int64(Some(1))), Some(serde_json::json!(1)));
    assert_eq!(
        scalar_to_json(&ScalarValue::Float64(Some(f64::NEG_INFINITY))),
        Some(serde_json::json!("-inf"))
    );
    assert_eq!(scalar_to_json(&ScalarValue::Null), None, "NULL 不下推");
}

/// BATCH-104 §一 B 面回归：DF 常量折叠后的 Date32 字面量必须回写 ISO 串
/// （存储热区 date 列形态），不得落日序数数值——数值槽对字符串列等值恒
/// 不命中，且 `$eq` 声明 Exact 后 FilterExec 已删除，会静默吞结果。
#[test]
fn scalar_to_json_date32_renders_iso_string() {
    assert_eq!(
        scalar_to_json(&ScalarValue::Date32(Some(-4650))),
        Some(serde_json::json!("1957-04-09"))
    );
    assert_eq!(
        scalar_to_json(&ScalarValue::Date32(Some(0))),
        Some(serde_json::json!("1970-01-01"))
    );
    assert_eq!(scalar_to_json(&ScalarValue::Date32(None)), None, "NULL 不下推");
}

#[test]
fn eval_expr_with_row_arithmetic_matrix() {
    let row = mk_row(vec![
        ("v", CompactValue::I64(66)),
        ("f", CompactValue::F64(2.0)),
        ("s1", CompactValue::SmallStr(pks_common::value::SmallStr::new("a").unwrap())),
        ("s2", CompactValue::SmallStr(pks_common::value::SmallStr::new("b").unwrap())),
    ]);
    let ev = |e: &Expr| eval_expr_with_row(e, &row);
    // 字面量 / 列引用
    assert_eq!(ev(&lit(ScalarValue::Int64(Some(9)))), Some(serde_json::json!(9)));
    assert_eq!(ev(&Expr::Column(Column::from_name("v"))), Some(serde_json::json!(66)));
    // 算术：整数结果保持整数（col0+1 不产生 71.0）
    let plus = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("v"))),
        op: Operator::Plus,
        right: Box::new(lit(ScalarValue::Int64(Some(5)))),
    });
    assert_eq!(ev(&plus), Some(serde_json::json!(71)), "整数保持");
    // 除零 = NULL（SQL 语义）
    let div0 = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("v"))),
        op: Operator::Divide,
        right: Box::new(lit(ScalarValue::Int64(Some(0)))),
    });
    assert_eq!(ev(&div0), Some(serde_json::Value::Null));
    // 字符串拼接 + 比较
    let concat = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("s1"))),
        op: Operator::Plus,
        right: Box::new(Expr::Column(Column::from_name("s2"))),
    });
    assert_eq!(ev(&concat), Some(serde_json::json!("ab")));
    let cmp = Expr::BinaryExpr(BinaryExpr {
        left: Box::new(Expr::Column(Column::from_name("s1"))),
        op: Operator::Eq,
        right: Box::new(Expr::Column(Column::from_name("s1"))),
    });
    assert_eq!(ev(&cmp), Some(serde_json::json!(true)));
    // 缺列 → None（不可求值）
    let missing = Expr::Column(Column::from_name("ghost"));
    assert_eq!(ev(&missing), None);
}
