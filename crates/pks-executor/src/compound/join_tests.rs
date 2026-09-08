//! compound::join JOIN 结果后处理纯函数单元测试（铁律 16：私有 src/ 内嵌）。
//!
//! 覆盖 apply_not/nor/and_on_join_response、compare_join_order_values、sort_join_response、
//! paginate_join_response、canonical_row_key。这些是操作 DsqpResponse 的纯逻辑，
//! 经 db.execute() 多表+复合条件才能触发（bughunt19 的 30 测试全走 single_table，虚假认领）。
//! src/ 内嵌直达私有 fn，无需真实 JOIN。

use crate::executor::DsqpExecutor;
use crate::protocol::{DsqpRequest, DsqpResponse, OrderBy, Pagination, SortDirection};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::HashMap;

/// 构造含指定行的 DsqpResponse。
fn response_with(rows: Vec<HashMap<String, Value>>) -> DsqpResponse {
    let total = rows.len() as u64;
    DsqpResponse {
        status: "success".into(),
        data: rows,
        total: Some(total),
        ..Default::default()
    }
}

/// 构造单行 HashMap。
fn row(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ===== apply_not =====

/// $not 排除匹配条件的行。
#[test]
fn apply_not_removes_matching_rows() {
    let mut resp = response_with(vec![
        row(&[("name", json!("alice")), ("age", json!(30))]),
        row(&[("name", json!("bob")), ("age", json!(40))]),
    ]);

    DsqpExecutor::apply_not_on_join_response(&mut resp, Some(&json!({"age": 30})));

    assert_eq!(resp.data.len(), 1, "age=30 的 alice 应被排除");
    assert_eq!(resp.data[0].get("name"), Some(&json!("bob")));
}

/// $not 为 None 时是 noop。
#[test]
fn apply_not_none_is_noop() {
    let mut resp = response_with(vec![row(&[("a", json!(1))])]);

    DsqpExecutor::apply_not_on_join_response(&mut resp, None);

    assert_eq!(resp.data.len(), 1);
}

// ===== apply_nor =====

/// $nor（数组）排除匹配任一条件组的行。
#[test]
fn apply_nor_removes_rows_matching_any_group() {
    let mut resp = response_with(vec![
        row(&[("name", json!("alice"))]),
        row(&[("name", json!("bob"))]),
        row(&[("name", json!("carol"))]),
    ]);

    DsqpExecutor::apply_nor_on_join_response(
        &mut resp,
        Some(&json!([{"name": "alice"}, {"name": "bob"}])),
    );

    assert_eq!(resp.data.len(), 1, "alice 和 bob 应被排除，剩 carol");
    assert_eq!(resp.data[0].get("name"), Some(&json!("carol")));
}

/// $nor 为 None 时 noop。
#[test]
fn apply_nor_none_is_noop() {
    let mut resp = response_with(vec![row(&[("x", json!(1))])]);

    DsqpExecutor::apply_nor_on_join_response(&mut resp, None);

    assert_eq!(resp.data.len(), 1);
}

// ===== apply_and =====

/// $and（数组）保留匹配所有条件组的行（交集）。
#[test]
fn apply_and_keeps_rows_matching_all_groups() {
    let mut resp = response_with(vec![
        row(&[("age", json!(30)), ("city", json!("BJ"))]),
        row(&[("age", json!(30)), ("city", json!("SH"))]),
        row(&[("age", json!(40)), ("city", json!("BJ"))]),
    ]);

    DsqpExecutor::apply_and_on_join_response(
        &mut resp,
        Some(&json!([{"age": 30}, {"city": "BJ"}])),
    );

    assert_eq!(resp.data.len(), 1, "仅 age=30 且 city=BJ 应保留");
    assert_eq!(resp.data[0].get("city"), Some(&json!("BJ")));
}

// ===== compare_join_order_values =====

#[test]
fn compare_numeric_ascending() {
    let a = row(&[("score", json!(10))]);
    let b = row(&[("score", json!(20))]);

    assert_eq!(
        DsqpExecutor::compare_join_order_values(&a, &b, "score", false, None),
        Ordering::Less
    );
}

#[test]
fn compare_numeric_descending_reversed() {
    let a = row(&[("score", json!(10))]);
    let b = row(&[("score", json!(20))]);

    assert_eq!(
        DsqpExecutor::compare_join_order_values(&a, &b, "score", true, None),
        Ordering::Greater
    );
}

#[test]
fn compare_string_lexicographic() {
    let a = row(&[("name", json!("apple"))]);
    let b = row(&[("name", json!("banana"))]);

    assert_eq!(
        DsqpExecutor::compare_join_order_values(&a, &b, "name", false, None),
        Ordering::Less
    );
}

/// 升序时缺失字段被当作最小值（compare 返回 Greater，缺失排前）。
/// 注意：源码 B16 注释称"缺失字段排在最后（非 desc 时）"，但实际实现 (Some, None) asc
/// 分支返回 Greater（with_val > missing → 缺失排前），与注释相反——疑似 bug。
/// 此处固化实际行为，供维护者核实注释意图 vs 实现。
#[test]
fn compare_missing_field_treated_as_smallest_ascending() {
    let with_val = row(&[("score", json!(10))]);
    let missing = row(&[]);

    assert_eq!(
        DsqpExecutor::compare_join_order_values(&with_val, &missing, "score", false, None),
        Ordering::Greater,
        "升序实际行为：缺失当最小值，with_val > missing（与 B16 注释相反）"
    );
}

#[test]
fn compare_both_missing_equal() {
    let a = row(&[]);
    let b = row(&[]);

    assert_eq!(
        DsqpExecutor::compare_join_order_values(&a, &b, "score", false, None),
        Ordering::Equal
    );
}

// ===== sort_join_response =====

#[test]
fn sort_join_response_orders_ascending_by_field() {
    let mut resp = response_with(vec![
        row(&[("score", json!(30))]),
        row(&[("score", json!(10))]),
        row(&[("score", json!(20))]),
    ]);
    let req = DsqpRequest {
        order_by: vec![OrderBy {
            field: "score".into(),
            direction: SortDirection::Asc,
            nulls_first: None,
        }],
        ..Default::default()
    };

    DsqpExecutor::sort_join_response(&mut resp, &req);

    assert_eq!(resp.data[0].get("score"), Some(&json!(10)));
    assert_eq!(resp.data[1].get("score"), Some(&json!(20)));
    assert_eq!(resp.data[2].get("score"), Some(&json!(30)));
}

#[test]
fn sort_join_response_empty_order_by_is_noop() {
    let mut resp = response_with(vec![
        row(&[("score", json!(30))]),
        row(&[("score", json!(10))]),
    ]);
    let req = DsqpRequest::default(); // order_by 空

    DsqpExecutor::sort_join_response(&mut resp, &req);

    assert_eq!(resp.data.len(), 2, "无 order_by 不应排序");
}

// ===== paginate_join_response =====

#[test]
fn paginate_applies_offset_and_limit() {
    let mut resp = response_with(vec![
        row(&[("id", json!(1))]),
        row(&[("id", json!(2))]),
        row(&[("id", json!(3))]),
    ]);
    let req = DsqpRequest {
        pagination: Some(Pagination {
            offset: 1,
            limit: 1,
        }),
        ..Default::default()
    };

    DsqpExecutor::paginate_join_response(&mut resp, &req, 100);

    assert_eq!(resp.data.len(), 1);
    assert_eq!(
        resp.data[0].get("id"),
        Some(&json!(2)),
        "offset=1 跳过 id=1"
    );
}

#[test]
fn paginate_defaults_to_max_limit_when_absent() {
    let mut resp = response_with(vec![row(&[("id", json!(1))]), row(&[("id", json!(2))])]);
    let req = DsqpRequest::default(); // 无 pagination

    DsqpExecutor::paginate_join_response(&mut resp, &req, 100);

    assert_eq!(
        resp.data.len(),
        2,
        "无 pagination 时取 max_limit=100，全部保留"
    );
}

#[test]
fn paginate_beyond_end_returns_empty() {
    let mut resp = response_with(vec![row(&[("id", json!(1))])]);
    let req = DsqpRequest {
        pagination: Some(Pagination {
            offset: 10,
            limit: 5,
        }),
        ..Default::default()
    };

    DsqpExecutor::paginate_join_response(&mut resp, &req, 100);

    assert!(resp.data.is_empty(), "offset 超过行数应返回空");
}

// ===== canonical_row_key =====

/// 相同内容不同插入顺序产生相同 canonical key（B23 去重稳定性）。
#[test]
fn canonical_row_key_deterministic_across_insertion_order() {
    let r1 = row(&[("b", json!(2)), ("a", json!(1))]);
    let r2 = row(&[("a", json!(1)), ("b", json!(2))]);

    assert_eq!(
        DsqpExecutor::canonical_row_key(&r1),
        DsqpExecutor::canonical_row_key(&r2),
        "不同插入顺序的相同行应产生相同 canonical key"
    );
}

#[test]
fn canonical_row_key_differs_for_different_content() {
    let r1 = row(&[("a", json!(1))]);
    let r2 = row(&[("a", json!(2))]);

    assert_ne!(
        DsqpExecutor::canonical_row_key(&r1),
        DsqpExecutor::canonical_row_key(&r2)
    );
}
