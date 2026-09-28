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
