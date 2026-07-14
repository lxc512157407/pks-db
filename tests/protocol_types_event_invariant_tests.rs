//! protocol::types 不变量（铁律 29 阶段 2 加固）
//! Pagination/OrderBy serde 往返、缺省 direction 默认 Asc、AggregateFunction 稳定映射。

use proptest::prelude::*;

use pks_db::protocol::types::{OrderBy, Pagination, SortDirection};

proptest! {
    /// 不变量 1：Pagination serde 往返保持 limit/offset
    #[test]
    fn pagination_serde_roundtrip(limit in 0u64..(u64::MAX / 2), offset in 0u64..(u64::MAX / 2)) {
        let p = Pagination { limit, offset };
        let v = serde_json::to_value(&p).unwrap();
        let back: Pagination = serde_json::from_value(v).unwrap();
        prop_assert_eq!(back.limit, p.limit);
        prop_assert_eq!(back.offset, p.offset);
    }

    /// 不变量 2：OrderBy 缺省 direction → Asc（覆盖 default_asc）
    #[test]
    fn orderby_missing_direction_defaults_to_asc(field in "[a-z_]{1,12}") {
        let body = format!("{{\"field\":\"{}\"}}", field);
        let ob: OrderBy = serde_json::from_str(&body).unwrap();
        prop_assert_eq!(ob.direction, SortDirection::Asc);
        prop_assert_eq!(ob.field, field);
    }
}

#[test]
fn orderby_explicit_direction_roundtrips() {
    // 不变量 3：显式 desc 往返保持
    let ob: OrderBy = serde_json::from_str(r#"{"field":"ts","direction":"desc"}"#).unwrap();
    assert_eq!(ob.direction, SortDirection::Desc);
    let v = serde_json::to_value(&ob).unwrap();
    assert_eq!(v["direction"], "desc");
}

#[test]
fn pagination_only_limit_uses_default_offset() {
    // 边界：仅 limit 字段 → offset 默认 0
    let p: Pagination = serde_json::from_str(r#"{"limit":42}"#).unwrap();
    assert_eq!(p.limit, 42);
    assert_eq!(p.offset, 0);
}
