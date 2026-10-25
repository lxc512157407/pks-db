//! `knn_predicate` 单元固定在 Rust 侧（2026-10-22）。
//!
//! 目标：证明求值器「对理解的形式给准话、对拿不准的形式认怂」。后者尤其关键——
//! 返回 `None` 会让上层回落 DataFusion 精确路径，**错判为 true/false 才会产出错
//! 结果集**，而这类错误在带上 ANN 候选时表现为「静默少返回」，极难察觉。

use super::RowMap;
use sqlparser::ast::{Expr, SetExpr, Statement};

/// `SELECT * FROM t WHERE <text>` → WHERE 表达式。
fn sel_of(text: &str) -> Expr {
    let sql = format!("SELECT * FROM t WHERE {text}");
    let stmts = crate::sql_compat::parser::parse_sql(&sql).expect("parse");
    let stmt = stmts.into_iter().next().expect("one stmt");
    let Statement::Query(q) = stmt else {
        panic!("expected query");
    };
    let SetExpr::Select(s) = q.body.as_ref() else {
        panic!("expected select");
    };
    s.selection.clone().expect("has where")
}

/// 文本谓词在一行上的求值结果。
fn eval(text: &str, row: serde_json::Value) -> Option<bool> {
    let expr = sel_of(text);
    let row: RowMap = serde_json::from_value(row).expect("row must be a json object");
    super::eval_selection(&expr, &row)
}

fn row_cat3() -> serde_json::Value {
    serde_json::json!({ "id": 7, "cat": 3, "name": "a" })
}

#[test]
fn eq_and_neq() {
    assert_eq!(eval("cat = 3", row_cat3()), Some(true));
    assert_eq!(eval("cat = 4", row_cat3()), Some(false));
    assert_eq!(eval("cat <> 4", row_cat3()), Some(true));
    assert_eq!(eval("cat != 3", row_cat3()), Some(false));
}

#[test]
fn ranges() {
    assert_eq!(eval("id > 5", row_cat3()), Some(true));
    assert_eq!(eval("id >= 7", row_cat3()), Some(true));
    assert_eq!(eval("id < 7", row_cat3()), Some(false));
    assert_eq!(eval("id <= 6", row_cat3()), Some(false));
}

#[test]
fn literal_on_the_left_flips_operator() {
    // PG 允许字面量在左：`3 = cat` 等价于 `cat = 3`。
    assert_eq!(eval("3 = cat", row_cat3()), Some(true));
    assert_eq!(eval("5 < id", row_cat3()), Some(true));
    assert_eq!(eval("9 > id", row_cat3()), Some(true));
    assert_eq!(eval("9 <= id", row_cat3()), Some(false));
}

#[test]
fn string_and_bool_literals() {
    let r = serde_json::json!({ "name": "abc", "ok": true });
    assert_eq!(eval("name = 'abc'", r.clone()), Some(true));
    assert_eq!(eval("name < 'b'", r.clone()), Some(true));
    assert_eq!(eval("ok = true", r.clone()), Some(true));
    assert_eq!(eval("ok = false", r), Some(false));
}

#[test]
fn and_or_not_and_parens() {
    let r = row_cat3();
    assert_eq!(eval("cat = 3 AND id > 5", r.clone()), Some(true));
    assert_eq!(eval("cat = 3 AND id > 99", r.clone()), Some(false));
    assert_eq!(eval("cat = 9 OR id = 7", r.clone()), Some(true));
    assert_eq!(eval("cat = 9 OR id = 8", r.clone()), Some(false));
    assert_eq!(eval("NOT cat = 3", r.clone()), Some(false));
    assert_eq!(eval("(cat = 3 AND id > 5) OR id = 0", r.clone()), Some(true));
    assert_eq!(eval("(cat = 9 OR id = 1) AND id = 7", r), Some(false));
}

#[test]
fn column_name_case_insensitive_fallback() {
    // SQL 不带引号的标识符折叠小写；行 map 的键随存储路径可能保留原 case。
    let r = serde_json::json!({ "Cat": 3 });
    assert_eq!(eval("cat = 3", r), Some(true));
}

// ══ 「认怂」面：以下形式必须返回 None（交由 DataFusion 精确路径仲裁）══

#[test]
fn unsupported_forms_yield_none() {
    let r = row_cat3();
    // 列 vs 列
    assert_eq!(eval("id = cat", r.clone()), None);
    // 函数参与
    assert_eq!(eval("abs(id) = 7", r.clone()), None);
    // NULL 参与比较（SQL 三值逻辑：unknown）
    assert_eq!(eval("name = NULL", r.clone()), None);
    // 缺列（按 NULL 处理）
    assert_eq!(eval("missing = 1", r.clone()), None);
    // 跨型比较（数字 vs 字符串）
    assert_eq!(eval("id = '7'", r.clone()), None);
    // IN 列表（本求值器不实现集合运算）
    assert_eq!(eval("cat IN (1, 3)", r.clone()), None);
    // LIKE / IS NULL
    assert_eq!(eval("name LIKE 'a%'", r.clone()), None);
    assert_eq!(eval("cat IS NULL", r.clone()), None);
    // 算数表达式
    assert_eq!(eval("id + 1 = 8", r), None);
}

#[test]
fn partial_support_collapses_to_none() {
    // AND 的一侧不认识 ⇒ 整句 None（不能只按认识的一侧定真值）。
    let r = row_cat3();
    assert_eq!(eval("cat = 3 AND missing = 1", r.clone()), None);
    assert_eq!(eval("missing = 1 AND cat = 3", r.clone()), None);
    assert_eq!(eval("cat = 9 OR missing = 1", r), None);
}

#[test]
fn large_integers_compare_exactly() {
    // i128 精确通道：f64 会把这两个数判成相等（精度 53 位）。
    let r = serde_json::json!({ "big": 9_007_199_254_740_993i64 });
    assert_eq!(eval("big = 9007199254740993", r.clone()), Some(true));
    assert_eq!(eval("big > 9007199254740992", r), Some(true));
}
