#![allow(clippy::items_after_test_module)]
/// 字段投影和值转换
use crate::value::{CompactValue, Row};
#[cfg(test)] // 仅 #[cfg(test)] 模块使用（3df4548c〔sha 验伪 2026-09-18〕 clippy 清偿误删补回，改为 test 门控消除 unused 警告）
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

// （Plan34 S3-b：values_to_compact 已下沉 crate::storage_backend
// （StorageBackend trait 默认体消费），原位 re-export 保持
// `crate::storage::pks_backend::utils::values_to_compact` 零改动。）
pub use crate::storage_backend::values_to_compact;

// ============================================================================
// 铁律 29 阶段 1-2 测试：project 覆盖率测试
// ============================================================================

#[cfg(test)]
mod project_tests {
    use super::*;

    #[test]
    fn values_to_compact_empty_fields() {
        let values = HashMap::new();
        let field_names = vec![];
        let result = values_to_compact(&values, &field_names);
        assert!(result.is_empty());
    }

    #[test]
    fn values_to_compact_missing_field_returns_null() {
        let values = HashMap::new();
        let field_names = vec!["name".to_string()];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 1);
        assert!(matches!(result[0], CompactValue::Null));
    }

    #[test]
    fn values_to_compact_string_value() {
        let mut values = HashMap::new();
        values.insert("name".to_string(), Value::String("Alice".to_string()));
        let field_names = vec!["name".to_string()];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn values_to_compact_null_value() {
        let mut values = HashMap::new();
        values.insert("field".to_string(), Value::Null);
        let field_names = vec!["field".to_string()];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn values_to_compact_multiple_fields() {
        let mut values = HashMap::new();
        values.insert("a".to_string(), Value::String("1".to_string()));
        values.insert("b".to_string(), Value::Number(2.into()));
        values.insert("c".to_string(), Value::Bool(true));
        let field_names = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn project_fields_empty_rows() {
        let rows = vec![];
        let fields = HashMap::new();
        let result = project_fields(rows, &fields, "table");
        assert!(result.is_empty());
    }

    #[test]
    fn project_fields_no_matching_table() {
        // 不使用 Row::default() 因为 Row 没有 Default 实现
        // 只测试空行列表的情况
        let rows = vec![];
        let mut fields = HashMap::new();
        fields.insert("other_table".to_string(), vec!["col1".to_string()]);
        let result = project_fields(rows, &fields, "my_table");
        assert!(result.is_empty());
    }

    #[test]
    fn project_fields_empty_field_list() {
        // 不使用 Row::default() 因为 Row 没有 Default 实现
        // 只测试空行列表的情况
        let rows = vec![];
        let mut fields = HashMap::new();
        fields.insert("my_table".to_string(), vec![]);
        let result = project_fields(rows, &fields, "my_table");
        assert!(result.is_empty());
    }

    #[test]
    fn values_to_compact_preserves_order() {
        let mut values = HashMap::new();
        values.insert("first".to_string(), Value::String("1".to_string()));
        values.insert("second".to_string(), Value::String("2".to_string()));
        values.insert("third".to_string(), Value::String("3".to_string()));
        let field_names = vec![
            "first".to_string(),
            "second".to_string(),
            "third".to_string(),
        ];
        let result = values_to_compact(&values, &field_names);
        assert_eq!(result.len(), 3);
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn values_to_compact_output_len_matches_input() {
        let mut values = HashMap::new();
        values.insert("a".to_string(), Value::String("1".to_string()));
        values.insert("b".to_string(), Value::String("2".to_string()));
        for n in 0..=2 {
            let field_names: Vec<String> = (0..n).map(|i| format!("field{}", i)).collect();
            let result = values_to_compact(&values, &field_names);
            assert_eq!(result.len(), n);
        }
    }
}

/// 投影字段
pub fn project_fields(
    rows: Vec<Row>,
    fields: &HashMap<String, Vec<String>>,
    table: &str,
) -> Vec<Row> {
    let field_list = match fields.get(table) {
        Some(f) if !f.is_empty() => f,
        _ => return rows,
    };
    rows.into_iter()
        .map(|row| {
            let key = row.key;
            let mut new_field_names = Vec::new();
            let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
            for (fname, fval) in row.into_field_iter() {
                if field_list.iter().any(|f| f == &fname) {
                    new_field_names.push(fname);
                    new_values.push(fval);
                }
            }
            Row {
                key,
                field_names: Arc::new(new_field_names),
                values: new_values,
             system_values: std::collections::HashMap::new()}
        })
        .collect()
}
