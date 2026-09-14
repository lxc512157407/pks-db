/// protocol/types.rs Proptest 不变量测试
///
/// 不变量：
/// - Pagination roundtrip：序列化→反序列化值不变
/// - SortDirection roundtrip：asc/desc 双向一致
/// - OrderBy roundtrip：field + direction 一致
/// - UpdateOperation 数值变体 roundtrip：Add/Sub/Mul/Div
/// - AggregateFunction roundtrip：6 变体一致
/// - AggregateField roundtrip：function + field + alias 一致
/// - AggregateSpec roundtrip：aggregates + group_by + having 一致
use pks_db::protocol::types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
use proptest::prelude::*;
use std::collections::HashMap;

// ============================================================================
// 不变量 1: Pagination roundtrip
// ============================================================================

proptest! {
    /// Pagination 序列化→反序列化应保持 limit 和 offset 一致
    #[test]
    fn prop_pagination_roundtrip(limit in 0u64..u64::MAX, offset in 0u64..u64::MAX) {
        // Arrange
        let original = Pagination { limit, offset };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: Pagination = serde_json::from_str(&json).expect("反序列化失败");

        // Assert — 不变量：roundtrip 保持值一致
        prop_assert_eq!(restored.limit, original.limit);
        prop_assert_eq!(restored.offset, original.offset);
    }
}

// ============================================================================
// 不变量 2: SortDirection roundtrip
// ============================================================================

proptest! {
    /// SortDirection 序列化→反序列化应保持一致
    #[test]
    fn prop_sort_direction_roundtrip(is_desc in any::<bool>()) {
        // Arrange
        let original = if is_desc { SortDirection::Desc } else { SortDirection::Asc };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: SortDirection = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(restored, original);
    }

    /// SortDirection 序列化输出应始终为小写
    #[test]
    fn prop_sort_direction_always_lowercase(is_desc in any::<bool>()) {
        // Arrange
        let direction = if is_desc { SortDirection::Desc } else { SortDirection::Asc };

        // Act
        let json = serde_json::to_string(&direction).expect("序列化失败");

        // Assert — 不变量：序列化输出不应包含大写字符
        let inner = json.trim_matches('"');
        prop_assert!(
            inner.chars().all(|c| c.is_lowercase()),
            "序列化输出 {} 应全部小写",
            inner
        );
    }
}

// ============================================================================
// 不变量 3: OrderBy roundtrip
// ============================================================================

proptest! {
    /// OrderBy 序列化→反序列化应保持 field 和 direction 一致
    #[test]
    fn prop_order_by_roundtrip(
        field in "[a-z_]{1,20}",
        is_desc in any::<bool>()
    ) {
        // Arrange
        let original = OrderBy {
            field: field.clone(),
            direction: if is_desc { SortDirection::Desc } else { SortDirection::Asc },
        
            nulls_first: None,};

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: OrderBy = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(restored.field, original.field);
        prop_assert_eq!(restored.direction, original.direction);
    }

    /// OrderBy direction 缺失时应始终默认为 Asc
    #[test]
    fn prop_order_by_default_direction_is_asc(field in "[a-z_]{1,20}") {
        // Arrange — 不含 direction 字段
        let json_str = format!(r#"{{"field":"{}"}}"#, field);

        // Act
        let order_by: OrderBy = serde_json::from_str(&json_str).expect("反序列化失败");

        // Assert — 不变量：默认方向始终为 Asc
        prop_assert_eq!(order_by.direction, SortDirection::Asc);
    }
}

// ============================================================================
// 不变量 4: UpdateOperation 数值变体 roundtrip
// ============================================================================

proptest! {
    /// UpdateOperation::Add roundtrip 应保持数值一致
    #[test]
    fn prop_update_op_add_roundtrip(val in -1e6f64..1e6f64) {
        // Arrange
        let original = UpdateOperation::Add(val);

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        match restored {
            UpdateOperation::Add(v) => prop_assert!((v - val).abs() < 1e-9),
            _ => prop_assert!(false, "应为 Add 变体"),
        }
    }

    /// UpdateOperation::Sub roundtrip 应保持数值一致
    #[test]
    fn prop_update_op_sub_roundtrip(val in -1e6f64..1e6f64) {
        // Arrange
        let original = UpdateOperation::Sub(val);

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        match restored {
            UpdateOperation::Sub(v) => prop_assert!((v - val).abs() < 1e-9),
            _ => prop_assert!(false, "应为 Sub 变体"),
        }
    }

    /// UpdateOperation::Mul roundtrip 应保持数值一致
    #[test]
    fn prop_update_op_mul_roundtrip(val in -1e6f64..1e6f64) {
        // Arrange
        let original = UpdateOperation::Mul(val);

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        match restored {
            UpdateOperation::Mul(v) => prop_assert!((v - val).abs() < 1e-9),
            _ => prop_assert!(false, "应为 Mul 变体"),
        }
    }

    /// UpdateOperation::Div roundtrip 应保持数值一致
    #[test]
    fn prop_update_op_div_roundtrip(val in 0.001f64..1e6f64) {
        // Arrange — 避免除零
        let original = UpdateOperation::Div(val);

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        match restored {
            UpdateOperation::Div(v) => prop_assert!((v - val).abs() / val.abs() < 1e-6),
            _ => prop_assert!(false, "应为 Div 变体"),
        }
    }
}

// ============================================================================
// 不变量 5: AggregateFunction roundtrip
// ============================================================================

proptest! {
    /// AggregateFunction 所有变体 roundtrip 应保持一致
    #[test]
    fn prop_aggregate_function_roundtrip(variant_idx in 0usize..6) {
        // Arrange
        let original = match variant_idx {
            0 => AggregateFunction::Count,
            1 => AggregateFunction::CountDistinct,
            2 => AggregateFunction::Sum,
            3 => AggregateFunction::Avg,
            4 => AggregateFunction::Max,
            _ => AggregateFunction::Min,
        };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: AggregateFunction = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(restored, original);
    }

    /// AggregateFunction 序列化输出应始终为小写
    #[test]
    fn prop_aggregate_function_always_lowercase(variant_idx in 0usize..6) {
        // Arrange
        let func = match variant_idx {
            0 => AggregateFunction::Count,
            1 => AggregateFunction::CountDistinct,
            2 => AggregateFunction::Sum,
            3 => AggregateFunction::Avg,
            4 => AggregateFunction::Max,
            _ => AggregateFunction::Min,
        };

        // Act
        let json = serde_json::to_string(&func).expect("序列化失败");

        // Assert — 不变量：序列化输出应全部小写或小写+下划线
        let inner = json.trim_matches('"');
        prop_assert!(
            inner.chars().all(|c| c.is_lowercase() || c == '_'),
            "序列化输出 {} 应全部小写或下划线",
            inner
        );
    }
}

// ============================================================================
// 不变量 6: AggregateField roundtrip
// ============================================================================

proptest! {
    /// AggregateField roundtrip 应保持 function/field/alias 一致
    #[test]
    fn prop_aggregate_field_roundtrip(
        variant_idx in 0usize..6,
        field_name in "[a-z_]{1,15}",
        alias_name in "[a-z_]{1,15}",
        has_field in any::<bool>(),
        has_alias in any::<bool>()
    ) {
        // Arrange
        let function = match variant_idx {
            0 => AggregateFunction::Count,
            1 => AggregateFunction::CountDistinct,
            2 => AggregateFunction::Sum,
            3 => AggregateFunction::Avg,
            4 => AggregateFunction::Max,
            _ => AggregateFunction::Min,
        };
        let original = AggregateField {
            function,
            field: if has_field { Some(field_name.clone()) } else { None },
            alias: if has_alias { Some(alias_name.clone()) } else { None },
        };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: AggregateField = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(restored.function, original.function);
        prop_assert_eq!(restored.field, original.field);
        prop_assert_eq!(restored.alias, original.alias);
    }

    /// AggregateField field/alias 缺失时应默认为 None
    #[test]
    fn prop_aggregate_field_optional_defaults_to_none(variant_idx in 0usize..6) {
        // Arrange
        let function = match variant_idx {
            0 => AggregateFunction::Count,
            1 => AggregateFunction::CountDistinct,
            2 => AggregateFunction::Sum,
            3 => AggregateFunction::Avg,
            4 => AggregateFunction::Max,
            _ => AggregateFunction::Min,
        };
        let func_json = serde_json::to_string(&function).expect("序列化失败");
        let json_str = format!(r#"{{"function":{}}}"#, func_json);

        // Act
        let field: AggregateField = serde_json::from_str(&json_str).expect("反序列化失败");

        // Assert — 不变量：可选字段缺失时默认为 None
        prop_assert_eq!(field.function, function);
        prop_assert!(field.field.is_none(), "field 缺失时应为 None");
        prop_assert!(field.alias.is_none(), "alias 缺失时应为 None");
    }
}

// ============================================================================
// 不变量 7: AggregateSpec roundtrip
// ============================================================================

proptest! {
    /// AggregateSpec roundtrip 应保持 aggregates 数量一致
    #[test]
    fn prop_aggregate_spec_roundtrip_count(
        num_aggregates in 1usize..10,
        num_group_by in 0usize..5
    ) {
        // Arrange
        let aggregates: Vec<AggregateField> = (0..num_aggregates)
            .map(|i| AggregateField {
                function: match i % 6 {
                    0 => AggregateFunction::Count,
                    1 => AggregateFunction::CountDistinct,
                    2 => AggregateFunction::Sum,
                    3 => AggregateFunction::Avg,
                    4 => AggregateFunction::Max,
                    _ => AggregateFunction::Min,
                },
                field: Some(format!("field_{}", i)),
                alias: None,
            })
            .collect();
        let group_by: Vec<String> = (0..num_group_by)
            .map(|i| format!("col_{}", i))
            .collect();
        let original = AggregateSpec {
            aggregates,
            group_by,
            having: HashMap::new(),
        };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: AggregateSpec = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(restored.aggregates.len(), original.aggregates.len());
        prop_assert_eq!(restored.group_by.len(), original.group_by.len());
        for (i, (orig, rest)) in original.aggregates.iter().zip(restored.aggregates.iter()).enumerate() {
            prop_assert_eq!(rest.function, orig.function, "aggregate[{}] function 不匹配", i);
        }
    }

    /// AggregateSpec group_by/having 缺失时应默认为空
    #[test]
    fn prop_aggregate_spec_defaults_empty(
        variant_idx in 0usize..6
    ) {
        // Arrange
        let function = match variant_idx {
            0 => AggregateFunction::Count,
            1 => AggregateFunction::CountDistinct,
            2 => AggregateFunction::Sum,
            3 => AggregateFunction::Avg,
            4 => AggregateFunction::Max,
            _ => AggregateFunction::Min,
        };
        let func_json = serde_json::to_string(&function).expect("序列化失败");
        let json_str = format!(
            r#"{{"aggregates":[{{"function":{}}}]}}"#,
            func_json
        );

        // Act
        let spec: AggregateSpec = serde_json::from_str(&json_str).expect("反序列化失败");

        // Assert — 不变量：缺失字段默认为空
        prop_assert_eq!(spec.aggregates.len(), 1);
        prop_assert!(spec.group_by.is_empty(), "group_by 缺失时应为空");
        prop_assert!(spec.having.is_empty(), "having 缺失时应为空");
    }
}
