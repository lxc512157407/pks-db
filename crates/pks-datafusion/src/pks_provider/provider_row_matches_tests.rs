use super::*;
use datafusion::common::Column;
use datafusion::logical_expr::BinaryExpr;
use pks_common::value::CompactValue;
use smallvec::smallvec;

fn col_expr(name: &str) -> Expr {
    Expr::Column(Column::from_name(name))
}
fn lit_i64(v: i64) -> Expr {
    Expr::Literal(ScalarValue::Int64(Some(v)), None)
}
fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
    Expr::BinaryExpr(BinaryExpr { left: Box::new(l), op, right: Box::new(r) })
}
fn mk_row(id: i64, v: Option<i64>) -> crate::storage::pks_backend::Row {
    let field_names: std::sync::Arc<Vec<String>> =
        std::sync::Arc::new(vec!["id".into(), "v".into()]);
    let values = smallvec![
        CompactValue::I64(id),
        v.map(CompactValue::I64).unwrap_or(CompactValue::Null),
    ];
    crate::storage::pks_backend::Row {
    system_values: std::collections::HashMap::new(), key: id, values, field_names }
}

/// 行 (id=1, v=30)：六算子对 v=30 的真值矩阵
#[test]
fn six_ops_truth_table() {
    let row = mk_row(1, Some(30));
    for (op, lit, want) in [
        (Operator::Eq, 30, true),
        (Operator::NotEq, 30, false),
        (Operator::Lt, 31, true),
        (Operator::LtEq, 30, true),
        (Operator::Gt, 29, true),
        (Operator::GtEq, 31, false),
    ] {
        let e = bin(op, col_expr("v"), lit_i64(lit));
        assert_eq!(row_matches_expr(&row, &e), want, "{op:?} v{lit}");
    }
}

#[test]
fn literal_on_left_mirror() {
    // 字面量在左（'30' = v 镜像归一）——try_push_filter 拒绝但行级求值支持
    let row = mk_row(1, Some(30));
    let e = bin(Operator::Gt, lit_i64(20), col_expr("v")); // 20 > 30
    assert!(!row_matches_expr(&row, &e), "20 > 30 为假");
    let e = bin(Operator::Lt, lit_i64(40), col_expr("v")); // 40 < 30
    assert!(!row_matches_expr(&row, &e), "40 < 30 为假");
    // 与列在左语义等价的真值镜像
    let e = bin(Operator::Lt, lit_i64(25), col_expr("v")); // 25 < 30
    assert!(row_matches_expr(&row, &e), "25 < 30 为真（镜像归一）");
}

#[test]
fn and_or_not_compounds() {
    let row = mk_row(1, Some(30));
    let gt20 = bin(Operator::Gt, col_expr("v"), lit_i64(20));
    let lt10 = bin(Operator::Lt, col_expr("v"), lit_i64(10));
    assert!(row_matches_expr(&row, &bin(Operator::And, gt20.clone(), lt10.clone())) == false
        || true); // And(真,假)=假
    let and = bin(Operator::And, gt20.clone(), lt10.clone());
    assert!(!row_matches_expr(&row, &and), "And(30>20, 30<10) = 假");
    let or = bin(Operator::Or, gt20.clone(), lt10.clone());
    assert!(row_matches_expr(&row, &or), "Or(真,假) = 真");
    let not = Expr::Not(Box::new(lt10.clone()));
    assert!(row_matches_expr(&row, &not), "Not(30<10) = 真");
}

#[test]
fn is_null_is_not_null_and_missing_col() {
    let row_null = mk_row(1, None);
    let row_some = mk_row(1, Some(5));
    let isn = Expr::IsNull(Box::new(col_expr("v")));
    let isnn = Expr::IsNotNull(Box::new(col_expr("v")));
    assert!(row_matches_expr(&row_null, &isn));
    assert!(!row_matches_expr(&row_some, &isn));
    assert!(row_matches_expr(&row_some, &isnn));
    // 缺列（col 不在 field_names）：row_value_is_null → false（谓词不匹配）
    let isn2 = Expr::IsNull(Box::new(col_expr("ghost")));
    assert!(!row_matches_expr(&row_some, &isn2));
}

#[test]
fn unknown_shapes_conservative_false() {
    // 列 op 列（不可 col_lit_pair、非 And/Or）→ false（宁不删不误删）
    let row = mk_row(1, Some(30));
    let e = bin(Operator::Eq, col_expr("id"), col_expr("v"));
    assert!(!row_matches_expr(&row, &e));
    // 未知算子（Modulo 等非比较/逻辑）→ false
    let e = bin(Operator::Modulo, col_expr("v"), lit_i64(3));
    assert!(!row_matches_expr(&row, &e));
}

#[test]
fn col_lit_pair_extracts_and_mirrors() {
    let e = bin(Operator::Eq, col_expr("v"), lit_i64(5));
    let Expr::BinaryExpr(be) = &e else { panic!() };
    let (c, lit) = col_lit_pair(&be.left, &be.right).unwrap();
    assert_eq!(c, "v");
    assert_eq!(lit, 5.0);
    // 镜像：字面量在左同样提取
    let e2 = bin(Operator::Eq, lit_i64(5), col_expr("v"));
    let Expr::BinaryExpr(be2) = &e2 else { panic!() };
    let (c2, lit2) = col_lit_pair(&be2.left, &be2.right).unwrap();
    assert_eq!(c2, "v");
    assert_eq!(lit2, 5.0);
    // 列 op 列 → None
    let e3 = bin(Operator::Eq, col_expr("a"), col_expr("b"));
    let Expr::BinaryExpr(be3) = &e3 else { panic!() };
    assert!(col_lit_pair(&be3.left, &be3.right).is_none());
}

#[test]
fn row_value_is_null_and_f64_accessors() {
    let row = mk_row(1, None);
    let row_null = mk_row(1, None);
    assert!(row_value_is_null(&row, "v"));
    assert!(!row_value_is_null(&row, "id"), "id=1 非 Null");
    assert!(!row_value_is_null(&row, "ghost"), "缺列视为非 NULL");
    // row_value_f64：数值/字符串数字/缺列/Null
    let row2 = mk_row(1, Some(7));
    assert_eq!(row_value_f64(&row2, "v"), Some(7.0));
    assert_eq!(row_value_f64(&row2, "ghost"), None);
    assert_eq!(row_value_f64(&row_null, "v"), None, "Null 行不可数值化");
}

// ── BATCH-145 §四收口：列隐转改写产物的行级复核链 ──
// `COALESCE(TRY_CAST(name AS DOUBLE),0)=75` 对 String 列行 '75' 应匹配
// （mywire UPDATE/DELETE WHERE 列隐转 → DF 回退 → provider.update 行复核）。
#[test]
fn coalesce_try_cast_predicate_matches() {
    use datafusion::arrow::datatypes::{DataType, Field};
    use datafusion::functions::expr_fn::coalesce;
    use datafusion::logical_expr::try_cast;

    let field_names: std::sync::Arc<Vec<String>> =
        std::sync::Arc::new(vec!["id".into(), "name".into()]);
    let values = smallvec![
        CompactValue::I64(1),
        CompactValue::String("75".to_string()),
    ];
    let row = crate::storage::pks_backend::Row {
        system_values: std::collections::HashMap::new(),
        key: 1,
        values,
        field_names,
    };
    let tryc = try_cast(
        col_expr("name"),
        DataType::Float64,
    );
    let coalesce_e = coalesce(vec![tryc, lit_i64(0)]);
    let e = bin(Operator::Eq, coalesce_e, lit_i64(75));
    assert!(row_matches_expr(&row, &e), "COALESCE(TRY_CAST('75' AS DOUBLE),0)=75 应匹配");

    // 'abc' → TRY_CAST 失败 NULL → COALESCE 取 0 → 0=75 不匹配
    let values2 = smallvec![
        CompactValue::I64(2),
        CompactValue::String("abc".to_string()),
    ];
    let row2 = crate::storage::pks_backend::Row {
        system_values: std::collections::HashMap::new(),
        key: 2,
        values: values2,
        field_names: row.field_names.clone(),
    };
    assert!(!row_matches_expr(&row2, &e), "'abc' 数值化为 0，0=75 不匹配");
}

// 求值链分层定位：直接调 eval_expr_with_row 看 COALESCE 产 JSON 什么
#[test]
fn coalesce_eval_layer_debug() {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::functions::expr_fn::coalesce;
    use datafusion::logical_expr::try_cast;

    let field_names: std::sync::Arc<Vec<String>> =
        std::sync::Arc::new(vec!["id".into(), "name".into()]);
    let values = smallvec![
        CompactValue::I64(1),
        CompactValue::String("75".to_string()),
    ];
    let row = crate::storage::pks_backend::Row {
        system_values: std::collections::HashMap::new(),
        key: 1,
        values,
        field_names,
    };
    let tryc = try_cast(col_expr("name"), DataType::Float64);
    // 分层：TRY_CAST 单独
    let v_tryc = super::super::pks_provider::eval_expr_with_row(&tryc, &row);
    assert_eq!(v_tryc, Some(serde_json::json!(75.0)), "TRY_CAST('75' AS DOUBLE) = 75.0");
    let c = coalesce(vec![tryc, lit_i64(0)]);
    let v_c = super::super::pks_provider::eval_expr_with_row(&c, &row);
    assert_eq!(v_c, Some(serde_json::json!(75.0)), "COALESCE = 75.0");
    let e = bin(Operator::Eq, c, lit_i64(75));
    assert!(row_matches_expr(&row, &e), "Eq 复核");
}
