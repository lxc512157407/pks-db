//! Bitcask 序列化层单元测试
//!
//! 目标：提升 serialize 模块覆盖率（field_match 0%、types 0%、range_scan 0%）

use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::field_match;
use pks_common::binary_codec::FORMAT_V2;
use pks_common::value::CompactValue;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::protocol_types::FilterOp;
use std::sync::Arc;

fn ensure_table(backend: &BitcaskBackend, table: &str) {
    let entity = EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    backend.create_table(&entity).unwrap();
}

mod field_match_tests {
    use super::*;

    /// 测试 V2 格式字段匹配：EQ 运算符
    #[test]
    fn test_raw_field_matches_binary_v2_eq() {
        // 构造 V2 格式 bytes：format(1) + key(8) + bitmap(8) + values
        let mut bytes = vec![FORMAT_V2];
        bytes.extend_from_slice(&1i64.to_le_bytes()); // key
        bytes.extend_from_slice(&0u64.to_le_bytes()); // bitmap: all null
        // raw_field_matches_binary_opt 需要字段名+类型表
        let shared_fn = vec!["id".to_string(), "value".to_string()];
        let field_types = vec![FieldType::I64, FieldType::String];
        
        // Null bitmap，应返回 false（字段为 null）
        let result = field_match::raw_field_matches_binary_opt(
            &bytes,
            "id",
            &CompactValue::I64(1),
            &FilterOp::Eq(CompactValue::I64(1).into()),
            &shared_fn,
            &field_types,
        );
        assert_eq!(result, Some(false));
    }

    /// 测试空 bytes
    #[test]
    fn test_raw_field_matches_binary_empty() {
        let shared_fn = vec!["id".to_string()];
        let field_types = vec![FieldType::I64];
        
        let result = field_match::raw_field_matches_binary_opt(
            &[],
            "id",
            &CompactValue::I64(1),
            &FilterOp::Eq(CompactValue::I64(1).into()),
            &shared_fn,
            &field_types,
        );
        assert_eq!(result, Some(false));
    }

    /// 测试 JSON 格式回退路径
    #[test]
    fn test_raw_field_matches_json() {
        let json_bytes = r#"{"id": 1, "value": "test"}"#.as_bytes();
        let result = field_match::raw_field_matches_json(
            json_bytes,
            "value",
            &CompactValue::String("test".to_string()),
            &FilterOp::Eq(CompactValue::String("test".to_string()).into()),
        );
        assert!(result);
    }

    /// 测试 JSON 字段不存在
    #[test]
    fn test_raw_field_matches_json_not_found() {
        let json_bytes = r#"{"id": 1}"#.as_bytes();
        let result = field_match::raw_field_matches_json(
            json_bytes,
            "nonexistent",
            &CompactValue::Null,
            &FilterOp::Eq(CompactValue::I64(1).into()),
        );
        assert!(!result);
    }
}

mod range_scan_tests {
    use super::*;

    /// 测试 scan_range_impl: 边界情况
    #[test]
    fn test_scan_range_impl_empty_range() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_range_empty";
        ensure_table(&backend, table);

        backend.insert(&table, 5, std::collections::HashMap::new()).unwrap();

        let rows = backend.scan_range_impl(table, 0, 5).unwrap();
        assert_eq!(rows.len(), 0);
    }

    /// 测试 count_impl
    #[test]
    fn test_scan_range_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_range";
        ensure_table(&backend, table);

        // 用 insert_row_impl 写入（已验证 get_impl 可读回的序列化路径）
        use pks_common::value::Row;
        for i in 0..10 {
            let row = Row {
                key: i,
                field_names: std::sync::Arc::new(vec!["id".to_string(), "value".to_string()]),
                values: vec![
                    CompactValue::I64(i),
                    CompactValue::String(format!("v{}", i)),
                ].into(),
             system_values: std::collections::HashMap::new()};
            backend.insert_row_impl(&table, &row).unwrap();
        }

        let rows = backend.scan_range_impl(&table, 3, 7).unwrap();
        assert_eq!(rows.len(), 4, "范围 [3,7) 应含 4 行");
        assert_eq!(rows[0].key, 3);
        assert_eq!(rows[3].key, 6);
    }

    /// 测试 list_tables_impl
    #[test]
    fn test_list_tables_impl() {
        let backend = BitcaskBackend::open_memory().unwrap();
        ensure_table(&backend, "table_a");
        ensure_table(&backend, "table_b");

        let tables = backend.list_tables_impl().unwrap();
        assert!(tables.contains(&"table_a".to_string()));
        assert!(tables.contains(&"table_b".to_string()));
    }
}

mod row_codec_json_fallback_tests {
    //! row_codec JSON 回退路径（deserialize_row_json）：B70 key 契约 +
    //! H95 字段序确定性 + JSON 值类型映射。
    use crate::bitcask_backend::serialize::row_codec::deserialize_row_json;
    use pks_common::value::CompactValue;

    /// 合法 JSON 行回退解码：key 提取 + 字段字母序 + 值类型映射。
    #[test]
    fn json_fallback_key_and_sorted_fields() {
        // 故意乱序写（zeta 在前）——H95 要求解回字母序稳定
        let json = br#"{"zeta":1,"key":42,"alpha":"a","flag":true,"ratio":2.5}"#;
        let row = deserialize_row_json(json).expect("valid json row");
        assert_eq!(row.key, 42, "key 字段提取为行主键");
        assert_eq!(
            row.field_names.as_slice(),
            ["alpha", "flag", "key", "ratio", "zeta"],
            "H95: 字段名字母序确定"
        );
        assert!(matches!(row.values[0], CompactValue::SmallStr(_) | CompactValue::String(_)), "JSON 字符串映射为字符串变体");
        assert_eq!(row.values[1], CompactValue::Bool(true));
        assert_eq!(row.values[3], CompactValue::F64(2.5));
    }

    /// B70：无 key 字段 → None（不静默用 0 造成 key 碰撞）。
    #[test]
    fn json_fallback_missing_key_is_none() {
        let json = br#"{"a":1}"#;
        assert!(deserialize_row_json(json).is_none(), "缺 key 字段必须拒绝");
    }

    /// B70：key 非数值（字符串）→ None。
    #[test]
    fn json_fallback_non_numeric_key_is_none() {
        let json = br#"{"key":"not-a-number","a":1}"#;
        assert!(deserialize_row_json(json).is_none(), "非数值 key 必须拒绝");
    }

    /// 非 JSON 字节 → None（最后防线不 panic）。
    #[test]
    fn json_fallback_non_json_bytes_is_none() {
        assert!(deserialize_row_json(&[0xAB, 0xCD, 0xEF]).is_none());
        assert!(deserialize_row_json(b"").is_none());
    }

    /// JSON 数组（非对象）→ None。
    #[test]
    fn json_fallback_array_is_none() {
        assert!(deserialize_row_json(br#"[1,2,3]"#).is_none());
    }

    /// null 值字段 → CompactValue::Null（不丢行不丢列）。
    #[test]
    fn json_fallback_null_values_kept() {
        let json = br#"{"key":7,"a":null,"b":1}"#;
        let row = deserialize_row_json(json).expect("decode");
        assert_eq!(row.values[0], CompactValue::Null);
        assert_eq!(row.values[1], CompactValue::I64(1));
    }
}
