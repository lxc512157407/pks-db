use super::*;
use datafusion::common::ScalarValue;
use datafusion::logical_expr::expr::InList;
use smallvec::smallvec;

fn row_with_col3(key: i64, col3: i64) -> Row {
    let field_names: std::sync::Arc<Vec<String>> =
        std::sync::Arc::new(vec!["pk".into(), "col3".into()]);
    Row {
    system_values: std::collections::HashMap::new(),
        key,
        values: smallvec![
            pks_common::value::CompactValue::I64(key),
            pks_common::value::CompactValue::I64(col3)
        ],
        field_names,
    }
}

fn in_list_expr(col: &str, vals: &[i64], negated: bool) -> Expr {
    Expr::InList(InList {
        expr: Box::new(Expr::Column(datafusion::common::Column::from_name(col))),
        list: vals
            .iter()
            .map(|v| Expr::Literal(ScalarValue::Int64(Some(*v)), None))
            .collect(),
        negated,
    })
}

/// SLT index/delete 漏删回归：`col3 IN (22,39,48,29)` 必须命中 col3=48
/// （此前缺 InList 分支落入 `_ => false`，DELETE IN 全部空删）。
#[test]
fn inlist_matches_member_row() {
    let row = row_with_col3(6, 48);
    assert!(row_matches_expr(&row, &in_list_expr("col3", &[22, 39, 48, 29], false)));
}

#[test]
fn inlist_rejects_non_member_row() {
    let row = row_with_col3(7, 44);
    assert!(!row_matches_expr(&row, &in_list_expr("col3", &[22, 39, 48, 29], false)));
}

#[test]
fn inlist_negated_flips() {
    let row = row_with_col3(7, 44);
    assert!(row_matches_expr(&row, &in_list_expr("col3", &[22, 39, 48, 29], true)));
}

// ── BATCH-54：InList 元素不再只认 Literal ──────────────────────────────
// B44 挂账：`row_matches_expr` 的 InList 元素只认 `Expr::Literal`，列引用/
// 算术形态元素一律 false（宁不删）。修复 = 非 Literal 元素经
// eval_expr_with_row 逐行求值后同口径比较（Literal 快路径不变）。

/// 非 Literal 元素：算术形态 `col3 IN (20 + 2, 39, 48)` 应命中 col3=22。
#[test]
fn inlist_arith_element_evaluates() {
    use datafusion::logical_expr::Operator;
    let row = row_with_col3(6, 22);
    let e = Expr::InList(InList {
        expr: Box::new(Expr::Column(datafusion::common::Column::from_name("col3"))),
        list: vec![
            Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
                Box::new(Expr::Literal(ScalarValue::Int64(Some(20)), None)),
                Operator::Plus,
                Box::new(Expr::Literal(ScalarValue::Int64(Some(2)), None)),
            )),
            Expr::Literal(ScalarValue::Int64(Some(39)), None),
        ],
        negated: false,
    });
    assert!(row_matches_expr(&row, &e), "20+2=22 应命中");
}

/// 列引用元素 `a IN (b, 99)`（行内 a=7, b=7）应命中。
#[test]
fn inlist_column_element_evaluates() {
    let field_names: std::sync::Arc<Vec<String>> =
        std::sync::Arc::new(vec!["a".into(), "b".into()]);
    let row = Row {
        system_values: std::collections::HashMap::new(),
        key: 1,
        values: smallvec![
            pks_common::value::CompactValue::I64(7),
            pks_common::value::CompactValue::I64(7)
        ],
        field_names,
    };
    let e = Expr::InList(InList {
        expr: Box::new(Expr::Column(datafusion::common::Column::from_name("a"))),
        list: vec![
            Expr::Column(datafusion::common::Column::from_name("b")),
            Expr::Literal(ScalarValue::Int64(Some(99)), None),
        ],
        negated: false,
    });
    assert!(row_matches_expr(&row, &e), "a=7 命中元素 b=7");
}

/// 求值失败元素按"不命中"处理：`a IN (缺失列, 99)`（a=7）不命中也不 panic。
#[test]
fn inlist_unevaluable_element_not_hit() {
    let row = row_with_col3(8, 7);
    let e = Expr::InList(InList {
        expr: Box::new(Expr::Column(datafusion::common::Column::from_name("col3"))),
        list: vec![
            Expr::Column(datafusion::common::Column::from_name("no_such_col")),
            Expr::Literal(ScalarValue::Int64(Some(99)), None),
        ],
        negated: false,
    });
    assert!(!row_matches_expr(&row, &e), "不可求值元素宁不删");
}
