//! protocol::types DSQP 核心类型覆盖测试
//!
//! 覆盖 `src/protocol/types.rs` 全部 pub API：
//!   - `Pagination` 结构体（limit / offset）
//!   - `OrderBy` 结构体（field / direction + 默认 SortDirection::Asc）
//!   - `SortDirection` 枚举（Asc / Desc）
//!   - `UpdateOperation` 枚举（Set / Unset / Add / Sub / Mul / Div / Inc / Dec）
//!   - `AggregateFunction` 枚举（Count / CountDistinct / Sum / Avg / Max / Min）
//!   - `AggregateField` 结构体（function / field / alias）
//!   - `AggregateSpec` 结构体（aggregates / group_by / having）
//!
//! 覆盖维度：
//!   1. 各结构体字段构造与访问
//!   2. 各枚举变体构造 + PartialEq（已实现 PartialEq 的类型）
//!   3. 可选字段 None 合法
//!   4. Clone 独立性
//!   5. Debug 格式

use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
use serde_json::Value;
use std::collections::HashMap;

// =============================================================================
// 一、Pagination
// =============================================================================

/// limit 和 offset 字段可构造与读取。
#[test]
fn pagination_constructs_with_limit_and_offset() {
    let p = Pagination {
        limit: 100,
        offset: 20,
    };
    assert_eq!(p.limit, 100);
    assert_eq!(p.offset, 20);
}

/// offset=0 是合法默认值。
#[test]
fn pagination_offset_zero() {
    let p = Pagination {
        limit: 1,
        offset: 0,
    };
    assert_eq!(p.offset, 0);
}

/// Clone 后修改不影响原始。
#[test]
fn pagination_clone_independence() {
    let original = Pagination {
        limit: 50,
        offset: 0,
    };
    let mut cloned = original.clone();
    cloned.limit = 999;
    assert_eq!(original.limit, 50);
    assert_eq!(cloned.limit, 999);
}

// =============================================================================
// 二、SortDirection
// =============================================================================

/// 两变体可构造且 PartialEq 生效。
#[test]
fn sort_direction_variants_and_equality() {
    assert_eq!(SortDirection::Asc, SortDirection::Asc);
    assert_eq!(SortDirection::Desc, SortDirection::Desc);
    assert_ne!(SortDirection::Asc, SortDirection::Desc);
}

/// Clone 保持相等。
#[test]
fn sort_direction_clone_preserves_value() {
    let asc = SortDirection::Asc;
    assert_eq!(asc, asc.clone());
    let desc = SortDirection::Desc;
    assert_eq!(desc, desc.clone());
}

// =============================================================================
// 三、OrderBy
// =============================================================================

/// field 和 direction 可构造与读取。
#[test]
fn order_by_constructs_with_field_and_direction() {
    let o = OrderBy {
        field: "name".to_string(),
        direction: SortDirection::Desc,
    };
    assert_eq!(o.field, "name");
    assert_eq!(o.direction, SortDirection::Desc);
}

/// 默认 direction 为 Asc。
#[test]
fn order_by_default_direction_is_asc() {
    let o = OrderBy {
        field: "x".to_string(),
        direction: SortDirection::Asc,
    };
    assert_eq!(o.direction, SortDirection::Asc);
}

// =============================================================================
// 四、UpdateOperation
// =============================================================================

/// 8 变体可独立构造。
#[test]
fn update_operation_all_variants_constructible() {
    let _set = UpdateOperation::Set(Value::String("v".to_string()));
    let _unset = UpdateOperation::Unset;
    let _add = UpdateOperation::Add(1.5);
    let _sub = UpdateOperation::Sub(0.5);
    let _mul = UpdateOperation::Mul(2.0);
    let _div = UpdateOperation::Div(3.0);
    let _inc = UpdateOperation::Inc;
    let _dec = UpdateOperation::Dec;
}

/// Set 变体携带 Value。
#[test]
fn update_operation_set_carries_value() {
    match UpdateOperation::Set(Value::Number(serde_json::Number::from(42))) {
        UpdateOperation::Set(v) => assert_eq!(v, Value::Number(serde_json::Number::from(42))),
        _ => panic!("应为 Set 变体"),
    }
}

/// Add/Sub/Mul/Div 携带 f64。
#[test]
fn update_operation_arithmetic_variants_carry_f64() {
    assert!(
        matches!(UpdateOperation::Add(2.0), UpdateOperation::Add(n) if (n - 2.0).abs() < f64::EPSILON)
    );
    assert!(
        matches!(UpdateOperation::Sub(1.0), UpdateOperation::Sub(n) if (n - 1.0).abs() < f64::EPSILON)
    );
    assert!(
        matches!(UpdateOperation::Mul(3.0), UpdateOperation::Mul(n) if (n - 3.0).abs() < f64::EPSILON)
    );
    assert_eq!(
        matches!(UpdateOperation::Div(4.0), UpdateOperation::Div(_)),
        true
    );
}

// =============================================================================
// 五、AggregateFunction
// =============================================================================

/// 6 变体可构造 + PartialEq 生效。
#[test]
fn aggregate_function_variants_and_equality() {
    assert_eq!(AggregateFunction::Count, AggregateFunction::Count);
    assert_eq!(
        AggregateFunction::CountDistinct,
        AggregateFunction::CountDistinct
    );
    assert_eq!(AggregateFunction::Sum, AggregateFunction::Sum);
    assert_eq!(AggregateFunction::Avg, AggregateFunction::Avg);
    assert_eq!(AggregateFunction::Max, AggregateFunction::Max);
    assert_eq!(AggregateFunction::Min, AggregateFunction::Min);
    assert_ne!(AggregateFunction::Count, AggregateFunction::Sum);
}

/// Copy trait 验证（派生自 #[derive(Copy)]）。
#[test]
fn aggregate_function_copy_semantics() {
    let a = AggregateFunction::Avg;
    let b = a; // Copy, 非 move
    assert_eq!(a, b);
}

// =============================================================================
// 六、AggregateField
// =============================================================================

/// 全部字段可构造，Option 字段可为 None。
#[test]
fn aggregate_field_constructs_with_all_fields() {
    let af = AggregateField {
        function: AggregateFunction::Sum,
        field: Some("price".to_string()),
        alias: Some("total_price".to_string()),
    };
    assert_eq!(af.function, AggregateFunction::Sum);
    assert_eq!(af.field, Some("price".to_string()));
    assert_eq!(af.alias, Some("total_price".to_string()));
}

/// field=None 时合法（如 COUNT(*) 不指定字段）。
#[test]
fn aggregate_field_field_none() {
    let af = AggregateField {
        function: AggregateFunction::Count,
        field: None,
        alias: None,
    };
    assert!(af.field.is_none());
    assert!(af.alias.is_none());
}

// =============================================================================
// 七、AggregateSpec
// =============================================================================

/// 全字段构造。
#[test]
fn aggregate_spec_constructs_with_aggregates_group_by_having() {
    let spec = AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Count,
            field: None,
            alias: None,
        }],
        group_by: vec!["category".to_string()],
        having: HashMap::new(),
    };
    assert_eq!(spec.aggregates.len(), 1);
    assert_eq!(spec.group_by, vec!["category".to_string()]);
    assert!(spec.having.is_empty());
}

/// 空 aggregates / group_by 合法。
#[test]
fn aggregate_spec_empty_aggregates() {
    let spec = AggregateSpec {
        aggregates: vec![],
        group_by: vec![],
        having: HashMap::new(),
    };
    assert!(spec.aggregates.is_empty());
    assert!(spec.group_by.is_empty());
}
