//! protocol::validate 不变量测试（铁律 29 阶段 2 加固）
//! proptest ≥3：limit/offset 边界——绝对上限 ABSOLUTE_MAX_LIMIT 是硬墙。
//! 注：protocol 模块铁律 29 还需阶段 3（变异≥90%）+ 阶段 4（fuzz），本文件只做阶段 2。

use proptest::prelude::*;

use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::types::Pagination;
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request_default};

fn select_req(limit: u64, offset: u64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".into(),
        pagination: Some(Pagination { limit, offset }),
        ..Default::default()
    }
}

proptest! {
    /// 不变量 1：limit 在 0..=ABSOLUTE_MAX 内 → 接受（含 limit=0，SQL 标准合法）
    #[test]
    fn validate_limit_within_absolute_bounds_accepted(
        limit in 0u64..=ABSOLUTE_MAX_LIMIT,
    ) {
        let req = select_req(limit, 0);
        prop_assert!(validate_request_default(&req).is_ok(), "limit={} 应被接受", limit);
    }

    /// 不变量 2：limit 超过 ABSOLUTE_MAX → 拒绝（即使内部 max_limit 更大也被绝对墙截断）
    #[test]
    fn validate_limit_above_absolute_rejected(
        limit in (ABSOLUTE_MAX_LIMIT + 1)..(u64::MAX / 2),
    ) {
        let req = select_req(limit, 0);
        prop_assert!(validate_request_default(&req).is_err(), "limit={} 超绝对上限应拒绝", limit);
    }

    /// 不变量 3：offset 超过 ABSOLUTE_MAX → 拒绝（防 u64::MAX 透传扫描层）
    #[test]
    fn validate_offset_above_absolute_rejected(
        offset in (ABSOLUTE_MAX_LIMIT + 1)..(u64::MAX / 2),
    ) {
        let req = select_req(10, offset);
        prop_assert!(validate_request_default(&req).is_err(), "offset={} 超绝对上限应拒绝", offset);
    }
}

#[test]
fn validate_boundary_limit_zero_and_exact_max() {
    // 边界：limit=0 合法；limit 恰好=ABSOLUTE_MAX 也合法（闭区间）
    assert!(validate_request_default(&select_req(0, 0)).is_ok());
    assert!(validate_request_default(&select_req(ABSOLUTE_MAX_LIMIT, 0)).is_ok());
    // 边界：limit = ABSOLUTE_MAX + 1 拒绝
    assert!(validate_request_default(&select_req(ABSOLUTE_MAX_LIMIT + 1, 0)).is_err());
}
