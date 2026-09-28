//! utils/type_convert.rs 补测：JSON→ColumnValue→Compact 转换链 + Row 组装

mod type_convert_tests {
    use crate::columnar_store::types::ColumnValue;
    use crate::pax_backend::utils::type_convert::{
        column_value_to_compact, compact_slice_to_row, json_to_column_value, values_to_row,
        vec_values_to_row,
    };
    use std::collections::HashMap;

    #[test]
    fn json_to_cv_full_types() {
        assert!(matches!(
            json_to_column_value(&serde_json::json!(42)),
            ColumnValue::I64(42)
        ));
        assert!(matches!(
            json_to_column_value(&serde_json::json!(2.5)),
            ColumnValue::F64(2.5)
        ));
        assert!(matches!(
            json_to_column_value(&serde_json::json!("s")),
            ColumnValue::Str(_)
        ));
        assert!(matches!(
            json_to_column_value(&serde_json::json!(true)),
            ColumnValue::Bool(true)
        ));
        assert!(matches!(
            json_to_column_value(&serde_json::Value::Null),
            ColumnValue::Null
        ));
    }

    #[test]
    fn cv_to_compact_roundtrip() {
        // 等价族
        assert_eq!(
            column_value_to_compact(&ColumnValue::I64(7)),
            pks_common::value::CompactValue::I64(7)
        );
        assert_eq!(
            column_value_to_compact(&ColumnValue::F64(1.5)),
            pks_common::value::CompactValue::F64(1.5)
        );
    }

    /// values_to_row：按 field_names 序投影（缺失字段 Null 填充）
    #[test]
    fn map_values_to_row_ordered() {
        let mut m = HashMap::new();
        m.insert("b".to_string(), serde_json::json!(2));
        m.insert("a".to_string(), serde_json::json!(1));
        let names = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let row = values_to_row(10, &m, &names);
        assert_eq!(row.key, 10);
        // 字段按 names 序：a=1, b=2, c 缺失=Null
        assert!(matches!(
            row.values[0],
            pks_common::value::CompactValue::I64(1)
        ));
        assert!(matches!(
            row.values[2],
            pks_common::value::CompactValue::Null
        ));
    }

    /// vec_values_to_row：Vec 按 schema 序直装
    #[test]
    fn vec_values_to_row_direct() {
        let names = vec!["x".to_string()];
        let row = vec_values_to_row(1, &[serde_json::json!(9)], &names);
        assert!(matches!(
            row.values[0],
            pks_common::value::CompactValue::I64(9)
        ));
    }

    /// compact_slice_to_row：Compact 序列直接组装
    #[test]
    fn compact_slice_row() {
        let names = std::sync::Arc::new(vec!["k".to_string()]);
        let row = compact_slice_to_row(7, &[pks_common::value::CompactValue::I64(7)], &names);
        assert_eq!(row.key, 7);
        assert!(matches!(
            row.values[0],
            pks_common::value::CompactValue::I64(7)
        ));
    }
}
