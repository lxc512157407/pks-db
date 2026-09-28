use super::*;

use crate::pax_backend::pax_blocks::PaxBlock;

/// 构造含 _pks_owner 字符串列的真实块（rotate_from_rows 同生产路径

/// 建 bloom + zone_map），owner 值为给定的两个身份。

fn block_with_owners(a: &str, b: &str) -> PaxBlock {
    let rows = vec![
        (
            1i64,
            HashMap::from([("_pks_owner".to_string(), serde_json::json!(a))]),
        ),
        (
            2i64,
            HashMap::from([("_pks_owner".to_string(), serde_json::json!(b))]),
        ),
    ];

    let fields = vec!["_pks_owner".to_string()];

    PaxBlock::rotate_from_rows(&rows, &fields)
}

fn in_filter(values: &[&str]) -> HashMap<String, Value> {
    HashMap::from([(
        "_pks_owner".to_string(),
        serde_json::json!({ "$in": values }),
    )])
}

/// 身份组 $in：组内任一 owner 在 bloom 中 → 不排除块（OR 语义）。

/// bloom 无假阴性，成员真在场则 might_contain 必真——本断言确定性成立。

#[test]

fn bloom_in_filter_keeps_block_when_any_member_present() {
    let block = block_with_owners("t1:alice", "t1:bob");

    let filters = in_filter(&["t1:bob", "t1:mallory"]);

    assert!(!super::super::PaxTable::bloom_rejects_block(
        &block, &filters
    ));
}

/// 身份组 $in：全组成员都不在 bloom 中 → 排除块。

#[test]

fn bloom_in_filter_rejects_block_when_all_members_absent() {
    let block = block_with_owners("t1:alice", "t1:bob");

    let filters = in_filter(&["t1:mallory", "t1:eve"]);

    assert!(super::super::PaxTable::bloom_rejects_block(
        &block, &filters
    ));
}

/// 等值字符串（v1 单 owner）：不在 bloom → 排除块（既有行为回归锚）。

#[test]

fn bloom_eq_string_absent_rejects_block() {
    let block = block_with_owners("t1:alice", "t1:bob");

    let filters = HashMap::from([("_pks_owner".to_string(), serde_json::json!("t1:mallory"))]);

    assert!(super::super::PaxTable::bloom_rejects_block(
        &block, &filters
    ));
}

/// 等值字符串在场 → 不排除；无 bloom 字段的过滤键 → 不排除。

#[test]

fn bloom_eq_string_present_keeps_block() {
    let block = block_with_owners("t1:alice", "t1:bob");

    let filters = HashMap::from([("_pks_owner".to_string(), serde_json::json!("t1:alice"))]);

    assert!(!super::super::PaxTable::bloom_rejects_block(
        &block, &filters
    ));

    // 其它键不在 bloom（has_field=false）→ 不能拿来排除

    let filters = HashMap::from([("other_col".to_string(), serde_json::json!("x"))]);

    assert!(!super::super::PaxTable::bloom_rejects_block(
        &block, &filters
    ));
}
